#![cfg(feature = "mechabellum-tests")]
//! Synthetic pairs test the provenance gate without a game or fixture pins.

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Command, Stdio},
};

mod support;
use mechcore_document::{CompiledRules, enter_rules_scope, scope_rules, test_mechabellum_rules};
use mechcore_mcfr::{
    DurableContext, HASH_PROFILE, MCFR_FORMAT, McfrWriter, Producer, Rational, Settlement,
    TeamSettlement, TransitionEvents,
};
use serde_json::{Value, json};

fn mechabellum() -> &'static std::sync::Arc<CompiledRules> {
    test_mechabellum_rules()
}

const TEMPLATE: &str = "# Recording test\n\nkind: fight
source: game
seed: -7
round: 1
sides:
  south:
    team: blue
    units: [{name: marksman, index: 0, position: {x: 0, y: -50}, source: joined}]
  north:
    team: red
    units: [{name: marksman, index: 0, position: {x: 0, y: -50}, source: joined}]
outcome:
  blue: {core_damage: 0}
  red: {core_damage: 0}
asserts:
- sql: SELECT tick FROM ticks
  rows: [[9]]
";

fn recording(path: &Path, producer: Producer, seed: i32, rate: u32, ticks: u32) {
    let catalog = mechabellum();
    let _scope = enter_rules_scope(catalog);
    let document = mechcore_document::fight::parse_yaml(TEMPLATE.as_bytes()).unwrap();
    let mut layout = mechcore_document::fight::project(&document);
    layout.seed = Some(seed);
    let mut writer = McfrWriter::create_with(
        path,
        producer,
        catalog,
        &DurableContext {
            combat_round: 1,
            logic_step: Rational {
                numerator: 1,
                denominator: 20,
            },
            match_seed: seed,
            time_units_per_second: rate,
        },
        &layout,
    )
    .unwrap();
    let (state, ids) = support::deployment();
    for _ in 0..=ticks {
        writer
            .append_tick(state.clone(), &TransitionEvents { events: vec![] })
            .unwrap();
    }
    writer
        .finish(
            &Settlement {
                formations: state.formations,
                teams: (0..=1)
                    .map(|team_id| TeamSettlement {
                        team_id,
                        score: 0,
                        retained_contraptions: vec![],
                    })
                    .collect(),
            },
            &ids,
        )
        .unwrap();
}

fn mechcore_cmd() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mechcore"));
    cmd.env(
        "MECHCORE_PROFILE",
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum"),
    );
    cmd
}

fn verify(dir: &Path, template: &str, pair: bool, valid: bool) -> Value {
    let path = dir.join("fight.yaml");
    fs::write(&path, template).unwrap();
    let mut command = mechcore_cmd();
    command.args(["verify", "--candidate"]).arg(&path);
    if pair {
        command
            .arg("--game-recording")
            .arg(dir.join("game.mcfr"))
            .arg("--simulator-recording")
            .arg(dir.join("sim.mcfr"));
    }
    let output = command.output().unwrap();
    assert_eq!(output.status.code(), Some(i32::from(!valid)), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["valid"], valid);
    assert_eq!(fs::read_to_string(path).unwrap(), template);
    if !pair || !valid {
        assert!(report.get("candidate").is_none());
    }
    report
}

#[test]
fn reuses_the_game_recording_and_keeps_every_query_and_the_header() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let preflight = verify(dir, TEMPLATE, false, true);
    assert_eq!(preflight["template"]["hash_profile"], HASH_PROFILE);
    assert_eq!(preflight["template"]["mcfr_format"], MCFR_FORMAT);
    recording(&dir.join("game.mcfr"), Producer::Game, -7, 2000, 1);
    recording(&dir.join("sim.mcfr"), Producer::Simulator, -7, 2000, 1);
    let report = verify(dir, TEMPLATE, true, true);
    assert_eq!(report["template"], preflight["template"]);
    assert!(
        report["differences"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diff| diff["path"].as_str().unwrap().starts_with("/asserts"))
    );
    let yaml = report["candidate"].as_str().unwrap();
    assert!(yaml.starts_with("# Recording test\n\n"));
    let fight = scope_rules(mechabellum(), || {
        mechcore_document::fight::parse_yaml(yaml.as_bytes()).unwrap()
    });
    assert_eq!(fight.source, mechcore_document::fight::Source::Game);
    assert_eq!(fight.asserts.len(), 1);
    assert_eq!(fight.asserts[0].sql, "SELECT tick FROM ticks");
    assert_eq!(
        fight.asserts[0].rows,
        Some(vec![vec![json!(0)], vec![json!(1)]])
    );
    let previous = yaml.replace(&format!("{HASH_PROFILE}:"), "1:");
    let reviewed = verify(dir, &previous, true, true);
    assert_eq!(reviewed["differences"], json!([]));
    for query in ["SELECT 1 WHERE 0", "SELECT no_such_column FROM ticks"] {
        let invalid = TEMPLATE.replace("SELECT tick FROM ticks", query);
        verify(dir, &invalid, true, false);
    }
}

#[test]
fn refuses_non_game_templates_and_mismatched_recordings() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    verify(
        dir,
        &TEMPLATE.replace("source: game", "source: simulator"),
        false,
        false,
    );
    verify(
        dir,
        "kind: layout\nround: 1\nsides:\n  south: {team: blue, units: []}\n  north: {team: red, units: []}\n",
        false,
        false,
    );
    recording(&dir.join("sim.mcfr"), Producer::Simulator, -7, 2000, 1);
    for (producer, seed, rate, ticks, reason) in [
        (Producer::Simulator, -7, 2000, 1, "producer game"),
        (Producer::Game, 7, 2000, 1, "layout"),
        (Producer::Game, -7, 1000, 1, "context"),
        (Producer::Game, -7, 2000, 2, "content hashes"),
    ] {
        let game = dir.join("game.mcfr");
        recording(&game, producer, seed, rate, ticks);
        let report = verify(dir, TEMPLATE, true, false);
        assert!(
            report["error"].as_str().unwrap().contains(reason),
            "{report}"
        );
        fs::remove_file(game).unwrap();
    }
}

struct WorkerClient {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
}

impl WorkerClient {
    fn start() -> (Self, Value) {
        let mut child = mechcore_cmd()
            .args(["verify", "--worker"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut client = Self {
            child,
            stdin,
            stdout,
        };
        let hello = client.read();
        (client, hello)
    }

    fn read(&mut self) -> Value {
        let mut line = String::new();
        assert!(
            self.stdout.read_line(&mut line).unwrap() > 0,
            "worker closed early"
        );
        serde_json::from_str(&line).unwrap()
    }

    fn ask(&mut self, request: &Value) -> Value {
        writeln!(self.stdin, "{request}").unwrap();
        self.read()
    }

    fn ask_raw(&mut self, line: &str) -> Value {
        writeln!(self.stdin, "{line}").unwrap();
        self.read()
    }

    fn finish(mut self) {
        drop(self.stdin);
        let status = self.child.wait().unwrap();
        assert!(status.success(), "{status}");
    }
}

#[test]
fn worker_handles_simulate_compare_layout_probe_and_recovers_from_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let fight_path = dir.join("fight.yaml");
    fs::write(&fight_path, TEMPLATE).unwrap();
    let layout_path = dir.join("probe.layout.yaml");
    fs::write(
        &layout_path,
        "kind: layout\nseed: -7\nround: 1\nsides:\n  south:\n    team: blue\n    units: [{name: marksman, index: 0, position: {x: 0, y: -50}, source: joined}]\n  north:\n    team: red\n    units: [{name: marksman, index: 0, position: {x: 0, y: -50}, source: joined}]\n",
    )
    .unwrap();

    let (mut worker, hello) = WorkerClient::start();
    assert_eq!(hello["protocol"], 1);
    assert_eq!(hello["build"], mechabellum().build);

    // 1. op: simulate produces a fresh simulator MCFR.
    let sim_out = dir.join("sim-out.mcfr");
    let sim_reply = worker.ask(&json!({"op": "simulate", "input": fight_path, "output": sim_out}));
    assert_eq!(sim_reply["valid"], true, "{sim_reply}");
    assert!(sim_out.is_file());

    // 2. Refusing an existing output path or invalid JSON keeps the stream alive.
    let refused = worker.ask(&json!({"op": "simulate", "input": fight_path, "output": sim_out}));
    assert!(refused["error"].is_string() && refused["divergence"].is_null());
    assert!(worker.ask_raw("{not json")["error"].is_string());

    // 3. op: compare on a matching synthetic fight pair yields a candidate.
    let game_mcfr = dir.join("game.mcfr");
    let sim_mcfr = dir.join("sim.mcfr");
    recording(&game_mcfr, Producer::Game, -7, 2000, 1);
    recording(&sim_mcfr, Producer::Simulator, -7, 2000, 1);
    let fight_reply = worker.ask(&json!({
        "op": "compare", "input": fight_path, "game": game_mcfr, "simulator": sim_mcfr
    }));
    assert!(fight_reply["error"].is_null(), "{fight_reply}");
    assert!(
        fight_reply["candidate"]
            .as_str()
            .unwrap()
            .starts_with("# Recording test\n\n")
    );

    // 4. op: compare on a matching layout probe returns kind: layout with no candidate.
    let layout_reply = worker.ask(&json!({
        "op": "compare", "input": layout_path, "game": game_mcfr, "simulator": sim_mcfr
    }));
    assert_eq!(layout_reply["valid"], true, "{layout_reply}");
    assert_eq!(layout_reply["kind"], "layout");
    assert!(layout_reply.get("candidate").is_none());

    // 5. Divergent pair reports structured divergence and stream stays alive.
    let diff_game = dir.join("diff-game.mcfr");
    recording(&diff_game, Producer::Game, -7, 2000, 2);
    let div_reply = worker.ask(&json!({
        "op": "compare", "input": fight_path, "game": diff_game, "simulator": sim_mcfr
    }));
    assert!(
        div_reply["error"]
            .as_str()
            .unwrap()
            .contains("content hashes")
    );
    assert_eq!(div_reply["divergence"]["field"], "content");
    assert_eq!(
        worker.ask(&json!({
            "op": "compare", "input": layout_path, "game": game_mcfr, "simulator": sim_mcfr
        }))["valid"],
        true
    );

    worker.finish();
}
