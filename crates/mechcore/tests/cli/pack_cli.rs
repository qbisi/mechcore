//! Integration tests for `ModPack` v3 CLI management (`pack add/remove/update/list/inspect`),
//! ephemeral `--pack` / `--mode` / `--override-input`, child bot closure propagation,
//! and standardized `--help` / `--version`.

use std::{
    fmt::Write as _,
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

fn mechcore_with_home(home: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mechcore"));
    cmd.env_remove("MECHCORE_PACK");
    cmd.env_remove("MECHCORE_MODE");
    cmd.env_remove("MECHCORE_EXEC_CLOSURE");
    cmd.env("MECHCORE_PACK_HOME", home);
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
fn help_and_version_work_without_initializing_pack_home() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("empty-home");

    for args in [
        vec!["-h"],
        vec!["--help"],
        vec!["help"],
        vec!["help", "convert"],
        vec!["help", "pack"],
        vec!["help", "pack", "add"],
        vec!["help", "pack", "remove"],
        vec!["help", "pack", "update"],
        vec!["help", "pack", "list"],
        vec!["help", "pack", "inspect"],
        vec!["convert", "--help"],
        vec!["pack", "--help"],
        vec!["arena", "new", "--help"],
        vec!["--pack", "nonexistent", "convert", "--help"],
    ] {
        let out = mechcore_with_home(&home).args(&args).output().unwrap();
        assert!(
            out.status.success(),
            "expected exit 0 for {args:?}, stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(stdout.contains("USAGE:"), "missing USAGE for {args:?}");
        assert!(out.stderr.is_empty(), "unexpected stderr for {args:?}");
    }
    assert!(!home.exists(), "help must not create pack_home");

    for flag in ["-V", "--version"] {
        let out = mechcore_with_home(&home).arg(flag).output().unwrap();
        assert!(out.status.success());
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            format!("mechcore {}\n", env!("CARGO_PKG_VERSION"))
        );
    }

    // Legacy `pack profile` and `pack source` subcommands are rejected as usage errors (exit 2).
    for legacy in [
        vec!["pack", "profile", "list"],
        vec!["pack", "source", "list"],
        vec!["--pack", "./foo", "pack", "list"],
        vec!["--mode", "standard", "pack", "list"],
    ] {
        let out = mechcore_with_home(&home).args(&legacy).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{legacy:?}");
    }
}

#[test]
fn offline_list_inspect_and_ephemeral_pack_run_without_touching_pack_home() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let layout = tmp.path().join("ref.yaml");
    let fight_path = tmp.path().join("fight.yaml");
    let mcfr_path = tmp.path().join("fight.mcfr");
    fs::write(&layout, REFERENCE_LAYOUT).unwrap();

    let list0 = mechcore_with_home(&home)
        .args(["pack", "list"])
        .output()
        .unwrap();
    assert!(
        list0.status.success(),
        "{}",
        String::from_utf8_lossy(&list0.stderr)
    );
    let list0_json: Value = serde_json::from_slice(&list0.stdout).unwrap();
    assert_eq!(list0_json["schema"], "mechcore.pack-list");
    assert_eq!(list0_json["packs"], json!([]));
    assert!(!home.join("packs.lock").exists());

    let pack = reference_pack();
    let insp = mechcore_with_home(&home)
        .args(["pack", "inspect"])
        .arg(&pack)
        .output()
        .unwrap();
    assert!(
        insp.status.success(),
        "{}",
        String::from_utf8_lossy(&insp.stderr)
    );
    let insp_json: Value = serde_json::from_slice(&insp.stdout).unwrap();
    assert_eq!(insp_json["schema_version"], 3);
    assert_eq!(insp_json["id"], "reference");
    assert_eq!(insp_json["compat_build"], "1.0.0");
    assert_eq!(insp_json["modes"], json!(["standard"]));
    assert!(!home.exists());

    let verified = mechcore_with_home(&home)
        .arg(format!("--pack={}", pack.display()))
        .arg("verify")
        .arg(&layout)
        .output()
        .unwrap();
    assert!(
        verified.status.success(),
        "{}",
        String::from_utf8_lossy(&verified.stderr)
    );
    assert!(!home.exists());

    let conv_fight = mechcore_with_home(&home)
        .args(["convert", "--to", "fight"])
        .arg("--pack")
        .arg(&pack)
        .arg(&layout)
        .arg(&fight_path)
        .output()
        .unwrap();
    assert!(
        conv_fight.status.success(),
        "{}",
        String::from_utf8_lossy(&conv_fight.stderr)
    );

    let conv_mcfr = mechcore_with_home(&home)
        .arg("--pack")
        .arg(&pack)
        .args(["convert", "--to", "mcfr"])
        .arg(&layout)
        .arg(&mcfr_path)
        .output()
        .unwrap();
    assert!(
        conv_mcfr.status.success(),
        "{}",
        String::from_utf8_lossy(&conv_mcfr.stderr)
    );

    let query_out = mechcore_with_home(&home)
        .args(["query", "--sql", "SELECT count(*) FROM fight"])
        .arg(&mcfr_path)
        .output()
        .unwrap();
    assert!(
        query_out.status.success(),
        "{}",
        String::from_utf8_lossy(&query_out.stderr)
    );
    assert!(!home.exists());
}

#[test]
fn pack_add_zip_bare_id_disambiguation_list_tree_and_remove_last_root() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let layout = tmp.path().join("ref.yaml");
    fs::write(&layout, REFERENCE_LAYOUT).unwrap();

    let pack = reference_pack();
    let repo_zip = tmp.path().join("repo.zip");
    mechcore_modpack::testing::write_test_zip(&repo_zip, &[("repo-main/mods/sandbox", &pack)]);
    let zip_target = format!("{}#mods/sandbox", repo_zip.display());

    let added = mechcore_with_home(&home)
        .args(["pack", "add", &zip_target])
        .output()
        .unwrap();
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    let added_json: Value = serde_json::from_slice(&added.stdout).unwrap();
    assert_eq!(added_json["id"], "reference");
    assert_eq!(added_json["action"], "added");
    let installed_dir = home.join("packs").join("reference");
    assert!(installed_dir.join("pack.yaml").is_file());
    assert!(home.join("packs.lock").is_file());

    // Delete source ZIP -> installed snapshot still works offline with zero flags.
    fs::remove_file(&repo_zip).unwrap();
    let verify_installed = mechcore_with_home(&home)
        .arg("verify")
        .arg(&layout)
        .output()
        .unwrap();
    assert!(
        verify_installed.status.success(),
        "{}",
        String::from_utf8_lossy(&verify_installed.stderr)
    );

    let list_tree = mechcore_with_home(&home)
        .args(["pack", "list", "--tree", "--format", "text"])
        .output()
        .unwrap();
    assert!(list_tree.status.success());
    let tree_text = String::from_utf8(list_tree.stdout).unwrap();
    assert!(
        tree_text.contains("reference [explicit] (local)"),
        "{tree_text}"
    );

    // Bare ID resolves installed pack, NOT a same-named directory in CWD.
    let cwd = tmp.path().join("workdir");
    fs::create_dir_all(cwd.join("reference")).unwrap();
    fs::write(cwd.join("reference/pack.yaml"), "invalid: [").unwrap();
    let bare_ok = mechcore_with_home(&home)
        .current_dir(&cwd)
        .args(["--pack", "reference", "verify"])
        .arg(&layout)
        .output()
        .unwrap();
    assert!(
        bare_ok.status.success(),
        "bare ID must read installed pack, not ./reference"
    );

    let local_err = mechcore_with_home(&home)
        .current_dir(&cwd)
        .args(["--pack", "./reference", "verify"])
        .arg(&layout)
        .output()
        .unwrap();
    assert!(!local_err.status.success());

    // Remove last root -> empty lock stays empty.
    let removed = mechcore_with_home(&home)
        .args(["pack", "remove", "reference"])
        .output()
        .unwrap();
    assert!(
        removed.status.success(),
        "{}",
        String::from_utf8_lossy(&removed.stderr)
    );
    let removed_json: Value = serde_json::from_slice(&removed.stdout).unwrap();
    assert_eq!(removed_json["status"], "removed");
    assert!(!installed_dir.exists());
    let lock_json: Value =
        serde_json::from_slice(&fs::read(home.join("packs.lock")).unwrap()).unwrap();
    assert_eq!(lock_json["version"], 2);
    assert_eq!(lock_json["roots"], json!({}));
    assert_eq!(lock_json["sources"], json!({}));
}

fn write_survival_ext(root: &Path, base_dir: &Path) -> PathBuf {
    let surv_dir = root.join("survival");
    fs::create_dir_all(surv_dir.join("modes/survival")).unwrap();
    fs::create_dir_all(surv_dir.join("rules/entities/perks")).unwrap();
    fs::create_dir_all(surv_dir.join("rules/entities/units")).unwrap();
    fs::write(
        surv_dir.join("pack.yaml"),
        "schema_version: 3\nid: survival\ndependencies:\n  reference: github:example/nonexistent\n",
    )
    .unwrap();
    let sniper = fs::read_to_string(base_dir.join("rules/entities/units/sniper.yaml")).unwrap();
    let mut extra_opening = String::new();
    for i in 0..8 {
        let u1 = format!("ext_a_{i}");
        let u2 = format!("ext_b_{i}");
        let spec = format!("spec_{i}");
        fs::write(
            surv_dir.join(format!("rules/entities/units/{u1}.yaml")),
            &sniper,
        )
        .unwrap();
        fs::write(
            surv_dir.join(format!("rules/entities/units/{u2}.yaml")),
            &sniper,
        )
        .unwrap();
        fs::write(
            surv_dir.join(format!("rules/entities/perks/{spec}.yaml")),
            "core_hp_delta: 0\n",
        )
        .unwrap();
        let _ = writeln!(
            extra_opening,
            "    mode.opening.add_starter(\"squad_{i}\", [\"{u1}\", \"{u2}\"], core_hp_delta = 0)\n\
             \x20   mode.opening.add_specialist(\"{spec}\")"
        );
    }
    for entry in fs::read_dir(base_dir.join("modes/standard")).unwrap() {
        let entry = entry.unwrap();
        let mut text = fs::read_to_string(entry.path()).unwrap();
        if entry.file_name() == "economy.star" {
            text = text.replace("set_reinforce_decline(50)", "set_reinforce_decline(77)");
        }
        if entry.file_name() == "opening.star" {
            text.push_str(&extra_opening);
        }
        fs::write(
            surv_dir.join("modes/survival").join(entry.file_name()),
            text,
        )
        .unwrap();
    }
    surv_dir
}

#[test]
fn ephemeral_override_input_mode_selection_and_bot_child_propagation() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("unused_home");

    // Local base `reference` + local mode extension `survival` declaring remote dependency on `reference`.
    let base_dir = tmp.path().join("base_ref");
    mechcore_modpack::testing::write_sandbox_dir(&base_dir).unwrap();
    let surv_dir = write_survival_ext(tmp.path(), &base_dir);

    // RPC over `--pack ./survival --override-input reference ./base_ref --mode survival`
    let mut rpc = mechcore_with_home(&home)
        .args(["--pack"])
        .arg(&surv_dir)
        .args(["--override-input", "reference"])
        .arg(&base_dir)
        .args(["--mode", "survival", "rpc", "--parallel", "1"])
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
            json!({"jsonrpc":"2.0","id":1,"method":"initialize"})
        )
        .unwrap();
    }
    let rpc_out = rpc.wait_with_output().unwrap();
    assert!(
        rpc_out.status.success(),
        "{}",
        String::from_utf8_lossy(&rpc_out.stderr)
    );
    let reply: Value = serde_json::from_slice(&rpc_out.stdout).unwrap();
    assert_eq!(reply["result"]["pack"]["id"], "survival");
    assert_eq!(reply["result"]["pack"]["rules_schema_version"], 2);
    assert_eq!(reply["result"]["game_build"], "1.0.0");
    assert!(!home.exists());

    // Arena spawns bot subprocesses and propagates `MECHCORE_EXEC_CLOSURE` so child
    // processes inherit the exact closure and mode regardless of working directory!
    let bot_script = tmp.path().join("bot.py");
    fs::write(
        &bot_script,
        r#"import json, os, sys
raw = os.environ.get("MECHCORE_EXEC_CLOSURE")
assert raw, "MECHCORE_EXEC_CLOSURE was not propagated"
snap = json.loads(raw)
assert snap["mode"] == "survival"
assert len(snap["closure"]) == 2
for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    if msg["method"] == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":msg["id"],"result":{"name":"bot"}}), flush=True)
    elif msg["method"] == "solve":
        st = msg["params"]["problem"]["state"]
        side = msg["params"]["side"]
        if st["round"] == 0:
            off = st[side]["offers"][0]
            acts = [{"type":"choose_advance_team","index":0,"name":off["team"],"specialist":off["specialist"]}]
        else:
            acts = [{"type":"concede"}]
        print(json.dumps({"jsonrpc":"2.0","id":msg["id"],"result":{"actions":acts}}), flush=True)
"#,
    )
    .unwrap();
    let bot_cmd = format!("python3 {}", bot_script.display());
    let arena = mechcore_with_home(&home)
        .arg("--pack")
        .arg(&surv_dir)
        .args(["--override-input", "reference"])
        .arg(&base_dir)
        .args([
            "--mode",
            "survival",
            "arena",
            "new",
            "--seed",
            "7",
            "--no-reinforce",
            "--blue",
            &bot_cmd,
            "--red",
            &bot_cmd,
            "--timeout",
            "10",
        ])
        .output()
        .unwrap();
    assert!(
        arena.status.success(),
        "{}",
        String::from_utf8_lossy(&arena.stderr)
    );
    assert!(!home.exists());
}
