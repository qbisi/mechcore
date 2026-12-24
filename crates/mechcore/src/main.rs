mod arena;
mod cli;
mod convert;
mod diff;
mod difference;
mod format;
mod kind;
mod migrate;
mod pack_cmd;
mod pack_store;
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

use cli::{Args, Outcome, PackSpec};

fn usage(program: &str) {
    eprintln!(
        "usage: {program} [--pack <path|id[@ver]>] [--overlay <path|id[@ver]>...] <command> [options]"
    );
    eprintln!();
    eprintln!("       {program} pack list [--available] [--source <name>] [--refresh]");
    eprintln!("       {program} pack inspect <path|id[@ver]> [--overlay]");
    eprintln!("       {program} pack bundle <dir> -o <out.mpack> [--force]");
    eprintln!(
        "       {program} pack add <dir|.mpack|url|id[@ver]> [--source <name>] [--sha256 <hex>] [--force]"
    );
    eprintln!("       {program} pack remove <id[@ver]> [--overlay]");
    eprintln!(
        "       {program} pack source add <name> <url> [--no-fetch] | list | update [<name>] | remove <name>"
    );
    eprintln!("       {program} verify [<file>...] | verify --worker");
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
    eprintln!(
        "Pack-dependent commands require --pack <path|id[@ver]> or MECHCORE_PACK (optional repeatable --overlay)."
    );
    eprintln!("verify reads paths from stdin when no files are given.");
    eprintln!("convert, diff, query and solve accept --format json|yaml|text.");
    eprintln!("See docs/spec/mechcore/cli.md for supported options and output formats.");
}

fn main() -> ExitCode {
    let mut arguments = std::env::args();
    let program = arguments.next().unwrap_or_else(|| "mechcore".into());
    let mut rest = Args::new(arguments);
    let pack = match PackSpec::from_args(&mut rest) {
        Ok(pack) => pack,
        Err(failure) => return cli::exit("mechcore", Err(failure)),
    };
    let Some(command) = rest.next_command() else {
        usage(&program);
        return ExitCode::from(2);
    };
    if let Some(outcome) = dispatch(&command, rest, &pack) {
        return cli::exit(&command, outcome);
    }
    usage(&program);
    ExitCode::from(2)
}

fn dispatch(command: &str, arguments: Args, pack: &PackSpec) -> Option<Outcome> {
    Some(match command {
        "pack" => pack_cmd::run(arguments),
        "verify" => pack
            .load_required("verify")
            .and_then(|engine| verify::run(arguments, &engine)),
        "convert" => pack
            .load_required("convert")
            .and_then(|engine| convert::run(arguments, &engine)),
        "diff" => diff::run(arguments, pack),
        "query" => query::run(arguments, pack),
        "format" => pack
            .load_required("format")
            .and_then(|engine| format::run(arguments, &engine)),
        "migrate" => pack
            .load_required("migrate")
            .and_then(|engine| migrate::run(arguments, &engine)),
        "arena" => pack.load_required("arena").and_then(|engine| {
            let resolved = pack.resolved_pack_path()?;
            arena::run(arguments, &engine, resolved.as_deref())
        }),
        "rpc" => pack
            .load_required("rpc")
            .and_then(|engine| rpc::run(arguments, engine)),
        "solve" => pack.load_required("solve").and_then(|engine| {
            let resolved = pack.resolved_pack_path()?;
            solve::run(arguments, &engine, resolved.as_deref())
        }),
        _ => return None,
    })
}
