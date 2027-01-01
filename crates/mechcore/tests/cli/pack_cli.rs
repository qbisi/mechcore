//! Integration tests for `--profile` / `MECHCORE_PROFILE` / `pack profile`,
//! standardized `--help` / `--version`, Pack Store, and locked GitHub inputs.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use serde_json::{Value, json};
use tempfile::TempDir;

fn reference_pack() -> PathBuf {
    static DIR: std::sync::OnceLock<TempDir> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let tmp = tempfile::tempdir().expect("tempdir");
        mechcore_modpack::testing::write_sandbox_dir(tmp.path()).expect("write sandbox dir");
        tmp
    })
    .path()
    .to_path_buf()
}

fn mechcore_with_store(store: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mechcore"));
    cmd.env_remove("MECHCORE_PROFILE");
    cmd.env("MECHCORE_PACK_HOME", store);
    cmd.env_remove("MECHCORE_PACK_SOURCES");
    cmd
}

const REFERENCE_LAYOUT: &str = "\
kind: layout
round: 1
seed: 42
sides:
  south:
    team: blue
    modifiers: [tactical_officer]
    techs:
      sniper: [long_barrel]
    units:
    - {name: sniper, index: 0, position: {x: 0, y: -50}, equipments: [range_optic]}
  north:
    team: red
    units:
    - {name: trooper, index: 0, position: {x: 5, y: -50}}
";

#[test]
fn help_and_version_work_without_any_profile() {
    let tmp = TempDir::new().unwrap();
    let store = tmp.path().join("empty-store");

    for args in [
        vec!["-h"],
        vec!["--help"],
        vec!["help"],
        vec!["help", "convert"],
        vec!["help", "pack", "profile"],
        vec!["convert", "--help"],
        vec!["pack", "--help"],
        vec!["pack", "profile", "-h"],
        vec!["pack", "update", "-h"],
        vec!["arena", "new", "--help"],
        vec!["--profile", "nonexistent", "convert", "--help"],
    ] {
        let out = mechcore_with_store(&store).args(&args).output().unwrap();
        assert!(
            out.status.success(),
            "expected exit 0 for {args:?}, stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(
            stdout.contains("USAGE:"),
            "missing USAGE for {args:?}: {stdout}"
        );
        assert!(out.stderr.is_empty(), "unexpected stderr for {args:?}");
    }

    for flag in ["-V", "--version"] {
        let out = mechcore_with_store(&store).arg(flag).output().unwrap();
        assert!(out.status.success());
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert_eq!(stdout, format!("mechcore {}\n", env!("CARGO_PKG_VERSION")));
    }

    // Unknown command prints human-friendly usage on stderr and exits 2.
    let unknown = mechcore_with_store(&store)
        .arg("nonexistent-command")
        .output()
        .unwrap();
    assert_eq!(unknown.status.code(), Some(2));
    assert_eq!(unknown.stdout, b"");
    let stderr = String::from_utf8(unknown.stderr).unwrap();
    assert!(stderr.contains("unknown command"), "{stderr}");
    assert!(stderr.contains("USAGE:"), "{stderr}");
}

fn seed_default_snapshot(store: &Path) {
    let dir = store.join("cache/github");
    fs::create_dir_all(&dir).unwrap();
    let zip = dir.join("fixture.zip");
    mechcore_modpack::testing::write_test_zip(
        &zip,
        &[("mechcore-master/packs/mechabellum", &reference_pack())],
    );
    let sha = format!(
        "{:x}",
        <sha2::Sha256 as sha2::Digest>::digest(fs::read(&zip).unwrap())
    );
    fs::rename(zip, dir.join(format!("{sha}.zip"))).unwrap();
    fs::write(
        store.join("packs.lock"),
        json!({"version":1,"inputs":{"github:qbisi/mechcore":{"sha256":sha,"rev":"a".repeat(40)}}})
            .to_string(),
    )
    .unwrap();
}

#[test]
fn default_github_profile_uses_locked_zip_and_preserves_symbolic_references() {
    let tmp = TempDir::new().unwrap();
    let store = tmp.path();
    seed_default_snapshot(store);
    let raw = "github:qbisi/mechcore#packs/mechabellum";
    let lock = fs::read(store.join("packs.lock")).unwrap();
    let layout = store.join("ref.yaml");
    fs::write(&layout, REFERENCE_LAYOUT).unwrap();
    let profile = store.join("profile.json");
    fs::write(
        &profile,
        json!({"schema_version":1,"base":raw,"overlays":[]}).to_string(),
    )
    .unwrap();
    for args in [
        vec!["verify", layout.to_str().unwrap()],
        vec!["pack", "inspect", raw],
        vec!["pack", "add", raw],
        vec!["pack", "profile", "show"],
        vec!["pack", "profile", "set", "locked", "--base", raw],
        vec!["--profile", "locked", "verify", layout.to_str().unwrap()],
        vec![
            "--profile",
            profile.to_str().unwrap(),
            "verify",
            layout.to_str().unwrap(),
        ],
    ] {
        let out = mechcore_with_store(store).args(&args).output().unwrap();
        assert!(
            out.status.success(),
            "{args:?} {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let saved: Value =
        serde_json::from_slice(&fs::read(store.join("profiles/locked.json")).unwrap()).unwrap();
    assert_eq!(saved["base"], raw);
    assert_eq!(fs::read(store.join("packs.lock")).unwrap(), lock);
    fs::write(store.join("packs.lock"), "{}").unwrap();
    let invalid = mechcore_with_store(store)
        .arg("verify")
        .arg(&layout)
        .output()
        .unwrap();
    assert_eq!(invalid.status.code(), Some(3));
    let explicit = mechcore_with_store(store)
        .env("MECHCORE_PROFILE", reference_pack())
        .arg("verify")
        .arg(&layout)
        .output()
        .unwrap();
    assert!(explicit.status.success());
}

#[test]
#[allow(clippy::too_many_lines)]
fn reference_profile_works_end_to_end_across_verify_convert_format_diff_query_and_rpc() {
    let tmp = TempDir::new().unwrap();
    let store = tmp.path().join("store");
    let layout = tmp.path().join("ref.yaml");
    let fight_path = tmp.path().join("fight.yaml");
    let mcfr_path = tmp.path().join("fight.mcfr");
    fs::write(&layout, REFERENCE_LAYOUT).unwrap();
    let pack = reference_pack();

    // 1. verify with --profile=<path> before subcommand
    let verified = mechcore_with_store(&store)
        .arg(format!("--profile={}", pack.display()))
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

    // 2. format with --profile after subcommand
    let formatted = mechcore_with_store(&store)
        .args(["format", "--profile"])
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

    // 3. convert layout -> fight -> verify fight via MECHCORE_PROFILE
    let converted = mechcore_with_store(&store)
        .arg("--profile")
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
    let fight_verified = mechcore_with_store(&store)
        .env("MECHCORE_PROFILE", &pack)
        .args(["verify"])
        .arg(&fight_path)
        .output()
        .unwrap();
    assert!(
        fight_verified.status.success(),
        "{}",
        String::from_utf8_lossy(&fight_verified.stderr)
    );

    // 4. convert layout -> mcfr, diff mcfr, query mcfr without requiring a profile
    let mcfr = mechcore_with_store(&store)
        .arg("--profile")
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
    let mcfr_diff = mechcore_with_store(&store)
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
    let mcfr_query = mechcore_with_store(&store)
        .args(["query"])
        .arg(&mcfr_path)
        .args(["--no-cache", "--sql=SELECT count(*) FROM units"])
        .output()
        .unwrap();
    assert!(
        mcfr_query.status.success(),
        "{}",
        String::from_utf8_lossy(&mcfr_query.stderr)
    );

    // 5. rpc initialize + rules with a standalone declarative *.profile.json
    let overlay = tmp.path().join("fast_sniper");
    fs::create_dir_all(overlay.join("rules/entities/units")).unwrap();
    fs::write(
        overlay.join("pack.yaml"),
        "schema_version: 2\nkind: overlay\nid: fast-sniper\nversion: \"1.0.0\"\nextends: reference\nrules_dir: rules\n",
    )
    .unwrap();
    fs::write(
        overlay.join("rules/entities/units/sniper.yaml"),
        "max_life: 2500\n",
    )
    .unwrap();
    let profile_file = tmp.path().join("custom.profile.json");
    fs::write(
        &profile_file,
        serde_json::to_string_pretty(&json!({
            "schema_version": 1,
            "base": pack.canonicalize().unwrap().display().to_string(),
            "overlays": ["./fast_sniper"]
        }))
        .unwrap(),
    )
    .unwrap();

    let mut rpc = mechcore_with_store(&store)
        .arg("--profile")
        .arg(&profile_file)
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
            json!({"jsonrpc":"2.0","id":2,"method":"rules","params":{}})
        )
        .unwrap();
        writeln!(
            stdin,
            "{}",
            json!({"jsonrpc":"2.0","id":3,"method":"catalog","params":{}})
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
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["result"]["game_build"], "1.0.0");
    let pack_obj = lines[0]["result"]["pack"].as_object().unwrap();
    let mut pack_keys: Vec<&str> = pack_obj.keys().map(String::as_str).collect();
    pack_keys.sort_unstable();
    assert_eq!(
        pack_keys,
        ["fingerprint", "id", "schema_version", "version"]
    );
    assert_eq!(pack_obj["id"], "reference");
    assert_eq!(pack_obj["schema_version"], 2);
    assert_eq!(lines[1]["result"]["schema_version"], 2);
    assert_eq!(lines[1]["result"]["build"], "1.0.0");
    assert_eq!(lines[1]["result"]["units"]["sniper"]["max_life"], 2500);
    assert_eq!(lines[2]["error"]["code"], -32601);
}

#[test]
fn solve_with_reference_profile_propagates_env_and_supports_text_format() {
    let tmp = TempDir::new().unwrap();
    let store = tmp.path().join("store");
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
        r#"import json, os, sys
assert os.environ.get("MECHCORE_PROFILE"), "MECHCORE_PROFILE was not propagated"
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

    let out = mechcore_with_store(&store)
        .arg("--profile")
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

    let text_out = mechcore_with_store(&store)
        .arg("--profile")
        .arg(&pack)
        .args([
            "solve",
            state_path.to_str().unwrap(),
            "--side=blue",
            "--bot",
            &format!("exec python3 {}", bot_path.display()),
            "--format=text",
        ])
        .output()
        .unwrap();
    assert!(
        text_out.status.success(),
        "{}",
        String::from_utf8_lossy(&text_out.stderr)
    );
    let text = String::from_utf8(text_out.stdout).unwrap();
    assert!(text.contains("bot=ref-bot side=blue round=1"), "{text}");
    assert!(text.contains("sniper"), "{text}");
}

#[test]
#[allow(clippy::too_many_lines)]
fn pack_zip_inspect_store_sources_and_profiles_work_end_to_end() {
    let tmp = TempDir::new().unwrap();
    let store = tmp.path().join("store");
    let ref_dir = reference_pack();
    let zip_path = tmp.path().join("reference-1.0.0.zip");
    let layout_path = tmp.path().join("ref.yaml");
    fs::write(&layout_path, REFERENCE_LAYOUT).unwrap();

    // 1. Missing logical reference in empty store fails closed (exit 2, no CWD fallback).
    let missing = mechcore_with_store(&store)
        .args(["--profile", "reference", "verify"])
        .arg(&layout_path)
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(2));
    let missing_err: Value = serde_json::from_slice(&missing.stderr).unwrap();
    assert_eq!(missing_err["kind"], "usage");

    // 2. Inspect a pack inside a GitHub-style repository ZIP.
    mechcore_modpack::testing::write_test_zip(
        &zip_path,
        &[
            ("mechpacks-main/packs/sandbox", &ref_dir),
            ("mechpacks-main/tests/unrelated", &ref_dir),
        ],
    );
    let bytes = fs::read(&zip_path).unwrap();
    let sha256 = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(&bytes));
    let fingerprint = mechcore_modpack::ModPack::load(&ref_dir)
        .unwrap()
        .fingerprint;
    let zip_path = format!("{}#packs/sandbox", zip_path.display());
    let inspect_out = mechcore_with_store(&store)
        .args(["pack", "inspect"])
        .arg(&zip_path)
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

    // 3. Direct `--profile <file.zip>` verify works without installing into store.
    let direct_verify = mechcore_with_store(&store)
        .arg("--profile")
        .arg(&zip_path)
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
        .arg(&zip_path)
        .output()
        .unwrap();
    assert_eq!(bad_install.status.code(), Some(3));

    // 5. Static source registry (`file://.../index.json`): add, list, available, install.
    let zip_url = format!("file://{zip_path}");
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
                "capabilities": ["builtin_v2"],
                "fingerprint": fingerprint,
                "url": zip_url,
                "sha256": sha256,
                "size_bytes": bytes.len()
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

    // Multi-source ambiguity fails closed.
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

    // Disambiguate with --source local-repo.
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

    // 6. Direct `--profile reference` resolves the installed pack from Pack Store.
    let logical_verify = mechcore_with_store(&store)
        .args(["--profile", "reference", "verify"])
        .arg(&layout_path)
        .output()
        .unwrap();
    assert!(
        logical_verify.status.success(),
        "{}",
        String::from_utf8_lossy(&logical_verify.stderr)
    );

    // 7. Install a pure asset-only overlay .zip.
    let asset_overlay_dir = tmp.path().join("hd_skin");
    fs::create_dir_all(asset_overlay_dir.join("assets/i18n")).unwrap();
    fs::write(
        asset_overlay_dir.join("pack.yaml"),
        "schema_version: 2\nkind: overlay\nid: hd-skin\nversion: \"1.0.0\"\nextends: reference\nassets_manifest: assets/manifest.yaml\n",
    )
    .unwrap();
    fs::write(
        asset_overlay_dir.join("assets/manifest.yaml"),
        "schema_version: 1\ni18n:\n  en: i18n/en.yaml\n",
    )
    .unwrap();
    fs::write(
        asset_overlay_dir.join("assets/i18n/en.yaml"),
        "units:\n  sniper:\n    name: Eagle Eye\n",
    )
    .unwrap();
    let overlay_zip = tmp.path().join("hd-skin-1.0.0.zip");
    mechcore_modpack::testing::write_test_zip(&overlay_zip, &[("", &asset_overlay_dir)]);
    let ov_install = mechcore_with_store(&store)
        .args(["pack", "add"])
        .arg(&overlay_zip)
        .output()
        .unwrap();
    assert!(ov_install.status.success());

    // 8. Create a named declarative profile combining `reference` + `hd-skin`,
    //    inspect it, activate it with `pack profile use`, and run `rpc` & `verify`
    //    WITHOUT passing `--profile` or `MECHCORE_PROFILE`!
    let prof_set = mechcore_with_store(&store)
        .args([
            "pack",
            "profile",
            "set",
            "ref-hd",
            "--base",
            "reference",
            "--overlay",
            "hd-skin",
        ])
        .output()
        .unwrap();
    assert!(
        prof_set.status.success(),
        "{}",
        String::from_utf8_lossy(&prof_set.stderr)
    );
    let prof_set_json: Value = serde_json::from_slice(&prof_set.stdout).unwrap();
    assert_eq!(prof_set_json["schema"], "mechcore.pack-profile");
    assert_eq!(prof_set_json["profile"]["name"], "ref-hd");
    assert_eq!(prof_set_json["pack_info"]["fingerprint"], fingerprint);
    assert_eq!(prof_set_json["has_assets"], true);

    let prof_use = mechcore_with_store(&store)
        .args(["pack", "profile", "use", "ref-hd"])
        .output()
        .unwrap();
    assert!(
        prof_use.status.success(),
        "{}",
        String::from_utf8_lossy(&prof_use.stderr)
    );
    let prof_use_json: Value = serde_json::from_slice(&prof_use.stdout).unwrap();
    assert_eq!(prof_use_json["active"], "ref-hd");

    let prof_list = mechcore_with_store(&store)
        .args(["pack", "profile", "list"])
        .output()
        .unwrap();
    assert!(prof_list.status.success());
    let prof_list_json: Value = serde_json::from_slice(&prof_list.stdout).unwrap();
    assert_eq!(prof_list_json["active"], "ref-hd");
    assert_eq!(prof_list_json["profiles"][0]["active"], true);

    // Decoy directory in CWD sharing the active profile's name must NOT hijack
    // `pack profile show` (with no operand) or implicit profile resolution.
    let decoy_cwd = tmp.path().join("decoy-cwd");
    fs::create_dir_all(decoy_cwd.join("ref-hd")).unwrap();
    let prof_show = mechcore_with_store(&store)
        .current_dir(&decoy_cwd)
        .args(["pack", "profile", "show"])
        .output()
        .unwrap();
    assert!(
        prof_show.status.success(),
        "{}",
        String::from_utf8_lossy(&prof_show.stderr)
    );
    let prof_show_json: Value = serde_json::from_slice(&prof_show.stdout).unwrap();
    assert_eq!(prof_show_json["pack_info"]["fingerprint"], fingerprint);
    assert_eq!(prof_show_json["overlays"].as_array().unwrap().len(), 1);

    // Implicit active-profile works with zero --profile flag and zero MECHCORE_PROFILE!
    let active_verify = mechcore_with_store(&store)
        .arg("verify")
        .arg(&layout_path)
        .output()
        .unwrap();
    assert!(
        active_verify.status.success(),
        "{}",
        String::from_utf8_lossy(&active_verify.stderr)
    );

    let mut rpc = mechcore_with_store(&store)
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
    }
    let rpc_out = rpc.wait_with_output().unwrap();
    assert!(
        rpc_out.status.success(),
        "{}",
        String::from_utf8_lossy(&rpc_out.stderr)
    );
    let init_reply: Value = serde_json::from_slice(&rpc_out.stdout).unwrap();
    assert_eq!(init_reply["result"]["pack"]["fingerprint"], fingerprint);

    // Removing the active profile clears `active-profile` cleanly.
    let rm_prof = mechcore_with_store(&store)
        .args(["pack", "profile", "remove", "ref-hd"])
        .output()
        .unwrap();
    assert!(rm_prof.status.success());
    let rm_prof_json: Value = serde_json::from_slice(&rm_prof.stdout).unwrap();
    assert_eq!(rm_prof_json["cleared_active"], true);

    // Clearing the active profile restores the locked CLI default.
    seed_default_snapshot(&store);
    let after_clear = mechcore_with_store(&store)
        .arg("verify")
        .arg(&layout_path)
        .output()
        .unwrap();
    assert!(after_clear.status.success());

    // 9. `pack list` & `pack remove` clean up base pack, overlay, and source.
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
    assert!(rm_overlay.status.success());
    let rm_pack = mechcore_with_store(&store)
        .args(["pack", "remove", "reference"])
        .output()
        .unwrap();
    assert!(rm_pack.status.success());
    let rm_src = mechcore_with_store(&store)
        .args(["pack", "source", "remove", "mirror-repo"])
        .output()
        .unwrap();
    assert!(rm_src.status.success());
}
