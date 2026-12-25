#[cfg(feature = "rpc")]
mod arena;
mod cli;
mod convert;
mod diff;
mod difference;
mod format;
mod help;
mod kind;
mod migrate;
mod pack_cmd;
mod pack_store;
#[cfg(feature = "query")]
mod query;
#[cfg(feature = "rpc")]
mod rpc;
#[cfg(feature = "rpc")]
mod side;
#[cfg(feature = "rpc")]
mod solve;
mod verify;

pub(crate) use mechcore_engine::outcome;

#[cfg(target_env = "musl")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::process::ExitCode;

use cli::{Args, Outcome, ProfileSpec};

fn print_usage_stderr(program: &str, message: Option<&str>) -> ExitCode {
    if let Some(msg) = message {
        eprintln!("{program}: {msg}\n");
    }
    if let Some(text) = help::render(program, &[]) {
        eprintln!("{text}");
    }
    ExitCode::from(2)
}

fn handle_help_command(program: &str, rest: &mut Args) -> ExitCode {
    let mut topic = Vec::new();
    while let Some(tok) = rest.next_command() {
        topic.push(tok);
    }
    let refs: Vec<&str> = topic.iter().map(String::as_str).collect();
    if let Some(text) = help::render(program, &refs) {
        println!("{text}");
        ExitCode::SUCCESS
    } else {
        print_usage_stderr(
            program,
            Some(&format!("unknown help topic {:?}", topic.join(" "))),
        )
    }
}

fn handle_help_flag(program: &str, mut rest: Args) -> ExitCode {
    let _ = rest.value("--profile");
    let tokens = rest.peek_commands(2);
    let refs: Vec<&str> = tokens.iter().map(String::as_str).collect();
    // Try exact two-level topic (e.g. `pack profile`, `arena new`), then
    // one-level topic (e.g. `convert`), then top-level help.
    for len in (0..=refs.len()).rev() {
        if let Some(text) = help::render(program, &refs[..len]) {
            println!("{text}");
            return ExitCode::SUCCESS;
        }
    }
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let mut arguments = std::env::args();
    let program = arguments.next().unwrap_or_else(|| "mechcore".into());
    let mut rest = Args::new(arguments);

    if rest.is_version_only() {
        println!("{}", help::version_line());
        return ExitCode::SUCCESS;
    }

    if rest.has_help_flag() {
        return handle_help_flag(&program, rest);
    }

    let profile = match ProfileSpec::from_args(&mut rest) {
        Ok(profile) => profile,
        Err(failure) => return cli::exit("mechcore", Err(failure)),
    };

    let Some(command) = rest.next_command() else {
        return print_usage_stderr(&program, None);
    };

    if command == "help" {
        return handle_help_command(&program, &mut rest);
    }

    if let Some(outcome) = dispatch(&command, rest, &profile) {
        return cli::exit(&command, outcome);
    }

    print_usage_stderr(&program, Some(&format!("unknown command {command:?}")))
}

fn dispatch(command: &str, arguments: Args, profile: &ProfileSpec) -> Option<Outcome> {
    Some(match command {
        "pack" => pack_cmd::run(arguments),
        "verify" => profile
            .load_required("verify")
            .and_then(|engine| verify::run(arguments, &engine)),
        "convert" => profile
            .load_required("convert")
            .and_then(|engine| convert::run(arguments, &engine)),
        "diff" => diff::run(arguments, profile),
        "query" => {
            #[cfg(feature = "query")]
            {
                query::run(arguments, profile)
            }
            #[cfg(not(feature = "query"))]
            {
                let _ = (arguments, profile);
                Err(cli::Failure::refused(
                    "`query` requires the `query` Cargo feature",
                ))
            }
        }
        "format" => profile
            .load_required("format")
            .and_then(|engine| format::run(arguments, &engine)),
        "migrate" => profile
            .load_required("migrate")
            .and_then(|engine| migrate::run(arguments, &engine)),
        "arena" => {
            #[cfg(feature = "rpc")]
            {
                profile
                    .load_required_with_env_path("arena")
                    .and_then(|(engine, env_profile)| {
                        arena::run(arguments, &engine, Some(env_profile.as_path()))
                    })
            }
            #[cfg(not(feature = "rpc"))]
            {
                let _ = (arguments, profile);
                Err(cli::Failure::refused(
                    "`arena` requires the `rpc` Cargo feature",
                ))
            }
        }
        "rpc" => {
            #[cfg(feature = "rpc")]
            {
                profile
                    .load_required("rpc")
                    .and_then(|engine| rpc::run(arguments, engine))
            }
            #[cfg(not(feature = "rpc"))]
            {
                let _ = (arguments, profile);
                Err(cli::Failure::refused(
                    "`rpc` requires the `rpc` Cargo feature",
                ))
            }
        }
        "solve" => {
            #[cfg(feature = "rpc")]
            {
                profile
                    .load_required_with_env_path("solve")
                    .and_then(|(engine, env_profile)| {
                        solve::run(arguments, &engine, Some(env_profile.as_path()))
                    })
            }
            #[cfg(not(feature = "rpc"))]
            {
                let _ = (arguments, profile);
                Err(cli::Failure::refused(
                    "`solve` requires the `rpc` Cargo feature",
                ))
            }
        }
        _ => return None,
    })
}
