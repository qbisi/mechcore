use std::{path::Path, sync::OnceLock};

use mechcore_mcfr::{EventPayload, ObjectKind, ObjectRef, ShieldRoundPolicy, ShieldSourceKind};
use mechcore_modpack::{
    ModPack,
    pack_rules::{
        Effect, EquipmentSpec, ScalarOrByLevel, ShieldEffect, SpecialistSpec, StatModifiersEffect,
        TechSpec,
    },
};

use crate::{SimulationCatalog, fight::Simulation, layout::prepare};

fn reference_pack() -> &'static ModPack {
    static PACK: OnceLock<ModPack> = OnceLock::new();
    PACK.get_or_init(|| {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
        ModPack::load(dir).expect("load reference pack")
    })
}

fn build_sim(catalog: &SimulationCatalog, yaml: &[u8]) -> Simulation {
    let parsed = catalog
        .document
        .parse_layout_yaml(yaml)
        .expect("parse layout");
    let (seed, compiled, _) = prepare(parsed, catalog).expect("compile layout");
    let mut sim = Simulation::new_unprepared_with_catalog(&compiled, catalog, seed.unwrap_or(42))
        .expect("init sim");
    sim.prepare_and_enter_fight().expect("enter fight");
    sim
}

#[test]
#[allow(clippy::too_many_lines)]
fn personal_shield_absorbs_without_bleed_and_respects_priority_and_emp() {
    let mut pack = reference_pack().clone();
    let rules = std::sync::Arc::make_mut(&mut pack.rules);
    rules
        .units
        .get_mut("guardian")
        .unwrap()
        .technologies
        .insert(
            "tech_ps".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![Effect::Shield(ShieldEffect::Personal {
                    life_rate: 0.5,
                    priority: 0,
                })],
            },
        );
    rules.equipments.insert(
        "equip_ps".to_owned(),
        EquipmentSpec {
            card: None,
            filter: None,
            deferred: false,
            effects: vec![Effect::Shield(ShieldEffect::Personal {
                life_rate: 1.0,
                priority: 1,
            })],
        },
    );
    let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");

    // Tech personal shield (50% of 25000 = 12500): absorbs large hit with no HP bleed,
    // EMP saves fraction and restores on re-enable.
    let tech_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [tech_ps]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
    let mut sim = build_sim(&catalog, tech_yaml);
    let blue_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 0)
        .unwrap()
        .placement
        .unit_id;
    assert_eq!(
        sim.shields.personal_shield_state(blue_id).energy.maximum,
        12_500
    );
    assert_eq!(sim.absorb_personal_shield(blue_id, 6_250), Some(6_250));
    assert_eq!(
        sim.shields.personal_shield_state(blue_id).energy.current,
        6_250
    );

    // EMP disables tech shield without zeroing stored energy, bypasses hits while disabled,
    // then restores the saved 50% fraction on re-enable.
    sim.set_shield_tech_disabled(blue_id, true);
    let disabled = sim.shields.personal_shield_state(blue_id);
    assert!(disabled.active && !disabled.enabled && disabled.energy.current == 6_250);
    assert_eq!(sim.absorb_personal_shield(blue_id, 100), None);
    sim.set_shield_tech_disabled(blue_id, false);
    let restored = sim.shields.personal_shield_state(blue_id);
    assert!(restored.active && restored.enabled && restored.energy.current == 6_250);

    // Overkill hit depletes shield to 0 without bleeding into HP; shield stays active=true.
    assert_eq!(sim.absorb_personal_shield(blue_id, 99_999), Some(6_250));
    let depleted = sim.shields.personal_shield_state(blue_id);
    assert!(depleted.active && depleted.enabled && depleted.energy.current == 0);
    assert_eq!(sim.absorb_personal_shield(blue_id, 1), None);

    // Equipment priority (1) overrides tech (0) and is immune to EMP.
    let both_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [tech_ps]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}, equipments: [equip_ps]}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
    let mut sim2 = build_sim(&catalog, both_yaml);
    let blue_id2 = sim2
        .actors
        .values()
        .find(|a| a.placement.team == 0)
        .unwrap()
        .placement
        .unit_id;
    assert_eq!(
        sim2.shields.personal_shield_state(blue_id2).energy.maximum,
        25_000
    );
    sim2.set_shield_tech_disabled(blue_id2, true);
    assert_eq!(
        sim2.shields.personal_shield_state(blue_id2).energy.current,
        25_000
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn carried_barrier_tracks_host_recovers_after_delay_and_overrides_tech() {
    let mut pack = reference_pack().clone();
    let rules = std::sync::Arc::make_mut(&mut pack.rules);
    rules
        .units
        .get_mut("guardian")
        .unwrap()
        .technologies
        .insert(
            "tech_dome".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![Effect::Shield(ShieldEffect::CarriedDome {
                    radius: 30.0,
                    energy: ScalarOrByLevel::Scalar(200),
                    recover_time: None,
                    priority: 0,
                })],
            },
        );
    rules.equipments.insert(
        "regen_dome".to_owned(),
        EquipmentSpec {
            card: None,
            filter: None,
            deferred: false,
            effects: vec![Effect::Shield(ShieldEffect::CarriedDome {
                radius: 40.0,
                energy: ScalarOrByLevel::Scalar(500),
                recover_time: Some(1.0),
                priority: 1,
            })],
        },
    );
    let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [tech_dome]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}, equipments: [regen_dome]}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
    let mut sim = build_sim(&catalog, yaml);
    let blue_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 0)
        .unwrap()
        .placement
        .unit_id;
    let snaps = sim.shields.snapshots();
    assert_eq!(snaps.len(), 1);
    let sid = snaps[0].shield_id;
    assert_eq!(snaps[0].source_kind, ShieldSourceKind::OwnerAdvanced);
    assert_eq!(snaps[0].round_policy, ShieldRoundPolicy::ResetToMax);
    assert_eq!(snaps[0].energy.maximum, 500);
    assert_eq!(snaps[0].radius, 40_i64 << 32);
    assert_eq!(snaps[0].controller.unwrap().recover_due_tick, None);

    // Step 0 (tick 1) advances recover_due_tick to 1 + 20 = 21.
    sim.update_shield_recovery(0);
    assert_eq!(
        sim.shields.snapshots()[0]
            .controller
            .unwrap()
            .recover_due_tick,
        Some(21)
    );

    // Breaking the carried barrier emits Damage but NO ShieldDestroyed and freezes recover_due_tick.
    let mut events = Vec::new();
    let drained = sim
        .damage_battle_shield(
            sid,
            None,
            Some(ObjectRef::new(ObjectKind::Unit, 2)),
            1,
            Some(0),
            999,
            &mut events,
        )
        .unwrap();
    assert_eq!(drained, 500);
    sim.flush_shield_events(&mut events);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e.payload, EventPayload::ShieldDestroyed { .. }))
    );
    assert!(!sim.shields.is_active(sid));

    // Before step 20, barrier stays down; at step 20 (tick 21), barrier recovers full 500 energy.
    sim.update_shield_recovery(19);
    assert!(!sim.shields.is_active(sid));
    sim.update_shield_recovery(20);
    assert!(sim.shields.is_active(sid));
    assert_eq!(sim.shields.snapshots()[0].energy.current, 500);

    // Host movement updates dome coordinates; host death deactivates without ShieldDestroyed.
    sim.on_shield_unit_moved(blue_id, 12_i64 << 32, -34_i64 << 32);
    let moved = sim.shields.snapshots();
    assert_eq!(moved[0].position.x, 12_i64 << 32);
    assert_eq!(moved[0].position.z, -34_i64 << 32);
    sim.on_shield_unit_dead(blue_id);
    assert!(!sim.shields.is_active(sid));
    assert_eq!(sim.shields.snapshots().len(), 1);
    assert_eq!(sim.shields.snapshots()[0].energy.current, 0);
}

#[test]
fn shield_contraption_scales_with_specialist_and_retains_surviving_index() {
    let mut pack = reference_pack().clone();
    std::sync::Arc::make_mut(&mut pack.rules)
        .specialists
        .insert(
            "shield_booster".to_owned(),
            SpecialistSpec {
                opening_core_hp: None,
                card: None,
                economy: None,
                filter: None,
                deferred: false,
                effects: vec![Effect::StatModifiers(StatModifiersEffect {
                    shield_energy_rate: Some(ScalarOrByLevel::Scalar(0.4)),
                    ..StatModifiersEffect::default()
                })],
            },
        );
    let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  officers: [shield_booster]
  contraptions: [{name: shield, index: 3, position: {x: 0, y: -80}}]
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
    let mut sim = build_sim(&catalog, yaml);
    let snaps = sim.shields.snapshots();
    assert_eq!(snaps.len(), 1);
    let sid = snaps[0].shield_id;
    assert_eq!(snaps[0].source_kind, ShieldSourceKind::Contraption);
    assert_eq!(snaps[0].round_policy, ShieldRoundPolicy::ResetToMax);
    // 40000 * (1 + trunc(0.4 * 2^32) / 2^32) = 55999 under Q32 truncation.
    assert_eq!(snaps[0].energy.maximum, 55_999);
    assert_eq!(sim.shields.retained_contraptions(0), vec![3]);

    // Destroying contraption shield emits ShieldDestroyed and drops it from retained & snapshots.
    let mut events = Vec::new();
    let drained = sim
        .damage_battle_shield(sid, None, None, 1, Some(0), 60_000, &mut events)
        .unwrap();
    assert_eq!(drained, 55_999);
    sim.flush_shield_events(&mut events);
    assert!(
        events
            .iter()
            .any(|e| matches!(e.payload, EventPayload::ShieldDestroyed { .. }))
    );
    assert_eq!(sim.shields.snapshots().as_slice(), []);
    assert_eq!(sim.shields.retained_contraptions(0), Vec::<i32>::new());
}

#[test]
#[allow(clippy::too_many_lines)]
fn shield_surface_splash_hits_exposed_units_for_missile_and_direct_area() {
    let catalog = SimulationCatalog::from_pack(reference_pack()).expect("compile pack");
    // Red shield at red (0, -105) -> world (0, +105), radius 70 -> outer front surface near z = +34.5.
    // Red unit 0 (`guardian`) stands inside at world (0, +110).
    // Red unit 1 (`guardian`, 25000 HP) stands exposed outside at world (0, +30), within 5m splash of surface.
    // Blue `brawler` (direct area, splash_radius = 5m, shield_blocks_center = true) at world (5, -25).
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: brawler, index: 0, position: {x: 5, y: -25}}]
  contraptions: [{name: missile, index: 0, position: {x: 0, y: -15}}]
red:
  contraptions: [{name: shield, index: 0, position: {x: 0, y: -105}}]
  units:
  - {name: guardian, index: 0, position: {x: 0, y: -110}}
  - {name: guardian, index: 1, position: {x: 0, y: -30}}
";
    let mut sim = build_sim(&catalog, yaml);
    let brawler_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 0)
        .unwrap()
        .placement
        .unit_id;
    let inside_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 1 && a.placement.formation_index == 0)
        .unwrap()
        .placement
        .unit_id;
    let exposed_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 1 && a.placement.formation_index == 1)
        .unwrap()
        .placement
        .unit_id;
    let shield_id = sim.shields.snapshots()[0].shield_id;
    let initial_inside_hp = sim.actors[&inside_id].life;
    let initial_exposed_hp = sim.actors[&exposed_id].life;
    let initial_shield_energy = sim.shields.snapshots()[0].energy.current;

    // 1. Direct area strike (`brawler`, splash = 5m) aimed at protected unit inside dome
    // redirects to outer surface (0, +9.5): drains shield AND splashes exposed sniper at (0, +5),
    // while protected guardian inside dome takes zero damage.
    let mut events = Vec::new();
    sim.direct_effect(
        brawler_id,
        crate::fight::FightActorRef::Unit(inside_id),
        0,
        &mut events,
    )
    .unwrap();
    assert!(
        sim.shields.snapshots()[0].energy.current < initial_shield_energy,
        "direct area hit must drain blocking shield"
    );
    assert_eq!(
        sim.actors[&inside_id].life, initial_inside_hp,
        "protected unit inside dome must take no direct area splash"
    );
    assert!(
        sim.actors[&exposed_id].life < initial_exposed_hp,
        "exposed unit outside dome within splash_radius of surface must be splashed"
    );

    // 2. Splashing sentry missile absorbed on shield surface (splash = 40m):
    // drains shield AND splashes exposed unit outside the dome while sparing the inside unit.
    let before_missile_shield = sim.shields.snapshots()[0].energy.current;
    let before_missile_exposed = sim.actors[&exposed_id].life;
    let missile_proj = crate::fight::Projectile {
        id: 99,
        hit_buildings: Vec::new(),
        team: 0,
        owner: crate::fight::ProjectileOwner::Missile(
            crate::fight::world::missile::MissilePayload {
                damage: 500,
                splash_radius: 40_000,
                buff: None,
            },
        ),
        target_kind: ObjectKind::Unit,
        target: inside_id,
        target_reach: crate::fight::Reach::Domain(crate::rules::UnitDomain::Ground),
        targetless: false,
        x: 0,
        y: 0,
        z: 40_000,
        x_q32: 0,
        y_q32: 0,
        z_q32: 40_i64 << 32,
        cached_target_x: 0,
        cached_target_y: 0,
        cached_target_z: 110_000,
        cached_target_x_q32: 0,
        cached_target_y_q32: 0,
        cached_target_z_q32: 110_i64 << 32,
        cached_target_radius: 5_000,
        speed: 300_000,
        life: 20_000,
        max_life: 20_000,
        interceptible: true,
        lock_target: true,
        offset_x_q32: 0,
        offset_z_q32: 0,
        climb_to_q32: None,
        move_range_q32: 120_i64 << 32,
        spawn_containing_shields: Vec::new(),
        last_step_q32: (0, 0, 10_i64 << 32),
    };
    let mut missile_events = Vec::new();
    assert!(
        sim.try_absorb_projectile_in_flight(&missile_proj, (0, 0, 0), &mut missile_events)
            .unwrap()
    );
    assert_eq!(
        sim.shields.snapshots()[0].energy.current,
        before_missile_shield - 500
    );
    assert_eq!(sim.actors[&inside_id].life, initial_inside_hp);
    assert_eq!(
        sim.actors[&exposed_id].life,
        before_missile_exposed.saturating_sub(500)
    );
    assert!(missile_events.iter().any(|ev| {
        matches!(
            ev.payload,
            EventPayload::ProjectileRemoved {
                absorbed_by: Some(ObjectRef {
                    kind: ObjectKind::Shield,
                    id,
                }),
                ..
            } if id == shield_id
        )
    }));
}

#[test]
fn secondary_splash_is_blocked_by_intact_enemy_dome() {
    let mut pack = reference_pack().clone();
    std::sync::Arc::make_mut(&mut pack.rules)
        .units
        .get_mut("sniper")
        .unwrap()
        .technologies
        .insert(
            "shock_pulse".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![Effect::DamageRule(
                    mechcore_modpack::pack_rules::DamageRuleEffect {
                        trigger: mechcore_modpack::pack_rules::DamageRuleTrigger::OnHit,
                        skill_scope: mechcore_modpack::pack_rules::EffectSkillScope::Main,
                        guard: mechcore_modpack::pack_rules::DamageRuleGuard {
                            primary_only: true,
                            ..mechcore_modpack::pack_rules::DamageRuleGuard::default()
                        },
                        action: mechcore_modpack::pack_rules::DamageRuleAction::SecondarySplash {
                            damage: 100,
                            splash_radius: 30.0,
                            hits_main_target: false,
                            affected_by_buff: false,
                            apply_buff: None,
                        },
                    },
                )],
            },
        );
    let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {sniper: [shock_pulse]}
  units: [{name: sniper, index: 0, position: {x: 0, y: -50}}]
red:
  contraptions: [{name: shield, index: 0, position: {x: 0, y: -100}}]
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -20}}
  - {name: sniper, index: 1, position: {x: 0, y: -40}}
";
    let mut sim = build_sim(&catalog, yaml);
    let attacker_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 0)
        .unwrap()
        .placement
        .unit_id;
    let exposed_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 1 && a.placement.formation_index == 0)
        .unwrap()
        .placement
        .unit_id;
    let protected_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 1 && a.placement.formation_index == 1)
        .unwrap()
        .placement
        .unit_id;
    let shield_before = sim.shields.snapshots()[0].energy.current;
    let protected_hp_before = sim.actors[&protected_id].life;

    // Primary hit lands on exposed guardian at (0, +5); 30m secondary splash reaches
    // red dome (surface at z=+10) and protected sniper inside at (0, +20).
    let mut events = Vec::new();
    sim.direct_effect(
        attacker_id,
        crate::fight::FightActorRef::Unit(exposed_id),
        0,
        &mut events,
    )
    .unwrap();

    assert_eq!(
        sim.shields.snapshots()[0].energy.current,
        shield_before - 100,
        "intact dome must absorb secondary splash"
    );
    assert_eq!(
        sim.actors[&protected_id].life, protected_hp_before,
        "protected unit inside intact dome must not be damaged by secondary splash"
    );
}

#[test]
fn overlapping_enemy_domes_honor_selected_nearest_shield() {
    let catalog = SimulationCatalog::from_pack(reference_pack()).expect("compile pack");

    // Two overlapping red shields:
    // - red (20, -100) -> world (-20, +100): smaller x -> active_order 0 (farther: dist=131.5m)
    // - red (0, -80)   -> world (0, +80):    larger x  -> active_order 1 (nearer:  dist=110.0m)
    // Red guardian at red (0, -80) -> world (0, +80) lies inside BOTH 70m domes,
    // and both surfaces are well within blue sniper's 140m range.
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: sniper, index: 0, position: {x: 0, y: -30}}]
red:
  contraptions:
  - {name: shield, index: 0, position: {x: 20, y: -100}}
  - {name: shield, index: 1, position: {x: 0, y: -80}}
  units: [{name: guardian, index: 0, position: {x: 0, y: -80}}]
";
    let mut sim = build_sim(&catalog, yaml);
    let snaps = sim.shields.snapshots();
    assert_eq!(snaps.len(), 2);
    let farther_id = snaps
        .iter()
        .find(|s| s.position.z == 100_i64 << 32)
        .unwrap()
        .shield_id;
    let nearer_id = snaps
        .iter()
        .find(|s| s.position.z == 80_i64 << 32)
        .unwrap()
        .shield_id;
    assert!(
        snaps
            .iter()
            .find(|s| s.shield_id == farther_id)
            .unwrap()
            .active_order
            < snaps
                .iter()
                .find(|s| s.shield_id == nearer_id)
                .unwrap()
                .active_order,
        "farther shield must sort earlier in active order to test overlap selection"
    );

    let attacker_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 0)
        .unwrap()
        .placement
        .unit_id;
    let target_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 1)
        .unwrap()
        .placement
        .unit_id;
    let skill_ref = crate::fight::SkillRef::main(crate::fight::FightActorRef::Unit(attacker_id));
    sim.search_attack_target(skill_ref);
    assert_eq!(
        sim.skill(skill_ref).active_shield_target(),
        Some((nearer_id, crate::fight::FightActorRef::Unit(target_id)))
    );

    let mut events = Vec::new();
    sim.direct_effect(
        attacker_id,
        crate::fight::FightActorRef::Unit(target_id),
        0,
        &mut events,
    )
    .unwrap();
    let after = sim.shields.snapshots();
    assert_eq!(
        after
            .iter()
            .find(|s| s.shield_id == farther_id)
            .unwrap()
            .energy
            .current,
        40_000,
        "farther overlapping dome must remain untouched when nearer dome is selected"
    );
    assert!(
        after
            .iter()
            .find(|s| s.shield_id == nearer_id)
            .unwrap()
            .energy
            .current
            < 40_000,
        "selected nearer overlapping dome must absorb the direct hit"
    );
}
