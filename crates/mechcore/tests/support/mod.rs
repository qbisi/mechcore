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

#[cfg(feature = "mechabellum-tests")]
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
    cmd.env("MECHCORE_PROFILE", reference_pack());
    cmd
}

#[cfg(feature = "mechabellum-tests")]
#[allow(dead_code)]
pub fn mechabellum_pack() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/mechabellum")
}

#[cfg(feature = "mechabellum-tests")]
#[allow(dead_code)]
pub fn mechcore_cmd() -> std::process::Command {
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_mechcore"));
    cmd.env("MECHCORE_PROFILE", mechabellum_pack());
    cmd
}

#[cfg(feature = "mechabellum-tests")]
#[allow(dead_code)]
fn first_opening_action(
    offers: &[mechcore_document::r#match::OpeningOffer],
) -> Vec<mechcore_document::r#match::Action> {
    let off = &offers[0];
    vec![mechcore_document::r#match::Action::ChooseAdvanceTeam {
        index: 0,
        id: off.team,
        specialist: off.specialist,
    }]
}

#[cfg(feature = "mechabellum-tests")]
#[allow(dead_code)]
fn refund_reinforce_action(
    state: &mechcore_document::standalone::StandaloneRound,
) -> Vec<mechcore_document::r#match::Action> {
    state
        .state
        .reinforce_offers
        .as_ref()
        .map(|offers| {
            vec![mechcore_document::r#match::Action::ChooseReinforceItem {
                index: i32::try_from(offers.dealt.len()).unwrap(),
                id: mechcore_document::r#match::ReinforceChoice::Refund(offers.refund),
            }]
        })
        .unwrap_or_default()
}

#[cfg(feature = "mechabellum-tests")]
#[allow(dead_code)]
fn play_match_yaml(
    seed: i32,
    map: i32,
    options: mechcore_engine::MatchOptions,
    mut on_round: impl FnMut(
        i32,
        &mechcore_document::standalone::StandaloneRound,
    ) -> mechcore_document::r#match::TurnActions,
) -> String {
    use mechcore_document::r#match::TurnActions;
    use mechcore_document::standalone::StandaloneBody;
    use mechcore_engine::{MatchGame, SimulationCatalog};
    use std::sync::{Arc, atomic::AtomicBool};

    let cancel = AtomicBool::new(false);
    let mut game = MatchGame::new_match_with(
        Arc::clone(SimulationCatalog::test_mechabellum()),
        Some(seed),
        Some(map),
        options,
    )
    .expect("new_match_with");
    while !game.over() {
        let round = game.round();
        let opening = game.standalone_opening().expect("standalone_opening");
        let answers = match &opening.body {
            StandaloneBody::Opening(op) => TurnActions {
                blue: first_opening_action(&op.blue.offers),
                red: first_opening_action(&op.red.offers),
            },
            StandaloneBody::Round(state) => on_round(round, state),
        };
        game.advance_round(answers, false, &cancel)
            .expect("advance_round");
    }
    game.canonical_yaml().expect("canonical_yaml")
}

/// Plays a deterministic match in-process through `MatchGame` (choosing the
/// first opening offer on round 0 and declining/refunding any later
/// reinforcement offers) so CLI contract tests do not repeatedly spawn
/// `mechcore arena new` + Python bots just to synthesize a fixture.
#[cfg(feature = "mechabellum-tests")]
#[allow(dead_code)]
pub fn simple_match_yaml(
    seed: i32,
    map: i32,
    max_round: i32,
    reinforce: bool,
    full_tech_loadout: bool,
) -> String {
    use mechcore_document::r#match::TurnActions;
    use mechcore_engine::MatchOptions;

    play_match_yaml(
        seed,
        map,
        MatchOptions {
            reinforce,
            full_tech_loadout,
            max_round: Some(max_round),
            base_core: None,
        },
        |_, state| TurnActions {
            blue: refund_reinforce_action(state),
            red: refund_reinforce_action(state),
        },
    )
}

/// Cached 2-round match fixture (seed 7, map 1011: opening chosen on round 0,
/// one unit unlocked per side on round 1, reinforcement declined and red
/// concedes on round 2) shared across `rpc_cli` and `solve_cli`.
#[cfg(feature = "mechabellum-tests")]
#[allow(dead_code)]
pub fn sample_rpc_match_yaml() -> &'static str {
    static YAML: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    YAML.get_or_init(|| {
        use mechcore_document::r#match::{Action, TurnActions};
        use mechcore_engine::{MatchOptions, Side, SimulationCatalog};

        let catalog = SimulationCatalog::test_mechabellum();
        play_match_yaml(7, 1011, MatchOptions::default(), |round, state| {
            if round == 1 {
                let pick = |side: Side| {
                    let side_state = match side {
                        Side::Blue => &state.state.blue,
                        Side::Red => &state.state.red,
                    };
                    let unit_id = ["crawler", "fang", "marksman", "arclight", "mustang"]
                        .into_iter()
                        .map(|name| catalog.rules.unit_id_from_type(name).unwrap())
                        .find(|id| !side_state.unlocked_units.contains(id))
                        .expect("at least one candidate unit is locked");
                    vec![Action::UnlockUnit { unit: unit_id }]
                };
                TurnActions {
                    blue: pick(Side::Blue),
                    red: pick(Side::Red),
                }
            } else {
                let blue = refund_reinforce_action(state);
                let mut red = refund_reinforce_action(state);
                if round == 2 {
                    red.push(Action::Concede);
                }
                TurnActions { blue, red }
            }
        })
    })
}
