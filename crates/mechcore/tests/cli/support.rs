//! Two deployed single-member units, shared by synthetic recording tests.
#![allow(dead_code)]

use mechcore_document::CompiledRules;
use mechcore_mcfr::{
    DamageStatistics, Domain, FormationIdentity, FormationState, GaugeI32, Identities,
    LiveUnitState, MotionState, PersonalShieldState, QPlanar, QVec3, RecorderKind, UnitIdentity,
    UnitOrigin, Visibility, WorldSnapshot,
};

fn unit(team_id: u32, unit_type_id: u32) -> LiveUnitState {
    LiveUnitState {
        active: true,
        body_rotation: 0,
        buffs: vec![],
        collision_radius: 1,
        control: None,
        domain: Domain::Ground,
        formation_id: Some(u64::from(team_id) + 1),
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
        unit_type_id,
        velocity: QPlanar { x: 0, z: 0 },
        visibility: Visibility::Normal,
    }
}

pub fn deployment_for(
    catalog: &CompiledRules,
    unit_name: &str,
    unit_type_id: u32,
) -> (WorldSnapshot, Identities) {
    let max_exp = i64::from(catalog.experience_full(unit_name, 1).unwrap()) << 32;
    let state = WorldSnapshot {
        live_units: (0..=1).map(|team_id| unit(team_id, unit_type_id)).collect(),
        formations: (0..=1)
            .map(|team_id| FormationState {
                team_id,
                formation_id: u64::from(team_id) + 1,
                experience: 0,
                max_experience: max_exp,
            })
            .collect(),
        statistics: (0..=1)
            .map(|team_id| DamageStatistics {
                team_id,
                recorder: RecorderKind::Formation,
                recorder_id: u64::from(team_id) + 1,
                damage: 0,
                damage_real: 0,
                damage_taken: 0,
                kills: 0,
            })
            .collect(),
        ..WorldSnapshot::default()
    };
    let mut ids = Identities::default();
    for u in &state.live_units {
        let formation_id = u.formation_id.unwrap();
        ids.units.push(UnitIdentity {
            initial_max_life: None,
            unit_id: u.unit_id,
            unit_type_id: u.unit_type_id,
            original_team_id: u.team_id,
            level: 1,
            origin: UnitOrigin::Deployed { formation_id },
        });
        ids.formations.push(FormationIdentity {
            formation_id,
            members: vec![u.unit_id],
            name: unit_name.into(),
            placement_index: 0,
            unit_type_id: u.unit_type_id,
            team_id: u.team_id,
            level: 1,
        });
    }
    (state, ids)
}

#[allow(dead_code)]
pub fn deployment() -> (WorldSnapshot, Identities) {
    deployment_for(mechcore_document::test_mechabellum_rules(), "marksman", 2)
}

#[allow(dead_code)]
pub fn reference_pack() -> std::path::PathBuf {
    static DIR: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let tmp = tempfile::tempdir().expect("tempdir");
        mechcore_modpack::testing::write_sandbox_dir(tmp.path()).expect("write sandbox dir");
        tmp
    })
    .path()
    .to_path_buf()
}

#[allow(dead_code)]
pub fn mechcore_ref_cmd() -> std::process::Command {
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_mechcore"));
    cmd.env("MECHCORE_PACK", reference_pack());
    cmd.env_remove("MECHCORE_EXEC_CLOSURE");
    cmd
}

#[allow(dead_code)]
pub fn mechabellum_pack() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum")
}

#[allow(dead_code)]
pub fn mechcore_cmd() -> std::process::Command {
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_mechcore"));
    cmd.env("MECHCORE_PACK", mechabellum_pack());
    cmd.env_remove("MECHCORE_EXEC_CLOSURE");
    cmd
}

use mechcore_engine::MechEngine;
use serde_json::{Value, json};

pub fn engine() -> MechEngine {
    MechEngine::from_simulation_catalog(std::sync::Arc::clone(
        mechcore_engine::SimulationCatalog::test_mechabellum(),
    ))
}

pub fn submission(round: i32, state: &Value, slot: &str) -> Value {
    if round == 0 {
        let offer = &state[slot]["mode_state"]["offers"][0];
        return json!([{"type":"choose_advance_team","index":0,"name":offer["team"],"specialist":offer["specialist"]}]);
    }
    if let Some(offers) = state["mode_state"]["reinforce"]["offers"].as_array() {
        let i = offers.len() - 1;
        return json!([{"type":"choose_reinforce_item","index":i,"name":offers[i]["name"]}]);
    }
    json!([])
}

fn play_match_yaml(seed: i32, map: i32, max_round: i32, reinforce: bool, rpc: bool) -> String {
    let engine = engine();
    let mode = engine.script_catalog().unwrap();
    let map = match map {
        1001 => "railway_town",
        1011 => "training_base",
        _ => "forest_eye",
    };
    let mut game = engine
        .start_stream(
            seed,
            Some(map),
            &json!({"max_round":max_round,"reinforce":{"enabled":reinforce}}),
        )
        .unwrap();
    while game.result.is_none() {
        let state = mode
            .encode_state(&game.rounds.last().unwrap().opening, None, true)
            .unwrap();
        let round = i32::try_from(state["round"].as_i64().unwrap()).unwrap();
        let mut answers = json!({});
        for slot in ["blue", "red"] {
            let mut actions = submission(round, &state, slot);
            if rpc && round == 1 {
                let unlocked = state[slot]["mode_state"]["unlocked_units"]
                    .as_array()
                    .unwrap();
                let name = ["crawler", "fang", "marksman", "arclight", "mustang"]
                    .into_iter()
                    .find(|n| !unlocked.contains(&json!(n)))
                    .unwrap();
                actions = json!([{"type":"unlock_unit","name":name}]);
            }
            if rpc && round == 2 && slot == "red" {
                actions
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"type":"concede"}));
            }
            answers[slot] = actions;
        }
        engine
            .play(
                &mut game,
                answers,
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap();
    }
    mode.write_match(&game, false).unwrap()
}

pub fn simple_match_yaml(
    seed: i32,
    map: i32,
    max_round: i32,
    reinforce: bool,
    _full: bool,
) -> String {
    play_match_yaml(seed, map, max_round, reinforce, false)
}
pub fn sample_rpc_match_yaml() -> &'static str {
    static YAML: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    YAML.get_or_init(|| play_match_yaml(7, 1011, 2, true, true))
}

pub fn state(round: i32) -> Value {
    let engine = engine();
    let game = engine
        .read_stream(sample_rpc_match_yaml().as_bytes())
        .unwrap();
    engine
        .script_catalog()
        .unwrap()
        .encode_state(
            &game.rounds[usize::try_from(round).unwrap()].opening,
            None,
            true,
        )
        .unwrap()
}
