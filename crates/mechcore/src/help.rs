//! Structured human-readable CLI help and version output for `mechcore`.
//!
//! `-h` / `--help`, `help [command [subcommand]]`, and `-V` / `--version` write
//! to stdout and exit 0 without requiring an active `ModPack` profile.

/// Returns the formatted version string including enabled build features.
pub(crate) fn version_line() -> String {
    let features: Vec<&str> = [
        (cfg!(feature = "convert"), "convert"),
        (cfg!(feature = "pack-manager"), "pack-manager"),
        (cfg!(feature = "query"), "query"),
        (cfg!(feature = "sql-format"), "sql-format"),
        (cfg!(feature = "rpc"), "rpc"),
        (cfg!(feature = "timeline"), "timeline"),
        (cfg!(feature = "parallel"), "parallel"),
    ]
    .into_iter()
    .filter_map(|(enabled, name)| enabled.then_some(name))
    .collect();
    if features.is_empty() {
        format!("mechcore {}", env!("CARGO_PKG_VERSION"))
    } else {
        format!(
            "mechcore {} (features: {})",
            env!("CARGO_PKG_VERSION"),
            features.join(", ")
        )
    }
}

/// Renders help for a command path (empty for top-level help).
///
/// Returns `None` if the requested command path does not exist.
#[allow(clippy::too_many_lines, reason = "static command help catalog")]
pub(crate) fn render(program: &str, path: &[&str]) -> Option<String> {
    let text = match path {
        [] => format!(
            "\
mechcore — Deterministic battle simulator, recording toolkit, and bot harness

USAGE:
  {program} [GLOBAL OPTIONS] <COMMAND> [ARGS...]
  {program} help [COMMAND [SUBCOMMAND]]

GLOBAL OPTIONS:
  --profile <target>  ModPack profile: named profile in Pack Store, declarative
                      *.json profile file, pack directory, .mpack archive, or
                      installed <id>[@<version>] [env: MECHCORE_PROFILE]
  -h, --help          Print help (use `<command> --help` for details)
  -V, --version       Print version and enabled build features

PACK MANAGEMENT (no --profile required):
  pack       Manage local Pack Store, profiles, .mpack archives, and sources

DOCUMENTS & SIMULATION (--profile required):
  verify     Validate layout, fight, match, or mcfr documents against rules/sim
  convert    Project, transcode, or simulate a document into another kind
  format     Rewrite a layout, fight, or match document into canonical YAML
  migrate    Statically migrate a historical layout or match to the active pack

RECORDING ANALYSIS (--profile optional for .mcfr):
  diff       Compare two layout, fight, or mcfr files (field-level for mcfr)
  query      Run SQL or built-in named queries against mcfr recording tables

BOTS & HEADLESS MATCHES (--profile required):
  rpc        Run stateless JSON-RPC 2.0 engine service over stdin/stdout
  solve      Ask a single bot process for one round's actions on a match/state
  arena      Run a full 1v1 match between two persistent bot processes

PROFILE PRECEDENCE:
  1. --profile <target>
  2. MECHCORE_PROFILE environment variable
  3. Active profile set via `{program} pack profile use <name>`

ENVIRONMENT:
  MECHCORE_PROFILE       Default --profile target
  MECHCORE_PACK_HOME     Override local Pack Store root
  MECHCORE_PACK_SOURCES  Extra read-only source specs (`name=url,...`)
  MECHCORE_QUERY_CACHE   SQLite query cache directory (default: system temp dir)

EXIT CODES:
  0  Success / affirmative verdict (valid, equal)
  1  Negative verdict (invalid document or files differ; report on stdout)
  2  Usage error (invalid CLI syntax, missing profile, unknown flag)
  3  Refused (rule violation, unsupported kind/conversion, out-of-scope fight)
  5  Failed (I/O error, corrupt file, bot failure)

Run `{program} <command> --help` for options and examples.
See docs/spec/mechcore/cli.md for the full CLI specification."
        ),
        ["pack"] => format!(
            "\
{program} pack — Manage local Pack Store, profiles, .mpack archives, and sources

USAGE:
  {program} pack <SUBCOMMAND> [ARGS...]

SUBCOMMANDS:
  profile    Create, list, inspect, activate, or remove declarative pack profiles
  list       List installed packs (or --available from configured sources)
  inspect    Validate and inspect a pack directory, .mpack, or installed ref
  bundle     Deterministically bundle a pack directory into a .mpack archive
  add        Install a pack from directory, .mpack, URL, or configured source
  remove     Remove an installed pack or overlay from the local Pack Store
  source     Manage static pack source registries (add, list, update, remove)

All `pack` subcommands accept `--format json|yaml|text` and need no `--profile`.
Run `{program} pack <subcommand> --help` for details."
        ),
        ["pack", "profile"] => format!(
            "\
{program} pack profile — Manage declarative ModPack profiles (base + overlays)

USAGE:
  {program} pack profile set <name> --base <pack> [--overlay <ov>]... [--force] [--format <fmt>]
  {program} pack profile list [--format <fmt>]
  {program} pack profile show [<name|file>] [--format <fmt>]
  {program} pack profile use (<name> | --clear) [--format <fmt>]
  {program} pack profile remove <name> [--format <fmt>]

DESCRIPTION:
  A profile declares one base pack plus zero or more ordered overlays in
  `<pack_home>/profiles/<name>.json` (or a standalone `*.json` file).
  Explicit paths passed to `set` are canonicalized so the saved profile works
  from any working directory; logical `<id>[@<version>]` references are kept
  as-is and resolved from the Pack Store.

  `use <name>` marks a named profile as the default when neither `--profile`
  nor `MECHCORE_PROFILE` is set; `use --clear` removes the default marker.

EXAMPLES:
  {program} pack profile set dev --base packs/my-pack
  {program} pack profile set hd --base my-pack@1.0.0 --overlay hd-assets
  {program} pack profile use hd
  {program} pack profile show hd --format text"
        ),
        ["pack", "list"] => format!(
            "\
{program} pack list — List installed or source-available packs

USAGE:
  {program} pack list [--available [--source <name>] [--refresh]] [--format <fmt>]

OPTIONS:
  --available        List packs from configured source index caches instead of local store
  --source <name>    Restrict --available listing to one named source
  --refresh          Fetch fresh remote index.json before listing (requires --available)
  --format <fmt>     Output format: json (default), yaml, text"
        ),
        ["pack", "inspect"] => format!(
            "\
{program} pack inspect — Validate and inspect a pack directory, .mpack, or store ref

USAGE:
  {program} pack inspect <path|id[@ver]> [--overlay] [--format <fmt>]

OPTIONS:
  --overlay          Resolve an installed logical ref in `overlays/` instead of `packs/`
  --format <fmt>     Output format: json (default), yaml, text"
        ),
        ["pack", "bundle"] => format!(
            "\
{program} pack bundle — Deterministically bundle a pack directory into .mpack

USAGE:
  {program} pack bundle <dir> (-o | --output) <out.mpack> [--force] [--format <fmt>]

OPTIONS:
  -o, --output <p>   Destination .mpack file path (required)
  --force            Overwrite an existing destination archive
  --format <fmt>     Output format: json (default), yaml, text"
        ),
        ["pack", "add"] => format!(
            "\
{program} pack add — Install a pack or overlay into the local Pack Store

USAGE:
  {program} pack add <dir|.mpack|url|id[@ver]> [--source <name>] [--sha256 <hex>] [--force] [--format <fmt>]

OPTIONS:
  --source <name>    Select a specific configured source when installing by <id>[@<ver>]
  --sha256 <hex>     Verify archive SHA-256 digest before extracting
  --force            Replace an already-installed <id>@<version>
  --format <fmt>     Output format: json (default), yaml, text"
        ),
        ["pack", "remove"] => format!(
            "\
{program} pack remove — Remove an installed pack or overlay from Pack Store

USAGE:
  {program} pack remove <id[@ver]> [--overlay] [--format <fmt>]

OPTIONS:
  --overlay          Remove from `overlays/` instead of `packs/`
  --format <fmt>     Output format: json (default), yaml, text"
        ),
        ["pack", "source"] => format!(
            "\
{program} pack source — Manage static pack source registries

USAGE:
  {program} pack source add <name> <url> [--no-fetch] [--format <fmt>]
  {program} pack source list [--format <fmt>]
  {program} pack source update [<name>] [--format <fmt>]
  {program} pack source remove <name> [--format <fmt>]

OPTIONS:
  --no-fetch         Register source without immediately downloading its index.json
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
  {program} --profile packs/my-pack verify layout.yaml
  find tests -name '*.yaml' | {program} --profile dev verify"
        ),
        ["convert"] => format!(
            "\
{program} convert — Derive another document kind by projection, transcode, or simulation

USAGE:
  {program} convert <input> --to <kind> [<out>] [OPTIONS]

SUPPORTED CONVERSIONS:
  layout           -> mcfr (sim), fight (sim), external replay (transcode*)
  fight            -> layout (proj), mcfr (sim), fight (sim), external replay (transcode*)
  match            -> layout (proj), fight (sim), mcfr (sim), external replay (transcode*)
  mcfr             -> layout (proj), fight (proj), external replay (transcode*)
  external replay* -> match (transcode), layout (proj), fight (sim), mcfr (sim)
  (* requires `convert` build feature)

OPTIONS:
  --to <kind>        Target kind: layout, fight, match, mcfr, or external replay (required)
  --round <n>        Select round (match or external replay -> layout|fight|mcfr only)
  --seed <i32>       Override layout seed (layout inputs only)
  --parallel <n>     Simulator worker thread cap for one fight (default: 1)
  --expanded         Write expanded YAML (layout, fight, match only)
  --force            Overwrite an existing <out> file
  --format <fmt>     Report format: json (default), yaml, text

STDOUT BEHAVIOR:
  - Omitting <out> for layout/fight writes canonical YAML directly to stdout.
  - Omitting <out> for mcfr simulates and prints the report without writing disk.
  - Converting to match or external replay requires <out>.

EXAMPLES:
  {program} convert layout.yaml --to mcfr out.mcfr --seed 42
  {program} convert match.yaml --to layout --round 3 > r3.layout.yaml
  {program} convert recording.mcfr --to fight > fight.yaml"
        ),
        ["format"] => format!(
            "\
{program} format — Rewrite a layout, fight, or match document into canonical YAML

USAGE:
  {program} format <document.yaml> [--write] [--expanded]

OPTIONS:
  --write            Overwrite <document.yaml> in place instead of writing stdout
  --expanded         Write expanded YAML (current-build documents only)

DESCRIPTION:
  Preserves any leading comment block verbatim. Formats SQLite assertions inside
  `fight` documents. Historical-build documents receive syntactic formatting
  only (use `{program} migrate` to upgrade them to the active pack)."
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
  --report <path>    Write structured JSON migration report to <path>

DESCRIPTION:
  Pure static migration using the active pack's compat/aliases.yaml and
  retired reinforcement cards; never runs combat simulation and refuses `kind: fight`."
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
  Exits 0 if equal, 1 if different. Comparing .mcfr files needs no --profile
  (though an explicit profile is bound if provided); YAML diffs require one."
        ),
        ["query"] => format!(
            "\
{program} query — Run SQL or built-in named queries over mcfr recording tables

USAGE:
  {program} query <file>... (--sql <sql> | --sql-file <path> | --query <name> | --schema)
                  [--param name=value]... [--no-cache] [--format <fmt>]

INPUTS:
  One path (unprefixed tables), two paths (`left` and `right`), or any number
  of `name=path` bindings queried as `<name>.<table>`.

OPTIONS:
  --sql <sql>        Execute inline SQLite SQL statement(s)
  --sql-file <path>  Read SQLite SQL from <path>
  --query <name>     Run a built-in named query (see --schema for the list)
  --schema           Print all tables, columns, enums, and built-in named queries
  --param k=v        Bind `:k` SQL parameter (repeatable)
  --no-cache         Keep decoded tables in memory instead of MECHCORE_QUERY_CACHE
  --format <fmt>     Output format: json (default), yaml, text

EXAMPLES:
  {program} query fight.mcfr --schema --format text
  {program} query fight.mcfr --query death-timeline --format text
  {program} query a.mcfr b.mcfr --sql 'SELECT count(*) FROM left.units'"
        ),
        ["rpc"] => format!(
            "\
{program} rpc — Run stateless JSON-RPC 2.0 engine service over stdin/stdout

USAGE:
  {program} rpc [--parallel <n>]

OPTIONS:
  --parallel <n>     Concurrent worker thread limit (default: available CPU cores)

DESCRIPTION:
  Reads JSON-RPC 2.0 JSONL requests from stdin (`initialize`, `rules`,
  `assets`, `convert`, `act`, `simulate`, `timeline`, `$/cancel`) and writes
  responses to stdout. See docs/spec/mechcore/rpc.md for the wire protocol."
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
  Automatically propagates the resolved profile via MECHCORE_PROFILE to the bot."
        ),
        ["arena"] => format!(
            "\
{program} arena — Run a full 1v1 match between two persistent bot processes

USAGE:
  {program} arena new --blue <cmd> --red <cmd> [OPTIONS]
  {program} arena load <match.yaml> [--round <n>] --blue <cmd> --red <cmd> [OPTIONS]

SUBCOMMANDS:
  new        Start a fresh 1v1 match from round 0 and write match.yaml to stdout
  load       Reopen an existing match.yaml at --round and continue to completion

Run `{program} arena new --help` or `{program} arena load --help` for options."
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
            &["pack", "profile"],
            &["pack", "list"],
            &["pack", "inspect"],
            &["pack", "bundle"],
            &["pack", "add"],
            &["pack", "remove"],
            &["pack", "source"],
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
        assert!(render("mechcore", &["nonexistent"]).is_none());
        let version = version_line();
        assert!(version.starts_with("mechcore "));
        for (enabled, name) in [
            (cfg!(feature = "convert"), "convert"),
            (cfg!(feature = "pack-manager"), "pack-manager"),
            (cfg!(feature = "query"), "query"),
            (cfg!(feature = "sql-format"), "sql-format"),
            (cfg!(feature = "rpc"), "rpc"),
            (cfg!(feature = "timeline"), "timeline"),
            (cfg!(feature = "parallel"), "parallel"),
        ] {
            assert_eq!(
                version.contains(name),
                enabled,
                "version_line {version:?} mismatch for feature {name}"
            );
        }
    }
}
