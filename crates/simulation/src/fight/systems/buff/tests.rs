use std::{path::Path, sync::OnceLock};

use mechcore_mcfr::{MotionState, TerrainRemovedReason, TerrainType};
use mechcore_modpack::{
    ModPack,
    pack_rules::{
        BuffDuration, BuffImmunityEffect, BuffSpec, BuffStackingSpec, BuffTargetScope,
        BuffTerrainSpec, BuffTriggerEffect, BuffTriggerKind, Effect, EquipmentSpec,
        ScalarOrByLevel, SquadLinkEffect, SquadLinkMode, StatModifiersEffect, TechSpec,
        TerrainKind,
    },
};

use super::*;
use crate::{SimulationCatalog, layout::prepare};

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

fn base_buff_spec(slug: &str, duration: f64) -> BuffSpec {
    BuffSpec {
        slug: slug.to_owned(),
        duration: BuffDuration::Seconds(duration),
        step_time: 0.0,
        debuff: false,
        invincible: false,
        disable_technology: false,
        disable_recover: false,
        clear_on_emp: false,
        exclude_units: Vec::new(),
        damage_rate: 0.0,
        amplify_damage_rate: 0.0,
        max_life_rate: 0.0,
        life_change_rate: 0.0,
        current_life_rate: 0.0,
        move_speed_rate: 0.0,
        move_speed_value: 0.0,
        attack_range_value: 0.0,
        attack_range_rate: 0.0,
        extra_attack_range_rate: 0.0,
        stacking: None,
        on_death_summon: None,
    }
}

fn emp_buff_spec(slug: &str, duration: f64, move_speed_rate: f64) -> BuffSpec {
    BuffSpec {
        debuff: true,
        disable_technology: true,
        move_speed_rate,
        ..base_buff_spec(slug, duration)
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn emp_sweep_suspends_tech_overlays_reconciles_slow_once_and_preserves_equipment() {
    let mut pack = reference_pack().clone();
    let rules = std::sync::Arc::make_mut(&mut pack.rules);
    let guardian = rules.units.get_mut("guardian").unwrap();
    guardian.technologies.insert(
        "tech_boost".to_owned(),
        TechSpec {
            supply: 100,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: vec![
                Effect::StatModifiers(StatModifiersEffect {
                    damage_rate: Some(ScalarOrByLevel::Scalar(0.5)),
                    ..StatModifiersEffect::default()
                }),
                Effect::BuffImmunity(BuffImmunityEffect {
                    ignore_buff_slow: true,
                    ..BuffImmunityEffect::default()
                }),
                Effect::BuffTrigger(BuffTriggerEffect {
                    trigger: BuffTriggerKind::OnBattleStart,
                    target: BuffTargetScope::SelfUnit,
                    filter: None,
                    probability: 1.0,
                    range: None,
                    include_target_radius: false,
                    delay: 0.0,
                    interval: 0.0,
                    continuous: false,
                    queued: false,
                    buff: BuffSpec {
                        attack_range_value: 10.0,
                        clear_on_emp: true,
                        ..base_buff_spec("self_emp_clearable", 10.0)
                    },
                    spawn_terrain: None,
                }),
            ],
        },
    );
    rules.equipments.insert(
        "equip_damage".to_owned(),
        EquipmentSpec {
            card: None,
            filter: None,
            deferred: false,
            effects: vec![Effect::StatModifiers(StatModifiersEffect {
                damage_rate: Some(ScalarOrByLevel::Scalar(0.2)),
                ..StatModifiersEffect::default()
            })],
        },
    );
    // Register the test EMP buff slug via a tech on the red unit.
    rules
        .units
        .get_mut("guardian")
        .unwrap()
        .technologies
        .insert(
            "tech_emp".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![Effect::BuffTrigger(BuffTriggerEffect {
                    trigger: BuffTriggerKind::OnHit,
                    target: BuffTargetScope::Enemies,
                    filter: None,
                    probability: 1.0,
                    range: None,
                    include_target_radius: false,
                    delay: 0.0,
                    interval: 0.0,
                    continuous: false,
                    queued: false,
                    buff: emp_buff_spec("test_emp_slow", 1.0, -0.4),
                    spawn_terrain: None,
                })],
            },
        );
    let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [tech_boost]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}, equipments: [equip_damage]}]
red:
  techs: {guardian: [tech_emp]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}, equipments: [equip_damage]}]
";
    let mut sim = build_sim(&catalog, yaml);
    let blue_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 0)
        .unwrap()
        .placement
        .unit_id;
    let red_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 1)
        .unwrap()
        .placement
        .unit_id;

    // Tick 1: OnBattleStart applies self_emp_clearable to blue_id.
    let mut events = Vec::new();
    sim.step_periodic_buff_sources(&mut events).unwrap();
    assert_eq!(sim.actors[&blue_id].buffs.len(), 1);

    let base_speed = sim.actors[&blue_id].stats.move_speed_q32();
    let boosted_dmg = sim.actors[&blue_id]
        .stats
        .attack_damage_against(crate::rules::UnitDomain::Ground);
    let equip_only_dmg = sim.actors[&red_id]
        .stats
        .attack_damage_against(crate::rules::UnitDomain::Ground);
    assert!(boosted_dmg > equip_only_dmg);

    // Apply EMP slow buff from red_id onto blue_id.
    // Tech slow-immunity is disabled by EMP, so slow applies EXACTLY ONCE (-40%).
    let emp_compiled = CompiledBuff::compile(
        &emp_buff_spec("test_emp_slow", 0.1, -0.4),
        &catalog.document,
    )
    .unwrap();
    events.clear();
    assert!(
        sim.try_apply_compiled_buff(
            blue_id,
            Some(ObjectRef::new(ObjectKind::Unit, red_id)),
            1,
            &emp_compiled,
            Q32_ONE,
            &mut events,
        )
        .unwrap()
    );
    // Self-applied clear_on_emp buff must be cleared, leaving only the EMP buff.
    assert_eq!(sim.actors[&blue_id].buffs.len(), 1);
    assert!(events.iter().any(|e| matches!(
        e.payload,
        EventPayload::BuffRemoved {
            reason: BuffRemovedReason::TechnologyDisabled,
            ..
        }
    )));
    // Tech damage suspended while equipment damage remains active.
    assert_eq!(
        sim.actors[&blue_id]
            .stats
            .attack_damage_against(crate::rules::UnitDomain::Ground),
        equip_only_dmg
    );
    // Move speed reduced by 40% once (not double-applied to 0.36x).
    let expected_slowed = crate::fight::math::q32_raw_mul(
        base_speed,
        Q32_ONE.saturating_add(emp_compiled.move_speed_rate_q32),
    );
    let actual_slowed = sim.actors[&blue_id].stats.move_speed_q32();
    assert_eq!(
        actual_slowed, expected_slowed,
        "expected exact single 40% slow ({expected_slowed}), got {actual_slowed}"
    );

    // Expire EMP buff (0.1s = 2 ticks): tech overlays & slow immunity restore cleanly.
    for _ in 0..2 {
        sim.update_buffs(blue_id, &mut events).unwrap();
    }
    assert_eq!(sim.actors[&blue_id].buffs.len(), 0);
    assert_eq!(
        sim.actors[&blue_id]
            .stats
            .attack_damage_against(crate::rules::UnitDomain::Ground),
        boosted_dmg
    );
    assert_eq!(sim.actors[&blue_id].stats.move_speed_q32(), base_speed);

    // A unit with ONLY equipment (no EMP-affected tech) must NOT have its staggered
    // current_attack_interval overwritten when EMP hits it.
    let yaml_eq_only = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}, equipments: [equip_damage]}]
red:
  techs: {guardian: [tech_emp]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
    let mut sim_eq = build_sim(&catalog, yaml_eq_only);
    let eq_unit = sim_eq
        .actors
        .values()
        .find(|a| a.placement.team == 0)
        .unwrap()
        .placement
        .unit_id;
    sim_eq
        .actors
        .get_mut(&eq_unit)
        .unwrap()
        .skills
        .main
        .current_attack_interval = 77;
    events.clear();
    sim_eq
        .try_apply_compiled_buff(eq_unit, None, 1, &emp_compiled, Q32_ONE, &mut events)
        .unwrap();
    assert_eq!(
        sim_eq.actors[&eq_unit].skills.main.current_attack_interval,
        77
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn buff_immunity_skips_rng_while_invincible_consumes_rng_before_rejecting_debuff() {
    let mut pack = reference_pack().clone();
    let rules = std::sync::Arc::make_mut(&mut pack.rules);
    rules.equipments.insert(
        "eq_immune_debuffs".to_owned(),
        EquipmentSpec {
            card: None,
            filter: None,
            deferred: false,
            effects: vec![Effect::BuffImmunity(BuffImmunityEffect {
                ignore_debuffs: true,
                ..BuffImmunityEffect::default()
            })],
        },
    );
    rules.equipments.insert(
        "eq_invincible".to_owned(),
        EquipmentSpec {
            card: None,
            filter: None,
            deferred: false,
            effects: vec![Effect::BuffTrigger(BuffTriggerEffect {
                trigger: BuffTriggerKind::OnBattleStart,
                target: BuffTargetScope::SelfUnit,
                filter: None,
                probability: 1.0,
                range: None,
                include_target_radius: false,
                delay: 0.0,
                interval: 0.0,
                continuous: false,
                queued: false,
                buff: BuffSpec {
                    invincible: true,
                    ..base_buff_spec("test_invincible", 10.0)
                },
                spawn_terrain: None,
            })],
        },
    );
    rules
        .units
        .get_mut("guardian")
        .unwrap()
        .technologies
        .insert(
            "tech_dot".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![Effect::BuffTrigger(BuffTriggerEffect {
                    trigger: BuffTriggerKind::OnHit,
                    target: BuffTargetScope::Enemies,
                    filter: None,
                    probability: 0.5,
                    range: None,
                    include_target_radius: false,
                    delay: 0.0,
                    interval: 0.0,
                    continuous: false,
                    queued: false,
                    buff: BuffSpec {
                        step_time: 0.5,
                        debuff: true,
                        life_change_rate: -0.02,
                        ..base_buff_spec("test_burn", 2.0)
                    },
                    spawn_terrain: None,
                })],
            },
        );
    let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
    let dot_spec = BuffSpec {
        step_time: 0.5,
        debuff: true,
        life_change_rate: -0.02,
        ..base_buff_spec("test_burn", 2.0)
    };
    let dot_compiled = CompiledBuff::compile(&dot_spec, &catalog.document).unwrap();
    let half_prob = Q32_ONE / 2;

    // 1. Explicit BuffImmunity must reject WITHOUT drawing from team_random.
    let yaml_imm = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}, equipments: [eq_immune_debuffs]}]
red:
  techs: {guardian: [tech_dot]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
    let mut sim_imm = build_sim(&catalog, yaml_imm);
    let blue_imm = sim_imm
        .actors
        .values()
        .find(|a| a.placement.team == 0)
        .unwrap()
        .placement
        .unit_id;
    let mut before_rng = sim_imm.team_random[&0];
    let mut events = Vec::new();
    assert!(
        !sim_imm
            .try_apply_compiled_buff(blue_imm, None, 1, &dot_compiled, half_prob, &mut events)
            .unwrap()
    );
    assert_eq!(
        sim_imm
            .team_random
            .get_mut(&0)
            .unwrap()
            .next_between_inclusive(0, 999),
        before_rng.next_between_inclusive(0, 999),
        "explicit BuffImmunity must not advance target team_random"
    );

    // 2. Invincible buff must reject debuffs AFTER consuming target team_random.
    let yaml_inv = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}, equipments: [eq_invincible]}]
red:
  techs: {guardian: [tech_dot]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
    let mut sim_inv = build_sim(&catalog, yaml_inv);
    let blue_inv = sim_inv
        .actors
        .values()
        .find(|a| a.placement.team == 0)
        .unwrap()
        .placement
        .unit_id;
    sim_inv.step_periodic_buff_sources(&mut events).unwrap();
    assert!(sim_inv.unit_is_invincible(blue_inv));
    let mut expected_rng = sim_inv.team_random[&0];
    let _consumed_roll = expected_rng.next_between_inclusive(0, 999);
    assert!(
        !sim_inv
            .try_apply_compiled_buff(blue_inv, None, 1, &dot_compiled, half_prob, &mut events)
            .unwrap()
    );
    assert_eq!(
        sim_inv
            .team_random
            .get_mut(&0)
            .unwrap()
            .next_between_inclusive(0, 999),
        expected_rng.next_between_inclusive(0, 999),
        "invincible must consume one team_random draw before rejecting a debuff"
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn queued_be_hit_trigger_and_distance_moved_stacking_behave_deterministically() {
    let mut pack = reference_pack().clone();
    let rules = std::sync::Arc::make_mut(&mut pack.rules);
    let guardian = rules.units.get_mut("guardian").unwrap();
    guardian.technologies.insert(
        "tech_roll_stack".to_owned(),
        TechSpec {
            supply: 100,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: vec![Effect::BuffTrigger(BuffTriggerEffect {
                trigger: BuffTriggerKind::OnBattleStart,
                target: BuffTargetScope::SelfUnit,
                filter: None,
                probability: 1.0,
                range: None,
                include_target_radius: false,
                delay: 0.0,
                interval: 0.0,
                continuous: false,
                queued: false,
                buff: BuffSpec {
                    step_time: 0.1,
                    attack_range_value: 2.0,
                    stacking: Some(BuffStackingSpec {
                        condition: Some("distance_moved".to_owned()),
                        condition_param: Some(5.0),
                        max_stacks: Some(3),
                        reset_condition: None,
                    }),
                    ..base_buff_spec("roll_range", 100.0)
                },
                spawn_terrain: None,
            })],
        },
    );
    guardian.technologies.insert(
        "tech_retaliate".to_owned(),
        TechSpec {
            supply: 100,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: vec![Effect::BuffTrigger(BuffTriggerEffect {
                trigger: BuffTriggerKind::OnBeHit,
                target: BuffTargetScope::Enemies,
                filter: None,
                probability: 1.0,
                range: None,
                include_target_radius: false,
                delay: 0.0,
                interval: 0.0,
                continuous: false,
                queued: true,
                buff: emp_buff_spec("queued_emp", 1.0, -0.2),
                spawn_terrain: None,
            })],
        },
    );
    let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [tech_roll_stack]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
red:
  techs: {guardian: [tech_retaliate]}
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
    let red_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 1)
        .unwrap()
        .placement
        .unit_id;
    let mut events = Vec::new();
    sim.step_periodic_buff_sources(&mut events).unwrap();
    let base_range = sim.actors[&blue_id]
        .stats
        .attack_range_against(crate::rules::UnitDomain::Ground);

    // First movement sample establishes the baseline mark without accumulating displacement;
    // then 11 metres of displacement (2 full 5m stacks) over 2 ticks (0.1s) yields 2 stacks.
    sim.record_unit_moved_distance(blue_id);
    sim.actors.get_mut(&blue_id).unwrap().z_q32 += 11_i64 << 32;
    sim.record_unit_moved_distance(blue_id);
    for _ in 0..2 {
        sim.update_buffs(blue_id, &mut events).unwrap();
    }
    assert_eq!(sim.actors[&blue_id].buffs[0].stacks, 2);
    assert_eq!(
        sim.actors[&blue_id]
            .stats
            .attack_range_against(crate::rules::UnitDomain::Ground),
        base_range + 4_000
    );

    // Additional 20m displacement caps at max_stacks == 3.
    sim.actors.get_mut(&blue_id).unwrap().z_q32 += 20_i64 << 32;
    sim.record_unit_moved_distance(blue_id);
    for _ in 0..2 {
        sim.update_buffs(blue_id, &mut events).unwrap();
    }
    assert_eq!(sim.actors[&blue_id].buffs[0].stacks, 3);
    assert_eq!(
        sim.actors[&blue_id]
            .stats
            .attack_range_against(crate::rules::UnitDomain::Ground),
        base_range + 6_000
    );

    // Queued OnBeHit enqueues onto blue_id without applying immediately; flushes on update_buffs with elapsed == 0.
    sim.dispatch_on_be_hit_buff_triggers(red_id, blue_id, false, &mut events)
        .unwrap();
    assert_eq!(sim.actors[&blue_id].buffs.len(), 1);
    sim.update_buffs(blue_id, &mut events).unwrap();
    assert_eq!(sim.actors[&blue_id].buffs.len(), 2);
    assert_eq!(sim.actors[&blue_id].buffs[1].elapsed, 0);
}

#[allow(clippy::too_many_lines)]
fn inline_siege_behavior(duration: f64, animation_delay: f64) -> Effect {
    serde_json::from_value(serde_json::json!({
        "type": "behavior",
        "initial": "unlisted",
        "emp_policy": "explicit",
        "states": {
            "unlisted": {},
            "entrenched": {
                "overlays": [
                    {
                        "type": "stat_modifiers",
                        "max_life_rate": 0.5,
                        "attack_interval_rate": -0.2,
                        "attack_range_add": 30.0
                    },
                    {"type": "motion_stop"},
                    {"type": "export_siege_elapsed"}
                ]
            },
            "unpacking": {
                "overlays": [
                    {"type": "motion_stop"}
                ]
            },
            "mobile": {}
        },
        "transitions": [
            {
                "from": "unlisted",
                "on": "on_fight_start",
                "actions": [
                    {"kind": "set_timer", "value": 0},
                    {"kind": "set_timer", "slot": "delay", "value": 0},
                    {"kind": "set_counter", "value": 0}
                ],
                "to": "entrenched"
            },
            {
                "from": "entrenched",
                "on": "on_post_terrain_tick",
                "guard": {
                    "kind": "all",
                    "guards": [
                        {
                            "kind": "any",
                            "guards": [
                                {"kind": "counter", "op": "ne", "value": 0},
                                {"kind": "timer", "op": "ge", "value": duration}
                            ]
                        },
                        {
                            "kind": "timer",
                            "slot": "delay",
                            "op": "ge",
                            "exact": true,
                            "value": animation_delay
                        }
                    ]
                },
                "to": "mobile"
            },
            {
                "from": "entrenched",
                "on": "on_post_terrain_tick",
                "guard": {
                    "kind": "any",
                    "guards": [
                        {"kind": "counter", "op": "ne", "value": 0},
                        {"kind": "timer", "op": "ge", "value": duration}
                    ]
                },
                "actions": [
                    {"kind": "set_timer", "slot": "delay", "value": 0}
                ],
                "to": "unpacking"
            },
            {
                "from": "entrenched",
                "on": "on_post_terrain_tick",
                "guard": {"kind": "has_enemy_in_main_range"},
                "actions": [{"kind": "set_timer", "value": 0}],
                "to": "entrenched"
            },
            {
                "from": "entrenched",
                "on": "on_post_terrain_tick",
                "actions": [{"kind": "advance_timer"}],
                "to": "entrenched"
            },
            {
                "from": "entrenched",
                "on": "on_slot_blow_committed",
                "guard": {
                    "kind": "all",
                    "guards": [
                        {"kind": "slot_is", "slot": "main"},
                        {"kind": "counter", "op": "eq", "value": 0},
                        {"kind": "not", "guard": {"kind": "emp_disabled"}}
                    ]
                },
                "actions": [{"kind": "set_timer", "value": 0}],
                "to": "entrenched"
            },
            {
                "from": "entrenched",
                "on": "on_emp_disabled",
                "actions": [
                    {"kind": "set_timer", "value": duration},
                    {"kind": "set_counter", "value": 1}
                ],
                "to": "entrenched"
            },
            {
                "from": "unpacking",
                "on": "on_pre_step",
                "guard": {
                    "kind": "all",
                    "guards": [
                        {"kind": "combat_active"},
                        {
                            "kind": "timer",
                            "slot": "delay",
                            "op": "ge",
                            "after_step": true,
                            "value": animation_delay
                        }
                    ]
                },
                "actions": [{"kind": "advance_timer", "slot": "delay"}],
                "to": "mobile"
            },
            {
                "from": "unpacking",
                "on": "on_pre_step",
                "guard": {"kind": "combat_active"},
                "actions": [{"kind": "advance_timer", "slot": "delay"}],
                "to": "unpacking"
            }
        ]
    }))
    .expect("valid siege behavior")
}

#[test]
#[allow(clippy::too_many_lines)]
fn siege_mode_entrench_idle_exit_unpacking_and_emp_exit() {
    let mut pack = reference_pack().clone();
    let rules = std::sync::Arc::make_mut(&mut pack.rules);
    let techs = &mut rules.units.get_mut("guardian").unwrap().technologies;
    techs.insert(
        "tech_siege".to_owned(),
        TechSpec {
            supply: 100,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: vec![inline_siege_behavior(0.15, 0.12)],
        },
    );
    techs.insert(
        "tech_siege_instant".to_owned(),
        TechSpec {
            supply: 100,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: vec![inline_siege_behavior(0.15, 0.0)],
        },
    );
    let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [tech_siege]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -150}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -150}}]
";
    let mut sim = build_sim(&catalog, yaml);
    let blue_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 0)
        .unwrap()
        .placement
        .unit_id;
    let base_life = sim.actors[&blue_id].rules.max_life;
    assert_eq!(sim.actors[&blue_id].stats.max_life(), base_life * 3 / 2);
    assert_eq!(sim.actors[&blue_id].motion.state, MotionState::Stopped);
    assert_eq!(sim.behaviors.siege_elapsed(blue_id), Some(0));

    // 3 idle ticks reach duration 0.15s; 4th check exits Entrenched -> Unpacking.
    for _ in 0..3 {
        sim.step_post_terrain_behaviors().unwrap();
    }
    assert!(sim.behaviors.siege_elapsed(blue_id).is_some());
    sim.step_post_terrain_behaviors().unwrap();
    assert_eq!(sim.behaviors.siege_elapsed(blue_id), None);
    assert_eq!(sim.actors[&blue_id].stats.max_life(), base_life);
    assert_eq!(sim.actors[&blue_id].motion.state, MotionState::Stopped);

    // Fractional 0.12s animation_delay takes 3 active ticks (0.05, 0.10, 0.15 >= 0.12),
    // NOT 2 ticks, and stays paused whenever projectile drain (`ending.stop_step`) is set.
    sim.step_pre_step_behaviors().unwrap();
    assert_eq!(sim.actors[&blue_id].motion.state, MotionState::Stopped);
    sim.step_pre_step_behaviors().unwrap();
    assert_eq!(sim.actors[&blue_id].motion.state, MotionState::Stopped);
    sim.ending.stop_step = Some(99);
    for _ in 0..3 {
        sim.step_pre_step_behaviors().unwrap();
        assert_eq!(sim.actors[&blue_id].motion.state, MotionState::Stopped);
    }
    sim.ending.stop_step = None;
    sim.step_pre_step_behaviors().unwrap();
    assert_eq!(sim.actors[&blue_id].motion.state, MotionState::Idle);

    // Zero animation_delay releases MotionState::Stopped -> Idle immediately on exit tick.
    let instant_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [tech_siege_instant]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -150}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -150}}]
";
    let mut sim_instant = build_sim(&catalog, instant_yaml);
    let blue_instant = sim_instant
        .actors
        .values()
        .find(|a| a.placement.team == 0)
        .unwrap()
        .placement
        .unit_id;
    for _ in 0..4 {
        sim_instant.step_post_terrain_behaviors().unwrap();
    }
    assert_eq!(sim_instant.behaviors.siege_elapsed(blue_instant), None);
    assert_eq!(
        sim_instant.actors[&blue_instant].motion.state,
        MotionState::Idle
    );

    // EMP disable forces immediate exit on next entrenched step.
    let mut sim_emp = build_sim(&catalog, yaml);
    let blue_emp = sim_emp
        .actors
        .values()
        .find(|a| a.placement.team == 0)
        .unwrap()
        .placement
        .unit_id;
    sim_emp.set_tech_disabled(blue_emp, true).unwrap();
    sim_emp.step_post_terrain_behaviors().unwrap();
    assert_eq!(sim_emp.behaviors.siege_elapsed(blue_emp), None);
    assert_eq!(sim_emp.actors[&blue_emp].stats.max_life(), base_life);
}

#[test]
#[allow(clippy::too_many_lines)]
fn terrain_system_applies_at_center_and_emits_created_time_and_round_expired() {
    let mut pack = reference_pack().clone();
    let rules = std::sync::Arc::make_mut(&mut pack.rules);
    rules
        .units
        .get_mut("guardian")
        .unwrap()
        .technologies
        .insert(
            "tech_acid".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![Effect::BuffTrigger(BuffTriggerEffect {
                    trigger: BuffTriggerKind::OnHit,
                    target: BuffTargetScope::Enemies,
                    filter: None,
                    probability: 1.0,
                    range: None,
                    include_target_radius: false,
                    delay: 0.0,
                    interval: 0.0,
                    continuous: false,
                    queued: false,
                    buff: BuffSpec {
                        debuff: true,
                        amplify_damage_rate: 2.5,
                        ..base_buff_spec("acid_debuff", 1.0)
                    },
                    spawn_terrain: Some(BuffTerrainSpec {
                        kind: TerrainKind::Acid,
                        radius: 15.0,
                        life_time: 0.15,
                        buff: BuffSpec {
                            debuff: true,
                            amplify_damage_rate: 2.5,
                            ..base_buff_spec("acid_debuff", 1.0)
                        },
                    }),
                })],
            },
        );
    let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [tech_acid]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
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
    let red_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 1)
        .unwrap()
        .placement
        .unit_id;
    let red_pos = (sim.actors[&red_id].x_q32, sim.actors[&red_id].z_q32);
    let acid_buff = CompiledBuff::compile(
        &BuffSpec {
            debuff: true,
            amplify_damage_rate: 2.5,
            ..base_buff_spec("acid_debuff", 1.0)
        },
        &catalog.document,
    )
    .unwrap();

    // Spawn directly on top of red_id (center_dist == 0 < unit_radius).
    let tid1 = sim
        .spawn_buff_terrain(
            ObjectRef::new(ObjectKind::Unit, blue_id),
            0,
            TerrainKind::Acid,
            red_pos,
            15_i64 << 32,
            crate::fight::NATIVE_LOGIC_DELTA_Q32 * 3,
            acid_buff.clone(),
        )
        .unwrap()
        .expect("terrain created");
    let mut events = Vec::new();
    sim.flush_terrain_events(&mut events);
    assert!(events.iter().any(|e| matches!(
        e.payload,
        EventPayload::TerrainCreated {
            terrain_type: TerrainType::Acid,
            ..
        }
    )));

    // Tick 1 applies acid buff to unit standing directly at terrain center.
    events.clear();
    sim.step_terrains(&mut events).unwrap();
    assert_eq!(sim.actors[&red_id].buffs.len(), 1);
    assert_eq!(sim.terrains.snapshots().len(), 1);

    // Tick 2 still active; tick 3 expires with TimeExpired.
    sim.step_terrains(&mut events).unwrap();
    assert_eq!(sim.terrains.snapshots().len(), 1);
    sim.step_terrains(&mut events).unwrap();
    assert_eq!(sim.terrains.snapshots().len(), 0);
    sim.flush_terrain_events(&mut events);
    assert!(events.iter().any(|e| {
        e.subject == Some(ObjectRef::new(ObjectKind::Terrain, tid1))
            && matches!(
                e.payload,
                EventPayload::TerrainRemoved {
                    reason: TerrainRemovedReason::TimeExpired,
                    ..
                }
            )
    }));

    // Fight-end cleanup removes remaining terrains with RoundExpired.
    let tid2 = sim
        .spawn_buff_terrain(
            ObjectRef::new(ObjectKind::Unit, blue_id),
            0,
            TerrainKind::Acid,
            red_pos,
            15_i64 << 32,
            10_i64 << 32,
            acid_buff,
        )
        .unwrap()
        .expect("terrain created");
    events.clear();
    sim.clear_terrains_as_the_fight_ends();
    sim.flush_terrain_events(&mut events);
    assert!(events.iter().any(|e| {
        e.subject == Some(ObjectRef::new(ObjectKind::Terrain, tid2))
            && matches!(
                e.payload,
                EventPayload::TerrainRemoved {
                    reason: TerrainRemovedReason::RoundExpired,
                    ..
                }
            )
    }));
}

#[test]
fn overlapping_emp_buffs_refresh_stats_when_shorter_expires() {
    let mut pack = reference_pack().clone();
    let rules = std::sync::Arc::make_mut(&mut pack.rules);
    let guardian = rules.units.get_mut("guardian").unwrap();
    guardian.technologies.insert(
        "emp_short".to_owned(),
        TechSpec {
            supply: 100,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: vec![Effect::BuffTrigger(BuffTriggerEffect {
                trigger: BuffTriggerKind::OnHit,
                target: BuffTargetScope::Enemies,
                filter: None,
                probability: 1.0,
                range: None,
                include_target_radius: false,
                delay: 0.0,
                interval: 0.0,
                continuous: false,
                queued: false,
                buff: emp_buff_spec("emp_short_slow", 0.1, -0.4),
                spawn_terrain: None,
            })],
        },
    );
    guardian.technologies.insert(
        "emp_long".to_owned(),
        TechSpec {
            supply: 100,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: vec![Effect::BuffTrigger(BuffTriggerEffect {
                trigger: BuffTriggerKind::OnHit,
                target: BuffTargetScope::Enemies,
                filter: None,
                probability: 1.0,
                range: None,
                include_target_radius: false,
                delay: 0.0,
                interval: 0.0,
                continuous: false,
                queued: false,
                buff: emp_buff_spec("emp_long_slow", 0.5, -0.1),
                spawn_terrain: None,
            })],
        },
    );
    let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
red:
  techs: {guardian: [emp_short, emp_long]}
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
    let base_speed = sim.actors[&blue_id].stats.move_speed_q32();
    let short_emp = CompiledBuff::compile(
        &emp_buff_spec("emp_short_slow", 0.1, -0.4),
        &catalog.document,
    )
    .unwrap();
    let long_emp = CompiledBuff::compile(
        &emp_buff_spec("emp_long_slow", 0.5, -0.1),
        &catalog.document,
    )
    .unwrap();
    let mut events = Vec::new();
    sim.try_apply_compiled_buff(blue_id, None, 1, &short_emp, Q32_ONE, &mut events)
        .unwrap();
    sim.try_apply_compiled_buff(blue_id, None, 1, &long_emp, Q32_ONE, &mut events)
        .unwrap();
    let both_slowed = sim.actors[&blue_id].stats.move_speed_q32();

    // After 2 ticks (0.1s), short EMP expires while long EMP remains active.
    for _ in 0..2 {
        sim.update_buffs(blue_id, &mut events).unwrap();
    }
    assert!(sim.is_tech_disabled(blue_id));
    assert_eq!(sim.actors[&blue_id].buffs.len(), 1);
    let only_long = crate::fight::math::q32_raw_mul(
        base_speed,
        Q32_ONE.saturating_add(long_emp.move_speed_rate_q32),
    );
    assert!(sim.actors[&blue_id].stats.move_speed_q32() > both_slowed);
    assert_eq!(sim.actors[&blue_id].stats.move_speed_q32(), only_long);
}

#[test]
fn emp_with_squad_link_scales_current_life_proportionally_without_exceeding_max_life() {
    use mechcore_modpack::pack_rules::{SquadLinkEffect, SquadLinkMode};

    let mut pack = reference_pack().clone();
    let rules = std::sync::Arc::make_mut(&mut pack.rules);
    let guardian = rules.units.get_mut("guardian").unwrap();
    guardian.technologies.insert(
        "tech_life_and_link".to_owned(),
        TechSpec {
            supply: 100,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: vec![
                Effect::StatModifiers(StatModifiersEffect {
                    max_life_rate: Some(ScalarOrByLevel::Scalar(0.5)),
                    ..StatModifiersEffect::default()
                }),
                Effect::SquadLink(SquadLinkEffect {
                    link_distance: 60.0,
                    max_group_size: Some(2),
                    mode: SquadLinkMode::ScaleDamage {
                        damage_rate_per_link: 0.5,
                    },
                }),
            ],
        },
    );
    guardian.technologies.insert(
        "tech_emp".to_owned(),
        TechSpec {
            supply: 100,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: vec![Effect::BuffTrigger(BuffTriggerEffect {
                trigger: BuffTriggerKind::OnHit,
                target: BuffTargetScope::Enemies,
                filter: None,
                probability: 1.0,
                range: None,
                include_target_radius: false,
                delay: 0.0,
                interval: 0.0,
                continuous: false,
                queued: false,
                buff: emp_buff_spec("emp_link_test", 1.0, 0.0),
                spawn_terrain: None,
            })],
        },
    );
    let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [tech_life_and_link]}
  units:
  - {name: guardian, index: 0, position: {x: 0, y: -50}}
  - {name: guardian, index: 1, position: {x: 40, y: -50}}
red:
  techs: {guardian: [tech_emp]}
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
    let base_life = sim.actors[&blue_id].rules.max_life;
    assert_eq!(sim.actors[&blue_id].stats.max_life(), base_life * 3 / 2);
    assert_eq!(sim.actors[&blue_id].life, base_life * 3 / 2);

    let emp = CompiledBuff::compile(&emp_buff_spec("emp_link_test", 1.0, 0.0), &catalog.document)
        .unwrap();
    let mut events = Vec::new();
    sim.try_apply_compiled_buff(blue_id, None, 1, &emp, Q32_ONE, &mut events)
        .unwrap();
    assert_eq!(sim.actors[&blue_id].stats.max_life(), base_life);
    assert_eq!(
        sim.actors[&blue_id].life, base_life,
        "current life must scale down proportionally with max_life under EMP + squad_link"
    );
}

#[test]
fn emp_forced_siege_exit_cannot_be_cancelled_by_same_tick_attack() {
    let mut pack = reference_pack().clone();
    let rules = std::sync::Arc::make_mut(&mut pack.rules);
    let guardian = rules.units.get_mut("guardian").unwrap();
    guardian.technologies.insert(
        "tech_siege".to_owned(),
        TechSpec {
            supply: 100,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: vec![inline_siege_behavior(7.0, 0.1)],
        },
    );
    let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [tech_siege]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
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
    let base_life = sim.actors[&blue_id].rules.max_life;

    // EMP forces siege exit, then the unit releases a blow on the same tick before post-terrain.
    sim.set_tech_disabled(blue_id, true).unwrap();
    sim.on_behaviors_slot_blow_committed(blue_id, crate::fight::SkillSlot::Main)
        .unwrap();
    sim.step_post_terrain_behaviors().unwrap();
    assert_eq!(
        sim.behaviors.siege_elapsed(blue_id),
        None,
        "same-tick attack must not cancel EMP-forced siege withdrawal"
    );
    assert_eq!(sim.actors[&blue_id].stats.max_life(), base_life);
}

#[test]
fn distance_moved_stacking_tracks_non_self_buff_recipients() {
    let mut pack = reference_pack().clone();
    let rules = std::sync::Arc::make_mut(&mut pack.rules);
    let guardian = rules.units.get_mut("guardian").unwrap();
    guardian.technologies.insert(
        "tech_enemy_roll_debuff".to_owned(),
        TechSpec {
            supply: 100,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: vec![Effect::BuffTrigger(BuffTriggerEffect {
                trigger: BuffTriggerKind::OnHit,
                target: BuffTargetScope::Enemies,
                filter: None,
                probability: 1.0,
                range: None,
                include_target_radius: false,
                delay: 0.0,
                interval: 0.0,
                continuous: false,
                queued: false,
                buff: BuffSpec {
                    step_time: 0.1,
                    debuff: true,
                    attack_range_value: -2.0,
                    stacking: Some(BuffStackingSpec {
                        condition: Some("distance_moved".to_owned()),
                        condition_param: Some(5.0),
                        max_stacks: Some(4),
                        reset_condition: None,
                    }),
                    ..base_buff_spec("enemy_roll_debuff", 0.25)
                },
                spawn_terrain: None,
            })],
        },
    );
    let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
red:
  techs: {guardian: [tech_enemy_roll_debuff]}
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
    let red_id = sim
        .actors
        .values()
        .find(|a| a.placement.team == 1)
        .unwrap()
        .placement
        .unit_id;
    let base_range = sim.actors[&blue_id]
        .stats
        .attack_range_against(crate::rules::UnitDomain::Ground);
    let mut events = Vec::new();
    sim.dispatch_on_hit_buff_triggers(
        red_id,
        1,
        &[FightActorRef::Unit(blue_id)],
        (0, 0),
        true,
        &mut events,
    )
    .unwrap();
    assert_eq!(sim.actors[&blue_id].buffs.len(), 1);
    assert!(sim.buffs.move_trackers.contains_key(&blue_id));

    // First sample sets the initial position mark; then move the non-owner recipient 11m
    // and tick 0.1s (2 ticks) -> 2 stacks (-4m range).
    sim.record_unit_moved_distance(blue_id);
    sim.actors.get_mut(&blue_id).unwrap().z_q32 += 11_i64 << 32;
    sim.record_unit_moved_distance(blue_id);
    for _ in 0..2 {
        sim.update_buffs(blue_id, &mut events).unwrap();
    }
    assert_eq!(sim.actors[&blue_id].buffs[0].stacks, 2);
    assert_eq!(
        sim.actors[&blue_id]
            .stats
            .attack_range_against(crate::rules::UnitDomain::Ground),
        base_range - 4_000
    );

    // Expire the buff (remaining 3 ticks -> 5 total) and verify tracker is pruned.
    for _ in 0..3 {
        sim.update_buffs(blue_id, &mut events).unwrap();
    }
    assert_eq!(sim.actors[&blue_id].buffs.len(), 0);
    assert!(!sim.buffs.move_trackers.contains_key(&blue_id));
}

#[test]
fn tower_loss_debuff_bypasses_invincible_while_normal_debuffs_do_not() {
    let pack = reference_pack().clone();
    let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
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
    let mut events = Vec::new();
    // Apply an invincible buff.
    let mut inv = BuffRow::from_spec(
        crate::rules::BuffSpec {
            id: 9001,
            divide: 0,
            additive: false,
        },
        100,
        Vec::new(),
    );
    inv.invincible = true;
    sim.write_buff(blue_id, None, 0, &inv, &mut events).unwrap();
    assert!(sim.unit_is_invincible(blue_id));

    // Normal debuff is blocked by invincible.
    let mut normal_debuff = BuffRow::from_spec(
        crate::rules::BuffSpec {
            id: 9002,
            divide: 0,
            additive: false,
        },
        40,
        Vec::new(),
    );
    normal_debuff.debuff = true;
    sim.write_buff(blue_id, None, 1, &normal_debuff, &mut events)
        .unwrap();
    assert!(
        sim.actors[&blue_id].buffs.iter().all(|b| b.buff_id != 9002),
        "normal debuff must be blocked while invincible"
    );

    // Tower-loss debuff bypasses invincible.
    let mut tower_debuff = BuffRow::from_spec(
        crate::rules::BuffSpec {
            id: 2,
            divide: 0,
            additive: false,
        },
        100,
        Vec::new(),
    );
    tower_debuff.debuff = true;
    tower_debuff.is_tower_loss = true;
    sim.write_buff(blue_id, None, 0, &tower_debuff, &mut events)
        .unwrap();
    assert!(
        sim.actors[&blue_id].buffs.iter().any(|b| b.buff_id == 2),
        "tower-loss debuff must bypass invincible"
    );
}

#[test]
fn emp_expiry_immediately_relinks_squad_links_on_same_tick() {
    let mut pack = reference_pack().clone();
    let rules = std::sync::Arc::make_mut(&mut pack.rules);
    let guardian = rules.units.get_mut("guardian").unwrap();
    guardian.technologies.insert(
        "tech_scale_link".to_owned(),
        TechSpec {
            supply: 100,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: vec![Effect::SquadLink(SquadLinkEffect {
                link_distance: 80.0,
                max_group_size: Some(4),
                mode: SquadLinkMode::ScaleDamage {
                    damage_rate_per_link: 0.8,
                },
            })],
        },
    );
    guardian.technologies.insert(
        "tech_emp".to_owned(),
        TechSpec {
            supply: 100,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: vec![Effect::BuffTrigger(BuffTriggerEffect {
                trigger: BuffTriggerKind::OnHit,
                target: BuffTargetScope::Enemies,
                filter: None,
                probability: 1.0,
                range: None,
                include_target_radius: false,
                delay: 0.0,
                interval: 0.0,
                continuous: false,
                queued: false,
                buff: emp_buff_spec("emp_relink_test", 0.1, 0.0),
                spawn_terrain: None,
            })],
        },
    );
    let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
    let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [tech_scale_link]}
  units:
  - {name: guardian, index: 0, position: {x: 0, y: -50}}
  - {name: guardian, index: 1, position: {x: 40, y: -50}}
red:
  techs: {guardian: [tech_emp]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
    let mut sim = build_sim(&catalog, yaml);
    let blues: Vec<u64> = sim
        .actors
        .values()
        .filter(|a| a.placement.team == 0)
        .map(|a| a.placement.unit_id)
        .collect();
    let linked_dmg = sim.actors[&blues[0]]
        .stats
        .attack_damage_against(crate::rules::UnitDomain::Ground);
    let emp = CompiledBuff::compile(
        &emp_buff_spec("emp_relink_test", 0.1, 0.0),
        &catalog.document,
    )
    .unwrap();
    let mut events = Vec::new();
    for &id in &blues {
        sim.try_apply_compiled_buff(id, None, 1, &emp, Q32_ONE, &mut events)
            .unwrap();
    }
    let unlinked_dmg = sim.actors[&blues[0]]
        .stats
        .attack_damage_against(crate::rules::UnitDomain::Ground);
    assert!(unlinked_dmg < linked_dmg);

    // Expire EMP on both guardians in the same tick (`0.1s` = 2 ticks).
    for _ in 0..2 {
        for &id in &blues {
            sim.update_buffs(id, &mut events).unwrap();
        }
    }
    assert_eq!(
        sim.actors[&blues[0]]
            .stats
            .attack_damage_against(crate::rules::UnitDomain::Ground),
        linked_dmg,
        "squad link must relink immediately on the tick EMP expires"
    );
}
