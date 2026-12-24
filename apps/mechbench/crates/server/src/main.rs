//! `mechbench` CLI entrypoint and local HTTP web backend.
//!
//! Serves `/api/*` backed by [`mechbench_core::WorkbenchService`] and hosts the
//! built frontend (`--static-dir`, compiled-in embedded bundle, or
//! auto-detected `web/dist` unless `--no-static` is set) for single-command
//! local preview and IDE sidebar debugging.

mod api;
mod embedded;

use std::{
    env,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
};

use api::StaticSource;
use mechbench_core::{WorkbenchConfig, WorkbenchService, library::LibraryRoot};
use mechcore_engine::MechEngine;

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Help(String),
    Run(ServerOptions),
}

#[derive(Debug, PartialEq, Eq)]
struct ServerOptions {
    pack: Option<PathBuf>,
    overlays: Vec<PathBuf>,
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

fn parse_args_from(mut args: impl Iterator<Item = String>) -> Result<Command, String> {
    let mut pack: Option<PathBuf> = None;
    let mut overlays: Vec<PathBuf> = Vec::new();
    let mut host = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let mut port: u16 = 3100;
    let mut libraries = Vec::new();
    let mut no_library = false;
    let mut static_dir = None;
    let mut no_static = false;
    let mut max_sessions: usize = 24;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(Command::Help(usage())),
            "--pack" => {
                if pack.is_some() {
                    return Err("--pack is duplicated".to_owned());
                }
                let raw = args
                    .next()
                    .ok_or_else(|| "--pack requires a directory path".to_owned())?;
                if raw.is_empty() {
                    return Err("--pack path must not be empty".to_owned());
                }
                pack = Some(PathBuf::from(raw));
            }
            "--overlay" => {
                let raw = args
                    .next()
                    .ok_or_else(|| "--overlay requires a directory path".to_owned())?;
                overlays.push(PathBuf::from(raw));
            }
            "--host" => {
                let raw = args
                    .next()
                    .ok_or_else(|| "--host requires an IP address".to_owned())?;
                host = raw
                    .parse()
                    .map_err(|err| format!("invalid --host {raw:?}: {err}"))?;
            }
            "--port" => {
                let raw = args
                    .next()
                    .ok_or_else(|| "--port requires a port number".to_owned())?;
                port = raw
                    .parse()
                    .map_err(|err| format!("invalid --port {raw:?}: {err}"))?;
            }
            "--library" => {
                let raw = args.next().ok_or_else(|| {
                    "--library requires a directory path (or label=path)".to_owned()
                })?;
                if let Some((label, path)) = raw.split_once('=') {
                    libraries.push((PathBuf::from(path), Some(label.to_owned())));
                } else {
                    libraries.push((PathBuf::from(raw), None));
                }
            }
            "--no-library" => {
                no_library = true;
            }
            "--static-dir" => {
                let raw = args
                    .next()
                    .ok_or_else(|| "--static-dir requires a directory path".to_owned())?;
                static_dir = Some(PathBuf::from(raw));
            }
            "--no-static" => {
                no_static = true;
            }
            "--max-sessions" => {
                let raw = args
                    .next()
                    .ok_or_else(|| "--max-sessions requires a positive integer".to_owned())?;
                max_sessions = raw
                    .parse::<usize>()
                    .ok()
                    .filter(|&n| n > 0)
                    .ok_or_else(|| format!("invalid --max-sessions {raw:?}"))?;
            }
            other => {
                return Err(format!("unknown argument {other:?}\n\n{}", usage()));
            }
        }
    }
    Ok(Command::Run(ServerOptions {
        pack,
        overlays,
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
    "Usage: mechbench [options]\n\nOptions:\n  --pack <dir>             ModPack directory (or set MECHCORE_PACK)\n  --overlay <dir>          Apply an RFC 7396 overlay pack (repeatable)\n  --host <ip>              Bind address (default: 127.0.0.1)\n  --port <port>            Bind port (default: 3100)\n  --library [label=]<dir>  Mount a local replay directory (repeatable; defaults to CWD)\n  --no-library             Disable local replay library search\n  --static-dir <dir>       Serve built frontend assets from <dir>\n  --no-static              Run API-only without serving static frontend files\n  --max-sessions <n>       Maximum open sessions kept in memory (default: 24)\n  -h, --help               Show this help".to_owned()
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
    let opts = match parse_args() {
        Ok(Command::Help(text)) => {
            println!("{text}");
            return ExitCode::SUCCESS;
        }
        Ok(Command::Run(opts)) => opts,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::from(2);
        }
    };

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

    let Some(pack_dir) = opts.pack.or_else(|| {
        env::var_os("MECHCORE_PACK")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }) else {
        eprintln!("mechbench: missing required ModPack: pass --pack <dir> or set MECHCORE_PACK");
        return ExitCode::from(2);
    };
    let engine = match MechEngine::load_pack_with_overlays(&pack_dir, &opts.overlays) {
        Ok(engine) => Arc::new(engine),
        Err(err) => {
            eprintln!("mechbench: failed to load pack: {}", err.reason());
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
                pack: None,
                overlays: Vec::new(),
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
                "--pack",
                "packs/reference",
                "--overlay",
                "overlays/a",
                "--overlay",
                "overlays/b",
                "--host",
                "0.0.0.0",
                "--port",
                "4200",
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
                pack: Some(PathBuf::from("packs/reference")),
                overlays: vec![PathBuf::from("overlays/a"), PathBuf::from("overlays/b")],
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
    fn help_flag_returns_usage() {
        let Ok(Command::Help(short_help)) = parse(&["-h"]) else {
            panic!("expected Command::Help for -h");
        };
        assert!(short_help.starts_with("Usage: mechbench [options]"));
        assert!(!short_help.contains("serve"));

        assert_eq!(parse(&["--help"]), Ok(Command::Help(short_help.clone())));
        assert_eq!(
            parse(&["--port", "4000", "--help"]),
            Ok(Command::Help(short_help))
        );
    }

    #[test]
    fn rejects_legacy_serve_and_unknown_args() {
        let serve_err = parse(&["serve"]).unwrap_err();
        assert!(serve_err.contains("unknown argument \"serve\""));
        assert!(serve_err.contains("Usage: mechbench [options]"));

        let serve_with_flags_err = parse(&["serve", "--port", "3100"]).unwrap_err();
        assert!(serve_with_flags_err.contains("unknown argument \"serve\""));

        let unknown_flag_err = parse(&["--unknown"]).unwrap_err();
        assert!(unknown_flag_err.contains("unknown argument \"--unknown\""));
    }

    #[test]
    fn rejects_invalid_flag_values() {
        assert!(parse(&["--pack"]).is_err());
        assert!(parse(&["--pack", ""]).is_err());
        assert!(parse(&["--pack", "a", "--pack", "b"]).is_err());
        assert!(parse(&["--port", "not-a-port"]).is_err());
        assert!(parse(&["--host", "not-an-ip"]).is_err());
        assert!(parse(&["--max-sessions", "0"]).is_err());
    }
}
