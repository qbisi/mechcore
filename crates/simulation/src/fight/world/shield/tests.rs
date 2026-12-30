use mechcore_frame::{EventPayload, ObjectKind, ObjectRef, ShieldRoundPolicy, ShieldSourceKind};
use mechcore_modpack::pack_rules::{
    DamageRuleAction, DamageRuleEffect, DamageRuleGuard, DamageRuleTrigger, Effect,
    EffectSkillScope, ScalarOrByLevel, ShieldEffect, SpecialistSpec, StatModifiersEffect,
};

use crate::{
    fight::{FightActorRef, Projectile, ProjectileOwner, Reach, SkillRef, world::missile},
    rules::UnitDomain,
    test_support::{LayoutDraft, PackDraft, sandbox_catalog, unit_by_index, unit_on},
};

#[test]
fn personal_shield_absorbs_without_bleed_and_respects_priority_and_emp() {
    let mut draft = PackDraft::sandbox();
    draft
        .tech(
            "guardian",
            "tech_ps",
            vec![Effect::Shield(ShieldEffect::Personal {
                life_rate: 0.5,
                priority: 0,
            })],
        )
        .equipment(
            "equip_ps",
            vec![Effect::Shield(ShieldEffect::Personal {
                life_rate: 1.0,
                priority: 1,
            })],
        );
    let catalog = draft.compile();

    let mut sim = LayoutDraft::new()
        .blue_tech("guardian", &["tech_ps"])
        .blue("guardian", 0, -50)
        .red("guardian", 0, -50)
        .sim(&catalog);
    let blue = unit_on(&sim, 0);
    assert_eq!(
        sim.shields.personal_shield_state(blue).energy.maximum,
        12_500
    );
    assert_eq!(sim.absorb_personal_shield(blue, 6_250), Some(6_250));
    assert_eq!(
        sim.shields.personal_shield_state(blue).energy.current,
        6_250
    );

    // EMP disables tech shield without zeroing stored energy, then restores on re-enable.
    sim.set_shield_tech_disabled(blue, true);
    let disabled = sim.shields.personal_shield_state(blue);
    assert!(disabled.active && !disabled.enabled && disabled.energy.current == 6_250);
    assert_eq!(sim.absorb_personal_shield(blue, 100), None);
    sim.set_shield_tech_disabled(blue, false);
    let restored = sim.shields.personal_shield_state(blue);
    assert!(restored.active && restored.enabled && restored.energy.current == 6_250);

    // Overkill depletes to 0 without bleeding; shield stays active=true.
    assert_eq!(sim.absorb_personal_shield(blue, 99_999), Some(6_250));
    let depleted = sim.shields.personal_shield_state(blue);
    assert!(depleted.active && depleted.enabled && depleted.energy.current == 0);
    assert_eq!(sim.absorb_personal_shield(blue, 1), None);

    // Equipment priority (1) overrides tech (0) and is immune to EMP.
    let mut sim2 = LayoutDraft::new()
        .blue_tech("guardian", &["tech_ps"])
        .blue_opts("guardian", 0, -50, "equipments: [equip_ps]")
        .red("guardian", 0, -50)
        .sim(&catalog);
    let b2 = unit_on(&sim2, 0);
    assert_eq!(
        sim2.shields.personal_shield_state(b2).energy.maximum,
        25_000
    );
    sim2.set_shield_tech_disabled(b2, true);
    assert_eq!(
        sim2.shields.personal_shield_state(b2).energy.current,
        25_000
    );
}

#[test]
fn carried_barrier_tracks_host_recovers_after_delay_and_overrides_tech() {
    let mut draft = PackDraft::sandbox();
    draft
        .tech(
            "guardian",
            "tech_dome",
            vec![Effect::Shield(ShieldEffect::CarriedDome {
                radius: 30.0,
                energy: ScalarOrByLevel::Scalar(200),
                recover_time: None,
                priority: 0,
            })],
        )
        .equipment(
            "regen_dome",
            vec![Effect::Shield(ShieldEffect::CarriedDome {
                radius: 40.0,
                energy: ScalarOrByLevel::Scalar(500),
                recover_time: Some(1.0),
                priority: 1,
            })],
        );
    let catalog = draft.compile();

    let mut sim = LayoutDraft::new()
        .blue_tech("guardian", &["tech_dome"])
        .blue_opts("guardian", 0, -50, "equipments: [regen_dome]")
        .red("guardian", 0, -50)
        .sim(&catalog);
    let blue = unit_on(&sim, 0);
    let snaps = sim.shields.snapshots();
    assert_eq!(snaps.len(), 1);
    let sid = snaps[0].shield_id;
    assert_eq!(
        (
            snaps[0].source_kind,
            snaps[0].round_policy,
            snaps[0].energy.maximum,
            snaps[0].radius,
            snaps[0].controller.unwrap().recover_due_tick
        ),
        (
            ShieldSourceKind::OwnerAdvanced,
            ShieldRoundPolicy::ResetToMax,
            500,
            40_i64 << 32,
            None
        )
    );

    sim.update_shield_recovery(0);
    assert_eq!(
        sim.shields.snapshots()[0]
            .controller
            .unwrap()
            .recover_due_tick,
        Some(21)
    );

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

    sim.update_shield_recovery(19);
    assert!(!sim.shields.is_active(sid));
    sim.update_shield_recovery(20);
    assert!(sim.shields.is_active(sid) && sim.shields.snapshots()[0].energy.current == 500);

    sim.on_shield_unit_moved(blue, 12_i64 << 32, -34_i64 << 32);
    let moved = sim.shields.snapshots();
    assert_eq!(
        (moved[0].position.x, moved[0].position.z),
        (12_i64 << 32, -34_i64 << 32)
    );
    sim.on_shield_unit_dead(blue);
    assert!(!sim.shields.is_active(sid));
    assert_eq!(
        (
            sim.shields.snapshots().len(),
            sim.shields.snapshots()[0].energy.current
        ),
        (1, 0)
    );
}

#[test]
fn shield_contraption_scales_with_specialist_and_retains_surviving_index() {
    let mut draft = PackDraft::sandbox();
    draft.rules_mut(|rules| {
        rules.specialists.insert(
            "shield_booster".to_owned(),
            SpecialistSpec {
                opening_core_hp: None,
                card: None,
                economy: None,
                grants: Vec::new(),
                filter: None,
                deferred: false,
                effects: vec![Effect::StatModifiers(StatModifiersEffect {
                    shield_energy_rate: Some(ScalarOrByLevel::Scalar(0.4)),
                    ..StatModifiersEffect::default()
                })],
            },
        );
    });
    let catalog = draft.compile();

    let mut sim = LayoutDraft::new()
        .blue_raw("modifiers: [shield_booster]")
        .blue_contraption("{name: shield, index: 3, position: {x: 0, y: -80}}")
        .blue("guardian", 0, -50)
        .red("guardian", 0, -50)
        .sim(&catalog);
    let snaps = sim.shields.snapshots();
    assert_eq!(snaps.len(), 1);
    let sid = snaps[0].shield_id;
    assert_eq!(
        (
            snaps[0].source_kind,
            snaps[0].round_policy,
            snaps[0].energy.maximum
        ),
        (
            ShieldSourceKind::Contraption,
            ShieldRoundPolicy::ResetToMax,
            55_999
        )
    );
    assert_eq!(sim.shields.retained_contraptions(0), vec![3]);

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
    assert_eq!(sim.shields.snapshots().len(), 0);
    assert_eq!(sim.shields.retained_contraptions(0), Vec::<i32>::new());
}

#[test]
fn shield_surface_splash_hits_exposed_units_for_missile_and_direct_area() {
    let mut sim = LayoutDraft::new()
        .blue("brawler", 5, -25)
        .blue_contraption("{name: missile, index: 0, position: {x: 0, y: -15}}")
        .red_contraption("{name: shield, index: 0, position: {x: 0, y: -105}}")
        .red("guardian", 0, -110)
        .red("guardian", 0, -30)
        .sim(sandbox_catalog());
    let brawler = unit_on(&sim, 0);
    let (inside, exposed) = (unit_by_index(&sim, 1, 0), unit_by_index(&sim, 1, 1));
    let shield_id = sim.shields.snapshots()[0].shield_id;
    let (inside_hp, exposed_hp, shield_energy) = (
        sim.actors[&inside].life,
        sim.actors[&exposed].life,
        sim.shields.snapshots()[0].energy.current,
    );

    // 1. Direct area hit redirects to shield surface, splashing exposed unit while sparing inside.
    sim.direct_effect(brawler, FightActorRef::Unit(inside), 0, &mut Vec::new())
        .unwrap();
    assert!(sim.shields.snapshots()[0].energy.current < shield_energy);
    assert_eq!(sim.actors[&inside].life, inside_hp);
    assert!(sim.actors[&exposed].life < exposed_hp);

    // 2. Splashing sentry missile absorbed on shield surface also splashes exposed unit only.
    let (before_shield, before_exposed) = (
        sim.shields.snapshots()[0].energy.current,
        sim.actors[&exposed].life,
    );
    let proj = Projectile {
        id: 99,
        hit_buildings: Vec::new(),
        team: 0,
        owner: ProjectileOwner::Missile(missile::MissilePayload {
            damage: 500,
            splash_radius: 40_000,
            buff: None,
        }),
        target_kind: ObjectKind::Unit,
        target: inside,
        target_reach: Reach::Domain(UnitDomain::Ground),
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
    let mut events = Vec::new();
    assert!(
        sim.try_absorb_projectile_in_flight(&proj, (0, 0, 0), &mut events)
            .unwrap()
    );
    assert_eq!(
        (
            sim.shields.snapshots()[0].energy.current,
            sim.actors[&inside].life,
            sim.actors[&exposed].life
        ),
        (
            before_shield - 500,
            inside_hp,
            before_exposed.saturating_sub(500)
        )
    );
    assert!(events.iter().any(|ev| matches!(
        ev.payload,
        EventPayload::ProjectileRemoved {
            absorbed_by: Some(ObjectRef { kind: ObjectKind::Shield, id }),
            ..
        } if id == shield_id
    )));
}

#[test]
fn secondary_splash_is_blocked_by_intact_enemy_dome() {
    let mut draft = PackDraft::sandbox();
    draft.tech(
        "sniper",
        "shock_pulse",
        vec![Effect::DamageRule(DamageRuleEffect {
            trigger: DamageRuleTrigger::OnHit,
            skill_scope: EffectSkillScope::Main,
            guard: DamageRuleGuard {
                primary_only: true,
                ..DamageRuleGuard::default()
            },
            action: DamageRuleAction::SecondarySplash {
                damage: 100,
                splash_radius: 30.0,
                hits_main_target: false,
                affected_by_buff: false,
                apply_buff: None,
            },
        })],
    );
    let catalog = draft.compile();
    let mut sim = LayoutDraft::new()
        .blue_tech("sniper", &["shock_pulse"])
        .blue("sniper", 0, -50)
        .red_contraption("{name: shield, index: 0, position: {x: 0, y: -100}}")
        .red("sniper", 0, -20)
        .red("sniper", 0, -40)
        .sim(&catalog);

    let attacker = unit_on(&sim, 0);
    let (exposed, protected) = (unit_by_index(&sim, 1, 0), unit_by_index(&sim, 1, 1));
    let (shield_before, protected_hp) = (
        sim.shields.snapshots()[0].energy.current,
        sim.actors[&protected].life,
    );
    sim.direct_effect(attacker, FightActorRef::Unit(exposed), 0, &mut Vec::new())
        .unwrap();
    assert_eq!(
        (
            sim.shields.snapshots()[0].energy.current,
            sim.actors[&protected].life
        ),
        (shield_before - 100, protected_hp)
    );
}

#[test]
fn overlapping_enemy_domes_honor_selected_nearest_shield() {
    let mut sim = LayoutDraft::new()
        .blue("sniper", 0, -30)
        .red_contraption("{name: shield, index: 0, position: {x: 20, y: -100}}")
        .red_contraption("{name: shield, index: 1, position: {x: 0, y: -80}}")
        .red("guardian", 0, -80)
        .sim(sandbox_catalog());
    let snaps = sim.shields.snapshots();
    assert_eq!(snaps.len(), 2);
    let farther = snaps
        .iter()
        .find(|s| s.position.z == 100_i64 << 32)
        .unwrap()
        .shield_id;
    let nearer = snaps
        .iter()
        .find(|s| s.position.z == 80_i64 << 32)
        .unwrap()
        .shield_id;
    assert!(
        snaps
            .iter()
            .find(|s| s.shield_id == farther)
            .unwrap()
            .active_order
            < snaps
                .iter()
                .find(|s| s.shield_id == nearer)
                .unwrap()
                .active_order
    );

    let (attacker, target) = (unit_on(&sim, 0), unit_on(&sim, 1));
    let skill_ref = SkillRef::main(FightActorRef::Unit(attacker));
    sim.search_attack_target(skill_ref);
    assert_eq!(
        sim.skill(skill_ref).active_shield_target(),
        Some((nearer, FightActorRef::Unit(target)))
    );

    sim.direct_effect(attacker, FightActorRef::Unit(target), 0, &mut Vec::new())
        .unwrap();
    let after = sim.shields.snapshots();
    assert_eq!(
        after
            .iter()
            .find(|s| s.shield_id == farther)
            .unwrap()
            .energy
            .current,
        40_000
    );
    assert!(
        after
            .iter()
            .find(|s| s.shield_id == nearer)
            .unwrap()
            .energy
            .current
            < 40_000
    );
}
