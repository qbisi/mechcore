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

fn mechcore_with_store(store: &Path) -> Command {
    let mut cmd = mechcore_no_pack();
    cmd.env("MECHCORE_PACK_HOME", store);
    cmd.env_remove("MECHCORE_PACK_SOURCES");
    cmd
}

#[test]
#[allow(clippy::too_many_lines)]
fn pack_bundle_inspect_store_sources_and_mpack_overlays_work_end_to_end() {
    let tmp = TempDir::new().unwrap();
    let store = tmp.path().join("store");
    let ref_dir = reference_pack();
    let mpack_path = tmp.path().join("reference-1.0.0.mpack");
    let layout_path = tmp.path().join("ref.yaml");
    fs::write(&layout_path, REFERENCE_LAYOUT).unwrap();

    // 1. Missing logical reference in empty store fails closed (exit 2, no CWD fallback).
    let missing = mechcore_with_store(&store)
        .args(["--pack", "reference", "verify"])
        .arg(&layout_path)
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(2));
    let missing_err: Value = serde_json::from_slice(&missing.stderr).unwrap();
    assert_eq!(missing_err["kind"], "usage");

    // 2. Bundle reference pack directory -> .mpack and inspect it.
    let bundle_out = mechcore_with_store(&store)
        .args(["pack", "bundle"])
        .arg(&ref_dir)
        .arg("-o")
        .arg(&mpack_path)
        .output()
        .unwrap();
    assert!(
        bundle_out.status.success(),
        "{}",
        String::from_utf8_lossy(&bundle_out.stderr)
    );
    let bundle_json: Value = serde_json::from_slice(&bundle_out.stdout).unwrap();
    assert_eq!(bundle_json["schema"], "mechcore.pack-bundle");
    assert_eq!(bundle_json["id"], "reference");
    assert_eq!(bundle_json["version"], "1.0.0");
    let sha256 = bundle_json["sha256"].as_str().unwrap().to_owned();
    let fingerprint = bundle_json["fingerprint"].as_str().unwrap().to_owned();
    assert_eq!(sha256.len(), 64);
    assert_eq!(fingerprint.len(), 64);

    let inspect_out = mechcore_with_store(&store)
        .args(["pack", "inspect"])
        .arg(&mpack_path)
        .output()
        .unwrap();
    assert!(
        inspect_out.status.success(),
        "{}",
        String::from_utf8_lossy(&inspect_out.stderr)
    );
    let inspect_json: Value = serde_json::from_slice(&inspect_out.stdout).unwrap();
    assert_eq!(inspect_json["fingerprint"], fingerprint);
    assert_eq!(inspect_json["has_assets"], true);

    // 3. Direct `--pack <file.mpack>` verify works without installing into store.
    let direct_verify = mechcore_with_store(&store)
        .arg("--pack")
        .arg(&mpack_path)
        .arg("verify")
        .arg(&layout_path)
        .output()
        .unwrap();
    assert!(
        direct_verify.status.success(),
        "{}",
        String::from_utf8_lossy(&direct_verify.stderr)
    );

    // 4. Direct `pack add` with mismatched --sha256 is refused.
    let bad_sha = "0".repeat(64);
    let bad_install = mechcore_with_store(&store)
        .args(["pack", "add", "--sha256", &bad_sha])
        .arg(&mpack_path)
        .output()
        .unwrap();
    assert_eq!(bad_install.status.code(), Some(3));

    // 5. Static source registry (`file://.../index.json`): add, list, available, install.
    let mpack_url = format!("file://{}", mpack_path.display());
    let index_path = tmp.path().join("index.json");
    fs::write(
        &index_path,
        serde_json::to_string_pretty(&json!({
            "schema_version": 1,
            "generated_at": "2026-12-25T00:00:00Z",
            "packs": [{
                "id": "reference",
                "version": "1.0.0",
                "compat_build": "1.0.0",
                "kind": "pack",
                "capabilities": ["builtin_v1"],
                "fingerprint": fingerprint,
                "url": mpack_url,
                "sha256": sha256,
                "size_bytes": bundle_json["size_bytes"]
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    let index_url = format!("file://{}", index_path.display());

    let src_add = mechcore_with_store(&store)
        .args(["pack", "source", "add", "local-repo", &index_url])
        .output()
        .unwrap();
    assert!(
        src_add.status.success(),
        "{}",
        String::from_utf8_lossy(&src_add.stderr)
    );
    let src_add_json: Value = serde_json::from_slice(&src_add.stdout).unwrap();
    assert_eq!(src_add_json["source"]["cached"], true);
    assert_eq!(src_add_json["source"]["pack_count"], 1);

    let avail_before = mechcore_with_store(&store)
        .args(["pack", "list", "--available"])
        .output()
        .unwrap();
    assert!(avail_before.status.success());
    let avail_json: Value = serde_json::from_slice(&avail_before.stdout).unwrap();
    assert_eq!(avail_json["packs"][0]["id"], "reference");
    assert_eq!(avail_json["packs"][0]["installed"], false);

    // Add a second source offering the same pack -> multi-source ambiguity fails closed!
    let src_add_2 = mechcore_with_store(&store)
        .args(["pack", "source", "add", "mirror-repo", &index_url])
        .output()
        .unwrap();
    assert!(src_add_2.status.success());

    let ambiguous = mechcore_with_store(&store)
        .args(["pack", "add", "reference@1.0.0"])
        .output()
        .unwrap();
    assert_eq!(ambiguous.status.code(), Some(3));
    let amb_err: Value = serde_json::from_slice(&ambiguous.stderr).unwrap();
    assert!(
        amb_err["reason"]
            .as_str()
            .is_some_and(|r| r.contains("--source")),
        "{amb_err}"
    );

    // Disambiguate with --source local-repo -> verifies sha256 + fingerprint and installs!
    let install_out = mechcore_with_store(&store)
        .args(["pack", "add", "reference@1.0.0", "--source", "local-repo"])
        .output()
        .unwrap();
    assert!(
        install_out.status.success(),
        "{}",
        String::from_utf8_lossy(&install_out.stderr)
    );
    let install_json: Value = serde_json::from_slice(&install_out.stdout).unwrap();
    assert_eq!(install_json["pack"]["id"], "reference");
    assert_eq!(install_json["pack"]["source"], "source:local-repo");

    // 6. Now `--pack reference` (logical name) resolves from local Pack Store!
    let logical_verify = mechcore_with_store(&store)
        .args(["--pack", "reference", "verify"])
        .arg(&layout_path)
        .output()
        .unwrap();
    assert!(
        logical_verify.status.success(),
        "{}",
        String::from_utf8_lossy(&logical_verify.stderr)
    );

    // 7. Bundle & install a pure asset-only overlay .mpack and verify fingerprint stays identical.
    let asset_overlay_dir = tmp.path().join("hd_skin");
    fs::create_dir_all(asset_overlay_dir.join("assets/i18n")).unwrap();
    fs::write(
        asset_overlay_dir.join("pack.json"),
        r#"{"schema_version":1,"kind":"overlay","id":"hd-skin","version":"1.0.0","extends":"reference","assets_manifest":"assets/manifest.json"}"#,
    )
    .unwrap();
    fs::write(
        asset_overlay_dir.join("assets/manifest.json"),
        r#"{"schema_version":1,"i18n":{"en":"i18n/en.json"}}"#,
    )
    .unwrap();
    fs::write(
        asset_overlay_dir.join("assets/i18n/en.json"),
        r#"{"units":{"sniper":{"name":"Eagle Eye"}}}"#,
    )
    .unwrap();
    let overlay_mpack = tmp.path().join("hd-skin-1.0.0.mpack");
    let ov_bundle = mechcore_with_store(&store)
        .args(["pack", "bundle"])
        .arg(&asset_overlay_dir)
        .arg("-o")
        .arg(&overlay_mpack)
        .output()
        .unwrap();
    assert!(
        ov_bundle.status.success(),
        "{}",
        String::from_utf8_lossy(&ov_bundle.stderr)
    );
    let ov_install = mechcore_with_store(&store)
        .args(["pack", "add"])
        .arg(&overlay_mpack)
        .output()
        .unwrap();
    assert!(
        ov_install.status.success(),
        "{}",
        String::from_utf8_lossy(&ov_install.stderr)
    );

    // Run `rpc initialize` with logical base pack + logical asset-only overlay!
    let mut rpc = mechcore_with_store(&store)
        .args(["--pack", "reference", "--overlay", "hd-skin", "rpc"])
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
    }
    let rpc_out = rpc.wait_with_output().unwrap();
    assert!(
        rpc_out.status.success(),
        "{}",
        String::from_utf8_lossy(&rpc_out.stderr)
    );
    let init_reply: Value = serde_json::from_slice(&rpc_out.stdout).unwrap();
    assert_eq!(init_reply["result"]["pack"]["fingerprint"], fingerprint);

    // 8. `pack list` lists both base pack and overlay; `pack remove` removes them cleanly.
    let list_out = mechcore_with_store(&store)
        .args(["pack", "list"])
        .output()
        .unwrap();
    assert!(list_out.status.success());
    let list_json: Value = serde_json::from_slice(&list_out.stdout).unwrap();
    assert_eq!(list_json["packs"].as_array().unwrap().len(), 2);

    let rm_overlay = mechcore_with_store(&store)
        .args(["pack", "remove", "--overlay", "hd-skin@1.0.0"])
        .output()
        .unwrap();
    assert!(
        rm_overlay.status.success(),
        "{}",
        String::from_utf8_lossy(&rm_overlay.stderr)
    );
    let rm_pack = mechcore_with_store(&store)
        .args(["pack", "remove", "reference"])
        .output()
        .unwrap();
    assert!(
        rm_pack.status.success(),
        "{}",
        String::from_utf8_lossy(&rm_pack.stderr)
    );
    let rm_src = mechcore_with_store(&store)
        .args(["pack", "source", "remove", "mirror-repo"])
        .output()
        .unwrap();
    assert!(rm_src.status.success());
}
