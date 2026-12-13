mod acquire;
mod adapter;
mod arena;
mod arena_game;
mod arena_simulation;
mod cli;
mod convert;
mod diff;
mod difference;
mod format;
mod game;
mod kind;
mod outcome;
mod outcome_stats;
mod play;
mod profile;
mod query;
mod rpc;
mod scene;
mod session;
mod shell;
mod side;
mod solve;
mod upgrade;
mod verify;

use std::process::ExitCode;

use cli::{Args, Failure, Outcome, Verdict};

fn usage(program: &str) {
    eprintln!("usage: {program} verify [--backend game [--update]] [<file>...]");
    eprintln!(
        "       {program} verify --candidate <fight> [--game-recording <file> --simulator-recording <file>]"
    );
    eprintln!(
        "       {program} convert <file> --to <kind> [<out>] [--backend simulator|game] [--parallel <n>] [--seed <i32>] [--round <n>] [--profile <svg>] [--force] [--expanded]"
    );
    eprintln!("       {program} diff <left> <right> [--fields <group>,...] [--tick <n>]");
    eprintln!(
        "       {program} query <file>... (--sql <sql> | --sql-file <path> | --query <name> | --schema) [--param name=value] [--no-cache]"
    );
    eprintln!(
        "       {program} play <file> [--seed <i32>] [--port <u16>] [--no-open] [--no-cache]"
    );
    eprintln!("       {program} format <document.yaml> [--write] [--expanded]");
    eprintln!("       {program} upgrade <document.yaml> [--round <n>] [--write] [--expanded]");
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
    eprintln!("       {program} game launch [--gui] [--online] [--level <0-4>]");
    eprintln!("       {program} game <operation> [--level <0-4>]");
    eprintln!("       {program} shell");
    eprintln!();
    eprintln!("verify reads paths from stdin when no files are given.");
    eprintln!("convert, diff, query, play and solve accept --format json|yaml|text.");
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

/// Dispatch a top-level command. The shell also uses this entry point for
/// its file commands and handles its persistent game session separately.
pub(crate) fn dispatch(command: &str, arguments: Args) -> Option<Outcome> {
    Some(match command {
        "verify" => verify::run(arguments),
        "convert" => convert::run(arguments),
        "diff" => diff::run(arguments),
        "query" => query::run(arguments),
        "play" => play::run(arguments),
        "format" => format::run(arguments),
        "upgrade" => upgrade::run(arguments),
        "arena" => arena::run(arguments),
        "rpc" => rpc::run(arguments),
        "solve" => solve::run(arguments),
        "game" => game::run(arguments),
        "shell" => run_shell(arguments),
        _ => return None,
    })
}

/// Opens the prompt, which starts without a game.
///
/// Acquiring the game is an operation rather than an option, so a shell takes
/// one with `game launch` or `game attach` once it is open.
fn run_shell(arguments: Args) -> Outcome {
    arguments.finish()?;
    shell::run()
        .map_err(Failure::unavailable)
        .map(|()| Verdict::Yes)
}
