use std::{path::Path, process::Command, sync::Arc};

use mechcore_document::CompiledCatalog;
use mechcore_mcfr::{
    DamageStatistics, Domain, DurableContext, FormationIdentity, FormationState, GaugeI32,
    Identities, LiveUnitState, McfrWriter, MotionState, ObjectKind, ObjectRef, PersonalShieldState,
    Producer, QPlanar, QVec3, Rational, RecorderKind, Settlement, TeamSettlement, TransitionEvents,
    UnitIdentity, UnitOrigin, Visibility, WorldSnapshot,
};
use mechcore_protocol::{
    ExpRange, ProbeWriter, RvoExit, RvoSolve, RvoVec, sidecar_dir_for_recording,
};

fn load_reference_catalog() -> Arc<CompiledCatalog> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../packs/reference");
    Arc::new(CompiledCatalog::load_pack(dir).expect("load reference pack"))
}

#[allow(clippy::too_many_lines)]
fn write_mcfr(path: &Path) -> (String, String) {
    let catalog = load_reference_catalog();
    let unit_type_id =
        u32::try_from(catalog.unit_id_from_type("sniper").expect("sniper unit")).unwrap();
    let layout = catalog
        .parse_layout_yaml(
            br"kind: layout
seed: 42
round: 1
blue:
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -50}}
red:
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -50}}
",
        )
        .unwrap();
    let context = DurableContext {
        logic_step: Rational {
            numerator: 1,
            denominator: 20,
        },
        time_units_per_second: 2_000,
        combat_round: 1,
        match_seed: 42,
    };
    let make_unit = |unit_id: u64, team_id: u32, x_m: i64| LiveUnitState {
        unit_id,
        team_id,
        original_team_id: team_id,
        formation_id: Some(unit_id),
        unit_type_id,
        domain: Domain::Ground,
        position: QVec3 {
            x: x_m << 32,
            y: 0,
            z: 0,
        },
        body_rotation: 0,
        turret_rotation: None,
        velocity: QPlanar { x: 0, z: 0 },
        motion_state: MotionState::Moving,
        mech_lock_target: Some(ObjectRef::new(ObjectKind::Unit, 3 - unit_id)),
        collision_radius: 1 << 32,
        life: GaugeI32 {
            current: 100,
            maximum: 100,
        },
        active: true,
        targetable: true,
        visibility: Visibility::Normal,
        buffs: Vec::new(),
        personal_shield: PersonalShieldState {
            active: false,
            enabled: false,
            energy: GaugeI32 {
                current: 0,
                maximum: 0,
            },
        },
        move_speed: 6 << 32,
        skills: Vec::new(),
        control: None,
        rebirth_count: 0,
        siege_elapsed: None,
        production_lines: Vec::new(),
    };
    let mut snapshot = WorldSnapshot {
        live_units: vec![make_unit(1, 0, -10), make_unit(2, 1, 10)],
        rebirths: Vec::new(),
        projectiles: Vec::new(),
        buildings: Vec::new(),
        shields: Vec::new(),
        terrains: Vec::new(),
        statistics: vec![
            DamageStatistics {
                team_id: 0,
                recorder: RecorderKind::Formation,
                recorder_id: 1,
                damage: 0,
                damage_real: 0,
                kills: 0,
                damage_taken: 0,
            },
            DamageStatistics {
                team_id: 1,
                recorder: RecorderKind::Formation,
                recorder_id: 2,
                damage: 0,
                damage_real: 0,
                kills: 0,
                damage_taken: 0,
            },
        ],
        formations: vec![
            FormationState {
                team_id: 0,
                formation_id: 1,
                experience: 0,
                max_experience: 100 << 32,
            },
            FormationState {
                team_id: 1,
                formation_id: 2,
                experience: 0,
                max_experience: 100 << 32,
            },
        ],
    };
    snapshot.canonicalize();
    let identities = Identities {
        buildings: Vec::new(),
        formations: vec![
            FormationIdentity {
                formation_id: 1,
                level: 1,
                members: vec![1],
                name: "sniper".into(),
                placement_index: 0,
                team_id: 0,
                unit_type_id,
            },
            FormationIdentity {
                formation_id: 2,
                level: 1,
                members: vec![2],
                name: "sniper".into(),
                placement_index: 0,
                team_id: 1,
                unit_type_id,
            },
        ],
        missiles: Vec::new(),
        shields: Vec::new(),
        skills: Vec::new(),
        terrains: Vec::new(),
        units: vec![
            UnitIdentity {
                initial_max_life: None,
                level: 1,
                origin: UnitOrigin::Deployed { formation_id: 1 },
                original_team_id: 0,
                unit_id: 1,
                unit_type_id,
            },
            UnitIdentity {
                initial_max_life: None,
                level: 1,
                origin: UnitOrigin::Deployed { formation_id: 2 },
                original_team_id: 1,
                unit_id: 2,
                unit_type_id,
            },
        ],
    };
    let settlement = Settlement {
        formations: snapshot.formations.clone(),
        teams: vec![
            TeamSettlement {
                team_id: 0,
                score: 0,
                retained_contraptions: Vec::new(),
            },
            TeamSettlement {
                team_id: 1,
                score: 0,
                retained_contraptions: Vec::new(),
            },
        ],
    };
    let mut writer =
        McfrWriter::create_with(path, Producer::Game, &catalog, &context, &layout).unwrap();
    let empty = TransitionEvents { events: Vec::new() };
    writer.append_tick(snapshot.clone(), &empty).unwrap();
    writer.append_tick(snapshot, &empty).unwrap();
    let hashes = writer.finish(&settlement, &identities).unwrap();
    (hashes.result_hash, catalog.build.clone())
}

fn rvo_row(unit_id: u64, speed_m: i64) -> RvoSolve {
    RvoSolve {
        agent: ObjectRef::new(ObjectKind::Unit, unit_id),
        exit: RvoExit::Avoided,
        position: RvoVec { x: 0, y: 0 },
        elevation_raw: 0,
        height_raw: 1 << 32,
        current_velocity: RvoVec { x: 0, y: 0 },
        desired_velocity: RvoVec {
            x: speed_m << 32,
            y: 0,
        },
        desired_target: RvoVec {
            x: speed_m << 32,
            y: 0,
        },
        desired_speed_raw: speed_m << 32,
        max_speed_raw: speed_m << 32,
        radius_outer_raw: 1 << 32,
        radius_inner_raw: 1 << 32,
        size: 1,
        priority_raw: 1 << 32,
        layer: 1,
        collides_with: 1,
        group: 0,
        ignore_same_group: false,
        team_id: 0,
        team_radius_raw: 0,
        max_neighbours: 20,
        neighbour_count: 0,
        biased_velocity: Some(RvoVec {
            x: speed_m << 32,
            y: 0,
        }),
        biased_target: Some(RvoVec {
            x: speed_m << 32,
            y: 0,
        }),
        first_trace_point: None,
        first_trace_score_raw: None,
        second_trace_point: None,
        second_trace_score_raw: None,
        output_target: Some(RvoVec {
            x: speed_m << 32,
            y: 0,
        }),
        output_speed_raw: Some(speed_m << 32),
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn probe_query_cli_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let rec = dir.path().join("fight.mcfr");
    let (result_hash, build) = write_mcfr(&rec);

    let sidecar = sidecar_dir_for_recording(&rec);
    let mut pw = ProbeWriter::create(&sidecar, false).unwrap();
    pw.append(1, &[rvo_row(1, 6)]).unwrap();
    pw.append(
        1,
        &[ExpRange {
            target: Some(ObjectRef::new(ObjectKind::Unit, 2)),
            before: vec![1],
            added: vec![2],
        }],
    )
    .unwrap();
    pw.finish(&result_hash, &build, "game", 1).unwrap();

    let bin = env!("CARGO_BIN_EXE_mechcore-tools");

    // 1. Default format is text; JOIN pure MCFR + auto-discovered sidecar + nested list + --param.
    let text_out = Command::new(bin)
        .args(["probe", "query"])
        .arg(&rec)
        .args([
            "--sql",
            "SELECT u.unit_id, p.exit, q32(p.output_speed_raw) AS spd, e.value AS added_f \
             FROM units u \
             JOIN probe_rvo_solve p ON p.tick = u.tick AND p.agent__id = u.unit_id \
             JOIN probe_exp_range__added e ON e.row = 0 \
             WHERE u.tick = :t",
            "--param",
            "t=1",
        ])
        .output()
        .unwrap();
    assert!(
        text_out.status.success(),
        "{}",
        String::from_utf8_lossy(&text_out.stderr)
    );
    let stdout = String::from_utf8(text_out.stdout).unwrap();
    assert!(stdout.contains("unit_id"), "{stdout}");
    assert!(stdout.contains("avoided"), "{stdout}");

    // 2. JSON and YAML formats + --schema.
    let json_schema = Command::new(bin)
        .args(["probe", "query"])
        .arg(&rec)
        .args(["--schema", "--format", "json"])
        .output()
        .unwrap();
    assert!(json_schema.status.success());
    let parsed: serde_json::Value = serde_json::from_slice(&json_schema.stdout).unwrap();
    assert_eq!(parsed["schema"], "mechcore.probe.query.schema");

    let yaml_out = Command::new(bin)
        .args(["probe", "query"])
        .arg(&sidecar)
        .args([
            "--sql",
            "SELECT exit FROM probe_rvo_solve",
            "--format",
            "yaml",
        ])
        .output()
        .unwrap();
    assert!(yaml_out.status.success());
    let yaml_text = String::from_utf8(yaml_out.stdout).unwrap();
    assert!(yaml_text.contains("avoided"), "{yaml_text}");

    // 3. Mismatched probe hash returns exit code 3 (refused) unless --allow-hash-mismatch.
    let mismatch_dir = dir.path().join("other.probes");
    let mut mpw = ProbeWriter::create(&mismatch_dir, false).unwrap();
    mpw.append(1, &[rvo_row(1, 9)]).unwrap();
    mpw.finish("00".repeat(32), &build, "simulator", 1).unwrap();

    let refused = Command::new(bin)
        .args(["probe", "query"])
        .arg(&rec)
        .args([
            "--probes",
            &format!("sim={}", mismatch_dir.display()),
            "--sql",
            "SELECT count(*) FROM sim_rvo_solve",
        ])
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(3));

    let allowed = Command::new(bin)
        .args(["probe", "query"])
        .arg(&rec)
        .args([
            "--probes",
            &format!("game={}", sidecar.display()),
            "--probes",
            &format!("sim={}", mismatch_dir.display()),
            "--allow-hash-mismatch",
            "--sql",
            "SELECT q32(g.output_speed_raw), q32(s.output_speed_raw) \
             FROM game_rvo_solve g JOIN sim_rvo_solve s ON g.tick = s.tick",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(
        allowed.status.success(),
        "{}",
        String::from_utf8_lossy(&allowed.stderr)
    );
    let cmp: serde_json::Value = serde_json::from_slice(&allowed.stdout).unwrap();
    assert_eq!(cmp["rows"], serde_json::json!([[6.0, 9.0]]));
}
