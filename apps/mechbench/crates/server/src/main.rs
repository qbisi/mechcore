//! `mechbench` CLI entrypoint and local HTTP web backend.
//!
//! Serves `/api/*` backed by [`mechbench_core::WorkbenchService`] and hosts the
//! built frontend (`--static-dir`, compiled-in embedded bundle, or
//! auto-detected `web/dist` unless `--no-static` is set) for single-command
//! local preview and IDE sidebar debugging.

mod api;
mod embedded;
mod link;

use std::{
    env,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
};

use api::StaticSource;
use mechbench_core::{WorkbenchConfig, WorkbenchService, library::LibraryRoot};
use mechcore_engine::{
    MechEngine,
    pack_profile::{ProfileErrorKind, resolve_effective_profile},
};

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Help(String),
    Version(String),
    Run(ServerOptions),
    Link(link::LinkOptions),
}

#[derive(Debug, PartialEq, Eq)]
struct ServerOptions {
    profile: Option<String>,
    host: IpAddr,
    port: u16,
    libraries: Vec<(PathBuf, Option<String>)>,
    no_library: bool,
    static_dir: Option<PathBuf>,
    no_static: bool,
    max_sessions: usize,
}

fn parse_args() -> Result<Command, String> {
    parse_args_from(env::args().skip(1))
}

#[allow(clippy::too_many_lines, reason = "flat CLI flag match")]
fn parse_args_from<I: Iterator<Item = String>>(args: I) -> Result<Command, String> {
    let mut args = args.peekable();
    if args.peek().is_some_and(|arg| arg == "link") {
        let _ = args.next();
        return match link::parse_link_args(args)? {
            link::LinkCommand::Help(text) => Ok(Command::Help(text)),
            link::LinkCommand::Run(opts) => Ok(Command::Link(opts)),
        };
    }

    let mut profile: Option<String> = None;
    let mut host = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let mut port: u16 = 3100;
    let mut libraries = Vec::new();
    let mut no_library = false;
    let mut static_dir = None;
    let mut no_static = false;
    let mut max_sessions: usize = 24;

    while let Some(arg) = args.next() {
        let (flag, inline_val) = if arg.starts_with("--")
            && let Some((k, v)) = arg.split_once('=')
        {
            (k, Some(v.to_owned()))
        } else {
            (arg.as_str(), None)
        };
        let take_val = |inline: Option<String>,
                        args: &mut std::iter::Peekable<I>,
                        err: &str|
         -> Result<String, String> {
            inline.or_else(|| args.next()).ok_or_else(|| err.to_owned())
        };
        match flag {
            "-h" | "--help" => return Ok(Command::Help(usage())),
            "-V" | "--version" => {
                return Ok(Command::Version(format!(
                    "mechbench {}",
                    env!("CARGO_PKG_VERSION")
                )));
            }
            "--profile" => {
                if profile.is_some() {
                    return Err("--profile is duplicated".to_owned());
                }
                let raw = take_val(
                    inline_val,
                    &mut args,
                    "--profile requires a profile name, file, or pack path",
                )?;
                if raw.trim().is_empty() {
                    return Err("--profile target must not be empty".to_owned());
                }
                profile = Some(raw);
            }
            "--host" => {
                let raw = take_val(inline_val, &mut args, "--host requires an IP address")?;
                host = raw
                    .parse()
                    .map_err(|err| format!("invalid --host {raw:?}: {err}"))?;
            }
            "--port" => {
                let raw = take_val(inline_val, &mut args, "--port requires a port number")?;
                port = raw
                    .parse()
                    .map_err(|err| format!("invalid --port {raw:?}: {err}"))?;
            }
            "--library" => {
                let raw = take_val(
                    inline_val,
                    &mut args,
                    "--library requires a directory path (or label=path)",
                )?;
                if let Some((label, path)) = raw.split_once('=') {
                    libraries.push((PathBuf::from(path), Some(label.to_owned())));
                } else {
                    libraries.push((PathBuf::from(raw), None));
                }
            }
            "--no-library" => {
                if inline_val.is_some() {
                    return Err("--no-library does not take a value".to_owned());
                }
                no_library = true;
            }
            "--static-dir" => {
                let raw = take_val(
                    inline_val,
                    &mut args,
                    "--static-dir requires a directory path",
                )?;
                static_dir = Some(PathBuf::from(raw));
            }
            "--no-static" => {
                if inline_val.is_some() {
                    return Err("--no-static does not take a value".to_owned());
                }
                no_static = true;
            }
            "--max-sessions" => {
                let raw = take_val(
                    inline_val,
                    &mut args,
                    "--max-sessions requires a positive integer",
                )?;
                max_sessions = raw
                    .parse::<usize>()
                    .ok()
                    .filter(|&n| n > 0)
                    .ok_or_else(|| format!("invalid --max-sessions {raw:?}"))?;
            }
            _ => {
                return Err(format!("unknown argument {arg:?}\n\n{}", usage()));
            }
        }
    }
    Ok(Command::Run(ServerOptions {
        profile,
        host,
        port,
        libraries,
        no_library,
        static_dir,
        no_static,
        max_sessions,
    }))
}

fn usage() -> String {
    "\
Usage: mechbench [options]
       mechbench link <file | -> [options]

Options:
  --profile <target>       ModPack profile: named profile in Pack Store, *.json
                           profile file, pack directory, .mpack, or <id>[@<ver>]
                           [env: MECHCORE_PROFILE, or active profile from
                           `mechcore pack profile use`]
  --host <ip>              Bind address (default: 127.0.0.1)
  --port <port>            Bind port (default: 3100)
  --library [label=]<dir>  Mount a local replay directory (repeatable; defaults to CWD)
  --no-library             Disable local replay library search
  --static-dir <dir>       Serve built frontend assets from <dir>
  --no-static              Run API-only without serving static frontend files
  --max-sessions <n>       Maximum open sessions kept in memory (default: 24)
  -h, --help               Show this help
  -V, --version            Show version

Subcommands:
  link <file | ->          Encode a layout/match/replay into a `#doc=` URL
                           (run `mechbench link --help` for options)"
        .to_owned()
}

/// Resolves static UI assets: explicit `--static-dir`, compiled-in embedded
/// bundle when present, or auto-discovered `web/dist` on disk.
fn resolve_static_source(opts: &ServerOptions) -> Result<Option<StaticSource>, String> {
    if opts.no_static {
        return Ok(None);
    }
    if let Some(dir) = &opts.static_dir {
        if !dir.is_dir() {
            return Err(format!("static directory {} does not exist", dir.display()));
        }
        return Ok(Some(StaticSource::Dir(dir.clone())));
    }
    if embedded::is_available() {
        return Ok(Some(StaticSource::Embedded));
    }
    let mut candidates = vec![
        PathBuf::from("apps/mechbench/web/dist"),
        PathBuf::from("web/dist"),
    ];
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        // Supports `apps/mechbench/target/{debug,release}/mechbench` -> `apps/mechbench/web/dist`.
        for ancestor in dir.ancestors().take(4) {
            candidates.push(ancestor.join("web/dist"));
        }
    }
    Ok(candidates
        .into_iter()
        .find(|p| is_web_dist(p))
        .map(StaticSource::Dir))
}

fn is_web_dist(path: &Path) -> bool {
    path.is_dir() && path.join("index.html").is_file()
}

#[tokio::main]
async fn main() -> ExitCode {
    match parse_args() {
        Ok(Command::Help(text) | Command::Version(text)) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Ok(Command::Link(link_opts)) => match link::run_link(&link_opts) {
            Ok(url) => {
                println!("{url}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("mechbench link: {err}");
                ExitCode::from(2)
            }
        },
        Ok(Command::Run(opts)) => run_server(opts).await,
        Err(msg) => {
            eprintln!("{msg}");
            ExitCode::from(2)
        }
    }
}

async fn run_server(opts: ServerOptions) -> ExitCode {
    let library_specs: Vec<(PathBuf, Option<String>)> = if opts.no_library {
        Vec::new()
    } else if opts.libraries.is_empty() {
        vec![(PathBuf::from("."), None)]
    } else {
        opts.libraries.clone()
    };
    let mut library_roots = Vec::with_capacity(library_specs.len());
    for (path, label) in &library_specs {
        match LibraryRoot::open(path, label.clone()) {
            Ok(root) => library_roots.push(root),
            Err(err) => {
                eprintln!("mechbench: {}", err.reason());
                return ExitCode::from(2);
            }
        }
    }

    let static_source = match resolve_static_source(&opts) {
        Ok(source) => source,
        Err(err) => {
            eprintln!("mechbench: {err}");
            return ExitCode::from(2);
        }
    };

    let resolved = match resolve_effective_profile(opts.profile.as_deref()) {
        Ok(Some(resolved)) => resolved,
        Ok(None) => {
            eprintln!(
                "mechbench: missing required ModPack profile: pass --profile <path|name|id[@ver]>, set MECHCORE_PROFILE, or activate one with `mechcore pack profile use <name>`"
            );
            return ExitCode::from(2);
        }
        Err(err) => {
            eprintln!("mechbench: {}", err.message);
            let code = match err.kind {
                ProfileErrorKind::Usage => 2,
                ProfileErrorKind::Refused => 3,
                ProfileErrorKind::Failed => 5,
            };
            return ExitCode::from(code);
        }
    };
    let engine = match MechEngine::load_resolved_profile(&resolved) {
        Ok(engine) => Arc::new(engine),
        Err(err) => {
            eprintln!("mechbench: failed to load profile: {}", err.reason());
            return ExitCode::from(3);
        }
    };

    let service = Arc::new(WorkbenchService::new(WorkbenchConfig {
        engine,
        library_roots,
        max_sessions: opts.max_sessions,
    }));

    let app = api::router(Arc::clone(&service), static_source.clone());
    let addr = SocketAddr::new(opts.host, opts.port);
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(listener) => listener,
        Err(err) => {
            eprintln!("mechbench: failed to bind {addr}: {err}");
            return ExitCode::FAILURE;
        }
    };
    let bound = listener.local_addr().unwrap_or(addr);
    let caps = service.capabilities();
    let ui_note = match &static_source {
        Some(StaticSource::Embedded) => "ui=embedded".to_owned(),
        Some(StaticSource::Dir(d)) => format!("ui={}", d.display()),
        None => "api-only".to_owned(),
    };
    println!(
        "mechbench listening on http://{bound} (pack {}@{}, build {}, local_library={}, {ui_note})",
        caps.pack_id, caps.pack_version, caps.game_build, caps.local_library
    );

    if let Err(err) = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
    {
        eprintln!("mechbench: server error: {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Command, String> {
        parse_args_from(args.iter().map(|s| (*s).to_owned()))
    }

    #[test]
    fn defaults_with_no_args() {
        assert_eq!(
            parse(&[]),
            Ok(Command::Run(ServerOptions {
                profile: None,
                host: IpAddr::V4(Ipv4Addr::LOCALHOST),
                port: 3100,
                libraries: Vec::new(),
                no_library: false,
                static_dir: None,
                no_static: false,
                max_sessions: 24,
            }))
        );
    }

    #[test]
    fn parses_all_server_flags() {
        assert_eq!(
            parse(&[
                "--profile=packs/reference",
                "--host",
                "0.0.0.0",
                "--port=4200",
                "--library",
                "tests",
                "--library",
                "custom=/tmp/replays",
                "--no-library",
                "--static-dir",
                "apps/mechbench/web/dist",
                "--no-static",
                "--max-sessions",
                "8",
            ]),
            Ok(Command::Run(ServerOptions {
                profile: Some("packs/reference".to_owned()),
                host: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
                port: 4200,
                libraries: vec![
                    (PathBuf::from("tests"), None),
                    (PathBuf::from("/tmp/replays"), Some("custom".to_owned())),
                ],
                no_library: true,
                static_dir: Some(PathBuf::from("apps/mechbench/web/dist")),
                no_static: true,
                max_sessions: 8,
            }))
        );
    }

    #[test]
    fn help_and_version_flags_work() {
        let Ok(Command::Help(short_help)) = parse(&["-h"]) else {
            panic!("expected Command::Help for -h");
        };
        assert!(short_help.starts_with("Usage: mechbench [options]"));
        assert!(short_help.contains("--profile"));
        assert!(!short_help.contains("--pack"));

        assert_eq!(parse(&["--help"]), Ok(Command::Help(short_help.clone())));
        assert_eq!(
            parse(&["--port", "4000", "--help"]),
            Ok(Command::Help(short_help))
        );
        assert!(matches!(parse(&["-V"]), Ok(Command::Version(_))));
        assert!(matches!(parse(&["--version"]), Ok(Command::Version(_))));
    }

    #[test]
    fn rejects_legacy_flags_and_unknown_args() {
        let serve_err = parse(&["serve"]).unwrap_err();
        assert!(serve_err.contains("unknown argument \"serve\""));
        assert!(serve_err.contains("Usage: mechbench [options]"));

        assert!(parse(&["--pack", "packs/reference"]).is_err());
        assert!(parse(&["--overlay", "overlays/a"]).is_err());

        let unknown_flag_err = parse(&["--unknown"]).unwrap_err();
        assert!(unknown_flag_err.contains("unknown argument \"--unknown\""));
    }

    #[test]
    fn parses_link_subcommand() {
        assert_eq!(
            parse(&["link", "layout.yaml", "--round", "1", "--autoplay", "1"]),
            Ok(Command::Link(link::LinkOptions {
                input: link::LinkInput::File(PathBuf::from("layout.yaml")),
                base_url: "http://127.0.0.1:3100".to_owned(),
                name: None,
                seed: None,
                round: Some(1),
                autoplay: Some(true),
                codec: link::LinkCodec::DeflateRaw,
            }))
        );
        let Ok(Command::Help(help)) = parse(&["link", "--help"]) else {
            panic!("expected help for `mechbench link --help`");
        };
        assert!(help.starts_with("Usage: mechbench link"));
    }

    #[test]
    fn rejects_invalid_flag_values() {
        assert!(parse(&["--profile"]).is_err());
        assert!(parse(&["--profile", ""]).is_err());
        assert!(parse(&["--profile", "a", "--profile", "b"]).is_err());
        assert!(parse(&["--port", "not-a-port"]).is_err());
        assert!(parse(&["--host", "not-an-ip"]).is_err());
        assert!(parse(&["--max-sessions", "0"]).is_err());
    }
}
