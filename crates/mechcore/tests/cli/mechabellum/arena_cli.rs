//! End-to-end tests of the arena JSON-RPC 2.0 `solve` dispatch and adjudication protocol.
use crate::support;
use serde_json::{Value, json};
use std::{fs, path::Path, process::Output};
use tempfile::TempDir;

fn cli(directory: &Path, args: &[&str]) -> Output {
    support::mechcore_cmd()
        .current_dir(directory)
        .args(args)
        .output()
        .unwrap()
}

fn success(output: Output) -> Vec<u8> {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

const BOT: &str = r#"import json, pathlib, sys, time

bot_name = sys.argv[1] if len(sys.argv) > 1 and sys.argv[1] not in ("resign", "stall", "illegal") else "original"
flags = set(sys.argv[1:])
wire = pathlib.Path("bot-wire.jsonl")
side_for_log = None
req_seq = 0

def record(direction, phase, line):
    if wire.exists() and side_for_log is not None:
        try:
            message = json.loads(line)
        except ValueError:
            message = line
        with pathlib.Path(f"bot-wire-{side_for_log}.jsonl").open("a") as f:
            print(json.dumps(dict(slot=side_for_log, direction=direction, phase=phase, message=message)), file=f)

def send(obj, phase="solve"):
    line = json.dumps(obj)
    record("bot_to_host", phase, line)
    print(line, flush=True)

def read_msg(phase="solve"):
    while True:
        line = input()
        if not line.strip():
            continue
        record("host_to_bot", phase, line)
        return json.loads(line)

def rpc_req(method, params):
    global req_seq
    req_seq += 1
    return {"jsonrpc": "2.0", "id": req_seq, "method": method, "params": params}

def ask(method, params):
    req = rpc_req(method, params)
    send(req)
    reply = read_msg()
    assert reply["id"] == req["id"], reply
    return reply

for raw in sys.stdin:
    if not raw.strip():
        continue
    msg = json.loads(raw)
    method = msg["method"]
    msg_id = msg["id"]
    if method == "initialize":
        p = msg["params"]
        caps = p["capabilities"]
        assert p["protocol"] == "mechcore-rpc"
        assert sorted(p["pack"].keys()) == ["fingerprint", "id", "rules_schema_version"]
        assert p["pack"]["rules_schema_version"] == 2
        assert caps["methods"] == ["rules", "convert", "act", "simulate"]
        reply = {"jsonrpc": "2.0", "id": msg_id, "result": {"name": bot_name}}
        # Delay wire recording until first solve tells us our side, or record on flush once side is known.
        init_host_msg = raw.strip()
        init_bot_msg = json.dumps(reply)
        print(init_bot_msg, flush=True)
        continue

    assert method == "solve", msg
    p = msg["params"]
    side = p["slot"]
    if side_for_log is None:
        side_for_log = side
        record("host_to_bot", "initialize", init_host_msg)
        record("bot_to_host", "initialize", init_bot_msg)
    record("host_to_bot", "solve", raw.strip())

    prob = p["problem"]
    st = prob["state"]
    n = st["round"]
    ref = prob["ref"]
    limits = p["limits"]

    limits_file = pathlib.Path("limits.json")
    if limits_file.exists():
        assert [limits["timeout"], limits["parallel"]] == json.loads(limits_file.read_text()), limits

    # Problem invariants: expanded tech_loadout & mode_state.reinforce.pool, pure JSON, neutral across sides.
    assert isinstance(st["blue"]["mode_state"]["tech_loadout"], dict) and isinstance(st["red"]["mode_state"]["tech_loadout"], dict)
    if st["mode_state"]["reinforce"]["enabled"]:
        assert isinstance(st["mode_state"]["reinforce"]["pool"], dict)
    else:
        assert "pool" not in st["mode_state"]["reinforce"]
    assert "name" not in st["blue"] and "elo_score" not in st["blue"]
    pathlib.Path(f"{side}-{n}.json").write_text(json.dumps(prob, sort_keys=True))

    if n > 0 and "resign" in flags:
        own = [{"type": "concede"}]
    elif n == 0:
        assert not prob.get("history")
        offers = st[side]["mode_state"]["offers"]
        other = "red" if side == "blue" else "blue"
        other_offers = st[other]["mode_state"]["offers"]
        idx = 2 if side == "blue" else 1
        own_offer = offers[idx]
        other_offer = other_offers[1 if side == "blue" else 2]
        own = [{"type": "choose_advance_team", "index": idx, "name": own_offer["team"], "specialist": own_offer["specialist"]}]
        other_acts = [{"type": "choose_advance_team", "index": 1 if side == "blue" else 2, "name": other_offer["team"], "specialist": other_offer["specialist"]}]

        # The deadline test times the red deployment. Keep unrelated host trials
        # in the protocol test so an overloaded worker cannot time out blue at R0.
        if not pathlib.Path("clock-test").exists():
            assert "error" in ask("act", {"context": {"ref": ref}, "actions": {"blue": []}})
            assert ask("simulate", {"context": {"ref": ref}, "actions": {side: own, other: other_acts}})["result"]["stop"] == "no_fight"
            assert "state" in ask("act", {"context": {"ref": ref}, "actions": {side: own}})["result"]
    elif n == 1:
        assert len(prob["history"]) == 1 and prob["history"][0]["round"] == 0
        prior = prob["history"][0]
        assert "map" not in prior["state"] and "build" not in prior["state"]
        assert "tech_loadout" not in prior["state"]["blue"]["mode_state"]
        assert prior["actions"]["blue"][0]["type"] == "choose_advance_team"
        if "stall" in flags and side == "red":
            time.sleep(5)
            break
        if "illegal" in flags and side == "red":
            send({"jsonrpc": "2.0", "id": msg_id, "result": {"actions": [{"type": "buy_unit", "name": "vulcan"}]}})
            continue
        own = []
        if side == "blue" and not pathlib.Path("clock-test").exists():
            death = {"type": "unit_died"}
            project = {"from": "events", "where": death, "select": ["tick", "ordinal", "object", "side", "formation", "position", "last_hit"]}
            collect = {
                "timeline": project, "total": {"count": death}, "first": {"first": death},
                "second": {"nth": 2, "where": death}, "last": {"last": death},
                "sides": {"count": death, "group_by": "side"}, "cohort": "opening_deaths",
                "outcome": "outcome",
            }
            batch = [
                rpc_req("simulate", {"context": {"ref": ref}, "collect": collect}),
                rpc_req("simulate", {"context": {"ref": ref}, "until": {"count": {"where": death, "at_least": 1}}, "collect": collect}),
                rpc_req("simulate", {"context": {"ref": ref}, "until": {"tick": 0}, "collect": {"opening": "opening_deaths"}}),
                rpc_req("simulate", {"context": {"ref": ref}, "until": {"bogus": 5}}),
                rpc_req("act", {"context": {"ref": ref}, "actions": {"red": [{"type": "invalid"}]}}),
                rpc_req("act", {"context": {"ref": ref}, "actions": {}}),
            ]
            send(batch)
            replies = {r["id"]: r for r in (read_msg() for _ in range(len(batch)))}
            assert "error" in replies[batch[3]["id"]] and "error" in replies[batch[4]["id"]] and "state" in replies[batch[5]["id"]]["result"]
            full, limited, tick0 = (replies[batch[i]["id"]]["result"] for i in [0, 1, 2])
            assert tick0["tick"] == 0 and not tick0["settled"] and tick0["collect"]["opening"] and all(c["first_death_tick"] is None for c in tick0["collect"]["opening"])
            rows = full["collect"]["timeline"]
            assert full["settled"] and rows and full["collect"]["total"] == len(rows)
            assert [full["collect"][k] for k in ["first", "second", "last"]] == [rows[i]["tick"] for i in [0, 1, -1]]
            assert sum(g["value"] for g in full["collect"]["sides"]) == len(rows)
            assert limited["collect"]["timeline"] == [r for r in rows if r["tick"] == rows[0]["tick"]]
            assert limited["tick"] == rows[0]["tick"] and "outcome" not in limited["collect"]
            death_ticks = {r["object"]["id"]: r["tick"] for r in reversed(rows)}
            cohort = full["collect"]["cohort"]
            assert len(cohort) >= 2 and all(c["first_death_tick"] == death_ticks.get(c["object"]["id"]) for c in cohort)

            buy = {"type": "buy_unit", "name": "crawler"}
            bought = ask("act", {"context": {"ref": ref}, "actions": {"blue": [buy]}})["result"]["state"]
            fresh = ask("act", {"context": {"ref": ref}, "actions": {}})["result"]["state"]
            assert len(bought["blue"]["units"]) == len(fresh["blue"]["units"]) + 1
            assert bought["red"] == fresh["red"]
            pathlib.Path("trial.json").write_text(json.dumps(full["collect"]))
    else:
        assert n == 2 and "offers" in st["mode_state"]["reinforce"]
        offers = st["mode_state"]["reinforce"]["offers"]
        decline = {"type": "choose_reinforce_item", "index": len(offers) - 1, "name": offers[-1]["name"]}
        assert "error" in ask("act", {"context": {"ref": ref}, "actions": {"blue": []}})
        assert "error" in ask("simulate", {"context": {"ref": ref}, "actions": {side: [decline]}})
        both = {s: [decline] for s in ["blue", "red"]}
        handled = ask("act", {"context": {"ref": ref}, "actions": both})["result"]["state"]
        assert all(handled[s]["mode_state"]["reinforce"]["choice"] == len(offers) - 1 for s in both)
        wrong = {"blue": [{"type": "buy_unit", "name": "crawler"}, decline], "red": [decline]}
        err = ask("act", {"context": {"ref": ref}, "actions": wrong})["error"]
        assert err["data"]["details"] == {"slot": "blue", "action_index": 0}
        own = [decline]
        if side == "red":
            own = [{"type": "concede"}]

    send({"jsonrpc": "2.0", "id": msg_id, "result": {"actions": own}})
"#;

fn fixture() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("bot.py"), BOT).unwrap();
    dir
}

fn json_lines(path: &Path) -> Vec<Value> {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn play(dir: &Path, args: &[&str]) -> Output {
    let mut command = vec![
        "arena",
        "new",
        "--seed",
        "7",
        "--map",
        "training_base",
        "--bot",
        "blue=exec python3 bot.py",
    ];
    command.extend(args);
    cli(dir, &command)
}

#[test]
fn parallel_trials_match_the_recording_and_leave_both_openings_unchanged() {
    let dir = fixture();
    let dir = dir.path();
    fs::write(dir.join("limits.json"), "[null, 1]").unwrap();
    fs::write(dir.join("bot-wire.jsonl"), "").unwrap();
    let bytes = success(play(
        dir,
        &[
            "--bot",
            "red=exec python3 bot.py",
            "--parallel",
            "1",
            "--timeout",
            "0",
            "--log",
            "arena.jsonl",
        ],
    ));
    let game = support::engine().read_stream(&bytes).unwrap();
    let log = json_lines(&dir.join("arena.jsonl"));
    for ([query, reply], side) in log[..4].as_chunks::<2>().0.iter().zip(["blue", "red"]) {
        assert_eq!(query["slot"], side);
        assert_eq!(query["direction"], "host_to_bot");
        assert_eq!(query["phase"], "initialize");
        assert_eq!(query["message"]["method"], "initialize");
        assert_eq!(reply["slot"], side);
        assert_eq!(reply["direction"], "bot_to_host");
        assert_eq!(reply["phase"], "initialize");
        assert_eq!(reply["message"]["result"]["name"], "original");
    }
    assert_bot_wire_logs(dir, &log);
    assert_eq!(game.result.unwrap()["winner"], json!(["blue"]));
    for round in 0..=2 {
        assert_eq!(
            fs::read(dir.join(format!("blue-{round}.json"))).unwrap(),
            fs::read(dir.join(format!("red-{round}.json"))).unwrap()
        );
    }
    assert_trial_matches_mcfr(dir, &bytes);
}

fn assert_trial_matches_mcfr(dir: &Path, match_bytes: &[u8]) {
    fs::write(dir.join("match.yaml"), match_bytes).unwrap();
    success(cli(
        dir,
        &[
            "convert",
            "match.yaml",
            "--round",
            "1",
            "--to",
            "mcfr",
            "round.mcfr",
        ],
    ));
    let sql = success(cli(
        dir,
        &["query", "round.mcfr", "--query", "death-timeline"],
    ));
    let offline: Value = serde_json::from_slice(&sql).unwrap();
    let positions: Value = serde_json::from_slice(&success(cli(
        dir,
        &[
            "query",
            "round.mcfr",
            "--sql",
            "SELECT position__x, position__y, position__z FROM events WHERE type='unit_died' ORDER BY tick, ordinal",
        ],
    )))
    .unwrap();
    let collected: Value =
        serde_json::from_slice(&fs::read(dir.join("trial.json")).unwrap()).unwrap();
    let rows = collected["timeline"].as_array().unwrap();
    let expected = offline["rows"].as_array().unwrap();
    let columns = offline["columns"].as_array().unwrap();
    let column = |name: &str| columns.iter().position(|c| c == name).unwrap();
    assert_eq!(rows.len(), expected.len());
    let positions = positions["rows"].as_array().unwrap();
    assert_eq!(rows.len(), positions.len());
    for ((row, sql), position) in rows.iter().zip(expected).zip(positions) {
        assert_eq!(
            [
                &row["tick"],
                &row["ordinal"],
                &row["object"]["id"],
                &row["formation"],
            ],
            [
                &sql[column("tick")],
                &sql[column("ordinal")],
                &sql[column("unit_id")],
                &sql[column("formation_id")]
            ]
        );
        assert_eq!(
            row["side"],
            if sql[column("team_id")] == 0 {
                "blue"
            } else {
                "red"
            }
        );
        assert_eq!(
            row["position"],
            json!({"x": position[0], "y": position[1], "z": position[2]})
        );
        assert_eq!(
            row["last_hit"]["source"]["kind"],
            sql[column("last_hit_kind")]
        );
        assert_eq!(row["last_hit"]["source"]["id"], sql[column("last_hit_id")]);
        assert_eq!(row["last_hit"]["amount"], sql[column("last_hit_amount")]);
    }
    let fight = success(cli(
        dir,
        &["convert", "round.mcfr", "--to", "fight", "--expanded"],
    ));
    let fight: Value = yaml_serde::from_slice(&fight).unwrap();
    for side in ["blue", "red"] {
        assert_eq!(collected["outcome"][side], fight["outcome"][side]);
    }
}

fn assert_bot_wire_logs(dir: &Path, full_log: &[Value]) {
    let mut total = 0;
    for side in ["blue", "red"] {
        let recorded: Vec<Value> = full_log
            .iter()
            .filter(|entry| entry["slot"] == side)
            .cloned()
            .collect();
        let wire = json_lines(&dir.join(format!("bot-wire-{side}.jsonl")));
        assert_eq!(recorded, wire);
        total += wire.len();
    }
    assert_eq!(full_log.len(), total);
}

#[test]
fn deadline_and_illegal_deploy_adjudicate_as_concede() {
    for (flag, expect_illegal_in_log) in [("stall", false), ("illegal", true)] {
        let dir = fixture();
        fs::write(dir.path().join("clock-test"), "").unwrap();
        let args = [
            "--bot",
            &format!("red=exec python3 bot.py {flag}"),
            "--timeout",
            "2",
            "--log",
            "adj.jsonl",
        ];
        let bytes = success(play(dir.path(), &args));
        let game = support::engine().read_stream(&bytes).unwrap();
        assert_eq!(game.result.unwrap()["winner"], json!(["blue"]));
        assert_eq!(
            game.rounds.last().unwrap().actions.as_ref().unwrap()["red"],
            json!([{"type":"concede"}])
        );
        if expect_illegal_in_log {
            let log = json_lines(&dir.path().join("adj.jsonl"));
            assert!(log.iter().any(|entry| {
                entry["slot"] == "red"
                    && entry["direction"] == "bot_to_host"
                    && entry["message"]["result"]["actions"][0]["name"] == "vulcan"
            }));
        }
    }
}

#[test]
fn opening_illegal_or_timeout_fails_with_exit_5() {
    let dir = fixture();
    let bad_open = r#"import json, sys
for line in sys.stdin:
    msg = json.loads(line)
    if msg["method"] == "initialize":
        print(json.dumps({"jsonrpc": "2.0", "id": msg["id"], "result": {"name": "bad-open"}}), flush=True)
    else:
        print(json.dumps({"jsonrpc": "2.0", "id": msg["id"], "result": {"actions": []}}), flush=True)
"#;
    fs::write(dir.path().join("bad_open.py"), bad_open).unwrap();
    let out = play(dir.path(), &["--bot", "red=exec python3 bad_open.py"]);
    assert_eq!(out.status.code(), Some(5));
    assert_eq!(out.stdout, [] as [u8; 0]);
    let err: Value =
        serde_json::from_str(String::from_utf8_lossy(&out.stderr).lines().last().unwrap()).unwrap();
    assert_eq!(err["kind"], "failed");
}

#[test]
fn load_reopens_only_the_selected_round_and_uses_the_new_bot_names() {
    let dir = fixture();
    let source = support::sample_rpc_match_yaml();
    fs::write(dir.path().join("match.yaml"), source).unwrap();
    let out = success(cli(
        dir.path(),
        &[
            "arena",
            "load",
            "match.yaml",
            "--round",
            "2",
            "--bot",
            "blue=python3 bot.py resign",
            "--bot",
            "red=python3 bot.py",
        ],
    ));
    let engine = support::engine();
    let before = engine.read_stream(source.as_bytes()).unwrap();
    let game = engine.read_stream(&out).unwrap();
    assert_eq!(game.header.board()["blue"]["name"], "original");
    assert_eq!(game.header.board()["source"], "simulator");
    for (i, turn) in game.rounds.iter().enumerate() {
        assert_eq!(turn.opening, before.rounds[i].opening);
        if i < 2 {
            assert_eq!(turn.actions, before.rounds[i].actions);
        }
    }
    assert_eq!(game.result.unwrap()["winner"], json!(["red"]));
    assert!(!dir.path().join("red-2.json").exists());
    assert_eq!(
        fs::read_to_string(dir.path().join("match.yaml")).unwrap(),
        source
    );
}

#[test]
fn bot_exit_fails_with_empty_match_output() {
    let dir = fixture();
    let output = play(
        dir.path(),
        &[
            "--bot",
            "red=python3 -c 'import json, sys; msg = json.loads(input()); sys.exit(3)'",
        ],
    );
    assert!(!output.status.success());
    assert_eq!(output.stdout, [] as [u8; 0]);
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["kind"], "failed");
    assert_eq!(error["operation"], "arena");
}

#[test]
fn log_retains_the_last_failed_exchange() {
    let dir = fixture();
    fs::write(
        dir.path().join("broken.py"),
        "import json, sys\nmsg = json.loads(input())\nprint(json.dumps({'jsonrpc':'2.0','id':msg['id'],'result':{'name':'broken'}}), flush=True)\ninput()\nsys.stdout.buffer.write(bytes([255, 10]))\n",
    )
    .unwrap();
    let args = [
        "arena",
        "new",
        "--bot",
        "blue=exec python3 broken.py",
        "--bot",
        "red=exec python3 bot.py",
        "--log",
        "session.jsonl",
    ];
    let output = cli(dir.path(), &args);
    assert!(!output.status.success());
    assert_eq!(output.stdout, [] as [u8; 0]);
    let path = dir.path().join("session.jsonl");
    let rows = json_lines(&path);
    assert_eq!(
        rows.last().unwrap(),
        &json!({"slot":"blue","direction":"bot_to_host","phase":"solve","message":{"bytes":[255]}})
    );
    let retry = cli(dir.path(), &args);
    assert!(!retry.status.success());
    let error: Value = serde_json::from_slice(&retry.stderr).unwrap();
    assert!(
        error["reason"]
            .as_str()
            .unwrap()
            .contains("cannot create wire log")
    );
    assert_eq!(rows, json_lines(&path));
}

#[test]
fn reference_bots_complete_verified_match_without_pyyaml() {
    let dir = fixture();
    let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/arena");
    let blue_cmd = format!(
        "python3 {} --seed 1",
        scripts.join("game-ai-player.py").display()
    );
    let red_cmd = format!(
        "python3 {} --seed 2",
        scripts.join("random-player.py").display()
    );
    fs::write(dir.path().join("options.yaml"), "max_round: 2").unwrap();
    let match_bytes = success(cli(
        dir.path(),
        &[
            "arena",
            "new",
            "--seed",
            "7",
            "--map",
            "training_base",
            "--options",
            "options.yaml",
            "--bot",
            &format!("blue={blue_cmd}"),
            "--bot",
            &format!("red={red_cmd}"),
        ],
    ));
    let match_path = dir.path().join("ref_match.yaml");
    fs::write(&match_path, &match_bytes).unwrap();
    let report: Value = serde_json::from_slice(&success(cli(
        dir.path(),
        &["verify", match_path.to_str().unwrap()],
    )))
    .unwrap();
    assert_eq!(report["valid"], true, "{report}");
}

#[test]
fn creation_options_and_slot_bindings_are_checked_before_launch() {
    let dir = fixture();
    let path = dir.path();
    fs::write(
        path.join("options.yaml"),
        "max_round: 1\nreinforce: {enabled: false}",
    )
    .unwrap();
    fs::write(path.join("clock-test"), "").unwrap();
    let out = success(play(
        path,
        &["--options", "options.yaml", "--bot", "red=python3 bot.py"],
    ));
    let game = support::engine().read_stream(&out).unwrap();
    assert_eq!(game.rounds.len(), 2);
    assert_eq!(game.result.unwrap()["winner"], json!([]));
    assert_eq!(
        game.header.mode_state()["shared"]["reinforce"]["enabled"],
        false
    );
    for wrong in ["green=true", "blue=true", "red= ", "red"] {
        assert_eq!(play(path, &["--bot", wrong]).status.code(), Some(2));
    }
    fs::write(path.join("options.yaml"), "base_core: 9000").unwrap();
    assert_eq!(
        play(path, &["--options", "options.yaml", "--bot", "red=true"])
            .status
            .code(),
        Some(3)
    );
}

#[test]
fn load_requires_an_existing_playable_checkpoint() {
    let dir = fixture();
    let engine = support::engine();
    let mut game = engine
        .read_stream(support::sample_rpc_match_yaml().as_bytes())
        .unwrap();
    game.rounds.drain(..2);
    let yaml = engine
        .script_catalog()
        .unwrap()
        .write_match(&game, false)
        .unwrap();
    fs::write(dir.path().join("suffix.yaml"), yaml).unwrap();
    for round in ["0", "1", "3"] {
        let out = cli(
            dir.path(),
            &[
                "arena",
                "load",
                "suffix.yaml",
                "--round",
                round,
                "--bot",
                "blue=false",
                "--bot",
                "red=false",
            ],
        );
        assert_eq!(out.status.code(), Some(3));
    }
    let out = success(cli(
        dir.path(),
        &[
            "arena",
            "load",
            "suffix.yaml",
            "--round",
            "2",
            "--bot",
            "blue=python3 bot.py resign",
            "--bot",
            "red=false || python3 bot.py",
        ],
    ));
    assert_eq!(engine.read_stream(&out).unwrap().rounds.len(), 1);
}
