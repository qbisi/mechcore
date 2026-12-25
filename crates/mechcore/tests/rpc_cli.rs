#![cfg(feature = "mechabellum-tests")]
//! Integration tests for `mechcore rpc` stateless JSON-RPC 2.0 server.

use mechcore_document::CompiledCatalog;

fn mechabellum() -> &'static std::sync::Arc<CompiledCatalog> {
    CompiledCatalog::test_mechabellum()
}

fn mechabellum_build() -> &'static str {
    mechabellum().build.as_str()
}

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, Command, Stdio},
};

use serde_json::{Value, json};
use tempfile::TempDir;

fn mechabellum_pack() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum")
}

fn cli(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .env("MECHCORE_PROFILE", mechabellum_pack())
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap()
}

fn spawn_rpc(args: &[&str]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .env("MECHCORE_PROFILE", mechabellum_pack())
        .args(["rpc"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn roundtrip(lines: &[&str], args: &[&str]) -> (Vec<Value>, String, std::process::ExitStatus) {
    let mut child = spawn_rpc(args);
    {
        let mut stdin = child.stdin.take().unwrap();
        for line in lines {
            writeln!(stdin, "{line}").unwrap();
        }
    }
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    let replies = stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .collect();
    (replies, stderr, output.status)
}

fn sample_match_yaml(dir: &Path) -> String {
    let bot = r#"import json, sys
for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    if msg["method"] == "initialize":
        print(json.dumps({"jsonrpc": "2.0", "id": msg["id"], "result": {"name": "fixture-bot"}}), flush=True)
    elif msg["method"] == "solve":
        p = msg["params"]["problem"]
        side = msg["params"]["side"]
        st = p["state"]
        r = st["round"]
        if r == 0:
            off = st[side]["offers"][0]
            acts = [{"type": "choose_advance_team", "index": 0, "name": off["team"], "specialist": off["specialist"]}]
        elif r == 1:
            unlocked = set(st[side]["unlocked_units"])
            pick = next(u for u in ("crawler", "fang", "marksman", "arclight", "mustang") if u not in unlocked)
            acts = [{"type": "unlock_unit", "name": pick}]
        else:
            offers = st.get("reinforce_offers") or []
            if offers:
                acts = [{"type": "choose_reinforce_item", "index": len(offers) - 1, "name": offers[-1]["name"]}]
            else:
                acts = []
            if side == "red" and r == 2:
                acts.append({"type": "concede"})
        print(json.dumps({"jsonrpc": "2.0", "id": msg["id"], "result": {"actions": acts}}), flush=True)
"#;
    fs::write(dir.join("bot.py"), bot).unwrap();
    let out = cli(
        dir,
        &[
            "arena",
            "new",
            "--seed",
            "7",
            "--map",
            "1011",
            "--blue",
            "exec python3 bot.py",
            "--red",
            "exec python3 bot.py",
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn rpc_cli_rejects_invalid_arguments_as_usage() {
    let dir = TempDir::new().unwrap();
    for args in [
        &["rpc", "--parallel", "0"][..],
        &["rpc", "--parallel", "-2"][..],
        &["rpc", "extra"][..],
    ] {
        let out = cli(dir.path(), args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert_eq!(out.stdout, [] as [u8; 0]);
        let err: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(err["kind"], "usage");
    }
}

#[test]
fn rpc_initialize_framing_batching_and_cancel() {
    let minimal_state = json!({
        "kind": "state",
        "round": 1,
        "seed": 7,
        "blue": {
            "reactor_core": 4500,
            "supply": 200,
            "next_index": {"unit": 1, "contraption": 0},
            "units": [{"name": "marksman", "index": 0, "value": 100, "position": {"x": 0, "y": -50}}]
        },
        "red": {
            "reactor_core": 4500,
            "supply": 200,
            "next_index": {"unit": 1, "contraption": 0},
            "units": [{"name": "arclight", "index": 0, "value": 100, "position": {"x": 0, "y": -100}}]
        }
    });

    let init_req = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"client": {"name": "test"}}});
    let bad_batch = "[]";
    let bad_json = "{broken";
    let null_id = json!({"jsonrpc": "2.0", "id": null, "method": "act", "params": {}});
    let unknown_method = json!({"jsonrpc": "2.0", "id": "u1", "method": "unknown_op"});
    let ctx_both = json!({"jsonrpc": "2.0", "id": "c1", "method": "act", "params": {"context": {"state": minimal_state, "ref": "r"}}});
    let ctx_yaml_str = json!({"jsonrpc": "2.0", "id": "c2", "method": "act", "params": {"context": {"state": "kind: state"}}});
    let unknown_ref = json!({"jsonrpc": "2.0", "id": "c3", "method": "act", "params": {"context": {"ref": "missing"}}});
    let zero_seed = json!({"jsonrpc": "2.0", "id": "s0", "method": "simulate", "params": {"context": {"state": minimal_state}, "seed": 0}});
    let preview_sim = json!({
        "jsonrpc": "2.0",
        "id": 10,
        "method": "simulate",
        "params": {
            "context": {"state": minimal_state},
            "until": {"tick": 0},
            "collect": {"board": "preview", "second_board": "preview"}
        }
    });
    let batch_with_error = json!([
        {"jsonrpc": "2.0", "id": "b1", "method": "simulate", "params": {"context": {"state": minimal_state}, "until": {"bogus": 1}}},
        {"jsonrpc": "2.0", "id": "b2", "method": "simulate", "params": {"context": {"state": minimal_state}, "until": {"tick": 0}, "collect": {"board": "preview"}}}
    ]);

    let (replies, _stderr, status) = roundtrip(
        &[
            "",
            &init_req.to_string(),
            bad_batch,
            bad_json,
            &null_id.to_string(),
            &unknown_method.to_string(),
            &ctx_both.to_string(),
            &ctx_yaml_str.to_string(),
            &unknown_ref.to_string(),
            &zero_seed.to_string(),
            &preview_sim.to_string(),
            &batch_with_error.to_string(),
        ],
        &["--parallel", "1"],
    );
    assert!(status.success());

    let by_id = |id: Value| replies.iter().find(|r| r["id"] == id).unwrap().clone();
    let init_output = &by_id(json!(1))["result"];
    assert_eq!(init_output["protocol"], "mechcore-rpc");
    assert_eq!(init_output["version"], mechcore_document::version());
    assert_eq!(init_output["game_build"], mechabellum_build());
    assert_eq!(init_output["parallel"], 1);
    assert_eq!(
        init_output["capabilities"]["methods"],
        json!(["catalog", "convert", "act", "simulate"])
    );

    let null_errors: Vec<_> = replies.iter().filter(|r| r["id"].is_null()).collect();
    assert_eq!(null_errors.len(), 3);
    assert!(null_errors.iter().any(|r| r["error"]["code"] == -32700));
    assert_eq!(
        null_errors
            .iter()
            .filter(|r| r["error"]["code"] == -32600)
            .count(),
        2
    );

    assert_eq!(by_id(json!("u1"))["error"]["code"], -32601);
    assert_eq!(by_id(json!("c1"))["error"]["code"], -32602);
    assert_eq!(by_id(json!("c2"))["error"]["code"], -32602);
    assert_eq!(by_id(json!("c3"))["error"]["code"], -32001);
    assert_eq!(by_id(json!("s0"))["error"]["code"], -32602);

    let p = &by_id(json!(10))["result"];
    assert_eq!(p["tick"], 0);
    assert_eq!(p["settled"], false);
    assert_eq!(p["collect"]["board"], p["collect"]["second_board"]);
    assert_ne!(
        p["collect"]["board"]["objects"]
            .as_array()
            .unwrap()
            .as_slice(),
        [] as [Value; 0]
    );

    assert_eq!(by_id(json!("b1"))["error"]["code"], -32602);
    assert_eq!(by_id(json!("b2"))["result"]["tick"], 0);
}

#[test]
fn rpc_pipelining_cancel_and_id_reuse() {
    let minimal_state = json!({
        "kind": "state",
        "round": 1,
        "seed": 7,
        "blue": {
            "reactor_core": 4500,
            "supply": 200,
            "next_index": {"unit": 1, "contraption": 0},
            "units": [{"name": "marksman", "index": 0, "value": 100, "position": {"x": 0, "y": -50}}]
        },
        "red": {
            "reactor_core": 4500,
            "supply": 200,
            "next_index": {"unit": 1, "contraption": 0},
            "units": [{"name": "arclight", "index": 0, "value": 100, "position": {"x": 0, "y": -100}}]
        }
    });

    let mut child = spawn_rpc(&["--parallel", "1"]);
    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());

    let heavy = |id: &str| {
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "simulate",
            "params": {"context": {"state": minimal_state}}
        })
    };
    let batch = Value::Array(vec![
        heavy("slot1"),
        heavy("slot2"),
        heavy("slot2"),
        json!({"jsonrpc": "2.0", "method": "$/cancel", "params": {"id": "slot2"}}),
    ]);
    writeln!(stdin, "{batch}").unwrap();
    stdin.flush().unwrap();

    let mut seen = Vec::new();
    for _ in 0..3 {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        seen.push(serde_json::from_str::<Value>(&line).unwrap());
    }
    assert!(
        seen.iter()
            .any(|r| r["id"] == "slot2" && r["error"]["code"] == -32602),
        "{seen:?}"
    );
    assert!(
        seen.iter().any(|r| r["id"] == "slot2"
            && r["error"]["code"] == -32800
            && r["error"]["data"].get("details").is_none()),
        "{seen:?}"
    );
    assert!(
        seen.iter()
            .any(|r| r["id"] == "slot1" && r["result"]["settled"] == true),
        "{seen:?}"
    );

    writeln!(
        stdin,
        "{}",
        json!({"jsonrpc": "2.0", "id": "slot1", "method": "act", "params": {"context": {"state": minimal_state}, "actions": {"blue": []}}})
    )
    .unwrap();
    drop(stdin);

    let mut last_line = String::new();
    reader.read_line(&mut last_line).unwrap();
    let reused: Value = serde_json::from_str(&last_line).unwrap();
    assert_eq!(reused["id"], "slot1");
    assert!(reused["result"]["state"]["blue"]["shop"].is_object());
    assert!(child.wait().unwrap().success());
}

#[test]
fn rpc_convert_variants() {
    let dir = TempDir::new().unwrap();
    let match_yaml = sample_match_yaml(dir.path());

    let reqs = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "convert", "params": {"input": match_yaml, "to": "state", "round": 0}}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "convert", "params": {"input": match_yaml, "to": "state", "round": 0, "expanded": false}}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "convert", "params": {"input": match_yaml, "to": "state"}}),
        json!({"jsonrpc": "2.0", "id": 4, "method": "convert", "params": {"input": match_yaml, "to": "state", "round": 1, "apply_actions": true}}),
        json!({"jsonrpc": "2.0", "id": 5, "method": "convert", "params": {"input": "kind: layout\nround: 1\n", "to": "state"}}),
        json!({"jsonrpc": "2.0", "id": 6, "method": "convert", "params": {"input": "kind: state\nround: 1\nblue: {random_state: [1,2,3,4], reactor_core: 4500, supply: 200, unlocked_units: [], next_index: {unit: 0, contraption: 0}, units: []}\nred: {random_state: [1,2,3,4], reactor_core: 4500, supply: 200, unlocked_units: [], next_index: {unit: 0, contraption: 0}, units: []}\n", "to": "state", "round": 1}}),
        json!({"jsonrpc": "2.0", "id": 7, "method": "convert", "params": {"input": "kind: state\nround: 1\nblue: {random_state: [1,2,3,4], reactor_core: 4500, supply: 200, unlocked_units: [], next_index: {unit: 0, contraption: 0}, units: []}\nred: {random_state: [1,2,3,4], reactor_core: 4500, supply: 200, unlocked_units: [], next_index: {unit: 0, contraption: 0}, units: []}\n", "to": "state", "apply_actions": false}}),
    ];
    let lines: Vec<String> = reqs.iter().map(Value::to_string).collect();
    let payloads: Vec<&str> = lines.iter().map(String::as_str).collect();
    let (replies, _, status) = roundtrip(&payloads, &[]);
    assert!(status.success());
    let by_id = |id: i64| replies.iter().find(|r| r["id"] == id).unwrap().clone();

    let s0_exp = &by_id(1)["result"]["state"];
    assert_eq!(by_id(1)["result"]["source_kind"], "match");
    assert_eq!(s0_exp["round"], 0);
    assert!(s0_exp["reinforce_pool"].is_array());
    assert!(s0_exp["blue"]["tech_loadout"].is_object());
    assert!(s0_exp["blue"].get("name").is_none());

    let s0_cmp = &by_id(2)["result"]["state"];
    assert!(s0_cmp.get("reinforce_pool").is_none());
    assert!(s0_cmp["blue"]["tech_loadout"].is_object());

    let s_last = &by_id(3)["result"]["state"];
    assert_eq!(s_last["round"], 2);
    assert!(s_last["reinforce_offers"].is_array());
    assert!(s_last["blue"]["tower_strengthen_levels"].is_array());
    assert!(s_last["blue"].get("towers").is_none());
    assert!(s_last["blue"]["units"][0].get("size").is_none());

    let s1_applied = &by_id(4)["result"]["state"];
    assert_eq!(s1_applied["round"], 1);
    assert!(s1_applied["blue"]["shop"].is_object());
    assert_ne!(
        s1_applied["blue"]["units"].as_array().unwrap().as_slice(),
        [] as [Value; 0]
    );
    assert!(s1_applied["blue"]["units"][0].get("size").is_none());

    assert_eq!(by_id(5)["error"]["code"], -32001);
    assert_eq!(by_id(6)["error"]["code"], -32602);
    assert_eq!(by_id(7)["error"]["code"], -32602);
}

const SAMPLE_LAYOUT_YAML: &str = "\
kind: layout
map_id: 1021
seed: 4242
round: 3
blue:
  units:
  - {name: marksman, index: 0, position: {x: 0, y: -150}}
  contraptions:
  - {name: missile, index: 0, position: {x: 290, y: -10}}
  battle_skills:
  - {name: lightning_storm, positions: [{x: 0, y: 100}]}
red:
  units:
  - {name: crawler, index: 0, position: {x: -275, y: -20}}
  battle_skills:
  - {name: shield_airdrop, standing: {position: {x: -255, y: -10}}}
";

#[test]
fn rpc_convert_to_match_target() {
    let dir = TempDir::new().unwrap();
    let match_yaml = sample_match_yaml(dir.path());
    let old_match_yaml = format!(
        "{}\n",
        match_yaml
            .lines()
            .map(|line| if line.starts_with("build:") {
                "build: 0.0.0.0"
            } else {
                line
            })
            .collect::<Vec<_>>()
            .join("\n")
    );
    let reqs = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "convert", "params": {"input": match_yaml, "to": "match"}}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "convert", "params": {"input": match_yaml, "to": "match", "round": 1}}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "convert", "params": {"input": match_yaml, "to": "match", "expanded": false}}),
        json!({"jsonrpc": "2.0", "id": 4, "method": "convert", "params": {"input": SAMPLE_LAYOUT_YAML, "to": "match"}}),
        json!({"jsonrpc": "2.0", "id": 5, "method": "convert", "params": {"input": old_match_yaml, "to": "match"}}),
        json!({"jsonrpc": "2.0", "id": 6, "method": "convert", "params": {"input": match_yaml, "to": "layout", "round": 1}}),
        json!({"jsonrpc": "2.0", "id": 7, "method": "convert", "params": {"input": match_yaml, "to": "layout", "apply_actions": true}}),
        json!({"jsonrpc": "2.0", "id": 8, "method": "convert", "params": {"input": SAMPLE_LAYOUT_YAML, "to": "yaml"}}),
    ];
    let lines: Vec<String> = reqs.iter().map(Value::to_string).collect();
    let payloads: Vec<&str> = lines.iter().map(String::as_str).collect();
    let (replies, _, status) = roundtrip(&payloads, &[]);
    assert!(status.success());
    let by_id = |id: i64| replies.iter().find(|r| r["id"] == id).unwrap().clone();

    let match_res = &by_id(1)["result"];
    assert_eq!(match_res["source_kind"], "match");
    let m = &match_res["match"];
    assert_eq!(m["header"]["kind"], "match");
    assert_eq!(m["opening_state"]["round"], 0);
    assert_eq!(m["opening"]["kind"], "action");
    assert_eq!(m["rounds"].as_array().unwrap().len(), 2);
    assert_eq!(m["rounds"][0]["round"], 1);
    assert!(m["rounds"][0]["actions"].is_object());
    assert_eq!(m["result"]["winner"], "blue");
    assert_eq!(m["result"]["round"], 2);

    let l_match = &by_id(6)["result"];
    assert_eq!(l_match["source_kind"], "match");
    assert_eq!(l_match["layout"]["kind"], "layout");
    assert_eq!(l_match["layout"]["round"], 1);

    let obj_line = json!({"jsonrpc": "2.0", "id": 9, "method": "convert", "params": {"input": m, "to": "match"}}).to_string();
    let (obj_replies, _, obj_status) = roundtrip(&[&obj_line], &[]);
    assert!(obj_status.success());
    assert_eq!(obj_replies[0]["error"]["code"], -32602);

    for bad_usage in [2, 3, 7, 8] {
        assert_eq!(by_id(bad_usage)["error"]["code"], -32602, "id={bad_usage}");
    }
    for bad_refused in [4, 5] {
        assert_eq!(
            by_id(bad_refused)["error"]["code"],
            -32001,
            "id={bad_refused}"
        );
    }
}

fn sample_expanded_fight_yaml(dir: &Path) -> String {
    fs::write(dir.join("layout.yaml"), SAMPLE_LAYOUT_YAML).unwrap();
    let cli_fight = cli(
        dir,
        &[
            "convert",
            "layout.yaml",
            "--to",
            "fight",
            "--expanded",
            "fight.yaml",
        ],
    );
    assert!(
        cli_fight.status.success(),
        "{}",
        String::from_utf8_lossy(&cli_fight.stderr)
    );
    fs::read_to_string(dir.join("fight.yaml")).unwrap()
}

fn roundtrip_batch(reqs: &[Value]) -> Vec<Value> {
    let lines: Vec<String> = reqs.iter().map(Value::to_string).collect();
    let payloads: Vec<&str> = lines.iter().map(String::as_str).collect();
    let (replies, _, status) = roundtrip(&payloads, &[]);
    assert!(status.success());
    replies
}

#[test]
fn rpc_convert_to_layout_target() {
    let dir = TempDir::new().unwrap();
    let fight_yaml = sample_expanded_fight_yaml(dir.path());
    let replies = roundtrip_batch(&[
        json!({"jsonrpc": "2.0", "id": 1, "method": "convert", "params": {"input": SAMPLE_LAYOUT_YAML, "to": "layout"}}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "convert", "params": {"input": SAMPLE_LAYOUT_YAML, "to": "layout", "expanded": false}}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "convert", "params": {"input": fight_yaml, "to": "layout", "expanded": false}}),
        json!({"jsonrpc": "2.0", "id": 4, "method": "convert", "params": {"input": SAMPLE_LAYOUT_YAML, "to": "layout", "round": 1}}),
        json!({"jsonrpc": "2.0", "id": 5, "method": "convert", "params": {"input": "kind: state\nround: 1\n", "to": "layout"}}),
    ]);
    let by_id = |id: i64| replies.iter().find(|r| r["id"] == id).unwrap().clone();

    let l_exp = &by_id(1)["result"]["layout"];
    assert_eq!(by_id(1)["result"]["source_kind"], "layout");
    assert_eq!(
        l_exp["blue"]["battle_skills"][0]["sub_effects"]
            .as_array()
            .unwrap()
            .len(),
        30
    );
    let l_cmp = &by_id(2)["result"]["layout"];
    assert!(
        l_cmp["blue"]["battle_skills"][0]
            .get("sub_effects")
            .is_none()
    );
    assert_eq!(by_id(3)["result"]["source_kind"], "fight");
    assert!(
        by_id(3)["result"]["layout"]["blue"]["battle_skills"][0]
            .get("sub_effects")
            .is_none()
    );
    assert_eq!(by_id(4)["error"]["code"], -32602);
    assert_eq!(by_id(5)["error"]["code"], -32001);

    let obj_replies = roundtrip_batch(&[
        json!({"jsonrpc": "2.0", "id": 101, "method": "convert", "params": {"input": l_cmp, "to": "layout"}}),
    ]);
    assert_eq!(
        obj_replies[0]["result"]["layout"]["blue"]["battle_skills"][0]["sub_effects"]
            .as_array()
            .unwrap()
            .len(),
        30
    );
}

#[test]
fn rpc_convert_to_fight_target() {
    let dir = TempDir::new().unwrap();
    let fight_yaml = sample_expanded_fight_yaml(dir.path());
    let replies = roundtrip_batch(&[
        json!({"jsonrpc": "2.0", "id": 1, "method": "convert", "params": {"input": fight_yaml, "to": "fight"}}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "convert", "params": {"input": fight_yaml, "to": "fight", "expanded": false}}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "convert", "params": {"input": fight_yaml, "to": "fight", "round": 3}}),
        json!({"jsonrpc": "2.0", "id": 4, "method": "convert", "params": {"input": SAMPLE_LAYOUT_YAML, "to": "fight"}}),
    ]);
    let by_id = |id: i64| replies.iter().find(|r| r["id"] == id).unwrap().clone();

    let f_exp = &by_id(1)["result"];
    assert_eq!(f_exp["source_kind"], "fight");
    assert_eq!(f_exp["fight"]["kind"], "fight");
    assert_eq!(
        f_exp["fight"]["blue"]["battle_skills"][0]["sub_effects"]
            .as_array()
            .unwrap()
            .len(),
        30
    );
    assert_eq!(
        f_exp["fight"]["outcome"]["blue"]["missiles"][0]["status"],
        "absorbed"
    );

    let f_cmp = &by_id(2)["result"]["fight"];
    assert!(
        f_cmp["blue"]["battle_skills"][0]
            .get("sub_effects")
            .is_none()
    );
    assert!(f_cmp["outcome"]["blue"].get("dynamic_score").is_none());
    assert_eq!(f_cmp["outcome"]["blue"]["missiles"][0]["retained"], false);
    assert!(
        f_cmp["outcome"]["blue"]["missiles"][0]
            .get("status")
            .is_none()
    );

    assert_eq!(by_id(3)["error"]["code"], -32602);
    assert_eq!(by_id(4)["error"]["code"], -32001);

    let obj_replies = roundtrip_batch(&[
        json!({"jsonrpc": "2.0", "id": 102, "method": "convert", "params": {"input": f_exp["fight"], "to": "fight", "expanded": false}}),
    ]);
    assert_eq!(obj_replies[0]["result"]["source_kind"], "fight");
    assert!(
        obj_replies[0]["result"]["fight"]["outcome"]["blue"]
            .get("dynamic_score")
            .is_none()
    );
}

#[test]
fn rpc_act_and_chained_simulate() {
    let dir = TempDir::new().unwrap();
    let match_yaml = sample_match_yaml(dir.path());
    let conv_line = json!({"jsonrpc": "2.0", "id": 1, "method": "convert", "params": {"input": match_yaml, "to": "state"}}).to_string();
    let (conv_replies, _, st) = roundtrip(&[&conv_line], &[]);
    assert!(st.success());
    let s_last = &conv_replies[0]["result"]["state"];

    let act_partial = json!({
        "jsonrpc": "2.0",
        "id": 20,
        "method": "act",
        "params": {
            "context": {"state": s_last},
            "actions": {"blue": [{"type": "choose_reinforce_item", "index": s_last["reinforce_offers"].as_array().unwrap().len() - 1, "name": s_last["reinforce_offers"].as_array().unwrap().last().unwrap()["name"]}]}
        }
    });
    let act_explicit_empty = json!({
        "jsonrpc": "2.0",
        "id": 21,
        "method": "act",
        "params": {
            "context": {"state": s_last},
            "actions": {"blue": [], "red": []}
        }
    });
    let act_bad_syntax = json!({
        "jsonrpc": "2.0",
        "id": 22,
        "method": "act",
        "params": {
            "context": {"state": s_last},
            "actions": {"red": [{"type": "bogus"}]}
        }
    });
    let act_one_concede = json!({
        "jsonrpc": "2.0",
        "id": 23,
        "method": "simulate",
        "params": {
            "context": {"state": s_last},
            "actions": {"blue": [{"type": "concede"}]}
        }
    });
    let (r2, _, st2) = roundtrip(
        &[
            &act_partial.to_string(),
            &act_explicit_empty.to_string(),
            &act_bad_syntax.to_string(),
            &act_one_concede.to_string(),
        ],
        &[],
    );
    assert!(st2.success());
    let find2 = |id: i64| r2.iter().find(|r| r["id"] == id).unwrap().clone();
    assert_eq!(
        find2(20)["result"]["state"]["blue"]["reinforce_chosen"],
        true
    );
    assert_eq!(
        find2(20)["result"]["state"]["red"]["reinforce_chosen"],
        false
    );
    assert_eq!(find2(21)["error"]["code"], -32001);
    assert_eq!(find2(22)["error"]["code"], -32602);
    assert_eq!(
        find2(22)["error"]["data"]["details"],
        json!({"side": "red", "action_index": 0})
    );
    assert_eq!(find2(23)["result"]["stop"], "no_fight");

    let chained_start = find2(20)["result"]["state"].clone();
    let chain_sim = json!({
        "jsonrpc": "2.0",
        "id": 30,
        "method": "act",
        "params": {
            "context": {"state": chained_start},
            "actions": {"red": [{"type": "concede"}]}
        }
    });
    let (r3, _, st3) = roundtrip(&[&chain_sim.to_string()], &[]);
    assert!(st3.success());
    let find3 = |id: i64| r3.iter().find(|r| r["id"] == id).unwrap().clone();
    assert_eq!(
        find3(30)["result"]["state"]["blue"]["reinforce_chosen"],
        true
    );
}

#[test]
fn rpc_simulate_emits_projection_warnings() {
    let cloak_state = json!({
        "kind": "state",
        "round": 5,
        "seed": 7,
        "blue": {
            "tech_loadout": {"phantom_ray": ["stealth_cloak"]},
            "reactor_core": 4500,
            "supply": 10000,
            "unlocked_units": ["phantom_ray"],
            "next_index": {"unit": 0, "contraption": 0},
            "units": []
        },
        "red": {
            "reactor_core": 4500,
            "supply": 200,
            "unlocked_units": ["marksman"],
            "next_index": {"unit": 1, "contraption": 0},
            "units": [{"name": "marksman", "index": 0, "value": 100, "position": {"x": 0, "y": -100}}]
        }
    });
    let warn_sim = json!({
        "jsonrpc": "2.0",
        "id": 31,
        "method": "simulate",
        "params": {
            "context": {"state": cloak_state},
            "actions": {
                "blue": [
                    {"type": "buy_unit", "name": "phantom_ray", "position": {"x": -105, "y": -160}},
                    {"type": "move_unit", "index": 0, "position": {"x": 320, "y": 55}},
                    {"type": "upgrade_technology", "unit": "phantom_ray", "tech": "stealth_cloak"}
                ]
            }
        }
    });
    let (replies, _, st) = roundtrip(&[&warn_sim.to_string()], &[]);
    assert!(st.success());
    assert!(replies[0]["result"]["settled"].as_bool().unwrap());
    assert_ne!(
        replies[0]["result"]["warnings"]
            .as_array()
            .unwrap()
            .as_slice(),
        [] as [Value; 0]
    );
}

#[test]
fn rpc_rejects_second_opening_choice_terminal_state_and_null_action_list() {
    let dir = TempDir::new().unwrap();
    let match_yaml = sample_match_yaml(dir.path());
    let conv0 = json!({"jsonrpc": "2.0", "id": 1, "method": "convert", "params": {"input": match_yaml, "to": "state", "round": 0}}).to_string();
    let (conv_replies, _, st) = roundtrip(&[&conv0], &[]);
    assert!(st.success());
    let r0 = &conv_replies[0]["result"]["state"];
    let offer0 = &r0["blue"]["offers"][0];
    let blue_pick = json!({
        "type": "choose_advance_team",
        "index": 0,
        "name": offer0["team"],
        "specialist": offer0["specialist"],
    });

    // Step 1: blue picks its opening team
    let act1 = json!({"jsonrpc": "2.0", "id": 2, "method": "act", "params": {"context": {"state": r0}, "actions": {"blue": [blue_pick]}}});
    let (r1, _, st1) = roundtrip(&[&act1.to_string()], &[]);
    assert!(st1.success());
    let r0_after_blue = &r1[0]["result"]["state"];

    // Step 2: chained blue double-pick -> refused; red first pick -> ok; null blue -> -32602
    let red_off = &r0_after_blue["red"]["offers"][0];
    let red_pick = json!({
        "type": "choose_advance_team",
        "index": 0,
        "name": red_off["team"],
        "specialist": red_off["specialist"],
    });
    let dbl_pick = json!({"jsonrpc": "2.0", "id": 3, "method": "act", "params": {"context": {"state": r0_after_blue}, "actions": {"blue": [blue_pick]}}});
    let red_ok = json!({"jsonrpc": "2.0", "id": 4, "method": "act", "params": {"context": {"state": r0_after_blue}, "actions": {"red": [red_pick]}}});
    let null_side = json!({"jsonrpc": "2.0", "id": 5, "method": "act", "params": {"context": {"state": r0_after_blue}, "actions": {"blue": null}}});

    let term_state = json!({
        "kind": "state",
        "round": 1,
        "blue": {"reactor_core": 0, "supply": 200, "next_index": {"unit": 0, "contraption": 0}, "units": []},
        "red": {"reactor_core": 4500, "supply": 200, "next_index": {"unit": 0, "contraption": 0}, "units": []}
    });
    let term_act = json!({"jsonrpc": "2.0", "id": 6, "method": "act", "params": {"context": {"state": term_state}, "actions": {"blue": []}}});
    let term_sim = json!({"jsonrpc": "2.0", "id": 7, "method": "simulate", "params": {"context": {"state": term_state}}});

    let lines: Vec<String> = [dbl_pick, red_ok, null_side, term_act, term_sim]
        .iter()
        .map(Value::to_string)
        .collect();
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let (r2, _, st2) = roundtrip(&refs, &[]);
    assert!(st2.success());
    let by_id = |id: i64| r2.iter().find(|r| r["id"] == id).unwrap().clone();
    assert_eq!(by_id(3)["error"]["code"], -32001);
    assert!(
        by_id(4)["result"]["state"]["red"].get("shop").is_some(),
        "{}",
        by_id(4)
    );
    assert_eq!(by_id(5)["error"]["code"], -32602);
    assert_eq!(by_id(6)["error"]["code"], -32001);
    assert_eq!(by_id(7)["error"]["code"], -32001);
}

#[test]
fn rpc_act_strengthen_tower_matches_when_tower_levels_omitted_or_expanded() {
    let state = json!({
        "kind": "state",
        "round": 1,
        "seed": 7,
        "blue": {
            "reactor_core": 4500,
            "supply": 400,
            "next_index": {"unit": 0, "contraption": 0},
            "units": []
        },
        "red": {
            "reactor_core": 4500,
            "supply": 400,
            "next_index": {"unit": 0, "contraption": 0},
            "units": []
        }
    });
    let state_yaml = format!(
        "kind: state\nround: 1\nseed: 7\nblue: {}\nred: {}\n",
        state["blue"], state["red"]
    );

    let conv = json!({"jsonrpc": "2.0", "id": 1, "method": "convert", "params": {"input": state_yaml, "to": "state"}});
    let act_compact = json!({"jsonrpc": "2.0", "id": 2, "method": "act", "params": {"context": {"state": state}, "actions": {"blue": [{"type": "strengthen_tower", "tower": 0}]}}});
    let (r1, _, st1) = roundtrip(&[&conv.to_string(), &act_compact.to_string()], &[]);
    assert!(st1.success());
    let find1 = |id: i64| r1.iter().find(|r| r["id"] == id).unwrap().clone();
    let expanded_state = find1(1)["result"]["state"].clone();
    assert!(expanded_state.is_object(), "convert failed: {}", find1(1));
    let act_expanded = json!({"jsonrpc": "2.0", "id": 3, "method": "act", "params": {"context": {"state": expanded_state}, "actions": {"blue": [{"type": "strengthen_tower", "tower": 0}]}}});
    let (r2, _, st2) = roundtrip(&[&act_expanded.to_string()], &[]);
    assert!(st2.success());
    let resp_compact = find1(2);
    let resp_expanded = r2.iter().find(|r| r["id"] == 3).unwrap().clone();
    assert!(
        resp_compact.get("result").is_some(),
        "compact act failed: {resp_compact}"
    );
    assert!(
        resp_expanded.get("result").is_some(),
        "expanded act failed: {resp_expanded} from {expanded_state}"
    );

    assert_eq!(
        resp_compact["result"]["state"]["blue"]["tower_strengthen_levels"],
        resp_expanded["result"]["state"]["blue"]["tower_strengthen_levels"]
    );
    assert_eq!(
        resp_compact["result"]["state"]["blue"]["tower_strengthen_levels"],
        json!([1, 0])
    );
}

fn build_restricted_legality_state(dir: &Path) -> (Value, String, Vec<String>, String) {
    let catalog = mechabellum();
    let _scope = CompiledCatalog::enter_scope(catalog);
    let match_yaml = sample_match_yaml(dir);
    let mut game = mechcore_document::r#match::read(match_yaml.as_bytes())
        .unwrap()
        .unwrap();
    let economy = &catalog.economy;
    let available = economy.unit_technologies();
    let arclight_id = available
        .keys()
        .copied()
        .find(|id| {
            mechcore_document::catalog::unit_type_from_id(*id)
                .unwrap()
                .0
                == "arclight"
        })
        .unwrap();
    let unit = game.turns[0]
        .state
        .blue
        .units
        .iter()
        .filter_map(|u| {
            available.keys().copied().find(|id| {
                mechcore_document::catalog::unit_type_from_id(*id)
                    .unwrap()
                    .0
                    == u.type_name
            })
        })
        .find(|id| {
            *id != arclight_id
                && available[id].len() > 4
                && mechcore_document::r#match::research_limit(*id) == 4
        })
        .unwrap();
    let unit_name = mechcore_document::catalog::unit_type_from_id(unit)
        .unwrap()
        .0;
    game.blue.tech_loadout = available.clone();
    let full_prob = mechcore_document::standalone::problem_json(&game, 1, None).unwrap();
    let unit_techs = full_prob["state"]["blue"]["tech_loadout"][&unit_name]
        .as_array()
        .unwrap();
    let excluded_arclight_tech = full_prob["state"]["blue"]["tech_loadout"]["arclight"][1]
        .as_str()
        .unwrap()
        .to_owned();

    // Restricted arclight loadout in round-1 state rejects an unequipped technology.
    let mut restricted_loadout = economy.unit_technologies();
    restricted_loadout.insert(arclight_id, vec![available[&arclight_id][0]]);
    game.blue.tech_loadout = restricted_loadout;
    if !game.turns[0]
        .state
        .blue
        .unlocked_units
        .contains(&arclight_id)
    {
        game.turns[0].state.blue.unlocked_units.push(arclight_id);
    }
    game.reinforce = false;
    game.turns[0].state.blue.supply = 50_000;
    game.turns[0].state.reinforce_offers = None;
    game.turns[0].state.reinforce_pool = mechcore_document::r#match::PoolDelta::default();
    let prob = mechcore_document::standalone::problem_json(&game, 1, None).unwrap();
    (
        prob["state"].clone(),
        unit_name,
        unit_techs
            .iter()
            .map(|t| t.as_str().unwrap().to_owned())
            .collect(),
        excluded_arclight_tech,
    )
}

#[test]
fn rpc_enforces_loadout_research_reinforcement_and_board_collisions() {
    let dir = TempDir::new().unwrap();
    let (state, unit_name, unit_techs, excluded_arclight_tech) =
        build_restricted_legality_state(dir.path());
    let first_tech = unit_techs[0].as_str();
    let fifth_tech = unit_techs[4].as_str();

    let mut four_and_fifth: Vec<Value> = unit_techs[..4]
        .iter()
        .map(|t| json!({"type": "upgrade_technology", "unit": &unit_name, "tech": t}))
        .collect();
    let four_only = four_and_fifth.clone();
    four_and_fifth
        .push(json!({"type": "upgrade_technology", "unit": &unit_name, "tech": fifth_tech}));

    let pos0 = state["blue"]["units"][0]["position"].clone();
    let unlocked0 = state["blue"]["unlocked_units"][0].clone();
    let strengthen = json!({"type": "strengthen_tower", "tower": 0});
    let collide = json!({"type": "buy_unit", "name": unlocked0, "position": pos0});
    let invalid_move =
        json!({"type": "move_unit", "index": 99999, "position": {"x": 40, "y": -200}});

    let reqs = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "act", "params": {"context": {"state": &state}, "actions": {"blue": [{"type": "upgrade_technology", "unit": "arclight", "tech": excluded_arclight_tech}]}}}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "act", "params": {"context": {"state": &state}, "actions": {"blue": four_only}}}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "act", "params": {"context": {"state": &state}, "actions": {"blue": four_and_fifth}}}),
        json!({"jsonrpc": "2.0", "id": 4, "method": "act", "params": {"context": {"state": &state}, "actions": {"blue": [{"type": "choose_reinforce_item", "index": 0, "name": "refund_50"}]}}}),
        json!({"jsonrpc": "2.0", "id": 5, "method": "act", "params": {"context": {"state": &state}, "actions": {"blue": [collide]}}}),
        json!({"jsonrpc": "2.0", "id": 6, "method": "act", "params": {"context": {"state": &state}, "actions": {"blue": [strengthen, invalid_move]}}}),
    ];
    let lines: Vec<String> = reqs.iter().map(Value::to_string).collect();
    let payloads: Vec<&str> = lines.iter().map(String::as_str).collect();
    let (replies, _, st) = roundtrip(&payloads, &[]);
    assert!(st.success());
    let by_id = |id: i64| replies.iter().find(|r| r["id"] == id).unwrap().clone();

    assert_eq!(by_id(1)["error"]["code"], -32001);
    assert!(
        by_id(1)["error"]["message"]
            .as_str()
            .unwrap()
            .contains("loadout")
    );
    let r2_techs = &by_id(2)["result"]["state"]["blue"]["techs"][&unit_name];
    assert_eq!(r2_techs.as_array().unwrap().len(), 4);
    assert!(r2_techs.as_array().unwrap().iter().any(|t| t == first_tech));
    assert_eq!(by_id(3)["error"]["code"], -32001);
    assert!(
        by_id(3)["error"]["message"]
            .as_str()
            .unwrap()
            .contains("research limit")
    );
    assert_eq!(by_id(4)["error"]["code"], -32001);
    assert!(
        by_id(4)["error"]["message"]
            .as_str()
            .unwrap()
            .contains("no reinforcement")
    );
    assert_eq!(by_id(5)["error"]["code"], -32001);
    assert_eq!(by_id(6)["error"]["code"], -32001);
    assert_eq!(
        by_id(6)["error"]["data"]["details"],
        json!({"side": "blue", "action_index": 1})
    );
}

fn skill_sub_effects_match_yaml() -> String {
    let build = mechabellum_build();
    format!(
        r"kind: match
source: simulator
build: {build}
reinforce: false
max_round: 10
map_id: 1021
seed: 7
blue:
  name: blue
  tech_loadout: full
red:
  name: red
  tech_loadout: full
---
kind: state
round: 2
random_state: [1, 2, 3, 4]
blue:
  random_state: [1, 2, 3, 4]
  reactor_core: 4500
  supply: 400
  tower_strengthen_levels: [0, 0]
  unlocked_units: [marksman]
  battle_skills:
  - {{index: 0, name: lightning_storm, cooldown: 0}}
  next_index: {{unit: 1, contraption: 0}}
  units:
  - {{name: marksman, index: 0, value: 100, position: {{x: 0, y: -100}}}}
red:
  random_state: [5, 6, 7, 8]
  reactor_core: 4500
  supply: 400
  tower_strengthen_levels: [0, 0]
  unlocked_units: [marksman]
  next_index: {{unit: 1, contraption: 0}}
  units:
  - {{name: marksman, index: 0, value: 100, position: {{x: 0, y: -100}}}}
---
kind: action
round: 2
blue:
- {{type: release_commander_skill, index: 0, name: lightning_storm, target: {{area: [{{x: 0, y: 100}}]}}}}
red: []
"
    )
}

#[test]
fn rpc_convert_act_and_simulate_round_trip_expanded_battle_skill_sub_effects() {
    let doc = skill_sub_effects_match_yaml();

    // 1. convert(apply_actions: true, expanded: true) emits 30 lightning_storm sub_effects.
    let req_convert = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "convert",
        "params": {
            "input": doc,
            "to": "state",
            "round": 2,
            "apply_actions": true,
            "expanded": true
        }
    });
    let (replies, stderr, st) = roundtrip(&[&req_convert.to_string()], &[]);
    assert!(st.success(), "stderr={stderr}");
    assert!(
        replies.len() == 1 && replies[0].get("result").is_some(),
        "unexpected convert reply: {replies:?} (stderr={stderr})"
    );
    let converted_state = replies[0]["result"]["state"].clone();
    let sub_effects = converted_state["blue"]["battle_skills"][0]["release"]["sub_effects"]
        .as_array()
        .unwrap_or_else(|| panic!("missing sub_effects in converted_state: {converted_state}"));
    assert_eq!(sub_effects.len(), 30);

    // 2. act(expanded: true) on the opening state produces identical expanded sub_effects,
    //    and feeding the expanded state back into act and simulate succeeds cleanly.
    let req_convert_open = json!({
        "jsonrpc": "2.0",
        "id": 10,
        "method": "convert",
        "params": {
            "input": &doc,
            "to": "state",
            "round": 2,
            "apply_actions": false,
            "expanded": true
        }
    });
    let (open_replies, _, st_open) = roundtrip(&[&req_convert_open.to_string()], &[]);
    assert!(st_open.success());
    let open_state = &open_replies[0]["result"]["state"];

    let req_act = json!({
        "jsonrpc": "2.0",
        "id": 11,
        "method": "act",
        "params": {
            "context": {"state": open_state},
            "actions": {
                "blue": [{"type": "release_commander_skill", "index": 0, "name": "lightning_storm", "target": {"area": [{"x": 0, "y": 100}]}}]
            },
            "expanded": true
        }
    });
    let req_sim = json!({
        "jsonrpc": "2.0",
        "id": 12,
        "method": "simulate",
        "params": {
            "context": {"state": &converted_state},
            "until": "fight_end",
            "collect": {"core_damage": "core_damage"}
        }
    });
    let req_act_roundtrip = json!({
        "jsonrpc": "2.0",
        "id": 13,
        "method": "act",
        "params": {
            "context": {"state": &converted_state},
            "actions": {"red": []},
            "expanded": true
        }
    });

    let req_act_str = req_act.to_string();
    let req_sim_str = req_sim.to_string();
    let req_rt_str = req_act_roundtrip.to_string();
    let (replies2, _, st2) = roundtrip(&[&req_act_str, &req_sim_str, &req_rt_str], &[]);
    assert!(st2.success());
    let by_id = |id: i64| replies2.iter().find(|r| r["id"] == id).unwrap().clone();

    assert_eq!(
        by_id(11)["result"]["state"]["blue"]["battle_skills"][0]["release"]["sub_effects"],
        converted_state["blue"]["battle_skills"][0]["release"]["sub_effects"]
    );
    assert_eq!(by_id(12)["result"]["settled"], true);
    assert_eq!(
        by_id(13)["result"]["state"]["blue"]["battle_skills"][0]["release"]["sub_effects"],
        converted_state["blue"]["battle_skills"][0]["release"]["sub_effects"]
    );
}

#[test]
fn rpc_simulate_defaults_to_outcome_collect() {
    let req_convert = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "convert",
        "params": {
            "input": skill_sub_effects_match_yaml(),
            "to": "state",
            "round": 2,
            "apply_actions": true
        }
    });
    let (convert_replies, stderr, st_conv) = roundtrip(&[&req_convert.to_string()], &[]);
    assert!(st_conv.success(), "stderr={stderr}");
    let state = &convert_replies[0]["result"]["state"];

    let req = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "simulate",
        "params": {
            "context": {"state": state}
        }
    });
    let req_str = req.to_string();
    let (replies, stderr, st) = roundtrip(&[&req_str], &[]);
    assert!(st.success(), "stderr={stderr}");
    let outcome = &replies[0]["result"]["collect"]["outcome"];
    for side in ["blue", "red"] {
        assert!(outcome[side]["core_damage"].is_i64(), "{replies:?}");
        assert!(outcome[side]["score"].is_i64(), "{replies:?}");
        assert!(outcome[side]["dynamic_score"].is_i64(), "{replies:?}");
        assert!(outcome[side]["turned_score"].is_i64(), "{replies:?}");
        assert_eq!(outcome[side]["towers"].as_array().unwrap().len(), 2);
        for u in outcome[side]["units"].as_array().unwrap() {
            assert!(u["alive"].is_u64(), "{u}");
            assert!(u["max_hp"].is_i64(), "{u}");
            assert!(u["death_ticks"].is_array(), "{u}");
        }
    }
    assert_eq!(outcome["blue"]["score"], outcome["red"]["core_damage"]);
    assert_eq!(outcome["red"]["score"], outcome["blue"]["core_damage"]);
    assert!(outcome["blue"].get("techs").is_none());
}

#[test]
fn rpc_catalog_rejects_invalid_params() {
    let unknown_key =
        json!({"jsonrpc": "2.0", "id": 4, "method": "catalog", "params": {"unexpected": 1}});
    let array_params = json!({"jsonrpc": "2.0", "id": 5, "method": "catalog", "params": []});
    let non_string_build =
        json!({"jsonrpc": "2.0", "id": 6, "method": "catalog", "params": {"build": 123}});
    let unknown_build =
        json!({"jsonrpc": "2.0", "id": 7, "method": "catalog", "params": {"build": "0.0.0.0.1"}});
    let empty_build =
        json!({"jsonrpc": "2.0", "id": 8, "method": "catalog", "params": {"build": ""}});

    let (replies, stderr, status) = roundtrip(
        &[
            &unknown_key.to_string(),
            &array_params.to_string(),
            &non_string_build.to_string(),
            &unknown_build.to_string(),
            &empty_build.to_string(),
        ],
        &[],
    );
    assert!(status.success(), "stderr={stderr}");
    let by_id = |id: i64| replies.iter().find(|r| r["id"] == id).unwrap().clone();
    for id in [4, 5, 6] {
        assert_eq!(by_id(id)["error"]["code"], -32602, "id={id}");
        assert_eq!(by_id(id)["error"]["data"]["kind"], "usage", "id={id}");
    }
    for id in [7, 8] {
        assert_eq!(by_id(id)["error"]["code"], -32001, "id={id}");
        assert_eq!(by_id(id)["error"]["data"]["kind"], "refused", "id={id}");
    }
}

#[test]
fn rpc_catalog_serves_current_build_and_refuses_foreign() {
    let current = mechabellum_build();
    let ok_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "catalog",
        "params": {"build": current}
    })
    .to_string();
    let foreign_req = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "catalog",
        "params": {"build": "0.0.0.0.1"}
    })
    .to_string();
    let (replies, stderr, status) = roundtrip(&[&ok_req, &foreign_req], &[]);
    assert!(status.success(), "stderr={stderr}");
    let ok_reply = replies.iter().find(|r| r["id"] == 1).unwrap();
    assert_eq!(ok_reply["result"]["schema_version"], 1);
    assert_eq!(ok_reply["result"]["build"], current);
    assert!(ok_reply["result"].get("version").is_none());

    let foreign_reply = replies.iter().find(|r| r["id"] == 2).unwrap();
    assert_eq!(foreign_reply["error"]["code"], -32001);
    assert_eq!(foreign_reply["error"]["data"]["kind"], "refused");
}

#[test]
fn rpc_catalog_export_and_param_validation() {
    let omit_params = json!({"jsonrpc": "2.0", "id": 1, "method": "catalog"});
    let empty_params = json!({"jsonrpc": "2.0", "id": 2, "method": "catalog", "params": {}});
    let null_params = json!({"jsonrpc": "2.0", "id": 3, "method": "catalog", "params": null});
    let explicit_build = json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "catalog",
        "params": {"build": mechabellum_build()}
    });

    let (replies, stderr, status) = roundtrip(
        &[
            &omit_params.to_string(),
            &empty_params.to_string(),
            &null_params.to_string(),
            &explicit_build.to_string(),
        ],
        &[],
    );
    assert!(status.success(), "stderr={stderr}");
    let by_id = |id: i64| replies.iter().find(|r| r["id"] == id).unwrap().clone();

    let cat1 = &by_id(1)["result"];
    let cat2 = &by_id(2)["result"];
    let cat3 = &by_id(3)["result"];
    let cat4 = &by_id(4)["result"];
    assert_eq!(cat1, cat2);
    assert_eq!(cat1, cat3);
    assert_eq!(cat1, cat4);
    assert!(cat1.get("version").is_none());
    assert_eq!(cat1["schema_version"], 1);
    assert_eq!(cat1["build"], mechabellum_build());
    assert_eq!(cat1["constants"]["tick_rate"], 20);
    assert_eq!(cat1["units"].as_object().unwrap().len(), 35);
    assert_eq!(cat1["units"]["fortress"]["price"]["supply"], 400);
    assert_eq!(
        cat1["units"]["crawler"]["footprint"],
        json!({"width": 50, "depth": 20})
    );
    assert_eq!(cat1["units"]["crawler"]["formation"]["slot_size"], 6.0);
    assert!(cat1["units"]["larva"].get("footprint").is_none());
    assert_eq!(cat1["units"]["larva"]["deployable"], false);
    assert_eq!(
        cat1["tower"]["footprint"],
        json!({"width": 20, "depth": 20})
    );
    assert_eq!(
        cat1["tower"]["local_positions"].as_array().unwrap().len(),
        2
    );
    assert_eq!(
        cat1["constructions"]["defensive_wall"]["footprint"],
        json!({"width": 60, "depth": 10})
    );
    assert_eq!(
        cat1["contraptions"]["interceptor"]["footprint"],
        json!({"width": 30, "depth": 30})
    );
    assert_eq!(cat1["officers"].as_object().unwrap().len(), 105);
    assert_eq!(cat1["blueprints"].as_object().unwrap().len(), 7);
    assert_eq!(cat1["equipments"].as_object().unwrap().len(), 28);
    assert_eq!(cat1["energy_tower_skills"].as_object().unwrap().len(), 5);
    assert_eq!(cat1["commander_skills"].as_object().unwrap().len(), 25);
    assert_eq!(cat1["advance_teams"].as_object().unwrap().len(), 29);
    let unit_reinforcements = cat1["unit_reinforcements"].as_array().unwrap();
    assert_eq!(unit_reinforcements.len(), 537);
    assert_eq!(
        unit_reinforcements
            .iter()
            .filter(|entry| entry.get("retired").and_then(Value::as_bool) != Some(true))
            .count(),
        491
    );
    assert_eq!(
        cat1["commander_skills"]["orbital_bombardment"]["deployment"]["shape"]["type"],
        "random_circle"
    );
    assert_eq!(
        cat1["commander_skills"]["orbital_bombardment"]["effect"]["sub_effect_count"],
        15
    );
    assert_eq!(
        cat1["commander_skills"]["ion_blast"]["deployment"]["shape"]["type"],
        "line"
    );
    assert_eq!(
        cat1["commander_skills"]["ion_blast"]["effect"]["sub_effect_count"],
        60
    );
    assert_eq!(
        cat1["commander_skills"]["sticky_oil_bomb"]["effect"]["category"],
        "terrain"
    );
    let parsed: mechcore_document::BuildCatalog =
        serde_json::from_value(cat1.clone()).expect("RPC catalog parses losslessly");
    assert_eq!(parsed.build, mechabellum_build());
}

fn layout_to_state(layout: &Value) -> Value {
    let mut state = layout.clone();
    state["kind"] = json!("state");
    for side in ["blue", "red"] {
        state[side]["reactor_core"] = json!(4500);
        state[side]["supply"] = json!(0);
        state[side]["next_index"] = json!({"unit": 100, "contraption": 100});
        if let Some(skills) = state[side]
            .get("battle_skills")
            .and_then(Value::as_array)
            .cloned()
        {
            let mut release_order = 0_usize;
            let panel: Vec<Value> = skills
                .into_iter()
                .enumerate()
                .map(|(idx, entry)| {
                    let name = entry["name"].clone();
                    if let Some(st) = entry.get("standing") {
                        json!({"index": idx, "name": name, "cooldown": 0, "standing": [st]})
                    } else {
                        let order = release_order;
                        release_order += 1;
                        json!({"index": idx, "name": name, "cooldown": 0, "release": {"order": order, "target": {"area": entry["positions"]}}})
                    }
                })
                .collect();
            state[side]["battle_skills"] = Value::Array(panel);
        }
    }
    state
}

fn assert_three_way_expanded_parity(dir: &Path, layout_yaml: &str) -> (Value, String) {
    let layout_path = dir.join("layout.yaml");
    let mcfr_path = dir.join("round.mcfr");
    let fight_mcfr_path = dir.join("fight_mcfr.yaml");
    let fight_layout_path = dir.join("fight_layout.yaml");
    fs::write(&layout_path, layout_yaml).unwrap();

    let st_mcfr = cli(
        dir,
        &["convert", "layout.yaml", "--to", "mcfr", "round.mcfr"],
    );
    assert!(
        st_mcfr.status.success(),
        "to mcfr failed: {}",
        String::from_utf8_lossy(&st_mcfr.stderr)
    );
    assert!(mcfr_path.exists());

    let from_mcfr_status = cli(
        dir,
        &[
            "convert",
            "round.mcfr",
            "--to",
            "fight",
            "--expanded",
            "fight_mcfr.yaml",
        ],
    );
    assert!(
        from_mcfr_status.status.success(),
        "mcfr -> expanded fight failed: {}",
        String::from_utf8_lossy(&from_mcfr_status.stderr)
    );

    let from_layout_status = cli(
        dir,
        &[
            "convert",
            "layout.yaml",
            "--to",
            "fight",
            "--expanded",
            "fight_layout.yaml",
        ],
    );
    assert!(
        from_layout_status.status.success(),
        "layout -> expanded fight failed: {}",
        String::from_utf8_lossy(&from_layout_status.stderr)
    );

    let fight_mcfr_yaml = fs::read_to_string(&fight_mcfr_path).unwrap();
    let fight_layout_yaml = fs::read_to_string(&fight_layout_path).unwrap();
    let fight_mcfr: Value = yaml_serde::from_str(&fight_mcfr_yaml).unwrap();
    let fight_layout: Value = yaml_serde::from_str(&fight_layout_yaml).unwrap();
    assert_eq!(fight_mcfr["outcome"], fight_layout["outcome"]);

    let layout_val: Value = yaml_serde::from_str(layout_yaml).unwrap();
    let req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "simulate",
        "params": {
            "context": {"state": layout_to_state(&layout_val)}
        }
    });
    let (replies, stderr, st_rpc) = roundtrip(&[&req.to_string()], &[]);
    assert!(st_rpc.success(), "rpc simulate stderr={stderr}");
    assert_eq!(replies[0]["result"]["settled"], true, "{replies:?}");
    let rpc_outcome = &replies[0]["result"]["collect"]["outcome"];
    assert_eq!(fight_mcfr["outcome"], *rpc_outcome);

    let st_verify = cli(dir, &["verify", "fight_mcfr.yaml"]);
    assert!(
        st_verify.status.success(),
        "verify expanded fight failed: stdout={} stderr={}",
        String::from_utf8_lossy(&st_verify.stdout),
        String::from_utf8_lossy(&st_verify.stderr)
    );

    (fight_mcfr, fight_mcfr_yaml)
}

#[test]
fn rpc_expanded_outcome_parity_rebirth_evolution_mind_control_and_towers() {
    let dir = TempDir::new().unwrap();
    let layout = "\
kind: layout
map_id: 1021
seed: 4242
round: 2
blue:
  techs:
    rhino: [combat_evolvement]
    phoenix: [quantum_reassembly]
    crawler: [replicate]
  units:
  - {name: rhino, index: 0, position: {x: 5, y: -35}}
  - {name: phoenix, index: 1, position: {x: 0, y: -150}}
  - {name: crawler, index: 2, position: {x: 5, y: -180}}
red:
  units:
  - {name: hacker, index: 0, position: {x: 5, y: -45}, equipments: [dominion_core]}
  - {name: arclight, index: 1, position: {x: 0, y: -80}}
  - {name: phoenix, index: 2, position: {x: 0, y: -220}}
";
    let (fight, fight_yaml) = assert_three_way_expanded_parity(dir.path(), layout);
    let outcome = &fight["outcome"];

    // Aligned totals on both sides.
    assert_eq!(outcome["blue"]["score"], outcome["red"]["core_damage"]);
    assert_eq!(outcome["red"]["score"], outcome["blue"]["core_damage"]);

    // Blue Rhino with Combat Evolvement must show dynamically grown max_hp (> base 18758).
    let rhino = &outcome["blue"]["units"][0];
    assert_eq!(rhino["index"], 0);
    assert!(
        rhino["max_hp"].as_i64().unwrap() > 18758,
        "expected Combat Evolvement max_hp growth, got {rhino}"
    );
    // Mind-controlled / killed exit accounting: alive + death_ticks.len() == catalog member count.
    assert_eq!(
        rhino["alive"].as_u64().unwrap() + rhino["death_ticks"].as_array().unwrap().len() as u64,
        1
    );
    if rhino["alive_turned"].as_u64().unwrap() > 0 {
        assert!(outcome["red"]["turned_score"].as_i64().unwrap() > 0);
    }

    // Tampering an expanded field (e.g. max_hp) must fail `mechcore verify`.
    let tampered = fight_yaml.replacen(
        &format!("max_hp: {}", rhino["max_hp"].as_i64().unwrap()),
        &format!("max_hp: {}", rhino["max_hp"].as_i64().unwrap() + 1),
        1,
    );
    fs::write(dir.path().join("tampered.yaml"), tampered).unwrap();
    let st_tampered = cli(dir.path(), &["verify", "tampered.yaml"]);
    assert!(
        !st_tampered.status.success(),
        "verify unexpectedly accepted tampered expanded max_hp"
    );

    // `format --expanded` preserves expanded outcome byte-for-byte, while `format` collapses to compact.
    let fmt_exp = cli(dir.path(), &["format", "--expanded", "fight_mcfr.yaml"]);
    assert!(
        fmt_exp.status.success(),
        "{}",
        String::from_utf8_lossy(&fmt_exp.stderr)
    );
    assert_eq!(String::from_utf8(fmt_exp.stdout).unwrap(), fight_yaml);

    let fmt_compact = cli(dir.path(), &["format", "fight_mcfr.yaml"]);
    assert!(
        fmt_compact.status.success(),
        "{}",
        String::from_utf8_lossy(&fmt_compact.stderr)
    );
    let compact_doc: Value = yaml_serde::from_slice(&fmt_compact.stdout).unwrap();
    assert!(compact_doc["outcome"]["blue"].get("score").is_none());
    assert!(compact_doc["outcome"]["blue"].get("towers").is_none());
    assert!(compact_doc["outcome"]["blue"].get("summons").is_none());
}

#[test]
fn rpc_expanded_outcome_parity_rebirth_mind_control_and_score_conservation() {
    let dir = TempDir::new().unwrap();
    // Phoenix (quantum_reassembly) dies near enemy Fortress then reborns and fights Hacker/Steel Balls.
    let layout = "\
kind: layout
map_id: 1021
seed: 536648839
round: 2
blue:
  officers: [fortified_hacker]
  techs:
    phoenix: [quantum_reassembly]
  units:
  - {name: hacker, index: 0, position: {x: 5, y: -25}, level: 9}
  - {name: phoenix, index: 1, position: {x: -60, y: -40}}
  - {name: phoenix, index: 2, position: {x: 120, y: -260}}
red:
  techs:
    fortress: [anti_air_barrage]
  units:
  - {name: hacker, index: 0, position: {x: 5, y: -25}, equipments: [dominion_core]}
  - {name: steel_ball, index: 1, position: {x: 105, y: -50}}
  - {name: fortress, index: 2, position: {x: -40, y: -40}}
";
    let (fight, _) = assert_three_way_expanded_parity(dir.path(), layout);
    let outcome = &fight["outcome"];

    // Verify full score accounting equation on both sides:
    // side.score == sum(units.score) + sum(summons.score) + dynamic_score + turned_score == opp.core_damage
    for (side, opp) in [("blue", "red"), ("red", "blue")] {
        let s = &outcome[side];
        let u_sum: i64 = s["units"]
            .as_array()
            .unwrap()
            .iter()
            .map(|u| u["score"].as_i64().unwrap())
            .sum();
        let sum_sum: i64 = s.get("summons").and_then(Value::as_array).map_or(0, |arr| {
            arr.iter().map(|m| m["score"].as_i64().unwrap()).sum()
        });
        let expected = u_sum
            + sum_sum
            + s["dynamic_score"].as_i64().unwrap()
            + s["turned_score"].as_i64().unwrap();
        assert_eq!(s["score"].as_i64().unwrap(), expected, "{side}: {s}");
        assert_eq!(s["score"], outcome[opp]["core_damage"], "{side}: {s}");
    }

    // At least one side had alive_turned > 0, and opposite turned_score matched.
    let blue_turned_from_units: i64 = outcome["blue"]["units"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["turned_score"].as_i64().unwrap())
        .sum();
    let red_turned_from_units: i64 = outcome["red"]["units"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["turned_score"].as_i64().unwrap())
        .sum();
    assert!(
        blue_turned_from_units > 0 || red_turned_from_units > 0,
        "expected mind-control turnover in {outcome}"
    );
    assert_eq!(
        outcome["red"]["turned_score"].as_i64().unwrap(),
        blue_turned_from_units
    );
    assert_eq!(
        outcome["blue"]["turned_score"].as_i64().unwrap(),
        red_turned_from_units
    );

    // Blue Phoenixes carry `quantum_reassembly`: verify rebirth death tick invariants
    // (`alive + death_ticks + reborn_death_ticks == 2` and `rebirth_death_ticks == alive_reborn + reborn_death_ticks`).
    for unit in outcome["blue"]["units"].as_array().unwrap() {
        let idx = unit["index"].as_i64().unwrap();
        if idx == 1 || idx == 2 {
            let alive = usize::try_from(unit["alive"].as_u64().unwrap()).unwrap();
            let alive_reborn = usize::try_from(unit["alive_reborn"].as_u64().unwrap()).unwrap();
            let deaths = unit["death_ticks"].as_array().unwrap().len();
            let rebirth_deaths = unit
                .get("rebirth_death_ticks")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let reborn_deaths = unit
                .get("reborn_death_ticks")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            assert_eq!(alive + deaths + reborn_deaths, 2, "unit={unit}");
            assert_eq!(rebirth_deaths, alive_reborn + reborn_deaths, "unit={unit}");
        }
    }
}

#[test]
fn rpc_expanded_outcome_parity_rebirth_death_ticks() {
    let dir = TempDir::new().unwrap();
    // Near Phoenixes (`index: 0`, `quantum_reassembly`) die early (ticks 23, 37), revive
    // behind the far pair (`index: 1`), and later die again (`reborn_death_ticks`).
    // Far Phoenixes (`index: 1`) die with no Phoenix left to follow, so their rebirth fails
    // and they record only fatal `death_ticks` (no `rebirth_death_ticks` / `reborn_death_ticks`).
    let layout = "\
kind: layout
map_id: 1021
seed: 4242
round: 1
blue:
  techs:
    phoenix: [quantum_reassembly]
  units:
  - {name: phoenix, index: 0, position: {x: -60, y: -40}}
  - {name: phoenix, index: 1, position: {x: 120, y: -260}}
red:
  techs:
    fortress: [anti_air_barrage]
  units:
  - {name: fortress, index: 0, position: {x: 0, y: -40}}
";
    let (fight, _) = assert_three_way_expanded_parity(dir.path(), layout);
    let near = &fight["outcome"]["blue"]["units"][0];
    let far = &fight["outcome"]["blue"]["units"][1];
    assert_eq!(near["index"], 0);
    assert_eq!(far["index"], 1);

    // Near pair: both died once, revived, then died again.
    assert_eq!(near["alive"], 0);
    assert_eq!(near["alive_reborn"], 0);
    assert_eq!(near["death_ticks"].as_array().unwrap().len(), 0);
    let near_rebirth = near["rebirth_death_ticks"].as_array().unwrap();
    let near_reborn_deaths = near["reborn_death_ticks"].as_array().unwrap();
    assert_eq!(near_rebirth.len(), 2, "near={near}");
    assert_eq!(near_reborn_deaths.len(), 2, "near={near}");
    assert!(
        near_rebirth[0].as_u64().unwrap() < near_reborn_deaths[0].as_u64().unwrap(),
        "near={near}"
    );

    // Far pair: both died without ever reviving -> only `death_ticks`, sparse rebirth fields omitted.
    assert_eq!(far["alive"], 0);
    assert_eq!(far["alive_reborn"], 0);
    assert_eq!(far["death_ticks"].as_array().unwrap().len(), 2, "far={far}");
    assert!(far.get("rebirth_death_ticks").is_none(), "far={far}");
    assert!(far.get("reborn_death_ticks").is_none(), "far={far}");
}

#[test]
fn rpc_expanded_outcome_parity_constructions_shields_missiles_summons_and_oils() {
    let dir = TempDir::new().unwrap();
    let layout = "\
kind: layout
map_id: 1021
seed: 4242
round: 3
blue:
  units:
  - {name: crawler, index: 0, position: {x: 5, y: -80}}
  - {name: mustang, index: 1, position: {x: 55, y: -120}}
  constructions:
  - {name: defensive_wall, index: 0, position: {x: 0, y: -35}}
  - {name: rapid_fire_turret, index: 1, position: {x: 80, y: -60}}
  contraptions:
  - {name: shield, index: 0, position: {x: -50, y: -110}}
  - {name: interceptor, index: 1, position: {x: 55, y: -65}}
  - {name: missile, index: 2, position: {x: 5, y: -65}}
  - {name: missile, index: 3, position: {x: 205, y: -255}}
  battle_skills:
  - {name: shield_airdrop, standing: {position: {x: -140, y: -140}}}
  - {name: wasp_swarm, positions: [{x: 0, y: -90}]}
  - {name: sticky_oil_bomb, positions: [{x: -30, y: -120}, {x: 60, y: -120}]}
red:
  units:
  - {name: crawler, index: 0, position: {x: 5, y: -40}}
  - {name: marksman, index: 1, position: {x: -60, y: -180}}
  constructions:
  - {name: anti_armor_turret, index: 0, position: {x: -80, y: -60}}
  contraptions:
  - {name: interceptor, index: 0, position: {x: -55, y: -65}}
  - {name: missile, index: 1, position: {x: -5, y: -65}}
  battle_skills:
  - {name: shield_airdrop, positions: [{x: 40, y: -90}]}
";
    let (fight, _) = assert_three_way_expanded_parity(dir.path(), layout);
    let outcome = &fight["outcome"];

    // Constuctions: blue has wall (5 segments max) + turret.
    assert_eq!(
        outcome["blue"]["constructions"].as_array().unwrap().len(),
        2
    );
    assert_eq!(outcome["red"]["constructions"].as_array().unwrap().len(), 1);

    // Shields: blue has contraption + standing battle_skill; red has airdrop release.
    assert_eq!(outcome["blue"]["shields"].as_array().unwrap().len(), 2);
    assert_eq!(outcome["red"]["shields"].as_array().unwrap().len(), 1);

    // Interceptors & Missiles dense.
    assert_eq!(outcome["blue"]["interceptors"].as_array().unwrap().len(), 1);
    let blue_missiles = outcome["blue"]["missiles"].as_array().unwrap();
    assert_eq!(blue_missiles.len(), 2);
    // Missile index 2 fires at approaching enemies; far corner missile 3 stays untriggered.
    assert_eq!(blue_missiles[1]["index"], 3);
    assert_eq!(blue_missiles[1]["retained"], true);
    assert_eq!(blue_missiles[1]["status"], "untriggered");
    assert_ne!(blue_missiles[0]["status"], "untriggered");
    assert!(blue_missiles[0]["triggered_tick"].is_u64());
    assert!(blue_missiles[0]["target"].is_object());
    assert!(blue_missiles[0]["damage_real"].is_i64());
    assert!(blue_missiles[0]["kills"].is_i64());

    // Summons: blue wasp_swarm (ordinal 1 -> normalized 1).
    let summons = outcome["blue"]["summons"].as_array().unwrap();
    assert_eq!(summons.len(), 1);
    assert!(summons[0]["spawned"].as_u64().unwrap() <= 12);
    assert_eq!(
        summons[0]["alive"].as_u64().unwrap()
            + summons[0]["death_ticks"].as_array().unwrap().len() as u64,
        summons[0]["spawned"].as_u64().unwrap()
    );

    // Oils: dense entry with explicit retained bool.
    let oils = outcome["blue"]["oils"].as_array().unwrap();
    assert_eq!(oils.len(), 1);
    assert!(oils[0]["retained"].is_boolean());
}

#[test]
fn rpc_expanded_outcome_summon_square_scatter_all_assigned() {
    let dir = TempDir::new().unwrap();
    let layout = "\
kind: layout
map_id: 1021
seed: 4242
round: 3
blue:
  units:
  - {name: fortress, index: 0, position: {x: 0, y: -260}}
  battle_skills:
  - {name: wasp_swarm, positions: [{x: -180, y: -200}]}
  - {name: underground_threat, positions: [{x: 180, y: -200}]}
red:
  units:
  - {name: fortress, index: 0, position: {x: 0, y: -260}}
";
    let (fight, _) = assert_three_way_expanded_parity(dir.path(), layout);
    let blue = &fight["outcome"]["blue"];
    let summons = blue["summons"].as_array().unwrap();
    assert_eq!(summons.len(), 2, "blue={blue}");
    assert_eq!(summons[0]["spawned"], 12, "wasp_swarm={}", summons[0]);
    assert_eq!(
        summons[1]["spawned"], 36,
        "underground_threat={}",
        summons[1]
    );
    assert_eq!(blue["dynamic_score"], 0, "blue={blue}");
}

#[test]
fn rpc_expanded_outcome_same_tick_missile_absorbed_on_spawn() {
    let dir = TempDir::new().unwrap();
    let layout = "\
kind: layout
map_id: 1021
seed: 4242
round: 3
blue:
  units:
  - {name: marksman, index: 0, position: {x: 0, y: -150}}
  contraptions:
  - {name: missile, index: 0, position: {x: 290, y: -10}}
  battle_skills:
  - {name: lightning_storm, positions: [{x: 0, y: 100}]}
red:
  units:
  - {name: crawler, index: 0, position: {x: -275, y: -20}}
  battle_skills:
  - {name: shield_airdrop, standing: {position: {x: -255, y: -10}}}
";
    let (fight, _) = assert_three_way_expanded_parity(dir.path(), layout);
    let missiles = fight["outcome"]["blue"]["missiles"].as_array().unwrap();
    assert_eq!(missiles.len(), 1, "missiles={missiles:?}");
    let m0 = &missiles[0];
    assert_eq!(m0["index"], 0);
    assert_eq!(m0["retained"], false);
    assert_eq!(m0["status"], "absorbed");
    assert_eq!(m0["triggered_tick"], 1);
    assert_eq!(m0["resolved_tick"], 1);
}
