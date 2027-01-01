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
mod pack_env;
mod query;
mod recording;
mod rpc;
mod side;
mod solve;
mod verify;

#[cfg(target_env = "musl")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::process::ExitCode;

use cli::{Args, Outcome, PackSpec};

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
    let _ = rest.value("--pack");
    let _ = rest.value("--mode");
    let _ = rest.value_pairs("--override-input");
    let tokens = rest.peek_commands(2);
    let refs: Vec<&str> = tokens.iter().map(String::as_str).collect();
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
        println!("mechcore {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }

    if rest.has_help_flag() {
        return handle_help_flag(&program, rest);
    }

    let pack_spec = match PackSpec::from_args(&mut rest) {
        Ok(spec) => spec,
        Err(failure) => return cli::exit("mechcore", Err(failure)),
    };

    let Some(command) = rest.next_command() else {
        return print_usage_stderr(&program, None);
    };

    if command == "help" {
        return handle_help_command(&program, &mut rest);
    }

    if let Some(outcome) = dispatch(&command, rest, &pack_spec) {
        return cli::exit(&command, outcome);
    }

    print_usage_stderr(&program, Some(&format!("unknown command {command:?}")))
}

fn dispatch(command: &str, arguments: Args, pack_spec: &PackSpec) -> Option<Outcome> {
    Some(match command {
        "pack" => pack_cmd::run(arguments, pack_spec),
        "verify" => verify::run(arguments, pack_spec),
        "convert" => convert::run(arguments, pack_spec),
        "diff" => diff::run(arguments, pack_spec),
        "query" => query::run(arguments, pack_spec),
        "format" => format::run(arguments, pack_spec),
        "migrate" => migrate::run(arguments, pack_spec),
        "arena" => arena::run(arguments, pack_spec),
        "rpc" => rpc::run(arguments, pack_spec),
        "solve" => solve::run(arguments, pack_spec),
        _ => return None,
    })
}
