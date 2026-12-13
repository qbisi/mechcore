//! Game acquisition: detection, classification, launch.
//!
//! Implements the state matrix in `docs/spec/mechcore/session.md`. Acquisition is always
//! explicitly declared: nothing here falls back from attach to launch, and no
//! native operation reaches this module on its own.

use crate::adapter::{Client, ConnectError};
use mechcore_protocol::{GameIdentity, MAX_LEVEL, Operation, QueueSnapshot};
use std::ffi::OsString;
#[cfg(target_os = "macos")]
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

/// `PROC_ALL_PIDS` from `sys/proc_info.h`; not re-exported by the `libc` crate.
#[cfg(target_os = "macos")]
const PROC_ALL_PIDS: u32 = 1;
const GREETING_DEADLINE: Duration = Duration::from_secs(3);
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(60);
const LAUNCH_POLL_INTERVAL: Duration = Duration::from_millis(200);
/// How long a game that is quitting is given to be gone.
const LEAVING_TIMEOUT: Duration = Duration::from_secs(120);
const LEAVING_POLL_INTERVAL: Duration = Duration::from_millis(500);
/// Names the client a claim is made for, in place of the directory.
const CLIENT_ENV: &str = "MECHCORE_CLIENT";
/// How long a launched game waits for its next client before it quits itself.
///
/// Long enough to carry a game from one script to the next in a batch, short
/// enough that a game nobody is using is gone before anyone wants the machine.
pub(crate) const LINGER: Duration = Duration::from_secs(30);
const LINGER_ENV: &str = "MECHCORE_ADAPTER_LINGER_SECONDS";
/// How long a game asked to quit is given to go away: the Adapter's own grace
/// before it ends the process, and some.
const RETIRE_TIMEOUT: Duration = Duration::from_secs(45);
const ADAPTER_DYLIB: &str = "libmechcore_adapter.dylib";
const GAME_ENV: &str = "MECHCORE_GAME";
const DEFAULT_GAME_SUFFIX: &str = "Library/Application Support/Steam/steamapps/common/Mechabellum/Mechabellum.app/Contents/MacOS/Mechabellum";

/// Which acquisition the caller declared.
///
/// Only a launch chooses how the game runs: a game that is attached to was
/// started by somebody else, with whatever window and network it has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Launch(Launch),
    Attach,
    /// Join whatever game is running, and launch one as `Launch` says only
    /// when none is: a request that only needs its turn can take it in any
    /// game, and a game started for it serves everyone after.
    Join(Launch),
}

/// How a launched game runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Launch {
    /// No window and no graphics device.
    pub(crate) headless: bool,
    /// No network at all, Steam's included.
    pub(crate) offline: bool,
}

impl Launch {
    /// How `game launch` starts a game: headless and offline, which every
    /// recording needs, unless `--gui` asks for a window or `--online` for
    /// the network.
    pub(crate) fn read(arguments: &mut crate::cli::Args) -> Result<Self, crate::cli::Failure> {
        // The defaults' old spellings, still in callers' scripts, say nothing.
        arguments.flag("--headless")?;
        arguments.flag("--offline")?;
        Ok(Self {
            headless: !arguments.flag("--gui")?,
            offline: !arguments.flag("--online")?,
        })
    }
}

impl Mode {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Launch(_) => "launch",
            Self::Attach => "attach",
            Self::Join(_) => "join",
        }
    }
}

/// Whether this session started the game or joined one.
///
/// Neither shuts the game down on the way out. A game `mechcore` launched quits
/// itself once no client has claimed it for [`LINGER`], and any other game
/// belongs to whoever started it. A launched game carries the log its output
/// was redirected to; a joined one does not, because its launcher chose where
/// that went.
pub(crate) enum Ownership {
    Launched { log: PathBuf },
    Attached,
}

impl Ownership {
    pub(crate) const fn is_launched(&self) -> bool {
        matches!(self, Self::Launched { .. })
    }

    /// Where a launched game's own output was sent.
    pub(crate) fn log(&self) -> Option<&Path> {
        match self {
            Self::Launched { log } => Some(log),
            Self::Attached => None,
        }
    }
}

/// A refused acquisition, carrying the stable code from `docs/spec/mechcore/session.md`.
pub(crate) struct Failure {
    pub(crate) code: &'static str,
    pub(crate) message: String,
}

impl Failure {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

/// What a single connection attempt observed at the endpoint.
enum Probe {
    NoListener,
    Idle(Box<Client>),
    Leaving,
    Unresponsive(String),
    Protocol(String),
}

/// A live Mechabellum process.
pub(crate) struct GameProcess {
    pub(crate) pid: u32,
    pub(crate) path: PathBuf,
}

/// The level an acquisition claims at, taken from the command line.
///
/// Every acquisition carries one, and it is declared where the acquisition is
/// made: on `game launch` and `game attach` in a session, and on the
/// operation itself in a one-shot command.
///
/// # Errors
///
/// Returns a usage failure when the level is not a number in `0..=MAX_LEVEL`.
pub(crate) fn level(arguments: &mut crate::cli::Args) -> Result<u8, crate::cli::Failure> {
    match arguments.value("--level")? {
        Some(value) => parse_level(&value).map_err(crate::cli::Failure::usage),
        None => Ok(mechcore_protocol::DEFAULT_LEVEL),
    }
}

/// Read a declared run level, which orders clients and nothing else.
pub(crate) fn parse_level(value: &str) -> Result<u8, String> {
    let level: u8 = value
        .trim()
        .parse()
        .map_err(|error| format!("level is not a number in 0..={MAX_LEVEL}: {error}"))?;
    if level > MAX_LEVEL {
        return Err(format!(
            "level {level} is above the highest run level {MAX_LEVEL}"
        ));
    }
    Ok(level)
}

/// Acquire the game at `level`, returning the connected client and ownership.
///
/// Every claim on a running game is greeted: the game is shared, and the level
/// orders this client's requests against everyone else's once it asks for
/// something. Ownership still follows who started the process, so joining a
/// running game never makes this session responsible for shutting it down.
pub(crate) async fn acquire(
    mode: Mode,
    level: u8,
    endpoint: &Path,
) -> Result<(Client, Ownership), Box<Failure>> {
    let client = client_name();
    let mut probe = probe_endpoint(endpoint, level, &client).await;
    if matches!(probe, Probe::Leaving) {
        probe = wait_for_the_game(endpoint, level, &client).await;
    }
    // A game left running by an earlier launch is this launch's to reuse, but
    // only if it can do the work; otherwise it is retired and a new one
    // started, as if it had already quit. A game somebody else is using is
    // not retired under them.
    let probe = match (mode, probe) {
        (Mode::Launch(how), Probe::Idle(client)) => match unfit(client.game(), how)? {
            Some(reason) => retire(*client, endpoint, &reason).await?,
            None => Probe::Idle(client),
        },
        (_, probe) => probe,
    };
    let running = game_processes();

    match (mode, running.first(), probe) {
        // A game that never finished quitting, or an adapter that stopped
        // answering: no verb may proceed.
        (_, _, Probe::Leaving) => Err(Box::new(Failure::new(
            "adapter_unresponsive",
            format!(
                "the game at {} is quitting and did not go within {}s",
                endpoint.display(),
                LEAVING_TIMEOUT.as_secs()
            ),
        ))),
        (_, _, Probe::Unresponsive(detail)) => Err(Box::new(Failure::new(
            "adapter_unresponsive",
            format!(
                "connected to {} but no greeting arrived within {}s: {detail}",
                endpoint.display(),
                GREETING_DEADLINE.as_secs()
            ),
        ))),
        (_, _, Probe::Protocol(detail)) => Err(Box::new(Failure::new("protocol_mismatch", detail))),

        // C: a game the player started, with no adapter injected. Injection is
        // impossible after start, and a second instance would corrupt both.
        (_, Some(process), Probe::NoListener) => Err(Box::new(Failure::new(
            "foreign_game",
            format!(
                "Mechabellum is running without the Adapter (pid {}, {}); \
                 no endpoint at {}. Quit that game first, or launch it through mechcore.",
                process.pid,
                process.path.display(),
                endpoint.display()
            ),
        ))),

        // D: an adapter is listening. Every verb joins it, whoever started it.
        (_, _, Probe::Idle(client)) => Ok((*client, Ownership::Attached)),

        // A and B: nothing to join.
        // A and B are the same refusal for attach: whether the endpoint file
        // is absent or merely stale, nothing is listening to join.
        (Mode::Attach, None, Probe::NoListener) => Err(Box::new(Failure::new(
            "no_game",
            format!(
                "no adapter listening at {} ({})",
                endpoint.display(),
                if endpoint.exists() {
                    "stale endpoint, no game running"
                } else {
                    "no endpoint, no game running"
                }
            ),
        ))),
        (Mode::Launch(how) | Mode::Join(how), None, Probe::NoListener) => {
            launch(endpoint, level, &client, how).await
        }
    }
}

/// The name this process's requests take turns under.
///
/// A session works in its own checkout, and every command it runs, a script's
/// included, runs there: the directory is the client unless
/// [`CLIENT_ENV`] names one.
pub(crate) fn client_name() -> String {
    std::env::var(CLIENT_ENV)
        .ok()
        .filter(|name| !name.is_empty())
        .or_else(|| {
            std::env::current_dir().ok().and_then(|directory| {
                directory
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            })
        })
        .unwrap_or_else(|| "mechcore".to_owned())
}

/// Unity's own switches for a game with no window and no graphics device.
///
/// `-batchmode` opens no window, and the Adapter reads it to keep the game out
/// of the Dock; `-nographics` creates the null graphics device, and the Adapter
/// reads it to refuse what needs a rendered frame.
const HEADLESS_ARGUMENTS: [&str; 2] = ["-batchmode", "-nographics"];

/// Where an offline game is started from, and the rules it runs under.
///
/// Every IP connection is refused, the loopback included, which is where
/// Steam's client talks to the game: Steam's initialisation fails and so does
/// every request to the game's servers, and the game still reaches its main
/// menu. The Adapter's endpoint is a Unix socket, which the rules leave alone.
const SANDBOX: &str = "/usr/bin/sandbox-exec";
const OFFLINE_RULES: &str = "(version 1)(allow default)\
    (deny network-outbound (remote ip))(deny network-inbound (local ip))";

/// Start the game with the resolved Adapter and wait for its endpoint.
async fn launch(
    endpoint: &Path,
    level: u8,
    client: &str,
    how: Launch,
) -> Result<(Client, Ownership), Box<Failure>> {
    let dylib = adapter_dylib()?;
    let game = game_executable()?;
    // Discarding this stream hid every Adapter diagnostic, which are written to
    // fd 2 and never reach Unity's own Player.log. Keep them on disk instead.
    let log = game_log_path();
    let file = std::fs::File::create(&log).map_err(|error| {
        Box::new(Failure::new(
            "launch_failed",
            format!("cannot create {}: {error}", log.display()),
        ))
    })?;
    let errors = file.try_clone().map_err(|error| {
        Box::new(Failure::new(
            "launch_failed",
            format!("cannot open {} for stderr: {error}", log.display()),
        ))
    })?;
    // An offline game is started inside the sandbox. dyld drops `DYLD_`
    // variables on its way into a system binary such as `sandbox-exec`, so
    // `env` sets the Adapter's inside it, where the game is started.
    let mut command = if how.offline {
        let mut insert = OsString::from("DYLD_INSERT_LIBRARIES=");
        insert.push(&dylib);
        let mut command = Command::new(SANDBOX);
        command
            .args(["-p", OFFLINE_RULES, "/usr/bin/env"])
            .arg(insert)
            .arg(&game);
        command
    } else {
        let mut command = Command::new(&game);
        command.env("DYLD_INSERT_LIBRARIES", &dylib);
        command
    };
    // The game quits itself once nobody has claimed it for the linger, so the
    // process is not kept: nothing here waits for it or ends it.
    if how.headless {
        // Unity otherwise reports an empty consoleLogPath in batch mode.
        // BugReportProxy.OnRegister passes it to Directory.GetParent, aborting
        // proxy registration before the lobby can finish logging in.
        command
            .args(HEADLESS_ARGUMENTS)
            .arg("-logFile")
            .arg(log.with_extension("unity.log"));
    }
    command
        .env(LINGER_ENV, LINGER.as_secs().to_string())
        .env("MECHCORE_ADAPTER_SOCKET", endpoint)
        .stdin(Stdio::null())
        .stdout(Stdio::from(file))
        .stderr(Stdio::from(errors))
        .spawn()
        .map_err(|error| {
            Box::new(Failure::new(
                "launch_failed",
                format!("cannot start {}: {error}", game.display()),
            ))
        })?;

    let deadline = tokio::time::Instant::now() + LAUNCH_TIMEOUT;
    loop {
        match probe_endpoint(endpoint, level, client).await {
            Probe::Idle(client) => return Ok((*client, Ownership::Launched { log })),
            Probe::Protocol(detail) => {
                return Err(Box::new(Failure::new("protocol_mismatch", detail)));
            }
            Probe::NoListener | Probe::Leaving | Probe::Unresponsive(_) => {}
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(Box::new(Failure::new(
                "launch_failed",
                format!(
                    "started {} but no adapter endpoint appeared at {} within {}s",
                    game.display(),
                    endpoint.display(),
                    LAUNCH_TIMEOUT.as_secs()
                ),
            )));
        }
        tokio::time::sleep(LAUNCH_POLL_INTERVAL).await;
    }
}

/// Why a game an earlier launch left running cannot do this launch's work.
///
/// Only a game that lingers is ever judged: that is a game `mechcore`
/// launched and nobody holds. A game started any other way is joined as it is.
fn unfit(game: Option<&GameIdentity>, how: Launch) -> Result<Option<String>, Box<Failure>> {
    let Some(game) = game.filter(|game| game.linger_seconds.is_some()) else {
        return Ok(None);
    };
    if game.adapter != adapter_digest(&adapter_dylib()?)? {
        return Ok(Some(
            "it runs an Adapter other than the one installed with this executable".into(),
        ));
    }
    if game.headless && !how.headless {
        return Ok(Some(
            "it runs headless, and this launch wants a window".into(),
        ));
    }
    // Offline is a promise about the whole run, so a game with the network
    // does not serve an offline launch, nor an offline game one that may
    // watch the server's matches.
    if game.offline != how.offline {
        return Ok(Some(if how.offline {
            "it has the network, and this launch is offline".into()
        } else {
            "it is offline, and this launch has the network".into()
        }));
    }
    Ok(None)
}

/// Ask a lingering game to quit, and wait until it has gone.
///
/// A game somebody else is using is not retired under them: quitting it would
/// end their requests too.
async fn retire(mut client: Client, endpoint: &Path, reason: &str) -> Result<Probe, Box<Failure>> {
    let queue = client
        .request(Operation::Queue, serde_json::json!({}), GREETING_DEADLINE)
        .await
        .ok()
        .and_then(|value| serde_json::from_value::<QueueSnapshot>(value).ok());
    let others = queue.as_ref().map_or(0, |queue| {
        queue
            .clients
            .iter()
            .map(|client| client.connections)
            .sum::<usize>()
            .saturating_sub(1)
    });
    if others > 0 {
        return Err(Box::new(Failure::new(
            "adapter_busy",
            format!(
                "the game left running cannot be reused, as {reason}, and {others} other \
                 connection(s) are using it; launch again once they are done"
            ),
        )));
    }
    client
        .request(Operation::QuitGame, serde_json::json!({}), RETIRE_TIMEOUT)
        .await
        .map_err(|error| {
            Box::new(Failure::new(
                "launch_failed",
                format!("the game left running cannot be reused, as {reason}, and refused to quit: {error}"),
            ))
        })?;
    drop(client);
    let deadline = tokio::time::Instant::now() + RETIRE_TIMEOUT;
    loop {
        tokio::time::sleep(LEAVING_POLL_INTERVAL).await;
        if game_processes().is_empty() && !endpoint.exists() {
            return Ok(Probe::NoListener);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(Box::new(Failure::new(
                "launch_failed",
                format!(
                    "the game left running cannot be reused, as {reason}, and did not exit within {}s",
                    RETIRE_TIMEOUT.as_secs()
                ),
            )));
        }
    }
}

/// BLAKE3 of the Adapter this executable would inject, to compare with the one
/// a running game loaded.
fn adapter_digest(dylib: &Path) -> Result<String, Box<Failure>> {
    let bytes = std::fs::read(dylib).map_err(|error| {
        Box::new(Failure::new(
            "launch_failed",
            format!("cannot read {}: {error}", dylib.display()),
        ))
    })?;
    Ok(blake3::hash(&bytes).to_hex().to_string())
}

/// Keep claiming until a game that is quitting has gone.
///
/// A game that is quitting tells every claim to wait, and then goes: its
/// endpoint is removed as the process exits, so an endpoint gone with the
/// process still there is the game on its way out, not a game without the
/// Adapter.
async fn wait_for_the_game(endpoint: &Path, level: u8, client: &str) -> Probe {
    let deadline = tokio::time::Instant::now() + LEAVING_TIMEOUT;
    loop {
        tokio::time::sleep(LEAVING_POLL_INTERVAL).await;
        let probe = probe_endpoint(endpoint, level, client).await;
        let leaving = matches!(probe, Probe::NoListener) && !game_processes().is_empty();
        if !matches!(probe, Probe::Leaving) && !leaving {
            return probe;
        }
        if tokio::time::Instant::now() >= deadline {
            return probe;
        }
    }
}

async fn probe_endpoint(endpoint: &Path, level: u8, client: &str) -> Probe {
    match tokio::time::timeout(GREETING_DEADLINE, Client::connect(endpoint, level, client)).await {
        Ok(Ok(client)) => Probe::Idle(Box::new(client)),
        Ok(Err(ConnectError::Leaving)) => Probe::Leaving,
        Ok(Err(ConnectError::Unavailable(detail))) => {
            let _ = detail;
            Probe::NoListener
        }
        Ok(Err(ConnectError::Unresponsive(detail))) => Probe::Unresponsive(detail),
        Ok(Err(ConnectError::Protocol(detail))) => Probe::Protocol(detail),
        Err(_) => Probe::Unresponsive("greeting deadline elapsed".into()),
    }
}

/// Prefer a development build's sibling, then a distribution's `../lib`.
fn adapter_dylib() -> Result<PathBuf, Box<Failure>> {
    let executable = std::env::current_exe().map_err(|error| {
        Box::new(Failure::new(
            "launch_failed",
            format!("cannot resolve the running executable: {error}"),
        ))
    })?;
    adapter_dylib_for(&executable)
}

fn adapter_dylib_for(executable: &Path) -> Result<PathBuf, Box<Failure>> {
    let directory = executable.parent().ok_or_else(|| {
        Box::new(Failure::new(
            "launch_failed",
            format!("{} has no parent directory", executable.display()),
        ))
    })?;
    let candidates = [
        directory.join(ADAPTER_DYLIB),
        directory.join("../lib").join(ADAPTER_DYLIB),
    ];
    for path in &candidates {
        if path.is_file() {
            return Ok(path.clone());
        }
    }
    Err(Box::new(Failure::new(
        "launch_failed",
        format!(
            "no Adapter found; searched {} and {}; build mechcore-adapter separately or install it with mechcore",
            candidates[0].display(),
            candidates[1].display()
        ),
    )))
}

/// Where a launched game's stdout and stderr are sent.
///
/// Deliberately beside the endpoint in `/tmp` rather than in `TMPDIR`, whose
/// macOS value is an opaque per-user path nobody can type while debugging.
/// User-scoped for the same reason the endpoint is: only one game can hold the
/// endpoint at a time. Truncated on each launch.
fn game_log_path() -> PathBuf {
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    PathBuf::from(format!("/tmp/mechcore-game-{uid}.log"))
}

/// `MECHCORE_GAME`, then the default Steam location.
fn game_executable() -> Result<PathBuf, Box<Failure>> {
    let mut tried = Vec::new();
    if let Some(configured) = std::env::var_os(GAME_ENV) {
        let path = PathBuf::from(configured);
        if path.is_file() {
            return Ok(path);
        }
        tried.push(format!("{GAME_ENV}={}", path.display()));
    }
    if let Some(home) = std::env::var_os("HOME") {
        let path = PathBuf::from(home).join(DEFAULT_GAME_SUFFIX);
        if path.is_file() {
            return Ok(path);
        }
        tried.push(path.display().to_string());
    }
    Err(Box::new(Failure::new(
        "launch_failed",
        format!("no game executable found; tried {}", tried.join(", ")),
    )))
}

/// Every running process whose executable is the Mechabellum binary.
///
/// The game this drives is the macOS build, so on any other platform there is
/// no such process to find.
#[cfg(not(target_os = "macos"))]
pub(crate) fn game_processes() -> Vec<GameProcess> {
    Vec::new()
}

/// Every running process whose executable is the Mechabellum binary.
#[cfg(target_os = "macos")]
pub(crate) fn game_processes() -> Vec<GameProcess> {
    let mut processes = Vec::new();
    for pid in all_pids() {
        let Some(path) = process_path(pid) else {
            continue;
        };
        if path.file_name().is_some_and(|name| name == "Mechabellum") {
            processes.push(GameProcess { pid, path });
        }
    }
    processes
}

#[cfg(target_os = "macos")]
fn all_pids() -> Vec<u32> {
    // SAFETY: a null buffer asks only for the required byte count.
    let bytes = unsafe { libc::proc_listpids(PROC_ALL_PIDS, 0, std::ptr::null_mut(), 0) };
    let Ok(bytes) = usize::try_from(bytes) else {
        return Vec::new();
    };
    let capacity = bytes / std::mem::size_of::<libc::c_int>();
    let mut pids = vec![0 as libc::c_int; capacity];
    let Ok(buffer_size) = libc::c_int::try_from(bytes) else {
        return Vec::new();
    };
    // SAFETY: the buffer holds `buffer_size` bytes, matching the reported need.
    let written = unsafe {
        libc::proc_listpids(
            PROC_ALL_PIDS,
            0,
            pids.as_mut_ptr().cast::<c_void>(),
            buffer_size,
        )
    };
    let Ok(written) = usize::try_from(written) else {
        return Vec::new();
    };
    pids.truncate(written / std::mem::size_of::<libc::c_int>());
    pids.into_iter()
        .filter_map(|pid| u32::try_from(pid).ok())
        .collect()
}

#[cfg(target_os = "macos")]
fn process_path(pid: u32) -> Option<PathBuf> {
    let pid = libc::c_int::try_from(pid).ok()?;
    let mut buffer = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let length = u32::try_from(buffer.len()).ok()?;
    // SAFETY: the buffer is writable for `length` bytes and outlives the call.
    let written = unsafe { libc::proc_pidpath(pid, buffer.as_mut_ptr().cast::<c_void>(), length) };
    let written = usize::try_from(written).ok()?;
    if written == 0 {
        return None;
    }
    buffer.truncate(written);
    String::from_utf8(buffer).ok().map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapter_lookup_prefers_a_sibling_and_falls_back_to_lib() {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        let lib = root.path().join("lib");
        std::fs::create_dir(&bin).unwrap();
        std::fs::create_dir(&lib).unwrap();
        let executable = bin.join("mechcore");
        let sibling = bin.join(ADAPTER_DYLIB);
        let installed = bin.join("../lib").join(ADAPTER_DYLIB);
        let resolve =
            || adapter_dylib_for(&executable).unwrap_or_else(|failure| panic!("{failure}"));

        let failure = adapter_dylib_for(&executable).unwrap_err();
        assert_eq!(failure.code, "launch_failed");
        assert!(failure.to_string().contains(&sibling.display().to_string()));
        assert!(
            failure
                .to_string()
                .contains(&installed.display().to_string())
        );

        std::fs::write(&installed, b"installed").unwrap();
        assert_eq!(resolve(), installed);
        std::fs::write(&sibling, b"development").unwrap();
        assert_eq!(resolve(), sibling);
        std::fs::remove_file(&sibling).unwrap();
        std::fs::create_dir(&sibling).unwrap();
        assert_eq!(resolve(), installed);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn process_enumeration_finds_this_process() {
        // The enumeration itself must work even when no game is running; our
        // own pid proves the libproc path resolves.
        let own = process_path(std::process::id()).expect("own executable path");
        assert!(own.is_absolute(), "{own:?} should be absolute");
        assert_ne!(all_pids(), [] as [u32; 0]);
    }

    #[test]
    fn game_detection_is_specific_to_the_binary_name() {
        // Nothing is asserted about whether the game runs here; the contract is
        // only that every reported process really is the Mechabellum binary.
        for process in game_processes() {
            assert_eq!(process.path.file_name().unwrap(), "Mechabellum");
            assert!(process.pid > 0);
        }
    }

    #[test]
    fn failure_codes_match_the_documented_taxonomy() {
        let failure = Failure::new("foreign_game", "detail");
        assert_eq!(failure.code, "foreign_game");
        assert_eq!(failure.to_string(), "foreign_game: detail");
    }

    #[test]
    fn a_launch_is_headless_and_offline_unless_asked_otherwise() {
        let read = |items: &[&str]| {
            Launch::read(&mut crate::cli::Args::new(
                items.iter().map(|item| (*item).to_owned()),
            ))
            .unwrap()
        };
        assert_eq!(
            read(&[]),
            Launch {
                headless: true,
                offline: true
            }
        );
        assert_eq!(
            read(&["--headless", "--offline"]),
            Launch {
                headless: true,
                offline: true
            }
        );
        assert_eq!(
            read(&["--gui", "--online"]),
            Launch {
                headless: false,
                offline: false
            }
        );
    }

    #[test]
    fn mode_names_are_the_declaration_spellings() {
        assert_eq!(Mode::Launch(Launch::default()).as_str(), "launch");
        assert_eq!(Mode::Attach.as_str(), "attach");
    }
}
