//! `mechbench` CLI entrypoint and local HTTP web backend (`mechbench serve`).
//!
//! Serves `/api/*` backed by [`mechbench_core::WorkbenchService`] and hosts the
//! built frontend (`--static-dir`, auto-detected when omitted unless
//! `--no-static` is set) for single-command local preview and IDE sidebar
//! debugging.

mod api;
mod embedded;

use std::{
    env,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
};

use api::StaticSource;
use mechbench_core::{HostMode, WorkbenchConfig, WorkbenchService, library::LibraryRoot};
use mechcore_engine::MechEngine;

enum Command {
    Help(String),
    Serve(ServeOptions),
}

struct ServeOptions {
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
    let mut args = env::args().skip(1);
    let Some(subcommand) = args.next() else {
        return Err(root_usage());
    };
    match subcommand.as_str() {
        "-h" | "--help" | "help" => Ok(Command::Help(root_usage())),
        "serve" => parse_serve_args(args),
        other => Err(format!("unknown subcommand {other:?}\n\n{}", root_usage())),
    }
}

fn parse_serve_args(mut args: impl Iterator<Item = String>) -> Result<Command, String> {
    let mut pack: Option<PathBuf> = None;
    let mut overlays: Vec<PathBuf> = Vec::new();
    let mut host: IpAddr = "127.0.0.1".parse().expect("valid loopback ip");
    let mut port: u16 = 3100;
    let mut libraries = Vec::new();
    let mut no_library = false;
    let mut static_dir = None;
    let mut no_static = false;
    let mut max_sessions: usize = 24;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(Command::Help(serve_usage())),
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
                return Err(format!("unknown argument {other:?}\n\n{}", serve_usage()));
            }
        }
    }
    Ok(Command::Serve(ServeOptions {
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

fn root_usage() -> String {
    "Usage: mechbench <command> [options]\n\nCommands:\n  serve    Start the local HTTP API and web UI server\n\nRun `mechbench serve --help` for server options.".to_owned()
}

fn serve_usage() -> String {
    "Usage: mechbench serve [options]\n\nOptions:\n  --pack <dir>             ModPack directory (or set MECHCORE_PACK)\n  --overlay <dir>          Apply an RFC 7396 overlay pack (repeatable)\n  --host <ip>              Bind address (default: 127.0.0.1)\n  --port <port>            Bind port (default: 3100)\n  --library [label=]<dir>  Mount a local replay directory (repeatable; defaults to CWD)\n  --no-library             Disable local replay library search\n  --static-dir <dir>       Serve built frontend assets from <dir>\n  --no-static              Run API-only without serving static frontend files\n  --max-sessions <n>       Maximum open sessions kept in memory (default: 24)\n  -h, --help               Show this help".to_owned()
}

/// Resolves static UI assets: explicit `--static-dir`, compiled-in embedded
/// bundle when present, or auto-discovered `web/dist` on disk.
fn resolve_static_source(opts: &ServeOptions) -> Result<Option<StaticSource>, String> {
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
        Ok(Command::Serve(opts)) => opts,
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
                eprintln!("mechbench serve: {}", err.reason());
                return ExitCode::from(2);
            }
        }
    }

    let static_source = match resolve_static_source(&opts) {
        Ok(source) => source,
        Err(err) => {
            eprintln!("mechbench serve: {err}");
            return ExitCode::from(2);
        }
    };

    let Some(pack_dir) = opts.pack.or_else(|| {
        env::var_os("MECHCORE_PACK")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }) else {
        eprintln!(
            "mechbench serve: missing required ModPack: pass --pack <dir> or set MECHCORE_PACK"
        );
        return ExitCode::from(2);
    };
    let engine = match MechEngine::load_pack_with_overlays(&pack_dir, &opts.overlays) {
        Ok(engine) => Arc::new(engine),
        Err(err) => {
            eprintln!("mechbench serve: failed to load pack: {}", err.reason());
            return ExitCode::from(3);
        }
    };

    let service = Arc::new(WorkbenchService::new(WorkbenchConfig {
        mode: HostMode::Http,
        engine,
        library_roots,
        max_sessions: opts.max_sessions,
    }));

    let app = api::router(Arc::clone(&service), static_source.clone());
    let addr = SocketAddr::new(opts.host, opts.port);
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(listener) => listener,
        Err(err) => {
            eprintln!("mechbench serve: failed to bind {addr}: {err}");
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
        eprintln!("mechbench serve: server error: {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}
