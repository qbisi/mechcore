mod acquire;
mod adapter;
mod cli;
mod convert;
mod game;
mod session;
mod verify;

pub(crate) use mechcore_mcfr::outcome;

use std::process::ExitCode;

use cli::{Args, Outcome};

fn usage(program: &str) {
    eprintln!("usage: {program} game launch [--gui] [--online] [--level <0-4>]");
    eprintln!("       {program} game <operation> [--level <0-4>]");
    eprintln!(
        "       {program} convert <file> --to <mcfr|fight> <out> [--seed <i32>] [--round <n>] [--instrument <c,...>] [--level <0-4>] [--force] [--expanded] [--format json|yaml|text]"
    );
    eprintln!("       {program} verify [--update] [--level <0-4>] [--mechcore <path>] [<file>...]");
    eprintln!();
    eprintln!("verify reads paths from stdin when no files are given.");
    eprintln!("All operations run against the live game through the in-process Adapter.");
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
        "verify" => verify::run(arguments),
        _ => return None,
    })
}
