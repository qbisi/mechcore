//! `play` and `--to html`: serve or export interactive battle playback pages.
//!
//! Both commands delegate session preparation and round timeline computation to
//! [`mechcore_engine::timeline::session`], adding HTML page assembly, disk
//! caching, and a local loopback HTTP server.

use std::{
    fmt::Write as _,
    io::{BufRead, BufReader, Write as _},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::Command,
    sync::{Condvar, Mutex},
    time::Duration,
};

use mechcore_engine::{ComputedRound, PreparedSession, RoundSpec};
use serde::{Deserialize, Serialize};

use crate::{
    cli::{Args, Failure, Format, Outcome, Verdict},
    convert::{Answer, Request},
    kind::Kind,
};

pub(crate) const SCHEMA: &str = "mechcore.play-result";
pub(crate) const HTML_SCHEMA: &str = "mechcore.convert-html-result";

/// What `play` reports when its local playback server is listening.
#[derive(Serialize)]
pub(crate) struct Played {
    schema: &'static str,
    input: String,
    kind: &'static str,
    producer: &'static str,
    url: String,
    rounds: usize,
    ticks: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed_source: Option<&'static str>,
    cached: bool,
    opened: bool,
}

#[derive(Serialize)]
struct HtmlReport {
    schema: &'static str,
    from: &'static str,
    to: &'static str,
    backend: &'static str,
    output: String,
    ticks: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    rounds: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed_source: Option<&'static str>,
}

/// Reads `play <file> [--seed <i32>] [--port <u16>] [--no-open] [--no-cache]`
/// off a command line, serves the live player over HTTP, and blocks until
/// interrupted.
pub(crate) fn run(mut arguments: Args) -> Outcome {
    let format = arguments.format()?;
    let seed = arguments.parsed::<i32>("--seed", "a signed 32-bit integer")?;
    let port = arguments
        .parsed::<u16>("--port", "a TCP port (0..=65535)")?
        .unwrap_or(0);
    let no_open = arguments.flag("--no-open")?;
    let no_cache = arguments.flag("--no-cache")?;
    let input = arguments.path("a file to play")?;
    check_trailing_args(arguments, &input)?;

    let (kind, bytes) = Kind::read(&input)?;
    kind.require("play")?;
    let session = prepare_session(kind, &input, &bytes, seed, None)?;
    let store = if no_cache {
        StoreContext::Memory
    } else {
        StoreContext::open_disk()
    };

    let round0 = load_or_compute_round(&session.specs[0], &store)?;
    let (all_rosters, all_arsenals) = collect_panel_assets(&session.specs, &round0.header);
    let meta: Vec<mechcore_player::LiveRoundMeta> = session
        .specs
        .iter()
        .enumerate()
        .map(|(index, spec)| mechcore_player::LiveRoundMeta {
            index,
            round: spec.round,
        })
        .collect();
    let page_html = mechcore_player::live_page_json(
        &round0.timeline_json,
        &meta,
        &all_rosters,
        &all_arsenals,
        &session.title,
    )
    .map_err(|error| Failure::failed(format!("cannot render live page: {error}")))?;

    let mut slots = Vec::with_capacity(session.specs.len());
    slots.push(RoundSlot::Ready {
        round: round0.header.round,
        timeline_json: round0.timeline_json,
    });
    for _ in 1..session.specs.len() {
        slots.push(RoundSlot::Pending);
    }

    let listener = TcpListener::bind(("127.0.0.1", port))
        .map_err(|error| Failure::failed(format!("cannot bind 127.0.0.1:{port}: {error}")))?;
    let local_addr = listener
        .local_addr()
        .map_err(|error| Failure::failed(format!("cannot read local listener address: {error}")))?;
    listener
        .set_nonblocking(true)
        .map_err(|error| Failure::failed(format!("cannot configure listener: {error}")))?;
    // Publishing the URL lets a caller immediately request graceful shutdown.
    let _signal_guard = signal::install();
    let url = format!("http://{local_addr}/");

    let mut opened = false;
    if !no_open {
        match open(&url) {
            Ok(()) => opened = true,
            Err(error) => eprintln!("mechcore: serving {url} but cannot open it: {error}"),
        }
    }

    let played = Played {
        schema: SCHEMA,
        input: input.display().to_string(),
        kind: kind.name(),
        producer: session.producer,
        url,
        rounds: session.specs.len(),
        ticks: round0.header.ticks,
        seed: round0.header.seed,
        seed_source: known_seed_source(round0.header.seed_source.as_deref()),
        cached: round0.from_cache,
        opened,
    };
    emit_played(&played, format)?;

    let engine = SharedEngine {
        specs: session.specs,
        store,
        state: Mutex::new(EngineState {
            slots,
            priority: None,
            shutdown: false,
        }),
        changed: Condvar::new(),
    };
    serve(&listener, &engine, &page_html);
    Ok(Verdict::Yes)
}

/// Converts any battle input (`layout`, `fight`, `match`, `mcfr`, or `grbr`)
/// into a standalone self-contained HTML file.
pub(crate) fn convert_html(request: &Request, from: Kind, bytes: &[u8]) -> Result<Answer, Failure> {
    let output = request.output.as_deref().ok_or_else(|| {
        Failure::usage("converting to html writes a file; name it after the input")
    })?;
    let session = prepare_session(from, &request.input, bytes, request.seed, request.round)?;

    let mut timelines = Vec::with_capacity(session.specs.len());
    let mut total_ticks = 0u32;
    let mut seed = None;
    let mut seed_source = None;
    let mut producer = session.producer;

    for spec in &session.specs {
        let computed = compute_round(spec)?;
        total_ticks = total_ticks.saturating_add(computed.timeline.ticks);
        producer = computed.producer;
        if seed.is_none() {
            seed = computed.seed;
            seed_source = computed.seed_source;
        }
        timelines.push(computed.timeline);
    }

    let html = if session.single_round || timelines.len() == 1 {
        mechcore_player::page(&timelines[0], &session.title)
    } else {
        mechcore_player::match_page(&timelines, &session.title)
    }
    .map_err(|error| Failure::failed(format!("cannot render the page: {error}")))?;

    std::fs::write(output, html)
        .map_err(|error| Failure::failed(format!("cannot write {}: {error}", output.display())))?;

    let rounds = if session.single_round {
        None
    } else {
        Some(timelines.len())
    };
    let report = HtmlReport {
        schema: HTML_SCHEMA,
        from: from.name(),
        to: Kind::Html.name(),
        backend: producer,
        output: output.display().to_string(),
        ticks: total_ticks,
        rounds,
        seed,
        seed_source,
    };
    let text = match rounds {
        Some(count) => format!(
            "{} from {} ({count} rounds, {total_ticks} ticks)",
            report.output, report.from
        ),
        None => format!(
            "{} from {} ({total_ticks} ticks)",
            report.output, report.from
        ),
    };
    Ok(Answer::Report {
        value: serde_json::to_value(&report)
            .map_err(|error| Failure::failed(format!("cannot serialize result: {error}")))?,
        text: Some(text),
    })
}

fn prepare_session(
    kind: Kind,
    input: &Path,
    bytes: &[u8],
    seed: Option<i32>,
    round_filter: Option<i32>,
) -> Result<PreparedSession, Failure> {
    let Some(engine_kind) = kind.to_engine() else {
        return Err(Failure::refused(format!(
            "play does not take a {} file; {}",
            kind.name(),
            kind.takes()
        )));
    };
    let session = mechcore_engine::prepare_session(engine_kind, input, bytes, seed, round_filter)?;
    for warning in &session.warnings {
        eprintln!("warning: {warning}");
    }
    Ok(session)
}

fn compute_round(spec: &RoundSpec) -> Result<ComputedRound, Failure> {
    let mut computed = mechcore_engine::compute_round(spec)?;
    for warning in &computed.warnings {
        eprintln!("mechcore: {warning}");
    }
    mechcore_player::enrich_officers(&mut computed.timeline)
        .map_err(|error| Failure::failed(error.to_string()))?;
    Ok(computed)
}

fn check_trailing_args(arguments: Args, input: &Path) -> Result<(), Failure> {
    if arguments.is_empty() {
        return Ok(());
    }
    let rest = arguments.rest();
    if let Some(option) = rest.iter().find(|item| item.starts_with('-')) {
        return Err(Failure::usage(format!("unknown option {option:?}")));
    }
    let extra = &rest[0];
    Err(Failure::usage(format!(
        "unexpected argument {extra:?}; play serves over HTTP now — write a standalone page with `mechcore convert {} --to html {extra}`",
        input.display()
    )))
}

fn emit_played(played: &Played, format: Format) -> Result<(), Failure> {
    match format {
        Format::Json => {
            let line = serde_json::to_string(played)
                .map_err(|error| Failure::failed(format!("cannot write the result: {error}")))?;
            println!("{line}");
        }
        other => crate::cli::emit(played, other)?,
    }
    std::io::stdout()
        .flush()
        .map_err(|error| Failure::failed(format!("cannot flush standard output: {error}")))
}

fn known_seed_source(source: Option<&str>) -> Option<&'static str> {
    match source {
        Some("external") => Some("external"),
        Some("layout") => Some("layout"),
        Some("generated") => Some("generated"),
        Some("match") => Some("match"),
        _ => None,
    }
}

fn collect_panel_assets(
    specs: &[RoundSpec],
    round0_header: &CachedHeader,
) -> (
    Vec<mechcore_player::RosterEntry>,
    Vec<mechcore_player::Arsenal>,
) {
    if specs.len() <= 1 {
        let rosters = round0_header.rosters.iter().flatten().cloned().collect();
        let arsenals = round0_header.arsenals.to_vec();
        return (rosters, arsenals);
    }
    let mut rosters = Vec::new();
    let mut arsenals = Vec::new();
    for spec in specs {
        if let Some(match_rosters) = spec.match_rosters() {
            rosters.extend(match_rosters.iter().flatten().cloned());
        }
        if let Some(match_arsenals) = spec.match_arsenals() {
            arsenals.extend(match_arsenals.iter().cloned());
        }
    }
    (rosters, arsenals)
}

#[derive(Clone, Deserialize, Serialize)]
struct CachedHeader {
    schema: String,
    producer: String,
    round: i32,
    ticks: u32,
    seed: Option<i32>,
    seed_source: Option<String>,
    rosters: [Vec<mechcore_player::RosterEntry>; 2],
    arsenals: [mechcore_player::Arsenal; 2],
}

struct LoadedRound {
    header: CachedHeader,
    timeline_json: String,
    from_cache: bool,
}

enum StoreContext {
    Memory,
    Disk { dir: PathBuf, build: String },
}

impl StoreContext {
    fn open_disk() -> Self {
        let dir = cache_directory();
        match (std::fs::create_dir_all(&dir), build_fingerprint()) {
            (Ok(()), Ok(build)) => Self::Disk { dir, build },
            (Err(error), _) => {
                eprintln!(
                    "mechcore: play cache directory {} cannot be created ({error}); keeping cache in memory",
                    dir.display()
                );
                Self::Memory
            }
            (_, Err(error)) => {
                eprintln!(
                    "mechcore: play cache build fingerprint unavailable ({error}); keeping cache in memory"
                );
                Self::Memory
            }
        }
    }

    fn path(&self, key: &str) -> Option<PathBuf> {
        let Self::Disk { dir, build } = self else {
            return None;
        };
        Some(dir.join(format!("{}-{}.json", &key[..32], &build[..16])))
    }
}

fn cache_directory() -> PathBuf {
    match std::env::var_os("MECHCORE_PLAY_CACHE") {
        Some(value) if !value.is_empty() => PathBuf::from(value),
        _ => {
            let tmp = Path::new("/tmp");
            if cfg!(unix) && tmp.is_dir() {
                tmp.join("mechcore-play")
            } else {
                std::env::temp_dir().join("mechcore-play")
            }
        }
    }
}

fn build_fingerprint() -> Result<String, String> {
    let binary = std::env::current_exe()
        .and_then(std::fs::metadata)
        .map_err(|error| error.to_string())?;
    let modified = binary
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_nanos());
    let material = format!(
        "{}:{modified}:{}:{}",
        binary.len(),
        mechcore_player::SCHEMA,
        mechcore_document::game_build()
    );
    Ok(blake3::hash(material.as_bytes()).to_hex().to_string())
}

fn load_or_compute_round(spec: &RoundSpec, store: &StoreContext) -> Result<LoadedRound, Failure> {
    if let Some(path) = store.path(&spec.key)
        && let Some(cached) = read_cached_round(&path)
    {
        return Ok(cached);
    }

    let computed = compute_round(spec)?;
    let timeline_json = serde_json::to_string(&computed.timeline)
        .map_err(|error| Failure::failed(format!("cannot serialize round timeline: {error}")))?;
    let header = CachedHeader {
        schema: mechcore_player::SCHEMA.to_owned(),
        producer: computed.producer.to_owned(),
        round: computed.timeline.round,
        ticks: computed.timeline.ticks,
        seed: computed.seed,
        seed_source: computed.seed_source.map(str::to_owned),
        rosters: computed.timeline.rosters,
        arsenals: computed.timeline.arsenals,
    };

    if let Some(path) = store.path(&spec.key)
        && let Err(error) = write_cached_round(&path, &header, &timeline_json)
    {
        eprintln!(
            "mechcore: cannot write play cache {}: {error}",
            path.display()
        );
    }

    Ok(LoadedRound {
        header,
        timeline_json,
        from_cache: false,
    })
}

fn read_cached_round(path: &Path) -> Option<LoadedRound> {
    let content = std::fs::read_to_string(path).ok()?;
    let (header_line, body) = content.split_once('\n')?;
    let header: CachedHeader = serde_json::from_str(header_line).ok()?;
    if header.schema != mechcore_player::SCHEMA {
        return None;
    }
    let timeline_json = body.trim();
    if !(timeline_json.starts_with('{') && timeline_json.ends_with('}')) {
        return None;
    }
    Some(LoadedRound {
        header,
        timeline_json: timeline_json.to_owned(),
        from_cache: true,
    })
}

fn write_cached_round(
    path: &Path,
    header: &CachedHeader,
    timeline_json: &str,
) -> Result<(), String> {
    let dir = path
        .parent()
        .ok_or_else(|| "cache path has no parent directory".to_owned())?;
    let header_json = serde_json::to_string(header).map_err(|error| error.to_string())?;
    let mut temp = tempfile::NamedTempFile::new_in(dir).map_err(|error| error.to_string())?;
    temp.write_all(header_json.as_bytes())
        .map_err(|error| error.to_string())?;
    temp.write_all(b"\n").map_err(|error| error.to_string())?;
    temp.write_all(timeline_json.as_bytes())
        .map_err(|error| error.to_string())?;
    temp.flush().map_err(|error| error.to_string())?;
    temp.persist(path)
        .map_err(|error| error.error.to_string())?;
    Ok(())
}

enum RoundSlot {
    Pending,
    Running,
    Ready { round: i32, timeline_json: String },
    Failed { reason: String },
}

struct SharedEngine {
    specs: Vec<RoundSpec>,
    store: StoreContext,
    state: Mutex<EngineState>,
    changed: Condvar,
}

struct EngineState {
    slots: Vec<RoundSlot>,
    priority: Option<usize>,
    shutdown: bool,
}

fn serve(listener: &TcpListener, engine: &SharedEngine, page_html: &str) {
    std::thread::scope(|scope| {
        if engine.specs.len() > 1 {
            scope.spawn(|| worker_loop(engine));
        }

        while !signal::stopped() {
            match listener.accept() {
                Ok((stream, _)) => {
                    scope.spawn(move || handle_connection(stream, engine, page_html));
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(error) => {
                    eprintln!("mechcore: HTTP listener error: {error}");
                    break;
                }
            }
        }

        if let Ok(mut guard) = engine.state.lock() {
            guard.shutdown = true;
            engine.changed.notify_all();
        }
    });
}

fn worker_loop(engine: &SharedEngine) {
    loop {
        let next = {
            let mut state = match engine.state.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            if state.shutdown || signal::stopped() {
                return;
            }
            let picked = state
                .priority
                .take()
                .filter(|&index| matches!(state.slots.get(index), Some(RoundSlot::Pending)))
                .or_else(|| {
                    state
                        .slots
                        .iter()
                        .position(|slot| matches!(slot, RoundSlot::Pending))
                });
            let Some(index) = picked else {
                return;
            };
            state.slots[index] = RoundSlot::Running;
            engine.changed.notify_all();
            index
        };

        let result = load_or_compute_round(&engine.specs[next], &engine.store);
        let mut state = match engine.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        state.slots[next] = match result {
            Ok(loaded) => RoundSlot::Ready {
                round: loaded.header.round,
                timeline_json: loaded.timeline_json,
            },
            Err(error) => RoundSlot::Failed {
                reason: error.reason().to_owned(),
            },
        };
        engine.changed.notify_all();
    }
}

fn handle_connection(mut stream: TcpStream, engine: &SharedEngine, page_html: &str) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));

    let Some((method, target)) = read_request_line(&stream) else {
        return;
    };
    if method != "GET" {
        let _ = write_http_response(
            &mut stream,
            "405 Method Not Allowed",
            "application/json",
            br#"{"error":"method not allowed"}"#,
        );
        return;
    }

    let path = target.split('?').next().unwrap_or(target.as_str());
    match path {
        "/" | "/index.html" => {
            let _ = write_http_response(
                &mut stream,
                "200 OK",
                "text/html; charset=utf-8",
                page_html.as_bytes(),
            );
        }
        "/api/status" => {
            let body = status_json(engine);
            let _ = write_http_response(&mut stream, "200 OK", "application/json", body.as_bytes());
        }
        _ => {
            if let Some(rest) = path.strip_prefix("/api/round/")
                && let Ok(index) = rest.parse::<usize>()
                && index < engine.specs.len()
            {
                serve_round(&mut stream, engine, index);
                return;
            }
            let _ = write_http_response(
                &mut stream,
                "404 Not Found",
                "application/json",
                br#"{"error":"not found"}"#,
            );
        }
    }
}

fn read_request_line(stream: &TcpStream) -> Option<(String, String)> {
    let mut reader = BufReader::new(stream);
    let mut first = String::new();
    if reader.read_line(&mut first).ok()? == 0 {
        return None;
    }
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_owned();
    let target = parts.next()?.to_owned();
    let mut header = String::new();
    while reader.read_line(&mut header).is_ok() {
        if header == "\r\n" || header == "\n" || header.is_empty() {
            break;
        }
        header.clear();
    }
    Some((method, target))
}

#[derive(Serialize)]
struct StatusRound {
    index: usize,
    round: i32,
    ready: bool,
    failed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

fn status_json(engine: &SharedEngine) -> String {
    let state = match engine.state.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let rounds: Vec<StatusRound> = engine
        .specs
        .iter()
        .enumerate()
        .map(|(index, spec)| match &state.slots[index] {
            RoundSlot::Ready { round, .. } => StatusRound {
                index,
                round: *round,
                ready: true,
                failed: false,
                error: None,
            },
            RoundSlot::Failed { reason } => StatusRound {
                index,
                round: spec.round,
                ready: false,
                failed: true,
                error: Some(reason.clone()),
            },
            RoundSlot::Pending | RoundSlot::Running => StatusRound {
                index,
                round: spec.round,
                ready: false,
                failed: false,
                error: None,
            },
        })
        .collect();
    serde_json::json!({ "rounds": rounds }).to_string()
}

fn serve_round(stream: &mut TcpStream, engine: &SharedEngine, index: usize) {
    let mut state = match engine.state.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    loop {
        if state.shutdown || signal::stopped() {
            drop(state);
            let _ = write_http_response(
                stream,
                "503 Service Unavailable",
                "application/json",
                br#"{"error":"server shutting down"}"#,
            );
            return;
        }
        match &state.slots[index] {
            RoundSlot::Ready { timeline_json, .. } => {
                let body = timeline_json.clone();
                drop(state);
                let _ = write_http_response(stream, "200 OK", "application/json", body.as_bytes());
                return;
            }
            RoundSlot::Failed { reason } => {
                let body = serde_json::json!({ "error": reason }).to_string();
                drop(state);
                let _ = write_http_response(
                    stream,
                    "500 Internal Server Error",
                    "application/json",
                    body.as_bytes(),
                );
                return;
            }
            RoundSlot::Pending => {
                state.priority = Some(index);
            }
            RoundSlot::Running => {}
        }
        let (guard, _) = match engine
            .changed
            .wait_timeout(state, Duration::from_millis(50))
        {
            Ok(waited) => waited,
            Err(poisoned) => poisoned.into_inner(),
        };
        state = guard;
    }
}

fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let mut header = String::new();
    let _ = write!(
        header,
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

#[cfg(unix)]
mod signal {
    use std::sync::atomic::{AtomicBool, Ordering};

    static STOP: AtomicBool = AtomicBool::new(false);

    extern "C" fn handle(_signal: libc::c_int) {
        STOP.store(true, Ordering::SeqCst);
    }

    pub(super) struct Guard {
        previous_int: libc::sigaction,
        previous_term: libc::sigaction,
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            unsafe {
                libc::sigaction(
                    libc::SIGINT,
                    &raw const self.previous_int,
                    std::ptr::null_mut(),
                );
                libc::sigaction(
                    libc::SIGTERM,
                    &raw const self.previous_term,
                    std::ptr::null_mut(),
                );
            }
        }
    }

    #[allow(
        clippy::fn_to_numeric_cast,
        reason = "POSIX sigaction registers a C handler address via sa_sigaction"
    )]
    pub(super) fn install() -> Guard {
        STOP.store(false, Ordering::SeqCst);
        let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
        action.sa_sigaction = handle as *const () as usize;
        unsafe {
            libc::sigemptyset(&raw mut action.sa_mask);
        }
        let mut previous_int: libc::sigaction = unsafe { std::mem::zeroed() };
        let mut previous_term: libc::sigaction = unsafe { std::mem::zeroed() };
        unsafe {
            libc::sigaction(libc::SIGINT, &raw const action, &raw mut previous_int);
            libc::sigaction(libc::SIGTERM, &raw const action, &raw mut previous_term);
        }
        Guard {
            previous_int,
            previous_term,
        }
    }

    pub(super) fn stopped() -> bool {
        STOP.load(Ordering::SeqCst)
    }
}

#[cfg(not(unix))]
mod signal {
    pub(super) struct Guard;

    pub(super) fn install() -> Guard {
        Guard
    }

    pub(super) fn stopped() -> bool {
        false
    }
}

/// Asks the system to open the URL in its default browser, without waiting
/// for the browser.
fn open(url: &str) -> std::io::Result<()> {
    let mut command = if cfg!(target_os = "macos") {
        Command::new("open")
    } else if cfg!(target_os = "windows") {
        let mut start = Command::new("cmd");
        start.args(["/C", "start", ""]);
        start
    } else {
        Command::new("xdg-open")
    };
    command
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(drop)
}

#[cfg(test)]
mod cache_tests {
    use super::*;

    #[test]
    fn cache_roundtrip_preserves_header_and_timeline_body() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("round-0.json");
        let header = CachedHeader {
            schema: mechcore_player::SCHEMA.to_owned(),
            producer: "simulator".to_owned(),
            round: 2,
            ticks: 42,
            seed: Some(7),
            seed_source: Some("layout".to_owned()),
            rosters: [Vec::new(), Vec::new()],
            arsenals: Default::default(),
        };
        let timeline = r#"{"schema":"mechcore.timeline","round":2,"ticks":42}"#;
        write_cached_round(&path, &header, timeline).unwrap();
        let loaded = read_cached_round(&path).unwrap();
        assert!(loaded.from_cache);
        assert_eq!(loaded.header.round, 2);
        assert_eq!(loaded.header.ticks, 42);
        assert_eq!(loaded.header.seed, Some(7));
        assert_eq!(loaded.timeline_json, timeline);
    }
}
