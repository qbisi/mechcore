//! Synthetic pairs test the provenance gate without a game or fixture pins.

use std::{fs, path::Path, process::Command};

use mechcore_mcfr::{
    Domain, DurableContext, FormationState, GaugeI32, HASH_PROFILE, LiveUnitState, MCFR_FORMAT,
    McfrWriter, MotionState, PersonalShieldState, Producer, QPlanar, QVec3, Rational, Settlement,
    TeamSettlement, TransitionEvents, Visibility, WorldSnapshot,
};
use serde_json::{Value, json};

const TEMPLATE: &str = "# Recording test\n\nkind: fight
source: game
seed: -7
round: 1
blue:
  units: [{name: marksman, index: 0, position: {x: 0, y: -50}, source: joined}]
red:
  units: [{name: marksman, index: 0, position: {x: 0, y: -50}, source: joined}]
outcome:
  blue: {core_damage: 0}
  red: {core_damage: 0}
asserts:
- sql: SELECT tick FROM ticks
  rows: [[9]]
";

fn unit(team_id: u32) -> LiveUnitState {
    LiveUnitState {
        active: true,
        body_rotation: 0,
        buffs: vec![],
        collision_radius: 1,
        control: None,
        domain: Domain::Ground,
        formation_id: u64::from(team_id) + 1,
        life: GaugeI32 {
            current: 1,
            maximum: 1,
        },
        mech_lock_target: None,
        motion_state: MotionState::Idle,
        move_speed: 0,
        original_team_id: team_id,
        personal_shield: PersonalShieldState {
            active: false,
            enabled: false,
            energy: GaugeI32 {
                current: 0,
                maximum: 0,
            },
        },
        position: QVec3 {
            x: 0,
            y: 0,
            z: if team_id == 0 { -50 } else { 50 } << 32,
        },
        production_lines: vec![],
        rebirth_count: 0,
        siege_elapsed: None,
        skills: vec![],
        targetable: true,
        team_id,
        turret_rotation: None,
        unit_id: u64::from(team_id) + 1,
        unit_type_id: 2,
        velocity: QPlanar { x: 0, z: 0 },
        visibility: Visibility::Normal,
    }
}

fn recording(path: &Path, producer: Producer, seed: i32, rate: u32, ticks: u32) {
    let document = mechcore_document::fight::parse_yaml(TEMPLATE.as_bytes()).unwrap();
    let mut layout = mechcore_document::fight::project(&document);
    layout.seed = Some(seed);
    let mut writer = McfrWriter::create(
        path,
        producer,
        mechcore_document::game_build(),
        &DurableContext {
            combat_round: 1,
            logic_step: Rational {
                numerator: 1,
                denominator: 20,
            },
            match_seed: seed,
            time_units_per_second: rate,
        },
        &mechcore_document::canonical_yaml(layout).unwrap(),
    )
    .unwrap();
    let state = WorldSnapshot {
        live_units: (0..=1).map(unit).collect(),
        formations: (0..=1)
            .map(|team_id| FormationState {
                team_id,
                formation_id: u64::from(team_id) + 1,
                experience: 0,
                max_experience: i64::from(
                    mechcore_document::experience::full("marksman", 1).unwrap(),
                ) << 32,
            })
            .collect(),
        ..WorldSnapshot::default()
    };
    for _ in 0..ticks {
        writer
            .append_tick(state.clone(), &TransitionEvents { events: vec![] })
            .unwrap();
    }
    writer
        .finish(&Settlement {
            formations: state.formations,
            teams: (0..=1)
                .map(|team_id| TeamSettlement {
                    team_id,
                    score: 0,
                    retained_contraptions: vec![],
                })
                .collect(),
        })
        .unwrap();
}

fn verify(dir: &Path, template: &str, pair: bool, valid: bool) -> Value {
    let path = dir.join("fight.yaml");
    fs::write(&path, template).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_mechcore"));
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
    let fight = mechcore_document::fight::parse_yaml(yaml.as_bytes()).unwrap();
    assert_eq!(fight.source, mechcore_document::fight::Source::Game);
    assert_eq!(fight.asserts.len(), 1);
    assert_eq!(fight.asserts[0].sql, "SELECT tick FROM ticks");
    assert_eq!(fight.asserts[0].rows, Some(vec![vec![json!(1)]]));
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
        "kind: layout\nround: 1\nblue: {units: []}\nred: {units: []}\n",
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
