mod acquire;
mod adapter;
mod cli;
mod convert;
mod fixtures;
mod game;
mod session;

pub(crate) use mechcore_mcfr::outcome;

use std::process::ExitCode;

use cli::{Args, Outcome};

fn usage(program: &str) {
    eprintln!("usage: {program} game launch [--gui] [--online] [--level <0-4>]");
    eprintln!("       {program} game <operation> [--level <0-4>]");
    eprintln!(
        "       {program} convert <file> --to <mcfr|fight> <out> [--seed <i32>] [--round <n>] [--instrument <c,...>] [--level <0-4>] [--force] [--expanded] [--format json|yaml|text]"
    );
    eprintln!(
        "       {program} fixtures <plan|run|retry|status|review|apply> [--all | <paths>...] [--json]"
    );
    eprintln!("See mechcore-tools/docs/cli.md for cache, approval and publication options.");
}

fn main() -> ExitCode {
    let mut arguments = std::env::args();
    let program = arguments.next().unwrap_or_else(|| "mechcore-tools".into());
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
        "game" => game::run(arguments),
        "convert" => convert::run(arguments),
        "fixtures" => fixtures::run(arguments),
        _ => return None,
    })
}
