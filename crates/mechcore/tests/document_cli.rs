#![cfg(feature = "mechabellum-tests")]
use std::{fs, path::PathBuf, process::Command};

#[test]
fn verify_reports_shared_compiler_summary() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let directory = tempfile::tempdir().unwrap();
    let layout = directory.path().join("layout.yaml");
    fs::write(
        &layout,
        r"
kind: layout
seed: -17
round: 1
blue:
  units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]
  constructions: [{name: defensive_wall, index: 0, position: {x: 140, y: -105}}]
  contraptions: [{name: interceptor, index: 0, position: {x: 35, y: -85}}]
  battle_skills:
  - {name: sticky_oil_bomb, standing: {control_points: [{x: -60, y: 40}, {x: 60, y: 40}]}}
red:
  units: [{name: arclight, index: 0, position: {x: 0, y: -50}}]
",
    )
    .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .env(
            "MECHCORE_PROFILE",
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
        )
        .arg("verify")
        .arg(&layout)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["valid"], true);
    assert_eq!(report["kind"], "layout");
    assert_eq!(report["seed"], -17);
    assert_eq!(report["round"], 1);
    assert_eq!(report["unit_count"], 2);
    assert_eq!(report["construction_count"], 1);
    assert_eq!(report["contraption_count"], 1);
    assert_eq!(report["standing_shield_count"], 0);
    assert_eq!(report["standing_oil_count"], 1);
}

#[test]
fn verify_rejects_the_zero_seed_sentinel() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let directory = tempfile::tempdir().unwrap();
    let layout = directory.path().join("layout.yaml");
    fs::write(
        &layout,
        "kind: layout\nseed: 0\nround: 1\nblue:\n  units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]\nred:\n  units: [{name: arclight, index: 0, position: {x: 0, y: -50}}]\n",
    )
    .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .env(
            "MECHCORE_PROFILE",
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
        )
        .arg("verify")
        .arg(&layout)
        .output()
        .unwrap();
    // A refusal is a report like any other, so a batch that meets one keeps
    // going and the exit code is what says something was wrong.
    assert!(!output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["valid"], false);
    assert_eq!(report["kind"], "unreadable");
    assert!(
        report["error"]
            .as_str()
            .unwrap()
            .contains("native system-random request"),
        "{report}"
    );
}

#[test]
fn verify_rejects_contraptions_in_formations() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let directory = tempfile::tempdir().unwrap();
    let layout = directory.path().join("layout.yaml");
    fs::write(
        &layout,
        r"
kind: layout
round: 1
blue:
  units:
    - {name: marksman, index: 0, position: {x: 0, y: -50}}
    - {name: shield, index: 1, position: {x: 0, y: -100}}
red:
  units: [{name: arclight, index: 0, position: {x: 0, y: -50}}]
",
    )
    .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .env(
            "MECHCORE_PROFILE",
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
        )
        .arg("verify")
        .arg(&layout)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        report["error"]
            .as_str()
            .unwrap()
            .contains("belongs in contraptions"),
        "{report}"
    );
}

/// A batch is a pipe: paths on standard input, one report per line, and one
/// bad input does not stop the others.
#[test]
fn verify_reads_a_batch_of_paths_from_standard_input() {
    use std::io::Write;
    use std::process::Stdio;
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );

    let directory = tempfile::tempdir().unwrap();
    let good = directory.path().join("good.yaml");
    fs::write(
        &good,
        "kind: layout
round: 1
blue:
  units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]
red:
  units: [{name: arclight, index: 0, position: {x: 0, y: -50}}]
",
    )
    .unwrap();
    let missing = directory.path().join("absent.yaml");

    let mut child = Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .env(
            "MECHCORE_PROFILE",
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
        )
        .arg("verify")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        child.stdin.as_mut().unwrap(),
        "{}\n\n{}",
        good.display(),
        missing.display()
    )
    .unwrap();
    let output = child.wait_with_output().unwrap();

    // Two paths and one blank line between them, so three lines in and two
    // reports out.
    let reports: Vec<serde_json::Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(reports.len(), 2);
    assert_eq!(reports[0]["valid"], true);
    assert_eq!(reports[1]["valid"], false);
    assert!(!output.status.success());
}

/// A directory is refused by naming what to type instead, because expanding one
/// is the shell's job rather than this command's.
#[test]
fn verify_refuses_a_directory_by_saying_what_to_name() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let directory = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .env(
            "MECHCORE_PROFILE",
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
        )
        .arg("verify")
        .arg(directory.path())
        .output()
        .unwrap();
    assert!(!output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        report["error"].as_str().unwrap().contains("shell glob"),
        "{report}"
    );
}

#[test]
fn format_emits_canonical_defaults_and_supports_in_place_write() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let directory = tempfile::tempdir().unwrap();
    let layout = directory.path().join("layout.yaml");
    fs::write(
        &layout,
        r"
kind: layout
round: 1
blue:
  units: [{name: marksman, index: 0, position: {x: 0, y: -50}, level: 1, rotated: false}]
  battle_skills:
  - {name: sticky_oil_bomb, standing: {control_points: [{x: -60, y: 40}, {x: 60, y: 40}]}}
red:
  units: [{name: arclight, index: 0, position: {x: 0, y: -50}, travelling: false}]
",
    )
    .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .env(
            "MECHCORE_PROFILE",
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
        )
        .arg("format")
        .arg(&layout)
        .output()
        .unwrap();
    assert!(output.status.success());
    let canonical = String::from_utf8(output.stdout).unwrap();
    assert!(canonical.starts_with("kind: layout\nround: 1\n"));
    assert!(!canonical.contains("seed:"));
    assert!(!canonical.contains("level:"));
    assert!(!canonical.contains("rotated:"));
    assert!(!canonical.contains("travelling:"));
    assert!(canonical.contains(
        "battle_skills:\n  - {name: sticky_oil_bomb, standing: {control_points: [{x: -60, y: 40}, {x: 60, y: 40}]}}\n"
    ));
    assert!(
        canonical.contains("  - {name: marksman, index: 0, position: {x: 0, y: -50}}\n"),
        "a unit stays on one line: {canonical}"
    );
    assert!(!canonical.contains("grid_rows:"));

    let output = Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .env(
            "MECHCORE_PROFILE",
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
        )
        .arg("format")
        .arg(&layout)
        .arg("--write")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(fs::read_to_string(layout).unwrap(), canonical);
}

/// Research headers survive both output modes and a second formatting pass.
#[test]
fn format_preserves_layout_and_fight_comment_headers() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let directory = tempfile::tempdir().unwrap();
    for kind in ["layout", "fight"] {
        let header = if kind == "layout" {
            "\r\n# Native measurement — 1 µm\r\n# Control and observation.\r\n\r\n"
        } else {
            "# Native measurement — 1 µm\n# Control and observation.\n\n"
        };
        let fields = if kind == "fight" {
            "source: game\nseed: 7\nticks: 1\nhash: 23:0000000000000000000000000000000000000000000000000000000000000000\n"
        } else {
            ""
        };
        let outcome = if kind == "fight" {
            "outcome:\n  blue: {core_damage: 0}\n  red: {core_damage: 0}\n"
        } else {
            ""
        };
        let source = format!(
            "{header}---\nkind: {kind}\nround: 1 # body comment\n{fields}blue:\n  units:\n    - name: marksman\n      index: 0\n      position: {{x: 0, y: -50}}\n\nred:\n  units: [{{name: arclight, index: 0, position: {{x: 0, y: -50}}}}]\n{outcome}"
        );
        let path = directory.path().join(format!("{kind}.yaml"));
        fs::write(&path, &source).unwrap();
        let formatted = || {
            let output = Command::new(env!("CARGO_BIN_EXE_mechcore"))
                .env(
                    "MECHCORE_PROFILE",
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("../../packs/mechabellum"),
                )
                .arg("format")
                .arg(&path)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap()
        };
        let canonical = formatted();
        assert!(
            canonical.starts_with(&format!("{header}kind: {kind}\n")),
            "{canonical}"
        );
        assert!(!canonical.contains("body comment"));
        assert_eq!(
            yaml_serde::from_str::<yaml_serde::Value>(&source).unwrap(),
            yaml_serde::from_str::<yaml_serde::Value>(&canonical).unwrap()
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), source);
        let output = Command::new(env!("CARGO_BIN_EXE_mechcore"))
            .env(
                "MECHCORE_PROFILE",
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
            )
            .arg("format")
            .arg(&path)
            .arg("--write")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), canonical);
        assert_eq!(formatted(), canonical);
    }
}

#[test]
fn diff_compares_normalized_fields() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let directory = tempfile::tempdir().unwrap();
    let left = directory.path().join("left.yaml");
    let right = directory.path().join("right.yaml");
    fs::write(
        &left,
        "kind: layout\nround: 1\nblue:\n  units: [{name: marksman, index: 0, position: {x: 0, y: -50}, level: 1}]\nred:\n  units: [{name: arclight, index: 0, position: {x: 0, y: -50}}]\n",
    )
    .unwrap();
    fs::write(
        &right,
        "kind: layout\nround: 1\nblue:\n  units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]\nred:\n  units: [{name: arclight, index: 0, position: {x: 0, y: -50}}]\n",
    )
    .unwrap();

    let equal = Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .env(
            "MECHCORE_PROFILE",
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
        )
        .arg("diff")
        .arg(&left)
        .arg(&right)
        .output()
        .unwrap();
    assert!(equal.status.success());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&equal.stdout).unwrap()["equal"],
        true
    );

    fs::write(
        &right,
        "kind: layout\nround: 1\nblue:\n  units: [{name: marksman, index: 0, position: {x: 20, y: -50}}]\nred:\n  units: [{name: arclight, index: 0, position: {x: 0, y: -50}}]\n",
    )
    .unwrap();
    let different = Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .env(
            "MECHCORE_PROFILE",
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
        )
        .arg("diff")
        .arg(&left)
        .arg(&right)
        .output()
        .unwrap();
    assert!(!different.status.success());
    let report: serde_json::Value = serde_json::from_slice(&different.stdout).unwrap();
    assert_eq!(
        report["differences"][0]["path"],
        "/blue/units/index=0/position/x"
    );
}

fn mechcore(arguments: &[&std::ffi::OsStr]) -> (Option<i32>, serde_json::Value, serde_json::Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .env(
            "MECHCORE_PROFILE",
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
        )
        .args(arguments)
        .output()
        .unwrap();
    let parse = |bytes: &[u8]| serde_json::from_slice(bytes).unwrap_or(serde_json::Value::Null);
    (
        output.status.code(),
        parse(&output.stdout),
        parse(&output.stderr),
    )
}

#[test]
fn fight_to_layout_reads_the_starting_position_without_running_the_fight() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("fight.yaml");
    let output = directory.path().join("layout.yaml");
    let source = "kind: fight\nsource: game\nseed: 17\nround: 5\nblue:\n  units: [{name: marksman, index: 0, level: 2, position: {x: 0, y: -50}, exp: 700/1465}]\nred:\n  units: [{name: arclight, index: 0, position: {x: 0, y: -50}, exp: 300/750}]\noutcome:\n  blue:\n    core_damage: 123\n    units: [{index: 0, exp: 800}]\n  red:\n    core_damage: 0\n    units: [{index: 0, exp: 350}]\nticks: 1\nhash: 23:0000000000000000000000000000000000000000000000000000000000000000\n";
    fs::write(&input, source).unwrap();
    let expected = mechcore_document::fight::project(
        &mechcore_document::fight::parse_yaml(source.as_bytes()).unwrap(),
    );
    let (code, report, error) = mechcore(&[
        "convert".as_ref(),
        input.as_os_str(),
        "--to".as_ref(),
        "layout".as_ref(),
        output.as_os_str(),
    ]);
    assert_eq!(code, Some(0), "{error}");
    assert_eq!(report["round"], 5);
    assert_eq!(
        fs::read(&output).unwrap(),
        mechcore_document::canonical_yaml(expected)
            .unwrap()
            .as_bytes()
    );
    let projected: yaml_serde::Value = yaml_serde::from_slice(&fs::read(&output).unwrap()).unwrap();
    assert_eq!(
        projected["blue"]["units"][0]["exp"].as_str(),
        Some("700/1465")
    );
    assert!(projected.get("source").is_none());
    assert!(projected.get("ticks").is_none());
    let stdout = Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .env(
            "MECHCORE_PROFILE",
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
        )
        .args([
            "convert".as_ref(),
            input.as_os_str(),
            "--to".as_ref(),
            "layout".as_ref(),
        ])
        .output()
        .unwrap();
    assert!(stdout.status.success());
    assert_eq!(stdout.stdout, fs::read(&output).unwrap());
    assert_eq!(fs::read_to_string(&input).unwrap(), source);
}

/// A file's kind is what it holds, not what it is called: a replay written
/// under a `.yaml` name is still a replay, and a verb or a conversion its kind
/// does not take is refused by naming the kind.
#[test]
fn the_kind_is_read_from_the_content_and_an_unsupported_pair_names_it() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let directory = tempfile::tempdir().unwrap();
    let layout =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/marksman-vs-arclight.yaml");
    let replay = directory.path().join("replay.yaml");
    let os = |text: &'static str| std::ffi::OsStr::new(text);

    // A transcode to a binary kind writes a file, so it needs one.
    let (code, _, error) = mechcore(&[os("convert"), layout.as_os_str(), os("--to"), os("grbr")]);
    assert_eq!(code, Some(2), "{error}");

    let (code, written, error) = mechcore(&[
        os("convert"),
        layout.as_os_str(),
        os("--to"),
        os("grbr"),
        replay.as_os_str(),
        os("--seed"),
        os("7"),
    ]);
    assert_eq!(code, Some(0), "{error}");
    assert_eq!(written["schema"], "mechcore.replay-convert-layout-result");
    assert_eq!(written["seed"], 7);

    // An existing destination is replaced only when asked to.
    let again = [
        os("convert"),
        layout.as_os_str(),
        os("--to"),
        os("grbr"),
        replay.as_os_str(),
        os("--seed"),
        os("7"),
    ];
    let (code, _, error) = mechcore(&again);
    assert_eq!(code, Some(3), "{error}");
    assert!(
        error["reason"].as_str().unwrap().contains("--force"),
        "{error}"
    );
    let (code, _, error) = mechcore(&[&again[..], &[os("--force")]].concat());
    assert_eq!(code, Some(0), "{error}");

    let (code, _, error) = mechcore(&[os("convert"), replay.as_os_str(), os("--to"), os("state")]);
    assert_eq!(code, Some(3), "{error}");
    let reason = error["reason"].as_str().unwrap();
    assert!(
        reason.contains("a grbr file does not convert to state; it converts to match"),
        "{error}"
    );

    let (code, _, error) = mechcore(&[os("diff"), layout.as_os_str(), replay.as_os_str()]);
    assert_eq!(code, Some(3), "{error}");
    assert!(
        error["reason"].as_str().unwrap().contains("grbr"),
        "{error}"
    );

    let (code, _, error) = mechcore(&[os("query"), layout.as_os_str(), os("--schema")]);
    assert_eq!(code, Some(3), "{error}");
    assert!(
        error["reason"]
            .as_str()
            .unwrap()
            .contains("query does not take a layout file"),
        "{error}"
    );
    assert_eq!(error["operation"], "query");

    let state = directory.path().join("state.yaml");
    fs::write(&state, "kind: state\nround: 1\n").unwrap();
    let (code, report, _) = mechcore(&[os("verify"), state.as_os_str()]);
    assert_eq!(code, Some(1));
    assert!(
        report["error"]
            .as_str()
            .unwrap()
            .contains("verify does not take a state file"),
        "{report}"
    );
}

/// SQLite quoting, strings, comments, CTEs and windows survive SQL formatting.
#[test]
fn format_sql_preserves_sqlite_results_and_is_idempotent() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("fight.yaml");
    let sql = r#"-- SELECT and FROM here are a comment
with [values](n, [order]) as (values (1, 'FROM WHERE'), (2, 'a''b')) select n, [order], sum(n) over (order by n rows between unbounded preceding and current row) as total, hex(x'CAFE') as bytes, json_extract('{"SELECT":"FROM"}', '$.SELECT') as text from [values] where n between 1 and 2 order by n"#;
    let mut source: yaml_serde::Value = yaml_serde::from_str(
        "kind: fight\nsource: game\nseed: 7\nround: 1\nblue:\n  units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]\nred:\n  units: [{name: arclight, index: 0, position: {x: 0, y: -50}}]\noutcome:\n  blue: {core_damage: 0}\n  red: {core_damage: 0}\nticks: 1\nhash: 23:0000000000000000000000000000000000000000000000000000000000000000\n",
    ).unwrap();
    source["asserts"] =
        yaml_serde::to_value(serde_json::json!([{"sql": sql, "rows": []}])).unwrap();
    fs::write(
        &path,
        format!(
            "# SQL formatting control.\n{}",
            yaml_serde::to_string(&source).unwrap()
        ),
    )
    .unwrap();
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_mechcore"))
            .env(
                "MECHCORE_PROFILE",
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
            )
            .arg("format")
            .arg(&path)
            .arg("--write")
            .output()
            .unwrap()
    };
    let output = run();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let formatted = fs::read_to_string(&path).unwrap();
    assert!(formatted.starts_with("# SQL formatting control.\n"));
    let mut result: yaml_serde::Value = yaml_serde::from_str(&formatted).unwrap();
    let formatted_sql = result["asserts"][0]["sql"].as_str().unwrap().to_owned();
    assert!(formatted_sql.contains("\nSELECT"), "{formatted_sql}");
    assert!(formatted_sql.contains("-- SELECT and FROM here are a comment"));
    let connection = rusqlite::Connection::open_in_memory().unwrap();
    let rows = |query: &str| {
        let mut statement = connection.prepare(query).unwrap();
        let columns = statement.column_count();
        statement
            .query_map([], |row| {
                (0..columns)
                    .map(|column| row.get::<_, rusqlite::types::Value>(column))
                    .collect::<Result<Vec<_>, _>>()
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    assert_eq!(rows(sql), rows(&formatted_sql));
    result["asserts"][0]["sql"] = yaml_serde::Value::String(sql.to_owned());
    assert_eq!(result, source, "only SQL spelling changes");
    assert!(run().status.success());
    assert_eq!(fs::read_to_string(&path).unwrap(), formatted);

    result["asserts"][0]["sql"] = yaml_serde::Value::String("SELECT FROM".into());
    let invalid = yaml_serde::to_string(&result).unwrap();
    fs::write(&path, &invalid).unwrap();
    let refused = run();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("asserts[0].sql"));
    assert_eq!(fs::read_to_string(&path).unwrap(), invalid);
}

fn simple_arena_match(directory: &std::path::Path, extra_args: &[&str], out_name: &str) -> PathBuf {
    let bot = directory.join("simple_bot.py");
    if !bot.exists() {
        fs::write(
            &bot,
            r"import json
while True:
    try:
        line = input()
    except EOFError:
        break
    if not line.strip():
        continue
    msg = json.loads(line)
    if msg['method'] == 'initialize':
        print(json.dumps({'jsonrpc': '2.0', 'id': msg['id'], 'result': {'name': 'simple'}}), flush=True)
    elif msg['method'] == 'solve':
        p = msg['params']['problem']
        side = msg['params']['side']
        st = p['state']
        if st['round'] == 0:
            off = st[side]['offers'][0]
            acts = [{'type': 'choose_advance_team', 'index': 0, 'name': off['team'], 'specialist': off['specialist']}]
        else:
            offers = st.get('reinforce_offers') or []
            acts = [{'type': 'choose_reinforce_item', 'index': len(offers) - 1, 'name': offers[-1]['name']}] if offers else []
        print(json.dumps({'jsonrpc': '2.0', 'id': msg['id'], 'result': {'actions': acts}}), flush=True)
",
        )
        .unwrap();
    }
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mechcore"));
    cmd.env(
        "MECHCORE_PROFILE",
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
    )
    .current_dir(directory)
    .args([
        "arena",
        "new",
        "--blue",
        "python3 simple_bot.py",
        "--red",
        "python3 simple_bot.py",
    ])
    .args(extra_args);
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let path = directory.join(out_name);
    fs::write(&path, out.stdout).unwrap();
    path
}

fn verify_doc(path: &std::path::Path) -> (bool, serde_json::Value) {
    let out = Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .env(
            "MECHCORE_PROFILE",
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
        )
        .args(["verify", path.to_str().unwrap()])
        .output()
        .unwrap();
    let val = serde_json::from_slice(&out.stdout).unwrap();
    (out.status.success(), val)
}

#[test]
#[allow(clippy::too_many_lines)]
fn format_expanded_writes_mapping_loadout_and_round_trips_compact() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let directory = tempfile::tempdir().unwrap();
    let run_ok = |args: &[&str]| -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_mechcore"))
            .env(
                "MECHCORE_PROFILE",
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
            )
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    let assert_expanded_round_trip =
        |path: &std::path::Path, compact_text: &str, expect_pool: bool| {
            let expanded_yaml = run_ok(&["format", "--expanded", path.to_str().unwrap()]);
            assert!(
                expanded_yaml.contains("tech_loadout:\n    fortress: ["),
                "{expanded_yaml}"
            );
            assert!(!expanded_yaml.contains("tech_loadout: full"));
            assert_eq!(
                expanded_yaml.contains("round: 0\nreinforce_pool: ["),
                expect_pool,
                "{expanded_yaml}"
            );
            let expanded_path = path.with_extension("expanded.yaml");
            fs::write(&expanded_path, &expanded_yaml).unwrap();
            assert_eq!(
                run_ok(&["format", expanded_path.to_str().unwrap()]),
                compact_text
            );
        };

    let path = simple_arena_match(
        directory.path(),
        &[
            "--seed",
            "7",
            "--map",
            "1001",
            "--max-round",
            "1",
            "--no-reinforce",
        ],
        "match.yaml",
    );
    let compact_text = fs::read_to_string(&path).unwrap();
    assert!(!compact_text.contains("tech_loadout: full"));
    assert!(compact_text.contains("tech_loadout:\n    fortress: ["));
    assert_expanded_round_trip(&path, &compact_text, false);

    let full_path = simple_arena_match(
        directory.path(),
        &[
            "--seed",
            "7",
            "--map",
            "1001",
            "--max-round",
            "1",
            "--full-tech",
        ],
        "full.yaml",
    );
    let full_text = fs::read_to_string(&full_path).unwrap();
    assert!(full_text.contains("tech_loadout: full"));
    assert_expanded_round_trip(&full_path, &full_text, true);

    let layout = directory.path().join("layout.yaml");
    let compact_layout = "kind: layout\nround: 3\nblue:\n  units:\n  - {name: marksman, index: 0, position: {x: 0, y: -50}}\n  battle_skills:\n  - {name: orbital_bombardment, positions: [{x: 0, y: 120}]}\n  - {name: lightning_storm, positions: [{x: 30, y: 140}]}\nred:\n  units:\n  - {name: arclight, index: 0, position: {x: 0, y: -50}}\n";
    fs::write(&layout, compact_layout).unwrap();
    let expanded_layout = run_ok(&["format", "--expanded", layout.to_str().unwrap()]);
    assert_eq!(expanded_layout.matches("sub_effects:").count(), 2);
    let expanded_layout_path = directory.path().join("layout.expanded.yaml");
    fs::write(&expanded_layout_path, &expanded_layout).unwrap();
    assert_eq!(
        run_ok(&["format", expanded_layout_path.to_str().unwrap()]),
        compact_layout
    );

    let fight_yaml = run_ok(&["convert", layout.to_str().unwrap(), "--to", "fight"]);
    let fight_path = directory.path().join("fight.yaml");
    fs::write(&fight_path, &fight_yaml).unwrap();
    let expanded_fight = run_ok(&["format", "--expanded", fight_path.to_str().unwrap()]);
    assert_eq!(expanded_fight.matches("sub_effects:").count(), 2);
    let expanded_fight_path = directory.path().join("fight.expanded.yaml");
    fs::write(&expanded_fight_path, &expanded_fight).unwrap();
    assert_eq!(
        run_ok(&["format", expanded_fight_path.to_str().unwrap()]),
        fight_yaml
    );
    let verified = Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .env(
            "MECHCORE_PROFILE",
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
        )
        .args(["verify", expanded_fight_path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        verified.status.success(),
        "{}",
        String::from_utf8_lossy(&verified.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&verified.stdout).unwrap();
    assert_eq!(report["valid"], true);
}

#[test]
fn partial_and_opening_match_documents_verify() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let directory = tempfile::tempdir().unwrap();
    let full_path = simple_arena_match(
        directory.path(),
        &["--seed", "12345", "--map", "1011", "--max-round", "3"],
        "two_rounds.yaml",
    );
    let (ok, report) = verify_doc(&full_path);
    assert!(ok, "{report}");
    assert_eq!(report["valid"], true);
    assert_eq!(report["coverage"]["total"]["unequal"], 0);
    assert_eq!(report["coverage"]["total"]["unimplemented"], 0);

    let mut unchosen = mechcore_document::r#match::read(&fs::read(&full_path).unwrap())
        .unwrap()
        .unwrap();
    unchosen.has_opening = true;
    unchosen.result = None;
    unchosen.turns.clear();
    unchosen.blue.opening.choose = None;
    unchosen.red.opening.choose = None;
    let unchosen_path = directory.path().join("unchosen.yaml");
    fs::write(
        &unchosen_path,
        mechcore_document::r#match::canonical_yaml(&unchosen).unwrap(),
    )
    .unwrap();
    let (ok, r_unchosen) = verify_doc(&unchosen_path);
    assert!(ok, "{r_unchosen}");
    assert_eq!(r_unchosen["valid"], true);
    assert_eq!(r_unchosen["kind"], "match");
    assert_eq!(r_unchosen["map_id"], 1011);

    let mut suffix = mechcore_document::r#match::read(&fs::read(&full_path).unwrap())
        .unwrap()
        .unwrap();
    suffix.has_opening = false;
    suffix.blue.opening.choose = None;
    suffix.red.opening.choose = None;
    suffix.turns.retain(|turn| turn.round >= 2);
    let suffix_path = directory.path().join("suffix.yaml");
    fs::write(
        &suffix_path,
        mechcore_document::r#match::canonical_yaml(&suffix).unwrap(),
    )
    .unwrap();
    let (ok, r_suffix) = verify_doc(&suffix_path);
    assert!(ok, "{r_suffix}");
    assert_eq!(r_suffix["valid"], true);
    assert_eq!(r_suffix["reinforcement_rounds"], 1, "{r_suffix}");
}

#[test]
fn final_result_verifies_the_last_fight_without_a_next_state() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let directory = tempfile::tempdir().unwrap();
    let base_path = simple_arena_match(
        directory.path(),
        &["--seed", "12345", "--map", "1011", "--max-round", "1"],
        "base.yaml",
    );
    let mut weak = mechcore_document::r#match::read(&fs::read(&base_path).unwrap())
        .unwrap()
        .unwrap();
    weak.has_opening = false;
    weak.result = None;
    weak.turns.truncate(1);
    weak.turns[0].state.blue.reactor_core = 1;
    weak.turns[0].state.blue.units.truncate(1);
    let seed_path = directory.path().join("weak.yaml");
    fs::write(
        &seed_path,
        mechcore_document::r#match::canonical_yaml(&weak).unwrap(),
    )
    .unwrap();
    let loaded_out = Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .env(
            "MECHCORE_PROFILE",
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
        )
        .current_dir(directory.path())
        .args([
            "arena",
            "load",
            seed_path.to_str().unwrap(),
            "--round",
            "1",
            "--blue",
            "python3 simple_bot.py",
            "--red",
            "python3 simple_bot.py",
        ])
        .output()
        .unwrap();
    assert!(
        loaded_out.status.success(),
        "{}",
        String::from_utf8_lossy(&loaded_out.stderr)
    );
    let terminal_path = directory.path().join("terminal.yaml");
    fs::write(&terminal_path, &loaded_out.stdout).unwrap();
    let mut term = mechcore_document::r#match::read(&loaded_out.stdout)
        .unwrap()
        .unwrap();
    let result = term.result.as_ref().unwrap();
    assert_eq!(result.round, 1);
    assert!(result.blue.reactor_core <= 0);
    assert_eq!(result.winner, mechcore_document::r#match::Winner::Red);
    assert_eq!(verify_doc(&terminal_path).1["valid"], true);

    term.turns.pop();
    let yaml = mechcore_document::r#match::canonical_yaml(&term).unwrap();
    fs::write(&terminal_path, &yaml).unwrap();
    let (ok, report) = verify_doc(&terminal_path);
    assert!(ok, "{report}");
    assert_eq!(report["fights"]["rounds"][0]["result"], "equal", "{report}");
    let fmt_out = Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .env(
            "MECHCORE_PROFILE",
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
        )
        .args(["format", terminal_path.to_str().unwrap(), "--write"])
        .output()
        .unwrap();
    assert!(fmt_out.status.success());
    assert_eq!(fs::read_to_string(&terminal_path).unwrap(), yaml);

    term.result.as_mut().unwrap().blue.reactor_core -= 1;
    fs::write(
        &terminal_path,
        mechcore_document::r#match::canonical_yaml(&term).unwrap(),
    )
    .unwrap();
    let (ok, tampered) = verify_doc(&terminal_path);
    assert!(!ok);
    assert_eq!(tampered["valid"], false);
    assert_eq!(
        tampered["fights"]["rounds"][0]["differences"][0]["path"],
        "reactor_core"
    );
}

#[test]
fn removed_commands_are_refused_as_usage() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let directory = tempfile::tempdir().unwrap();
    let layout = directory.path().join("layout.yaml");
    fs::write(
        &layout,
        "kind: layout\nround: 1\nblue:\n  units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]\nred:\n  units: [{name: arclight, index: 0, position: {x: 0, y: -50}}]\n",
    )
    .unwrap();

    for bad in [
        &["preview", layout.to_str().unwrap()][..],
        &["shell"],
        &["game", "status"],
    ] {
        let refused = Command::new(env!("CARGO_BIN_EXE_mechcore"))
            .env(
                "MECHCORE_PROFILE",
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
            )
            .args(bad)
            .output()
            .unwrap();
        assert_eq!(refused.status.code(), Some(2));
    }
}
