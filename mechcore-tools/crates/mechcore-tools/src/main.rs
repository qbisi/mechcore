mod acquire;
mod adapter;
mod capture;
mod cli;
mod fixtures;
mod game;
mod pack;
mod probe;
mod session;

pub(crate) use mechcore_mcfr::outcome;

use std::process::ExitCode;

use cli::{Args, Outcome};

fn usage(program: &str) {
    eprintln!("usage: {program} game start [--gui] [--online] [--level <0-4>]");
    eprintln!("       {program} game status [--level <0-4>]");
    eprintln!("       {program} game stop [--match] [--level <0-4>]");
    eprintln!(
        "       {program} game watch [--output-dir <dir>] [--wait-for-scene-seconds <n>] [--entry-timeout-seconds <n>] [--level <0-4>]"
    );
    eprintln!("       {program} game tournament <list|page|download> [options] [--level <0-4>]");
    eprintln!(
        "       {program} capture <file> --to <mcfr|fight> <out> [--seed <i32>] [--round <n>] [--probe <c,...>] [--level <0-4>] [--force] [--expanded] [--format json|yaml|text]"
    );
    eprintln!(
        "       {program} probe query [<recording.mcfr> | <probe-dir>] [--probes [<alias>=]<dir>]... (--sql <sql> | --sql-file <path> | --schema) [--param <name=value>]... [--allow-hash-mismatch] [--format text|json|yaml]"
    );
    eprintln!(
        "       {program} fixtures <plan|run|retry|status|diff|review|apply|gc> [--all | <paths>...] [--json]"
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
        "capture" => capture::run(arguments),
        "probe" => probe::run(arguments),
        "fixtures" => fixtures::run(arguments),
        _ => return None,
    })
}
