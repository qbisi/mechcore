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
mod preview;
mod profile;
mod query;
mod rpc;
mod scene;
mod session;
mod shell;
mod side;
mod solve;
mod verify;

use std::process::ExitCode;

use cli::{Args, Failure, Outcome, Verdict};

fn usage(program: &str) {
    eprintln!("usage: {program} verify <file>... | paths on stdin");
    eprintln!(
        "       {program} convert <file> --to <kind> [<out>] [--seed <i32>] [--round <n>] [--profile <svg>] [--force]"
    );
    eprintln!("       {program} diff <left> <right> [--fields <group>,...] [--tick <n>]");
    eprintln!(
        "       {program} play <file> [--seed <i32>] [--port <u16>] [--no-open] [--no-cache]"
    );
    eprintln!("       {program} format <document.yaml> [--write] [--expanded]");
    eprintln!("       {program} preview <layout|state> [--seed <i32>]");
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
    eprintln!("Every command takes --format json|yaml|text and answers on standard output.");
    eprintln!("The contract is docs/spec/mechcore/cli.md;");
    eprintln!("--force replaces a file a command would write instead of refusing.");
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

/// Runs a command that needs no session: a file verb or a stateless namespace
/// other than the game's. Answers nothing for a word that names no such
/// command.
///
/// A prompt dispatches its lines here too, so a line and a command are the
/// same text.
pub(crate) fn dispatch(command: &str, arguments: Args) -> Option<Outcome> {
    Some(match command {
        "verify" => verify::run(arguments),
        "convert" => convert::run(arguments),
        "diff" => diff::run(arguments),
        "query" => query::run(arguments),
        "play" => play::run(arguments),
        "format" => format::run(arguments),
        "preview" => preview::run(arguments),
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
