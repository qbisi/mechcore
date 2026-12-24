mod arena;
mod cli;
mod convert;
mod diff;
mod difference;
mod format;
mod kind;
mod migrate;
mod profile;
mod query;
mod rpc;
mod side;
mod solve;
mod verify;

pub(crate) use mechcore_engine::outcome;

#[cfg(target_env = "musl")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::process::ExitCode;

use cli::{Args, Outcome};

fn usage(program: &str) {
    eprintln!("usage: {program} verify [<file>...] | verify --worker");
    eprintln!(
        "       {program} verify --candidate <fight> [--game-recording <file> --simulator-recording <file>]"
    );
    eprintln!(
        "       {program} convert <file> --to <kind> [<out>] [--parallel <n>] [--seed <i32>] [--round <n>] [--profile <svg>] [--force] [--expanded]"
    );
    eprintln!("       {program} diff <left> <right> [--fields <group>,...] [--tick <n>]");
    eprintln!(
        "       {program} query <file>... (--sql <sql> | --sql-file <path> | --query <name> | --schema) [--param name=value] [--no-cache]"
    );
    eprintln!("       {program} format <document.yaml> [--write] [--expanded]");
    eprintln!(
        "       {program} migrate <document.yaml> [--round <n>] [--write] [--expanded] [--report <path>]"
    );
    eprintln!(
        "       {program} arena new --blue <command> --red <command> [--seed <n>] [--map <id>] [--max-round <n>] [--base-core <n>] [--no-reinforce] [--full-tech] [--timeout <seconds>] [--parallel <n>] [--log <file.jsonl>]"
    );
    eprintln!(
        "       {program} arena load <match.yaml> [--round <n>] --blue <command> --red <command> [--max-round <n>] [--base-core <n>] [--timeout <seconds>] [--parallel <n>] [--log <file.jsonl>]"
    );
    eprintln!("       {program} rpc [--parallel <n>]");
    eprintln!(
        "       {program} solve <match.yaml|state.yaml> --side blue|red --bot <command> [--round <n>] [--timeout <seconds>] [--parallel <n>] [--log <file.jsonl>]"
    );
    eprintln!();
    eprintln!("verify reads paths from stdin when no files are given.");
    eprintln!("convert, diff, query and solve accept --format json|yaml|text.");
    eprintln!("See docs/spec/mechcore/cli.md for supported options and output formats.");
}

fn main() -> ExitCode {
    let mut arguments = std::env::args();
    let program = arguments.next().unwrap_or_else(|| "mechcore".into());
    let command = arguments.next();
    let rest = Args::new(arguments);
    let Some(command) = command else {
        usage(&program);
        return ExitCode::from(2);
    };
    if let Some(outcome) = dispatch(&command, rest) {
        return cli::exit(&command, outcome);
    }
    usage(&program);
    ExitCode::from(2)
}

fn dispatch(command: &str, arguments: Args) -> Option<Outcome> {
    Some(match command {
        "verify" => verify::run(arguments),
        "convert" => convert::run(arguments),
        "diff" => diff::run(arguments),
        "query" => query::run(arguments),
        "format" => format::run(arguments),
        "migrate" => migrate::run(arguments),
        "arena" => arena::run(arguments),
        "rpc" => rpc::run(arguments),
        "solve" => solve::run(arguments),
        _ => return None,
    })
}
