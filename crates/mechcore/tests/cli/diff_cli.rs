use crate::support;
use std::{path::Path, process::Command};

use mechcore_document::CompiledRules;
use mechcore_mcfr::{
    DamageStatistics, DurableContext, Event, EventPayload, McfrWriter, ObjectKind, ObjectRef,
    Producer, QVec3, Rational, RecorderKind, ShieldSourceKind, TransitionEvents, WorldSnapshot,
};

fn ref_catalog() -> &'static std::sync::Arc<CompiledRules> {
    static CATALOG: std::sync::OnceLock<std::sync::Arc<CompiledRules>> = std::sync::OnceLock::new();
    CATALOG.get_or_init(|| {
        mechcore_modpack::testing::sandbox_pack()
            .try_compiled_rules()
            .expect("sandbox pack compiles")
    })
}

fn ref_deployment() -> (WorldSnapshot, mechcore_mcfr::Identities) {
    let catalog = ref_catalog();
    let sniper_id = u32::try_from(catalog.unit_id_from_type("sniper").unwrap()).unwrap();
    support::deployment_for(catalog, "sniper", sniper_id)
}

#[test]
fn compare_reports_equal_result_hashes() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("fight.mcfr");
    write_recording(&path, 42, &[1]);

    let output = compare(&path, &path);
    assert!(output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["schema"], "mechcore.fight-compare-result");
    assert_eq!(report["equal"], true);
    assert!(report["first_divergence"].is_null());
    assert_eq!(report["compared_ticks"], 1);
    assert_eq!(report["fields_equal"], true);
    assert_eq!(report["fields"], serde_json::json!({}));
    assert!(report.get("at").is_none());
    assert_eq!(
        report["left"]["result_hash"],
        report["right"]["result_hash"]
    );
}

#[test]
fn compare_names_a_difference_in_an_event_annotation() {
    let directory = tempfile::tempdir().unwrap();
    let left = directory.path().join("left.mcfr");
    let right = directory.path().join("right.mcfr");
    write_shield_recording(&left, ShieldSourceKind::CommanderSkill);
    write_shield_recording(&right, ShieldSourceKind::SpawnedTemporary);

    let output = compare(&left, &right);
    assert_eq!(output.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["equal"], false);
    assert_eq!(report["first_divergence"], 1);
    assert_ne!(
        report["left"]["result_hash"],
        report["right"]["result_hash"]
    );
    // The difference is named: the shield's creation event, at the one tick
    // it happens.
    assert_eq!(report["fields"]["events"]["first_divergence"], 1);
    assert_eq!(report["fields"]["events"]["divergent_ticks"], 1);
    assert_eq!(report["at"]["tick"], 1);
    assert_eq!(report["at"]["differences"][0]["field"], "events");
    assert!(
        report["at"]["differences"][0]["left"]
            .as_str()
            .unwrap()
            .contains("source_kind=commander_skill")
    );
}

#[test]
fn compare_reports_the_first_divergent_tick_and_fails() {
    let directory = tempfile::tempdir().unwrap();
    let left = directory.path().join("left.mcfr");
    let right = directory.path().join("right.mcfr");
    write_recording(&left, 42, &[1]);
    write_recording(&right, 42, &[2]);

    let output = compare(&left, &right);
    assert_eq!(output.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["equal"], false);
    assert_eq!(report["first_divergence"], 1);
    assert_eq!(report["fields_equal"], false);
    assert_eq!(report["at"]["tick"], 1);
    assert_eq!(
        report["at"]["events"]["left"],
        serde_json::json!(["t1 damage from unit 2 at unit 1 source_team_id=1 amount=1"])
    );
    assert_eq!(
        report["at"]["events"]["right"],
        serde_json::json!(["t1 damage from unit 2 at unit 1 source_team_id=1 amount=2"])
    );
    assert_eq!(report["at"]["references"]["unit 1"]["left"], "life 1 of 1");
    assert_ne!(
        report["left"]["result_hash"],
        report["right"]["result_hash"]
    );
}

#[test]
fn compare_reports_the_first_missing_tick() {
    let directory = tempfile::tempdir().unwrap();
    let left = directory.path().join("left.mcfr");
    let right = directory.path().join("right.mcfr");
    write_recording(&left, 42, &[1]);
    write_recording(&right, 42, &[1, 2]);

    let output = compare(&left, &right);
    assert_eq!(output.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["first_divergence"], 2);
    assert_eq!(report["left"]["tick_count"], 1);
    assert_eq!(report["right"]["tick_count"], 2);
    // Fields are compared over the ticks both hold, and those agree.
    assert_eq!(report["compared_ticks"], 1);
    assert_eq!(report["fields_equal"], true);
}

/// Naming field groups makes them the verdict: two recordings that differ in
/// an event agree on every unit field.
#[test]
fn a_selection_of_fields_is_the_verdict() {
    let directory = tempfile::tempdir().unwrap();
    let left = directory.path().join("left.mcfr");
    let right = directory.path().join("right.mcfr");
    write_recording(&left, 42, &[1, 1]);
    write_recording(&right, 42, &[1, 2]);

    let output = compare_with(&left, &right, &["--fields", "units.motion_state"]);
    assert!(output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["equal"], false);
    assert_eq!(report["fields_equal"], true);

    let output = compare_with(&left, &right, &["--fields", "events"]);
    assert_eq!(output.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["fields"]["events"]["first_divergence"], 2);
    assert_eq!(report["at"]["tick"], 2);
}

#[test]
fn a_formation_gain_is_visible_before_settlement() {
    let difference = middle_tick_difference("formations.experience", |state, _| {
        state.formations[0].experience = 1 << 32;
    });
    assert_eq!(difference["object"], "formation 1");
    assert_eq!(difference["field"], "experience");
    assert_eq!(difference["left"], "0");
    assert_eq!(difference["right"], "4294967296");
}

#[test]
fn statistics_keep_team_kind_and_id_distinct() {
    let difference = middle_tick_difference("statistics.damage_real", |state, _| {
        state.statistics[0].damage_real = 1;
    });
    assert_eq!(difference["object"], "statistic team 0 formation 1");
    assert_eq!(difference["field"], "damage_real");
    assert_eq!(difference["left"], "0");
    assert_eq!(difference["right"], "1");
}

#[test]
fn a_missing_recorder_does_not_shift_the_others() {
    let difference = middle_tick_difference("statistics.present", |state, _| {
        state.statistics.remove(1);
    });
    assert_eq!(difference["object"], "statistic team 0 unit 1");
    assert_eq!(difference["field"], "present");
    assert_eq!(difference["left"], "true");
    assert_eq!(difference["right"], "false");
}

#[test]
fn a_change_in_source_team_alone_changes_the_event() {
    let difference = middle_tick_difference("events", |_, events| {
        events.events[0].source_team_id = Some(1);
    });
    assert!(
        difference["left"]
            .as_str()
            .unwrap()
            .contains("source_team_id=0")
    );
    assert!(
        difference["right"]
            .as_str()
            .unwrap()
            .contains("source_team_id=1")
    );
}

#[test]
fn the_order_of_events_matters() {
    let difference = middle_tick_difference("events", |_, events| {
        events.events.swap(0, 1);
    });
    for (side, first, second) in [
        ("left", "amount=1", "amount=2"),
        ("right", "amount=2", "amount=1"),
    ] {
        let line = difference[side].as_str().unwrap();
        assert!(line.find(first).unwrap() < line.find(second).unwrap());
    }
}

/// Change just one field or event order at t2. Both recordings agree again
/// at t3 and have the same settlement.
fn middle_tick_difference(
    group: &str,
    change: fn(&mut WorldSnapshot, &mut TransitionEvents),
) -> serde_json::Value {
    let directory = tempfile::tempdir().unwrap();
    let left = directory.path().join("left.mcfr");
    let right = directory.path().join("right.mcfr");
    write_three_ticks(&left, |_, _| {});
    write_three_ticks(&right, change);
    let differing = |options: &[&str]| {
        let output = compare_with(&left, &right, options);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    let report = differing(&[]);
    assert_eq!(report, differing(&["--fields", group]));
    assert_eq!(report["equal"], false);
    assert_eq!(report["first_divergence"], 2);
    assert_eq!(report["fields_equal"], false);
    assert_eq!(report["settlement"], serde_json::json!([]));
    let span = group
        .split('.')
        .fold(&report["fields"], |node, key| &node[key]);
    assert_eq!(span["first_divergence"], 2);
    assert_eq!(span["last_divergence"], 2);
    assert_eq!(span["divergent_ticks"], 1);
    assert_eq!(report["at"]["tick"], 2);
    assert_eq!(report["at"]["differences"].as_array().unwrap().len(), 1);
    let output = compare_with(
        &left,
        &right,
        &["--fields", "statistics.damage,formations.max_experience"],
    );
    assert!(output.status.success(), "{output:?}");
    let filtered: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(filtered["equal"], false);
    assert_eq!(filtered["fields_equal"], true);
    assert!(filtered.get("at").is_none());
    report["at"]["differences"][0].clone()
}

/// A tick can be explained whether or not it differs, and one neither side
/// holds is refused.
#[test]
fn a_named_tick_is_explained_and_one_outside_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let left = directory.path().join("left.mcfr");
    let right = directory.path().join("right.mcfr");
    write_recording(&left, 42, &[1, 1]);
    write_recording(&right, 42, &[1, 2]);

    let output = compare_with(&left, &right, &["--tick", "1"]);
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["at"]["tick"], 1);
    assert_eq!(report["at"]["differences"], serde_json::json!([]));

    let output = compare_with(&left, &right, &["--tick", "3"]);
    assert_eq!(output.status.code(), Some(3), "{output:?}");
}

#[test]
fn the_text_rendering_names_the_verdict_and_the_groups() {
    let directory = tempfile::tempdir().unwrap();
    let left = directory.path().join("left.mcfr");
    let right = directory.path().join("right.mcfr");
    write_recording(&left, 42, &[1]);
    write_recording(&right, 42, &[2]);

    let output = compare_with(&left, &right, &["--format", "text"]);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.starts_with("hashes different from t1"), "{text}");
    assert!(text.contains("events"), "{text}");
    assert!(text.contains("at t1:"), "{text}");
}

#[test]
fn layout_differences_are_diagnostic_unless_selected() {
    let directory = tempfile::tempdir().unwrap();
    let left = directory.path().join("left.mcfr");
    let right = directory.path().join("right.mcfr");
    write_recording(&left, 42, &[1]);
    write_recording(&right, 43, &[1]);

    let output = compare(&left, &right);
    assert!(output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["equal"], true);
    assert!(report.get("scenario_hash").is_none());
    assert_eq!(
        report["layout"],
        serde_json::json!([{"path": "/seed", "left": 42, "right": 43}])
    );
    assert!(report["first_divergence"].is_null());
    assert_eq!(report["fields_equal"], true);
    let selected = compare_with(&left, &right, &["--fields", "layout.seed"]);
    assert_eq!(selected.status.code(), Some(1));
    let ignored = compare_with(&left, &right, &["--fields", "layout.blue,events"]);
    assert!(ignored.status.success());
    let output = compare_with(&left, &right, &["--format", "text"]);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("layout \"/seed\": 42 -> 43"), "{text}");
}

fn compare(left: &Path, right: &Path) -> std::process::Output {
    compare_with(left, right, &[])
}

fn compare_with(left: &Path, right: &Path, options: &[&str]) -> std::process::Output {
    // These archives must be comparable without a profile, regardless of the host's active pack.
    let store = tempfile::tempdir().unwrap();
    Command::new(env!("CARGO_BIN_EXE_mechcore"))
        .env_remove("MECHCORE_PACK")
        .env_remove("MECHCORE_MODE")
        .env_remove("MECHCORE_EXEC_CLOSURE")
        .env("MECHCORE_PACK_HOME", store.path())
        .arg("diff")
        .arg(left)
        .arg(right)
        .args(options)
        .output()
        .unwrap()
}

fn recording_writer(path: &Path, seed: i32) -> McfrWriter {
    let context = DurableContext {
        logic_step: Rational {
            numerator: 1,
            denominator: 20,
        },
        time_units_per_second: 2_000,
        combat_round: 1,
        match_seed: seed,
    };
    let layout = format!(
        "kind: layout\nseed: {seed}\nround: 1\nsides:\n  south:\n    team: blue\n    units:\n    - name: sniper\n      index: 0\n      position: {{x: 0, y: -50}}\n  north:\n    team: red\n    units:\n    - name: sniper\n      index: 0\n      position: {{x: 0, y: -50}}\n"
    );
    let catalog = ref_catalog();
    let layout = mechcore_document::parse_layout_yaml_with(catalog, layout.as_bytes()).unwrap();
    McfrWriter::create_with(path, Producer::Simulator, catalog, &context, &layout).unwrap()
}

fn write_three_ticks(path: &Path, change: fn(&mut WorldSnapshot, &mut TransitionEvents)) {
    let mut writer = recording_writer(path, 42);
    let mut settlement = test_settlement();
    let (initial, ids) = ref_deployment();
    writer
        .append_tick(initial.clone(), &TransitionEvents { events: Vec::new() })
        .unwrap();
    for tick in 1..=3 {
        let mut state = initial.clone();
        // Independent unit recorders share an ID across both teams.
        for team_id in [0, 1] {
            state.statistics.push(DamageStatistics {
                team_id,
                recorder: RecorderKind::Unit,
                ..state.statistics[0]
            });
        }
        state.canonicalize();
        if tick == 3 {
            state.formations[0].experience = 1 << 32;
            state.statistics[0].damage_real = 1;
            settlement.formations.clone_from(&state.formations);
        }
        let mut events = TransitionEvents {
            events: [1, 2]
                .map(|amount| Event {
                    subject: None,
                    source: Some(ObjectRef::new(ObjectKind::Unit, 2)),
                    source_team_id: Some(0),
                    target: Some(ObjectRef::new(ObjectKind::Unit, 1)),
                    payload: EventPayload::Damage {
                        amount,
                        skill_slot: None,
                    },
                })
                .to_vec(),
        };
        if tick == 2 {
            change(&mut state, &mut events);
        }
        writer.append_tick(state, &events).unwrap();
    }
    writer.finish(&settlement, &ids).unwrap();
}

fn write_recording(path: &Path, seed: i32, damages: &[i32]) {
    let mut writer = recording_writer(path, seed);
    let (state, ids) = ref_deployment();
    writer
        .append_tick(state.clone(), &TransitionEvents { events: Vec::new() })
        .unwrap();
    for &damage in damages {
        writer
            .append_tick(
                state.clone(),
                &TransitionEvents {
                    events: vec![Event {
                        subject: None,
                        source: Some(ObjectRef::new(ObjectKind::Unit, 2)),
                        source_team_id: Some(1),
                        target: Some(ObjectRef::new(ObjectKind::Unit, 1)),
                        payload: EventPayload::Damage {
                            amount: damage,
                            skill_slot: None,
                        },
                    }],
                },
            )
            .unwrap();
    }
    writer.finish(&test_settlement(), &ids).unwrap();
}

fn write_shield_recording(path: &Path, source_kind: ShieldSourceKind) {
    let context = DurableContext {
        logic_step: Rational {
            numerator: 1,
            denominator: 20,
        },
        time_units_per_second: 2_000,
        combat_round: 1,
        match_seed: 42,
    };
    let catalog = ref_catalog();
    let mut layout = mechcore_document::parse_layout_yaml_with(
        catalog,
        b"kind: layout\nseed: 42\nround: 1\nsides:\n  south:\n    team: blue\n    units: [{name: sniper, index: 0, position: {x: 0, y: -50}}]\n  north:\n    team: red\n    units: [{name: sniper, index: 0, position: {x: 0, y: -50}}]\n",
    )
    .unwrap();
    let (state, mut ids) = ref_deployment();
    let (origin, source) = if source_kind == ShieldSourceKind::CommanderSkill {
        let name = "shield_drop";
        layout
            .red_mut()
            .unwrap()
            .tactics
            .push(mechcore_document::BattleSkillEntry::Release(
                mechcore_document::BattleSkillRelease {
                    type_name: name.into(),
                    positions: vec![mechcore_document::Position { x: 0, y: -50 }],
                },
            ));
        ids.skills.push(mechcore_mcfr::SkillIdentity {
            layout_ordinal: 0,
            name: name.into(),
            positions: vec![QVec3 {
                x: 0,
                y: 0,
                z: 50 << 32,
            }],
            skill_id: 1,
            skill_type_id: u32::try_from(catalog.battle_skill_id(name).unwrap()).unwrap(),
            team_id: 1,
            trigger_tick: None,
        });
        (
            mechcore_mcfr::ShieldOrigin::CommanderSkill {
                skill_id: Some(1),
                layout_ordinal: None,
            },
            ObjectRef::new(ObjectKind::BattleSkill, 1),
        )
    } else {
        let owner = ObjectRef::new(ObjectKind::Unit, 2);
        (
            mechcore_mcfr::ShieldOrigin::SpawnedTemporary { owner },
            owner,
        )
    };
    ids.shields.push(mechcore_mcfr::ShieldIdentity {
        initial_max_energy: (source_kind == ShieldSourceKind::CommanderSkill).then_some(1000),
        shield_id: 1,
        team_id: 1,
        source: origin,
    });
    let mut writer =
        McfrWriter::create_with(path, Producer::Simulator, catalog, &context, &layout).unwrap();
    writer
        .append_tick(state.clone(), &TransitionEvents { events: Vec::new() })
        .unwrap();
    writer
        .append_tick(
            state,
            &TransitionEvents {
                events: vec![Event {
                    subject: Some(ObjectRef::new(ObjectKind::Shield, 1)),
                    source: Some(source),
                    source_team_id: Some(1),
                    target: None,
                    payload: EventPayload::ShieldCreated {
                        team_id: 1,
                        source_kind,
                        position: QVec3 { x: 1, y: 2, z: 3 },
                    },
                }],
            },
        )
        .unwrap();
    writer.finish(&test_settlement(), &ids).unwrap();
}

fn test_settlement() -> mechcore_mcfr::Settlement {
    mechcore_mcfr::Settlement {
        formations: ref_deployment().0.formations,
        teams: vec![
            mechcore_mcfr::TeamSettlement {
                retained_contraptions: Vec::new(),
                score: 0,
                team_id: 0,
            },
            mechcore_mcfr::TeamSettlement {
                retained_contraptions: Vec::new(),
                score: 0,
                team_id: 1,
            },
        ],
    }
}

#[test]
fn settlement_only_diff_has_no_divergent_tick_and_selects_as_its_own_group() {
    let directory = tempfile::tempdir().unwrap();
    let left = directory.path().join("left.mcfr");
    let right = directory.path().join("right.mcfr");
    write_recording(&left, 42, &[1]);
    let catalog = ref_catalog();
    let reader = mechcore_mcfr::McfrReader::open_with(&left, catalog).unwrap();
    let mut writer = mechcore_mcfr::McfrWriter::create_with(
        &right,
        reader.producer(),
        catalog,
        reader.context(),
        reader.layout(),
    )
    .unwrap();
    for tick in 0..=reader.tick_count() {
        let slice = reader.tick(tick).unwrap();
        writer.append_tick(slice.state, &slice.events).unwrap();
    }
    let mut settlement = reader.settlement().clone();
    settlement.teams[0].score = 200;
    writer.finish(&settlement, reader.identities()).unwrap();
    let output = compare(&left, &right);
    assert_eq!(output.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["equal"], false);
    assert!(report["first_divergence"].is_null());
    assert_eq!(report["fields_equal"], true);
    assert_eq!(report["settlement"][0]["path"], "/teams/0/score");
    for (fields, code) in [("settlement.teams.score", 1), ("units", 0)] {
        let output = compare_with(&left, &right, &["--fields", fields]);
        assert_eq!(output.status.code(), Some(code));
    }
}
