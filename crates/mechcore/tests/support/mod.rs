//! Two deployed single-member units, shared by synthetic recording tests.
use mechcore_document::CompiledCatalog;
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
    catalog: &CompiledCatalog,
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
    deployment_for(CompiledCatalog::test_mechabellum(), "marksman", 2)
}
