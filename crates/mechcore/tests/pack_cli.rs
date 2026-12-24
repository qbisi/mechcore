//! Integration tests for explicit `--pack` / `--overlay` / `MECHCORE_PACK`
//! CLI injection and Option A strict missing-pack rejection.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use serde_json::{Value, json};
use tempfile::TempDir;

fn reference_pack() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference")
}

fn mechcore_no_pack() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mechcore"));
    cmd.env_remove("MECHCORE_PACK");
    cmd
}

const REFERENCE_LAYOUT: &str = "\
kind: layout
round: 1
seed: 42
blue:
  officers: [supply_officer]
  techs:
    sniper: [long_barrel]
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -50}, equipments: [range_optic]}
red:
  units:
  - {name: trooper, index: 0, position: {x: 5, y: -50}}
";

#[test]
fn pack_dependent_commands_refuse_missing_pack_without_cwd_fallback() {
    let tmp = TempDir::new().unwrap();
    let layout = tmp.path().join("ref.yaml");
    fs::write(&layout, REFERENCE_LAYOUT).unwrap();

    for args in [
        vec!["verify", layout.to_str().unwrap()],
        vec!["format", layout.to_str().unwrap()],
        vec!["migrate", layout.to_str().unwrap()],
        vec!["convert", layout.to_str().unwrap(), "--to", "fight"],
        vec!["diff", layout.to_str().unwrap(), layout.to_str().unwrap()],
        vec!["rpc"],
    ] {
        let out = mechcore_no_pack().args(&args).output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(2),
            "expected usage exit 2 for {args:?}, got stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let err: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(err["kind"], "usage");
        assert!(
            err["reason"]
                .as_str()
                .is_some_and(|r| r.contains("--pack") && r.contains("MECHCORE_PACK")),
            "unexpected reason for {args:?}: {err}"
        );
    }

    // --overlay without --pack / MECHCORE_PACK also fails with exit code 2.
    let out = mechcore_no_pack()
        .args([
            "--overlay",
            "some_overlay",
            "verify",
            layout.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[test]
#[allow(clippy::too_many_lines)]
fn reference_pack_works_end_to_end_across_verify_convert_format_diff_query_and_rpc() {
    let tmp = TempDir::new().unwrap();
    let layout = tmp.path().join("ref.yaml");
    let fight_path = tmp.path().join("fight.yaml");
    let mcfr_path = tmp.path().join("fight.mcfr");
    fs::write(&layout, REFERENCE_LAYOUT).unwrap();
    let pack = reference_pack();

    // 1. verify with --pack before subcommand
    let verified = mechcore_no_pack()
        .arg("--pack")
        .arg(&pack)
        .args(["verify"])
        .arg(&layout)
        .output()
        .unwrap();
    assert!(
        verified.status.success(),
        "{}",
        String::from_utf8_lossy(&verified.stderr)
    );
    let report: Value = serde_json::from_slice(&verified.stdout).unwrap();
    assert_eq!(report["valid"], true);
    assert_eq!(report["kind"], "layout");

    // 2. format with --pack after subcommand
    let formatted = mechcore_no_pack()
        .args(["format", "--pack"])
        .arg(&pack)
        .arg(&layout)
        .output()
        .unwrap();
    assert!(
        formatted.status.success(),
        "{}",
        String::from_utf8_lossy(&formatted.stderr)
    );
    let formatted_text = String::from_utf8(formatted.stdout).unwrap();
    assert!(formatted_text.contains("kind: layout"), "{formatted_text}");
    assert!(formatted_text.contains("name: sniper"), "{formatted_text}");
    assert!(formatted_text.contains("name: trooper"), "{formatted_text}");

    // 3. convert layout -> fight -> verify fight
    let converted = mechcore_no_pack()
        .arg("--pack")
        .arg(&pack)
        .args(["convert"])
        .arg(&layout)
        .args(["--to", "fight"])
        .arg(&fight_path)
        .output()
        .unwrap();
    assert!(
        converted.status.success(),
        "{}",
        String::from_utf8_lossy(&converted.stderr)
    );
    let fight_verified = mechcore_no_pack()
        .env("MECHCORE_PACK", &pack)
        .args(["verify"])
        .arg(&fight_path)
        .output()
        .unwrap();
    assert!(
        fight_verified.status.success(),
        "{}",
        String::from_utf8_lossy(&fight_verified.stderr)
    );

    // 4. convert layout -> mcfr, verify mcfr, diff mcfr, query mcfr with --pack
    let mcfr = mechcore_no_pack()
        .arg("--pack")
        .arg(&pack)
        .args(["convert"])
        .arg(&layout)
        .args(["--to", "mcfr"])
        .arg(&mcfr_path)
        .output()
        .unwrap();
    assert!(
        mcfr.status.success(),
        "{}",
        String::from_utf8_lossy(&mcfr.stderr)
    );
    let mcfr_diff = mechcore_no_pack()
        .args(["diff"])
        .arg(&mcfr_path)
        .arg(&mcfr_path)
        .output()
        .unwrap();
    assert!(
        mcfr_diff.status.success(),
        "{}",
        String::from_utf8_lossy(&mcfr_diff.stderr)
    );
    let mcfr_query = mechcore_no_pack()
        .args(["query"])
        .arg(&mcfr_path)
        .args(["--no-cache", "--sql", "SELECT count(*) FROM units"])
        .output()
        .unwrap();
    assert!(
        mcfr_query.status.success(),
        "{}",
        String::from_utf8_lossy(&mcfr_query.stderr)
    );

    // 5. rpc initialize + catalog with --overlay
    let overlay = tmp.path().join("fast_sniper");
    fs::create_dir_all(overlay.join("data")).unwrap();
    fs::write(
        overlay.join("pack.json"),
        r#"{"schema_version":1,"kind":"overlay","id":"fast-sniper","version":"1.0.0","extends":"reference","data_dir":"data"}"#,
    )
    .unwrap();
    fs::write(
        overlay.join("data/units.json"),
        r#"{"units":{"sniper":{"max_life":2500}}}"#,
    )
    .unwrap();

    let mut rpc = mechcore_no_pack()
        .arg("--pack")
        .arg(&pack)
        .arg("--overlay")
        .arg(&overlay)
        .arg("rpc")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = rpc.stdin.take().unwrap();
        writeln!(
            stdin,
            "{}",
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}})
        )
        .unwrap();
        writeln!(
            stdin,
            "{}",
            json!({"jsonrpc":"2.0","id":2,"method":"catalog","params":{}})
        )
        .unwrap();
    }
    let out = rpc.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let lines: Vec<Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["result"]["game_build"], "1.0.0");
    assert_eq!(lines[0]["result"]["pack"]["id"], "reference");
    assert_eq!(lines[1]["result"]["build"], "1.0.0");
    assert_eq!(lines[1]["result"]["units"]["sniper"]["max_life"], 2500);
}

#[test]
fn solve_with_reference_pack_serializes_actions_inside_catalog_scope() {
    let tmp = TempDir::new().unwrap();
    let pack = reference_pack();
    let state_path = tmp.path().join("state.yaml");
    fs::write(
        &state_path,
        r"kind: state
build: 1.0.0
round: 1
seed: 42
blue:
  reactor_core: 2000
  supply: 500
  unlocked_units: [trooper, sniper]
  next_index: {unit: 1, contraption: 0}
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -50}, source: legacy}
red:
  reactor_core: 2000
  supply: 500
  unlocked_units: [trooper, sniper]
  next_index: {unit: 1, contraption: 0}
  units:
  - {name: trooper, index: 0, position: {x: 5, y: -50}, source: legacy}
",
    )
    .unwrap();
    let bot_path = tmp.path().join("bot.py");
    fs::write(
        &bot_path,
        r#"import json, sys
for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    if msg["method"] == "initialize":
        print(json.dumps({"jsonrpc": "2.0", "id": msg["id"], "result": {"name": "ref-bot"}}), flush=True)
    elif msg["method"] == "solve":
        print(json.dumps({"jsonrpc": "2.0", "id": msg["id"], "result": {"actions": [{"type": "buy_unit", "name": "sniper", "position": {"x": 40, "y": -50}}]}}), flush=True)
"#,
    )
    .unwrap();

    let out = mechcore_no_pack()
        .arg("--pack")
        .arg(&pack)
        .args([
            "solve",
            state_path.to_str().unwrap(),
            "--side",
            "blue",
            "--bot",
            &format!("exec python3 {}", bot_path.display()),
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(reply["actions"][0]["type"], "buy_unit");
    assert_eq!(reply["actions"][0]["name"], "sniper");
}
