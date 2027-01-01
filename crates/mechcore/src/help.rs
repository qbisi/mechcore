//! Structured human-readable CLI help for `mechcore`.
//!
//! `-h` / `--help` and `help [command [subcommand]]` write
//! to stdout and exit 0 without initializing or reading `<pack_home>`.

/// Renders help for a command path (empty for top-level help).
///
/// Returns `None` if the requested command path does not exist.
#[allow(clippy::too_many_lines, reason = "static command help catalog")]
pub(crate) fn render(program: &str, path: &[&str]) -> Option<String> {
    let default_root = crate::pack_env::DEFAULT_ROOT_REF.trim();
    let text = match path {
        [] => format!(
            "\
mechcore — Deterministic battle simulator, recording toolkit, and bot harness

USAGE:
  {program} [GLOBAL OPTIONS] <COMMAND> [ARGS...]
  {program} help [COMMAND [SUBCOMMAND]]

GLOBAL OPTIONS (execution commands only; rejected by `pack`):
  --pack <ref>                  Ephemeral root pack for this run: installed <id>,
                                local dir/path:/repo.zip[#subdir], or github: ref
                                [env: MECHCORE_PACK]
  --mode <slug>                 Select game mode entry (default: standard)
                                [env: MECHCORE_MODE]
  --override-input <id> <ref>   Temporarily override a reachable dependency by ID
                                with a local dir or .zip[#subdir] (repeatable)
  -h, --help                    Print help (use `<command> --help` for details)
  -V, --version                 Print version

PACK MANAGEMENT:
  pack       Install, remove, update, list, and inspect ModPack v3 packages

DOCUMENTS & SIMULATION:
  verify     Validate layout, fight, match, or mcfr documents against rules/sim
  convert    Project or simulate a document into another kind
  format     Rewrite a layout, fight, or match document into canonical YAML
  migrate    Statically migrate a historical layout or match to the active pack

RECORDING ANALYSIS (no pack required for self-contained .mcfr):
  diff       Compare two layout, fight, or mcfr files (field-level for mcfr)
  query      Run SQL or built-in named queries against mcfr recording tables

BOTS & HEADLESS MATCHES:
  rpc        Run stateless JSON-RPC 2.0 engine service over stdin/stdout
  solve      Ask a single bot process for one round's actions on a match/state
  arena      Run a full 1v1 match between two persistent bot processes

ENVIRONMENT & DEFAULT PACK:
  Default pack home is $XDG_DATA_HOME/mechcore (or ~/.local/share/mechcore).
  In a fresh environment with no packs.lock, commands that need a pack install
  the default root package from {default_root}.
  `pack list` is strictly offline and never triggers first-run network init.

  MECHCORE_PACK_HOME     Override pack environment root (<pack_home>)
  MECHCORE_PACK          Default --pack target (ignored by `pack` subcommands)
  MECHCORE_MODE          Default --mode slug (ignored by `pack` subcommands)
  MECHCORE_QUERY_CACHE   SQLite query cache directory (default: system temp dir)

EXIT CODES:
  0  Success / affirmative verdict (valid, equal)
  1  Negative verdict (invalid document or files differ; report on stdout)
  2  Usage error (invalid CLI syntax, unknown flag, bad reference)
  3  Refused (rule violation, source/mode conflict, missing pack, out-of-scope fight)
  5  Failed (I/O error, network/corrupt-file error, bot failure)

Run `{program} <command> --help` for options and examples.
See docs/spec/mechcore/cli.md for the full CLI specification."
        ),
        ["pack"] => format!(
            "\
{program} pack — Manage installed ModPack v3 packages and <pack_home>/packs.lock

USAGE:
  {program} pack <SUBCOMMAND> [ARGS...]

SUBCOMMANDS:
  add        Install a GitHub package or copy a local directory/ZIP snapshot
  remove     Remove an explicit root package and prune unreachable dependencies
  update     Refresh pinned GitHub revisions (all remote sources or one package)
  list       List installed packages (offline; optional --tree dependency view)
  inspect    Validate and inspect an installed ID, local dir/ZIP, or GitHub ref

All `pack` subcommands accept `--format json|yaml|text` and reject global
`--pack`, `--mode`, and `--override-input` flags.
Run `{program} pack <subcommand> --help` for details."
        ),
        ["pack", "add"] => format!(
            "\
{program} pack add — Install a remote GitHub pack or local snapshot

USAGE:
  {program} pack add <github:owner/repo[/branch][#subdir] | dir | file.zip[#subdir]> [--format <fmt>]

DESCRIPTION:
  Resolves the full dependency graph, validates every affected mode, rules,
  compat table, and asset manifest, and atomically updates <pack_home>/packs/
  and <pack_home>/packs.lock.
  Local directories and ZIPs are copied as independent snapshots (re-adding
  the same local ID replaces the snapshot cleanly).

OPTIONS:
  --format <fmt>     Output format: json (default), yaml, text"
        ),
        ["pack", "remove"] => format!(
            "\
{program} pack remove — Remove an explicit root package

USAGE:
  {program} pack remove <id> [--format <fmt>]

DESCRIPTION:
  Removes <id> from explicit roots and recomputes the reachable dependency
  graph. If another root still depends on <id>, <id> is demoted to a
  dependency. Pure transitive dependencies cannot be removed directly.
  Removing the last root leaves an empty packs.lock without auto-restoring
  the default pack.

OPTIONS:
  --format <fmt>     Output format: json (default), yaml, text"
        ),
        ["pack", "update"] => format!(
            "\
{program} pack update — Refresh pinned GitHub revisions

USAGE:
  {program} pack update [<id>] [--format <fmt>]

DESCRIPTION:
  With no <id>, refreshes every reachable remote GitHub channel (querying each
  channel at most once) while keeping local snapshots untouched (still updating
  their remote dependencies). With <id>, updates only that package's GitHub
  channel and reports all affected co-sourced packages.

OPTIONS:
  --format <fmt>     Output format: json (default), yaml, text"
        ),
        ["pack", "list"] => format!(
            "\
{program} pack list — List installed packages (offline, read-only)

USAGE:
  {program} pack list [--tree] [--format <fmt>]

DESCRIPTION:
  Displays installed explicit roots and transitive dependencies, their sources,
  and pinned remote revisions. Strictly offline: never triggers first-run
  initialization when packs.lock is absent.

OPTIONS:
  --tree             Render the dependency graph tree (marking shared nodes)
  --format <fmt>     Output format: json (default), yaml, text"
        ),
        ["pack", "inspect"] => format!(
            "\
{program} pack inspect — Validate and inspect a package

USAGE:
  {program} pack inspect <id | dir | file.zip[#subdir] | github:owner/repo[/branch][#subdir]> [--format <fmt>]

DESCRIPTION:
  Outputs schema_version, id, compat_build, dependencies, source, modes,
  and (for standalone packs) compiled rules fingerprint. Extension packs are
  validated standalone without requiring a complete world. Inspecting a local
  directory or ZIP never initializes <pack_home>.

OPTIONS:
  --format <fmt>     Output format: json (default), yaml, text"
        ),
        ["verify"] => format!(
            "\
{program} verify — Validate documents against rules and simulator recordings

USAGE:
  {program} verify [<file>...]
  find tests -name '*.yaml' | {program} verify

DESCRIPTION:
  Checks layout, fight, match, and mcfr files by content kind and emits one
  JSON report per line to stdout. Exits 0 if all inputs pass, 1 if any fail.
  Always read-only; never modifies input files.

TOOLING MODES (used by external alignment harnesses):
  {program} verify --worker
      Run persistent stdin/stdout JSONL verification worker (protocol v1).
  {program} verify --candidate <fight> [--game-recording <g> --simulator-recording <s>]
      Validate a `source: game` fixture template and optionally synthesize a
      candidate YAML from paired game and simulator recordings.

EXAMPLES:
  {program} --pack ./packs/my-pack verify layout.yaml
  find fixtures -name '*.yaml' | {program} --pack ./packs/my-pack verify"
        ),
        ["convert"] => format!(
            "\
{program} convert — Derive another document kind by projection or simulation

USAGE:
  {program} convert <input> --to <kind> [<out>] [OPTIONS]

SUPPORTED CONVERSIONS:
  layout -> mcfr (sim), fight (sim)
  fight  -> layout (proj), mcfr (sim), fight (sim)
  match  -> layout (proj), fight (sim), mcfr (sim)
  mcfr   -> layout (proj), fight (proj)

OPTIONS:
  --to <kind>        Target kind: layout, fight, or mcfr (required)
  --round <n>        Select round (match -> layout|fight|mcfr only)
  --seed <i32>       Override layout seed (layout inputs only)
  --parallel <n>     Simulator worker thread cap for one fight (default: 1)
  --expanded         Write expanded YAML (layout, fight only)
  --force            Overwrite an existing <out> file
  --format <fmt>     Report format: json (default), yaml, text"
        ),
        ["format"] => format!(
            "\
{program} format — Rewrite a layout, fight, or match document into canonical YAML

USAGE:
  {program} format <document.yaml> [--write] [--expanded]

OPTIONS:
  --write            Overwrite <document.yaml> in place instead of writing stdout
  --expanded         Write expanded YAML (current-build documents only)"
        ),
        ["migrate"] => format!(
            "\
{program} migrate — Statically migrate a historical layout or match document

USAGE:
  {program} migrate <document.yaml> [--round <n>] [--write] [--expanded] [--report <path>]

OPTIONS:
  --round <n>        Extract one playable round from a match (default: last non-terminal)
  --write            Atomically overwrite <document.yaml> in place
  --expanded         Write expanded YAML output
  --report <path>    Write structured JSON migration report to <path>"
        ),
        ["diff"] => format!(
            "\
{program} diff — Compare two files of the same kind (layout, fight, or mcfr)

USAGE:
  {program} diff <left> <right> [--fields <group>,...] [--tick <n>] [--format <fmt>]

OPTIONS:
  --fields <g,...>   Restrict mcfr verdict and report to comma-separated field groups
  --tick <n>         Inspect a specific mcfr tick in the `at` breakdown
  --format <fmt>     Output format: json (default), yaml, text (mcfr only)

NOTES:
  Exits 0 if equal, 1 if different. Comparing .mcfr files does not initialize
  the default pack or access the network."
        ),
        ["query"] => format!(
            "\
{program} query — Run SQL or built-in named queries over mcfr recording tables

USAGE:
  {program} query <file>... (--sql <sql> | --sql-file <path> | --query <name> | --schema)
                  [--param name=value]... [--no-cache] [--format <fmt>]

OPTIONS:
  --sql <sql>        Execute inline SQLite SQL statement(s)
  --sql-file <path>  Read SQLite SQL from <path>
  --query <name>     Run a built-in named query (see --schema for the list)
  --schema           Print all tables, columns, enums, and built-in named queries
  --param k=v        Bind `:k` SQL parameter (repeatable)
  --no-cache         Keep decoded tables in memory instead of MECHCORE_QUERY_CACHE
  --format <fmt>     Output format: json (default), yaml, text"
        ),
        ["rpc"] => format!(
            "\
{program} rpc — Run stateless JSON-RPC 2.0 engine service over stdin/stdout

USAGE:
  {program} rpc [--parallel <n>]

OPTIONS:
  --parallel <n>     Concurrent worker thread limit (default: available CPU cores)"
        ),
        ["solve"] => format!(
            "\
{program} solve — Ask a single bot process for one round's actions

USAGE:
  {program} solve <match.yaml|state.yaml> --side blue|red --bot <command>
                  [--round <n>] [--timeout <seconds>] [--parallel <n>]
                  [--log <file.jsonl>] [--format <fmt>]

OPTIONS:
  --side blue|red    Side the bot solves for (required)
  --bot <command>    Shell command launching the JSON-RPC 2.0 bot (required)
  --round <n>        Target round in a match document (default: last open round)
  --timeout <sec>    Timeout per initialize/solve in seconds (0 disables; default: 30)
  --parallel <n>     Worker threads for bot reverse-RPC requests (default: CPU cores)
  --log <jsonl>      Record bidirectional JSON-RPC wire traffic to <jsonl>
  --format <fmt>     Output format: json (default), yaml, text

NOTES:
  Shares the resolved pack closure and mode selection with the child bot process."
        ),
        ["arena"] => format!(
            "\
{program} arena — Run a full 1v1 match between two persistent bot processes

USAGE:
  {program} arena new --blue <cmd> --red <cmd> [OPTIONS]
  {program} arena load <match.yaml> [--round <n>] --blue <cmd> --red <cmd> [OPTIONS]

SUBCOMMANDS:
  new        Start a fresh 1v1 match from round 0 and write match.yaml to stdout
  load       Reopen an existing match.yaml at --round and continue to completion"
        ),
        ["arena", "new"] => format!(
            "\
{program} arena new — Run a fresh 1v1 match between two persistent bots

USAGE:
  {program} arena new --blue <cmd> --red <cmd> [OPTIONS]

OPTIONS:
  --blue <cmd>       Shell command launching the blue bot (required)
  --red <cmd>        Shell command launching the red bot (required)
  --seed <i32>       Deterministic match seed
  --map <id>         Map identifier (defaults to pack default map)
  --max-round <n>    Maximum round limit
  --base-core <n>    Starting reactor core HP for both sides
  --no-reinforce     Disable round reinforcement cards
  --full-tech        Unlock full tech loadout on both sides
  --timeout <sec>    Per-turn timeout in seconds (0 disables; default: 30)
  --parallel <n>     Worker threads for bot reverse-RPC requests (default: CPU cores)
  --log <jsonl>      Record bidirectional JSON-RPC wire traffic to <jsonl>"
        ),
        ["arena", "load"] => format!(
            "\
{program} arena load — Reopen a match at a round and continue with two bots

USAGE:
  {program} arena load <match.yaml> [--round <n>] --blue <cmd> --red <cmd> [OPTIONS]

OPTIONS:
  --blue <cmd>       Shell command launching the blue bot (required)
  --red <cmd>        Shell command launching the red bot (required)
  --round <n>        Round to reopen from (default: 0)
  --max-round <n>    Override maximum round limit
  --base-core <n>    Override base reactor core HP
  --timeout <sec>    Per-turn timeout in seconds (0 disables; default: 30)
  --parallel <n>     Worker threads for bot reverse-RPC requests (default: CPU cores)
  --log <jsonl>      Record bidirectional JSON-RPC wire traffic to <jsonl>"
        ),
        _ => return None,
    };
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_all_documented_help_topics() {
        let topics: &[&[&str]] = &[
            &[],
            &["pack"],
            &["pack", "add"],
            &["pack", "remove"],
            &["pack", "update"],
            &["pack", "list"],
            &["pack", "inspect"],
            &["verify"],
            &["convert"],
            &["format"],
            &["migrate"],
            &["diff"],
            &["query"],
            &["rpc"],
            &["solve"],
            &["arena"],
            &["arena", "new"],
            &["arena", "load"],
        ];
        for topic in topics {
            let rendered =
                render("mechcore", topic).unwrap_or_else(|| panic!("missing help topic {topic:?}"));
            assert!(
                rendered.contains("USAGE:"),
                "topic {topic:?} missing USAGE:"
            );
        }
        assert!(render("mechcore", &["pack", "profile"]).is_none());
        assert!(render("mechcore", &["pack", "source"]).is_none());
        assert!(render("mechcore", &["nonexistent"]).is_none());
    }
}
