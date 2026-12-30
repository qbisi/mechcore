use mechcore_frame::{MotionState, TerrainRemovedReason, TerrainType};
use mechcore_modpack::pack_rules::{
    BuffImmunityEffect, BuffSpec, BuffStackingSpec, BuffTargetScope, BuffTerrainSpec,
    BuffTriggerEffect, BuffTriggerKind, Effect, ScalarOrByLevel, SquadLinkEffect, SquadLinkMode,
    StatModifiersEffect, TerrainKind,
};

use super::*;
use crate::{
    rules::UnitDomain,
    test_support::{
        LayoutDraft, PackDraft, base_buff, buff_trigger, emp_buff, sandbox_catalog, unit_on,
        units_on,
    },
};

fn siege_json(duration: f64, anim_delay: f64) -> String {
    format!(
        r#"{{"initial":"unlisted","emp_policy":"explicit","states":{{"unlisted":{{}},"entrenched":{{"overlays":[{{"type":"stat_modifiers","max_life_rate":0.5,"attack_interval_rate":-0.2,"attack_range_add":30}},{{"type":"motion_stop"}},{{"type":"export_siege_elapsed"}}]}},"unpacking":{{"overlays":[{{"type":"motion_stop"}}]}},"mobile":{{}}}},"transitions":[{{"from":"unlisted","on":"on_fight_start","actions":[{{"kind":"set_timer","value":0}},{{"kind":"set_timer","slot":"delay","value":0}},{{"kind":"set_counter","value":0}}],"to":"entrenched"}},{{"from":"entrenched","on":"on_post_terrain_tick","guard":{{"kind":"all","guards":[{{"kind":"any","guards":[{{"kind":"counter","op":"ne","value":0}},{{"kind":"timer","op":"ge","value":{duration}}}]}},{{"kind":"timer","slot":"delay","op":"ge","exact":true,"value":{anim_delay}}}]}},"to":"mobile"}},{{"from":"entrenched","on":"on_post_terrain_tick","guard":{{"kind":"any","guards":[{{"kind":"counter","op":"ne","value":0}},{{"kind":"timer","op":"ge","value":{duration}}}]}},"actions":[{{"kind":"set_timer","slot":"delay","value":0}}],"to":"unpacking"}},{{"from":"entrenched","on":"on_post_terrain_tick","guard":{{"kind":"has_enemy_in_main_range"}},"actions":[{{"kind":"set_timer","value":0}}],"to":"entrenched"}},{{"from":"entrenched","on":"on_post_terrain_tick","actions":[{{"kind":"advance_timer"}}],"to":"entrenched"}},{{"from":"entrenched","on":"on_slot_blow_committed","guard":{{"kind":"all","guards":[{{"kind":"slot_is","slot":"main"}},{{"kind":"counter","op":"eq","value":0}},{{"kind":"not","guard":{{"kind":"emp_disabled"}}}}]}},"actions":[{{"kind":"set_timer","value":0}}],"to":"entrenched"}},{{"from":"entrenched","on":"on_emp_disabled","actions":[{{"kind":"set_timer","value":{duration}}},{{"kind":"set_counter","value":1}}],"to":"entrenched"}},{{"from":"unpacking","on":"on_pre_step","guard":{{"kind":"all","guards":[{{"kind":"combat_active"}},{{"kind":"timer","slot":"delay","op":"ge","after_step":true,"value":{anim_delay}}}]}},"actions":[{{"kind":"advance_timer","slot":"delay"}}],"to":"mobile"}},{{"from":"unpacking","on":"on_pre_step","guard":{{"kind":"combat_active"}},"actions":[{{"kind":"advance_timer","slot":"delay"}}],"to":"unpacking"}}]}}"#
    )
}

fn emp_sweep_catalog() -> crate::SimulationCatalog {
    let mut draft = PackDraft::sandbox();
    draft
        .tech(
            "guardian",
            "tech_boost",
            vec![
                Effect::StatModifiers(StatModifiersEffect {
                    damage_rate: Some(ScalarOrByLevel::Scalar(0.5)),
                    ..StatModifiersEffect::default()
                }),
                Effect::BuffImmunity(BuffImmunityEffect {
                    ignore_buff_slow: true,
                    ..BuffImmunityEffect::default()
                }),
                Effect::BuffTrigger(buff_trigger(
                    BuffTriggerKind::OnBattleStart,
                    BuffTargetScope::SelfUnit,
                    BuffSpec {
                        attack_range_value: 10.0,
                        clear_on_emp: true,
                        ..base_buff("self_emp_clearable", 10.0)
                    },
                )),
            ],
        )
        .equipment(
            "equip_damage",
            vec![Effect::StatModifiers(StatModifiersEffect {
                damage_rate: Some(ScalarOrByLevel::Scalar(0.2)),
                ..StatModifiersEffect::default()
            })],
        )
        .tech(
            "guardian",
            "tech_emp",
            vec![Effect::BuffTrigger(buff_trigger(
                BuffTriggerKind::OnHit,
                BuffTargetScope::Enemies,
                emp_buff("test_emp_slow", 1.0, -0.4),
            ))],
        );
    draft.compile()
}

#[test]
fn emp_sweep_suspends_tech_overlays_reconciles_slow_once_and_preserves_equipment() {
    let catalog = emp_sweep_catalog();

    let mut sim = LayoutDraft::new()
        .blue_tech("guardian", &["tech_boost"])
        .blue_opts("guardian", 0, -50, "equipments: [equip_damage]")
        .red_tech("guardian", &["tech_emp"])
        .red_opts("guardian", 0, -50, "equipments: [equip_damage]")
        .sim(&catalog);
    let (blue, red) = (unit_on(&sim, 0), unit_on(&sim, 1));

    let mut events = Vec::new();
    sim.step_periodic_buff_sources(&mut events).unwrap();
    assert_eq!(sim.actors[&blue].buffs.len(), 1);

    let dmg = |s: &Simulation, id: u64| {
        s.actors[&id]
            .stats
            .attack_damage_against(UnitDomain::Ground)
    };
    let (base_speed, boosted_dmg, equip_only_dmg) = (
        sim.actors[&blue].stats.move_speed_q32(),
        dmg(&sim, blue),
        dmg(&sim, red),
    );
    assert!(boosted_dmg > equip_only_dmg);

    let emp =
        CompiledBuff::compile(&emp_buff("test_emp_slow", 0.1, -0.4), &catalog.document).unwrap();
    events.clear();
    assert!(
        sim.try_apply_compiled_buff(
            blue,
            Some(ObjectRef::new(ObjectKind::Unit, red)),
            1,
            &emp,
            Q32_ONE,
            &mut events,
        )
        .unwrap()
    );
    assert_eq!(sim.actors[&blue].buffs.len(), 1);
    assert!(events.iter().any(|e| matches!(
        e.payload,
        EventPayload::BuffRemoved {
            reason: BuffRemovedReason::TechnologyDisabled,
            ..
        }
    )));
    let expected_slow = crate::fight::math::q32_raw_mul(
        base_speed,
        Q32_ONE.saturating_add(emp.move_speed_rate_q32),
    );
    assert_eq!(
        (dmg(&sim, blue), sim.actors[&blue].stats.move_speed_q32()),
        (equip_only_dmg, expected_slow)
    );

    for _ in 0..2 {
        sim.update_buffs(blue, &mut events).unwrap();
    }
    assert_eq!(
        (
            sim.actors[&blue].buffs.len(),
            dmg(&sim, blue),
            sim.actors[&blue].stats.move_speed_q32()
        ),
        (0, boosted_dmg, base_speed)
    );
}

#[test]
fn emp_on_equipment_only_unit_preserves_staggered_interval() {
    let mut draft = PackDraft::sandbox();
    draft
        .equipment(
            "equip_damage",
            vec![Effect::StatModifiers(StatModifiersEffect {
                damage_rate: Some(ScalarOrByLevel::Scalar(0.2)),
                ..StatModifiersEffect::default()
            })],
        )
        .tech(
            "guardian",
            "tech_emp",
            vec![Effect::BuffTrigger(buff_trigger(
                BuffTriggerKind::OnHit,
                BuffTargetScope::Enemies,
                emp_buff("test_emp_slow", 0.1, -0.4),
            ))],
        );
    let catalog = draft.compile();
    let emp =
        CompiledBuff::compile(&emp_buff("test_emp_slow", 0.1, -0.4), &catalog.document).unwrap();
    let mut sim_eq = LayoutDraft::new()
        .blue_opts("guardian", 0, -50, "equipments: [equip_damage]")
        .red_tech("guardian", &["tech_emp"])
        .red("guardian", 0, -50)
        .sim(&catalog);
    let eq_u = unit_on(&sim_eq, 0);
    sim_eq
        .actors
        .get_mut(&eq_u)
        .unwrap()
        .skills
        .main
        .current_attack_interval = 77;
    sim_eq
        .try_apply_compiled_buff(eq_u, None, 1, &emp, Q32_ONE, &mut Vec::new())
        .unwrap();
    assert_eq!(sim_eq.actors[&eq_u].skills.main.current_attack_interval, 77);
}

#[test]
fn buff_immunity_skips_rng_while_invincible_consumes_rng_before_rejecting_debuff() {
    let dot_spec = BuffSpec {
        step_time: 0.5,
        debuff: true,
        life_change_rate: -0.02,
        ..base_buff("test_burn", 2.0)
    };
    let mut draft = PackDraft::sandbox();
    draft
        .equipment(
            "eq_immune_debuffs",
            vec![Effect::BuffImmunity(BuffImmunityEffect {
                ignore_debuffs: true,
                ..BuffImmunityEffect::default()
            })],
        )
        .equipment(
            "eq_invincible",
            vec![Effect::BuffTrigger(buff_trigger(
                BuffTriggerKind::OnBattleStart,
                BuffTargetScope::SelfUnit,
                BuffSpec {
                    invincible: true,
                    ..base_buff("test_invincible", 10.0)
                },
            ))],
        )
        .tech(
            "guardian",
            "tech_dot",
            vec![Effect::BuffTrigger(BuffTriggerEffect {
                probability: 0.5,
                ..buff_trigger(
                    BuffTriggerKind::OnHit,
                    BuffTargetScope::Enemies,
                    dot_spec.clone(),
                )
            })],
        );
    let catalog = draft.compile();
    let dot = CompiledBuff::compile(&dot_spec, &catalog.document).unwrap();
    let half_prob = Q32_ONE / 2;

    let mut sim_imm = LayoutDraft::new()
        .blue_opts("guardian", 0, -50, "equipments: [eq_immune_debuffs]")
        .red_tech("guardian", &["tech_dot"])
        .red("guardian", 0, -50)
        .sim(&catalog);
    let blue_imm = unit_on(&sim_imm, 0);
    let mut before_rng = sim_imm.team_random[&0];
    assert!(
        !sim_imm
            .try_apply_compiled_buff(blue_imm, None, 1, &dot, half_prob, &mut Vec::new())
            .unwrap()
    );
    assert_eq!(
        sim_imm
            .team_random
            .get_mut(&0)
            .unwrap()
            .next_between_inclusive(0, 999),
        before_rng.next_between_inclusive(0, 999)
    );

    let mut sim_inv = LayoutDraft::new()
        .blue_opts("guardian", 0, -50, "equipments: [eq_invincible]")
        .red_tech("guardian", &["tech_dot"])
        .red("guardian", 0, -50)
        .sim(&catalog);
    let blue_inv = unit_on(&sim_inv, 0);
    let mut events = Vec::new();
    sim_inv.step_periodic_buff_sources(&mut events).unwrap();
    assert!(sim_inv.unit_is_invincible(blue_inv));
    let mut expected_rng = sim_inv.team_random[&0];
    let _ = expected_rng.next_between_inclusive(0, 999);
    assert!(
        !sim_inv
            .try_apply_compiled_buff(blue_inv, None, 1, &dot, half_prob, &mut events)
            .unwrap()
    );
    assert_eq!(
        sim_inv
            .team_random
            .get_mut(&0)
            .unwrap()
            .next_between_inclusive(0, 999),
        expected_rng.next_between_inclusive(0, 999)
    );
}

#[test]
fn queued_be_hit_trigger_and_distance_moved_stacking_behave_deterministically() {
    let mut draft = PackDraft::sandbox();
    draft
        .tech(
            "guardian",
            "tech_roll_stack",
            vec![Effect::BuffTrigger(buff_trigger(
                BuffTriggerKind::OnBattleStart,
                BuffTargetScope::SelfUnit,
                BuffSpec {
                    step_time: 0.1,
                    attack_range_value: 2.0,
                    stacking: Some(BuffStackingSpec {
                        condition: Some("distance_moved".to_owned()),
                        condition_param: Some(5.0),
                        max_stacks: Some(3),
                        reset_condition: None,
                    }),
                    ..base_buff("roll_range", 100.0)
                },
            ))],
        )
        .tech(
            "guardian",
            "tech_retaliate",
            vec![Effect::BuffTrigger(BuffTriggerEffect {
                queued: true,
                ..buff_trigger(
                    BuffTriggerKind::OnBeHit,
                    BuffTargetScope::Enemies,
                    emp_buff("queued_emp", 1.0, -0.2),
                )
            })],
        );
    let catalog = draft.compile();

    let mut sim = LayoutDraft::new()
        .blue_tech("guardian", &["tech_roll_stack"])
        .blue("guardian", 0, -50)
        .red_tech("guardian", &["tech_retaliate"])
        .red("guardian", 0, -50)
        .sim(&catalog);
    let (blue, red) = (unit_on(&sim, 0), unit_on(&sim, 1));
    let mut events = Vec::new();
    sim.step_periodic_buff_sources(&mut events).unwrap();
    let base_range = sim.actors[&blue]
        .stats
        .attack_range_against(UnitDomain::Ground);

    sim.record_unit_moved_distance(blue);
    sim.actors.get_mut(&blue).unwrap().z_q32 += 11_i64 << 32;
    sim.record_unit_moved_distance(blue);
    for _ in 0..2 {
        sim.update_buffs(blue, &mut events).unwrap();
    }
    assert_eq!(sim.actors[&blue].buffs[0].stacks, 2);
    assert_eq!(
        sim.actors[&blue]
            .stats
            .attack_range_against(UnitDomain::Ground),
        base_range + 4_000
    );

    sim.actors.get_mut(&blue).unwrap().z_q32 += 20_i64 << 32;
    sim.record_unit_moved_distance(blue);
    for _ in 0..2 {
        sim.update_buffs(blue, &mut events).unwrap();
    }
    assert_eq!(sim.actors[&blue].buffs[0].stacks, 3);
    assert_eq!(
        sim.actors[&blue]
            .stats
            .attack_range_against(UnitDomain::Ground),
        base_range + 6_000
    );

    sim.dispatch_on_be_hit_buff_triggers(red, blue, false, &mut events)
        .unwrap();
    assert_eq!(sim.actors[&blue].buffs.len(), 1);
    sim.update_buffs(blue, &mut events).unwrap();
    assert_eq!(
        (
            sim.actors[&blue].buffs.len(),
            sim.actors[&blue].buffs[1].elapsed
        ),
        (2, 0)
    );
}

#[test]
fn siege_mode_entrench_idle_exit_unpacking_and_emp_exit() {
    let mut draft = PackDraft::sandbox();
    draft
        .behavior_tech("guardian", "tech_siege", &siege_json(0.15, 0.12))
        .behavior_tech("guardian", "tech_siege_instant", &siege_json(0.15, 0.0))
        .behavior_tech("guardian", "tech_siege_long", &siege_json(7.0, 0.1));
    let catalog = draft.compile();

    let mut sim = LayoutDraft::new()
        .blue_tech("guardian", &["tech_siege"])
        .blue("guardian", 0, -150)
        .red("guardian", 0, -150)
        .sim(&catalog);
    let blue = unit_on(&sim, 0);
    let base_life = sim.actors[&blue].rules.max_life;
    assert_eq!(sim.actors[&blue].stats.max_life(), base_life * 3 / 2);
    assert_eq!(sim.actors[&blue].motion.state, MotionState::Stopped);
    assert_eq!(sim.behaviors.siege_elapsed(blue), Some(0));

    for _ in 0..3 {
        sim.step_post_terrain_behaviors().unwrap();
    }
    assert!(sim.behaviors.siege_elapsed(blue).is_some());
    sim.step_post_terrain_behaviors().unwrap();
    assert_eq!(
        (
            sim.behaviors.siege_elapsed(blue),
            sim.actors[&blue].stats.max_life(),
            sim.actors[&blue].motion.state
        ),
        (None, base_life, MotionState::Stopped)
    );

    // 0.12s animation_delay takes 3 active ticks and pauses during ending.stop_step.
    for _ in 0..2 {
        sim.step_pre_step_behaviors().unwrap();
        assert_eq!(sim.actors[&blue].motion.state, MotionState::Stopped);
    }
    sim.ending.stop_step = Some(99);
    for _ in 0..3 {
        sim.step_pre_step_behaviors().unwrap();
        assert_eq!(sim.actors[&blue].motion.state, MotionState::Stopped);
    }
    sim.ending.stop_step = None;
    sim.step_pre_step_behaviors().unwrap();
    assert_eq!(sim.actors[&blue].motion.state, MotionState::Idle);

    // Zero animation_delay exits Stopped -> Idle immediately on exit tick.
    let mut sim_instant = LayoutDraft::new()
        .blue_tech("guardian", &["tech_siege_instant"])
        .blue("guardian", 0, -150)
        .red("guardian", 0, -150)
        .sim(&catalog);
    let bi = unit_on(&sim_instant, 0);
    for _ in 0..4 {
        sim_instant.step_post_terrain_behaviors().unwrap();
    }
    assert_eq!(
        (
            sim_instant.behaviors.siege_elapsed(bi),
            sim_instant.actors[&bi].motion.state
        ),
        (None, MotionState::Idle)
    );

    // EMP forces withdrawal and a same-tick attack blow cannot cancel it.
    let mut sim_emp = LayoutDraft::new()
        .blue_tech("guardian", &["tech_siege_long"])
        .blue("guardian", 0, -50)
        .red("guardian", 0, -50)
        .sim(&catalog);
    let be = unit_on(&sim_emp, 0);
    sim_emp.set_tech_disabled(be, true).unwrap();
    sim_emp
        .on_behaviors_slot_blow_committed(be, crate::fight::SkillSlot::Main, 0)
        .unwrap();
    sim_emp.step_post_terrain_behaviors().unwrap();
    assert_eq!(
        (
            sim_emp.behaviors.siege_elapsed(be),
            sim_emp.actors[&be].stats.max_life()
        ),
        (None, base_life)
    );
}

#[test]
fn terrain_system_applies_at_center_and_emits_created_time_and_round_expired() {
    let acid_spec = BuffSpec {
        debuff: true,
        amplify_damage_rate: 2.5,
        ..base_buff("acid_debuff", 1.0)
    };
    let mut draft = PackDraft::sandbox();
    draft.tech(
        "guardian",
        "tech_acid",
        vec![Effect::BuffTrigger(BuffTriggerEffect {
            spawn_terrain: Some(BuffTerrainSpec {
                kind: TerrainKind::Acid,
                radius: 15.0,
                life_time: 0.15,
                buff: acid_spec.clone(),
            }),
            ..buff_trigger(
                BuffTriggerKind::OnHit,
                BuffTargetScope::Enemies,
                acid_spec.clone(),
            )
        })],
    );
    let catalog = draft.compile();
    let mut sim = LayoutDraft::new()
        .blue_tech("guardian", &["tech_acid"])
        .blue("guardian", 0, -50)
        .red("guardian", 0, -50)
        .sim(&catalog);
    let (blue, red) = (unit_on(&sim, 0), unit_on(&sim, 1));
    let red_pos = (sim.actors[&red].x_q32, sim.actors[&red].z_q32);
    let acid = CompiledBuff::compile(&acid_spec, &catalog.document).unwrap();

    let tid1 = sim
        .spawn_buff_terrain(
            ObjectRef::new(ObjectKind::Unit, blue),
            0,
            TerrainKind::Acid,
            red_pos,
            15_i64 << 32,
            crate::fight::NATIVE_LOGIC_DELTA_Q32 * 3,
            acid.clone(),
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

    events.clear();
    sim.step_terrains(&mut events).unwrap();
    assert_eq!(
        (sim.actors[&red].buffs.len(), sim.terrains.snapshots().len()),
        (1, 1)
    );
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

    let tid2 = sim
        .spawn_buff_terrain(
            ObjectRef::new(ObjectKind::Unit, blue),
            0,
            TerrainKind::Acid,
            red_pos,
            15_i64 << 32,
            10_i64 << 32,
            acid,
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
    let mut draft = PackDraft::sandbox();
    draft
        .tech(
            "guardian",
            "emp_short",
            vec![Effect::BuffTrigger(buff_trigger(
                BuffTriggerKind::OnHit,
                BuffTargetScope::Enemies,
                emp_buff("emp_short_slow", 0.1, -0.4),
            ))],
        )
        .tech(
            "guardian",
            "emp_long",
            vec![Effect::BuffTrigger(buff_trigger(
                BuffTriggerKind::OnHit,
                BuffTargetScope::Enemies,
                emp_buff("emp_long_slow", 0.5, -0.1),
            ))],
        );
    let catalog = draft.compile();
    let mut sim = LayoutDraft::new()
        .blue("guardian", 0, -50)
        .red_tech("guardian", &["emp_short", "emp_long"])
        .red("guardian", 0, -50)
        .sim(&catalog);
    let blue = unit_on(&sim, 0);
    let base_speed = sim.actors[&blue].stats.move_speed_q32();
    let short_emp =
        CompiledBuff::compile(&emp_buff("emp_short_slow", 0.1, -0.4), &catalog.document).unwrap();
    let long_emp =
        CompiledBuff::compile(&emp_buff("emp_long_slow", 0.5, -0.1), &catalog.document).unwrap();

    let mut events = Vec::new();
    sim.try_apply_compiled_buff(blue, None, 1, &short_emp, Q32_ONE, &mut events)
        .unwrap();
    sim.try_apply_compiled_buff(blue, None, 1, &long_emp, Q32_ONE, &mut events)
        .unwrap();
    let both_slowed = sim.actors[&blue].stats.move_speed_q32();

    for _ in 0..2 {
        sim.update_buffs(blue, &mut events).unwrap();
    }
    assert!(sim.is_tech_disabled(blue) && sim.actors[&blue].buffs.len() == 1);
    let only_long = crate::fight::math::q32_raw_mul(
        base_speed,
        Q32_ONE.saturating_add(long_emp.move_speed_rate_q32),
    );
    assert!(sim.actors[&blue].stats.move_speed_q32() > both_slowed);
    assert_eq!(sim.actors[&blue].stats.move_speed_q32(), only_long);
}

#[test]
fn emp_with_squad_link_scales_current_life_and_relinks_on_same_tick_expiry() {
    let mut draft = PackDraft::sandbox();
    draft
        .tech(
            "guardian",
            "tech_life_and_link",
            vec![
                Effect::StatModifiers(StatModifiersEffect {
                    max_life_rate: Some(ScalarOrByLevel::Scalar(0.5)),
                    ..StatModifiersEffect::default()
                }),
                Effect::SquadLink(SquadLinkEffect {
                    link_distance: 80.0,
                    max_group_size: Some(4),
                    mode: SquadLinkMode::ScaleDamage {
                        damage_rate_per_link: 0.8,
                    },
                }),
            ],
        )
        .tech(
            "guardian",
            "tech_emp",
            vec![Effect::BuffTrigger(buff_trigger(
                BuffTriggerKind::OnHit,
                BuffTargetScope::Enemies,
                emp_buff("emp_link_test", 0.1, 0.0),
            ))],
        );
    let catalog = draft.compile();
    let mut sim = LayoutDraft::new()
        .blue_tech("guardian", &["tech_life_and_link"])
        .blue("guardian", 0, -50)
        .blue("guardian", 40, -50)
        .red_tech("guardian", &["tech_emp"])
        .red("guardian", 0, -50)
        .sim(&catalog);

    let blues = units_on(&sim, 0);
    let base_life = sim.actors[&blues[0]].rules.max_life;
    let linked_dmg = sim.actors[&blues[0]]
        .stats
        .attack_damage_against(UnitDomain::Ground);
    assert_eq!(
        (
            sim.actors[&blues[0]].stats.max_life(),
            sim.actors[&blues[0]].life
        ),
        (base_life * 3 / 2, base_life * 3 / 2)
    );

    let emp =
        CompiledBuff::compile(&emp_buff("emp_link_test", 0.1, 0.0), &catalog.document).unwrap();
    let mut events = Vec::new();
    for &id in &blues {
        sim.try_apply_compiled_buff(id, None, 1, &emp, Q32_ONE, &mut events)
            .unwrap();
    }
    assert_eq!(
        (
            sim.actors[&blues[0]].stats.max_life(),
            sim.actors[&blues[0]].life
        ),
        (base_life, base_life)
    );
    assert!(
        sim.actors[&blues[0]]
            .stats
            .attack_damage_against(UnitDomain::Ground)
            < linked_dmg
    );

    for _ in 0..2 {
        for &id in &blues {
            sim.update_buffs(id, &mut events).unwrap();
        }
    }
    assert_eq!(
        sim.actors[&blues[0]]
            .stats
            .attack_damage_against(UnitDomain::Ground),
        linked_dmg
    );
}

#[test]
fn distance_moved_stacking_tracks_non_self_buff_recipients() {
    let mut draft = PackDraft::sandbox();
    draft.tech(
        "guardian",
        "tech_enemy_roll_debuff",
        vec![Effect::BuffTrigger(buff_trigger(
            BuffTriggerKind::OnHit,
            BuffTargetScope::Enemies,
            BuffSpec {
                step_time: 0.1,
                debuff: true,
                attack_range_value: -2.0,
                stacking: Some(BuffStackingSpec {
                    condition: Some("distance_moved".to_owned()),
                    condition_param: Some(5.0),
                    max_stacks: Some(4),
                    reset_condition: None,
                }),
                ..base_buff("enemy_roll_debuff", 0.25)
            },
        ))],
    );
    let catalog = draft.compile();
    let mut sim = LayoutDraft::new()
        .blue("guardian", 0, -50)
        .red_tech("guardian", &["tech_enemy_roll_debuff"])
        .red("guardian", 0, -50)
        .sim(&catalog);

    let (blue, red) = (unit_on(&sim, 0), unit_on(&sim, 1));
    let base_range = sim.actors[&blue]
        .stats
        .attack_range_against(UnitDomain::Ground);
    let mut events = Vec::new();
    sim.dispatch_on_hit_buff_triggers(
        red,
        1,
        &[FightActorRef::Unit(blue)],
        (0, 0),
        true,
        &mut events,
    )
    .unwrap();
    assert!(sim.actors[&blue].buffs.len() == 1 && sim.buffs.move_trackers.contains_key(&blue));

    sim.record_unit_moved_distance(blue);
    sim.actors.get_mut(&blue).unwrap().z_q32 += 11_i64 << 32;
    sim.record_unit_moved_distance(blue);
    for _ in 0..2 {
        sim.update_buffs(blue, &mut events).unwrap();
    }
    assert_eq!(sim.actors[&blue].buffs[0].stacks, 2);
    assert_eq!(
        sim.actors[&blue]
            .stats
            .attack_range_against(UnitDomain::Ground),
        base_range - 4_000
    );

    for _ in 0..3 {
        sim.update_buffs(blue, &mut events).unwrap();
    }
    assert!(sim.actors[&blue].buffs.is_empty() && !sim.buffs.move_trackers.contains_key(&blue));
}

#[test]
fn tower_loss_debuff_bypasses_invincible_while_normal_debuffs_do_not() {
    let mut sim = LayoutDraft::new()
        .blue("guardian", 0, -50)
        .red("guardian", 0, -50)
        .sim(sandbox_catalog());
    let blue = unit_on(&sim, 0);
    let mut events = Vec::new();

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
    sim.write_buff(blue, None, 0, &inv, &mut events).unwrap();
    assert!(sim.unit_is_invincible(blue));

    let mut normal = BuffRow::from_spec(
        crate::rules::BuffSpec {
            id: 9002,
            divide: 0,
            additive: false,
        },
        40,
        Vec::new(),
    );
    normal.debuff = true;
    sim.write_buff(blue, None, 1, &normal, &mut events).unwrap();
    assert!(sim.actors[&blue].buffs.iter().all(|b| b.buff_id != 9002));

    let mut tower = BuffRow::from_spec(
        crate::rules::BuffSpec {
            id: 2,
            divide: 0,
            additive: false,
        },
        100,
        Vec::new(),
    );
    tower.debuff = true;
    tower.is_tower_loss = true;
    sim.write_buff(blue, None, 0, &tower, &mut events).unwrap();
    assert!(sim.actors[&blue].buffs.iter().any(|b| b.buff_id == 2));
}
