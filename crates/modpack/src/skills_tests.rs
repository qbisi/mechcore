use super::*;

fn reference_rules() -> PackRules {
    crate::testing::sandbox_pack().rules.as_ref().clone()
}

fn base_instant_skill(damage: i64) -> SkillSpec {
    SkillSpec {
        targeting: SkillTargeting {
            targets: AttackTargets {
                ground: true,
                air: false,
            },
            min_range: 0.0,
            range: 80.0,
            attack_half_angle: 30.0,
            lock_target: true,
            quick_switch_target: true,
            melee: false,
            crosses_shields: false,
            extra_shield_range: 0.0,
        },
        cadence: SkillCadence {
            timing: AttackTiming {
                interval: 2.0,
                interval_offset: 0.0,
                prepare: 0.1,
                attack_point: 0.1,
                backswing: 0.0,
                cooling: 0.1,
            },
        },
        delivery: SkillDelivery::Instant,
        impact: SkillImpact::default(),
        effects: SkillEffects {
            on_cast: Vec::new(),
            on_hit: vec![SkillEffectEntry::Damage(DamageEffect {
                amount: DamageAmount::Flat { value: damage },
                shield_override: None,
                ignites_oil: false,
            })],
        },
        damage_multipliers: Vec::new(),
    }
}

fn sample_slot(
    order: i32,
    skill: Option<SkillSpec>,
    scheduling: SlotScheduling,
    indices: Vec<i32>,
) -> SkillSlotSpec {
    SkillSlotSpec {
        order,
        unlock: SlotUnlock::Always,
        initial_state: SlotInitialState::Active,
        deferred_on_travel: false,
        scheduling,
        topology: SlotTopology {
            layout: WeaponLayout::Single,
            indices,
            per_skill: None,
            fusillade: None,
            allow_same_target: None,
            mount: WeaponMount::Default,
            rotation_speed: None,
            fixed_to_body: false,
            arcs: None,
            default_rotation_search: false,
        },
        group: None,
        overrides: None,
        modifier_group: None,
        policy: None,
        skill,
    }
}

fn expect_invalid(mutate: impl FnOnce(&mut PackRules), needle: &str) {
    let mut rules = reference_rules();
    mutate(&mut rules);
    let err = validate_pack_skills(&rules).expect_err("expected skill validation error");
    assert!(err.contains(needle), "expected {needle:?}, got: {err}");
}

#[test]
fn deny_unknown_fields_rejects_legacy_inline_weapon_schemas() {
    let rules = reference_rules();
    for legacy_key in ["attack", "extra_weapons", "main_skill", "explosion", "id"] {
        let mut unit_val = serde_json::to_value(&rules.units["sniper"]).unwrap();
        unit_val
            .as_object_mut()
            .unwrap()
            .insert(legacy_key.to_owned(), serde_json::json!(null));
        assert!(
            serde_json::from_value::<UnitSpec>(unit_val)
                .unwrap_err()
                .to_string()
                .contains("unknown field")
        );
    }
    assert!(
        serde_json::from_value::<SlotPolicySpec>(serde_json::json!({"ammo_pool": "main_ammo"}))
            .unwrap_err()
            .to_string()
            .contains("unknown field")
    );
}

#[test]
fn rejects_invalid_slugs_missing_inline_skills_and_slot_invariants() {
    expect_invalid(
        |r| {
            r.units.get_mut("sniper").unwrap().skill_slots.insert(
                "Bad-Slot".to_owned(),
                sample_slot(
                    10,
                    Some(base_instant_skill(100)),
                    SlotScheduling::Independent,
                    vec![1],
                ),
            );
        },
        "invalid slot_id",
    );
    expect_invalid(
        |r| {
            r.units
                .get_mut("sniper")
                .unwrap()
                .skill_slots
                .get_mut("main")
                .unwrap()
                .skill = None;
        },
        "must declare inline `skill`",
    );
    expect_invalid(
        |r| {
            let mut s = sample_slot(
                10,
                Some(base_instant_skill(100)),
                SlotScheduling::Independent,
                vec![1],
            );
            s.unlock = SlotUnlock::Tech {
                tech: "missing_tech".to_owned(),
            };
            r.units
                .get_mut("sniper")
                .unwrap()
                .skill_slots
                .insert("aux".to_owned(), s);
        },
        "unknown tech",
    );
    expect_invalid(
        |r| {
            r.units.get_mut("sniper").unwrap().skill_slots.insert(
                "aux".to_owned(),
                sample_slot(
                    0,
                    Some(base_instant_skill(100)),
                    SlotScheduling::Independent,
                    vec![1],
                ),
            );
        },
        "duplicate `skill_slots` order",
    );
}

#[test]
fn rejects_main_slot_cardinality_unlock_and_travel_violations() {
    expect_invalid(
        |r| r.units.get_mut("sniper").unwrap().skill_slots.clear(),
        "missing required `scheduling.kind = \"primary\"`",
    );
    expect_invalid(
        |r| {
            r.units.get_mut("sniper").unwrap().skill_slots.insert(
                "main_two".to_owned(),
                sample_slot(
                    1,
                    Some(base_instant_skill(100)),
                    SlotScheduling::Primary,
                    vec![1],
                ),
            );
        },
        "more than one `scheduling.kind = \"primary\"`",
    );
    expect_invalid(
        |r| {
            r.units
                .get_mut("sniper")
                .unwrap()
                .skill_slots
                .get_mut("main")
                .unwrap()
                .unlock = SlotUnlock::Tech {
                tech: "long_barrel".to_owned(),
            };
        },
        "`main` slot must have `unlock = \"always\"`",
    );
    expect_invalid(
        |r| {
            r.units
                .get_mut("sniper")
                .unwrap()
                .skill_slots
                .get_mut("main")
                .unwrap()
                .deferred_on_travel = true;
        },
        "deferred_on_travel",
    );
}

#[test]
fn rejects_join_group_and_topology_violations() {
    let make_group = |slot: &mut SkillSlotSpec| {
        slot.topology.layout = WeaponLayout::Group;
        slot.topology.per_skill = Some(1);
        slot.topology.fusillade = Some(true);
        slot.topology.allow_same_target = Some(false);
    };

    expect_invalid(
        |r| {
            let slots = &mut r.units.get_mut("sniper").unwrap().skill_slots;
            make_group(slots.get_mut("main").unwrap());
            let mut jg = sample_slot(
                10,
                Some(base_instant_skill(50)),
                SlotScheduling::JoinGroup {
                    target_slot: "main".to_owned(),
                },
                vec![1],
            );
            make_group(&mut jg);
            slots.insert("wing".to_owned(), jg);
        },
        "must omit inline `skill`",
    );
    expect_invalid(
        |r| {
            let slots = &mut r.units.get_mut("sniper").unwrap().skill_slots;
            make_group(slots.get_mut("main").unwrap());
            let mut jg = sample_slot(
                10,
                None,
                SlotScheduling::JoinGroup {
                    target_slot: "main".to_owned(),
                },
                vec![1],
            );
            make_group(&mut jg);
            jg.policy = Some(SlotPolicySpec {
                range_source: Some(RangeSource::MainPlusOffset { offset: 10.0 }),
                ..SlotPolicySpec::default()
            });
            slots.insert("wing".to_owned(), jg);
        },
        "main_plus_offset",
    );
    expect_invalid(
        |r| {
            let mut extra = sample_slot(
                10,
                Some(base_instant_skill(100)),
                SlotScheduling::Independent,
                vec![1],
            );
            extra.overrides = Some(SlotOverrides {
                range_offset: 5.0,
                attack_half_angle: None,
            });
            r.units
                .get_mut("sniper")
                .unwrap()
                .skill_slots
                .insert("aux".to_owned(), extra);
        },
        "`overrides` is only allowed",
    );
    expect_invalid(
        |r| {
            let main = r
                .units
                .get_mut("sniper")
                .unwrap()
                .skill_slots
                .get_mut("main")
                .unwrap();
            main.topology.indices.clear();
            main.topology.per_skill = None;
        },
        "empty `topology.indices`",
    );
}

#[test]
fn rejects_delivery_impact_and_effect_matrix_violations() {
    expect_invalid(
        |r| {
            let mut gp = base_instant_skill(10);
            gp.delivery = SkillDelivery::GateProduction {
                line: ProductionLineSpec {
                    unit: "trooper".to_owned(),
                    level: ProductionLevel::Fixed(1),
                    max_batch: 1,
                    max_alive: 1,
                    per_time: 1,
                    interval: 1.0,
                    appear: 0.0,
                    frame: ProductionFrame::Parent,
                    offsets: vec![ProductionOffset { x: 0.0, y: 0.0 }],
                },
            };
            r.units.get_mut("sniper").unwrap().skill_slots.insert(
                "bad_gp".to_owned(),
                sample_slot(
                    10,
                    Some(gp),
                    SlotScheduling::TransientPreemptive {
                        preempts: "main".to_owned(),
                    },
                    vec![1],
                ),
            );
        },
        "`gate_production` requires empty `effects.on_hit`",
    );
    expect_invalid(
        |r| {
            let sk = r
                .units
                .get_mut("sniper")
                .unwrap()
                .skill_slots
                .get_mut("main")
                .unwrap()
                .skill
                .as_mut()
                .unwrap();
            sk.impact.splash_radius = 10.0;
            sk.impact.wave = Some(ImpactWave {
                interval: 0.2,
                step_radius: 5.0,
            });
        },
        "`impact.wave` is only allowed on `instant`",
    );
    expect_invalid(
        |r| {
            let mut sd = base_instant_skill(10);
            sd.impact.splash_radius = 12.0;
            sd.effects.on_cast.push(SkillEffectEntry::SelfDestruct {
                explosion: SelfDestructExplosion {
                    attack_base: 0,
                    amount: ExplosionAmount::Flat { value: 500 },
                    friendly_fire: false,
                    dead_fire: None,
                },
            });
            r.units.get_mut("sniper").unwrap().skill_slots.insert(
                "bad_sd".to_owned(),
                sample_slot(10, Some(sd), SlotScheduling::Independent, vec![1]),
            );
        },
        "`self_destruct` requires empty `effects.on_hit`",
    );
    expect_invalid(
        |r| {
            let mut rom = base_instant_skill(0);
            rom.effects.on_hit = vec![SkillEffectEntry::Damage(DamageEffect {
                amount: DamageAmount::RateOfMain { rate: 1.0 },
                shield_override: None,
                ignites_oil: false,
            })];
            r.units
                .get_mut("sniper")
                .unwrap()
                .skill_slots
                .get_mut("main")
                .unwrap()
                .skill = Some(rom);
        },
        "rate_of_main",
    );
}

#[test]
fn rejects_sweep_cadence_and_terrain_matrix_violations() {
    expect_invalid(
        |r| {
            let mut sw = base_instant_skill(100);
            sw.delivery = SkillDelivery::Sweep {
                perpendicular: false,
                length: 40,
                width: 5,
                sweeps: 1,
                damage_times: 2,
                damage_interval: 0.5,
                damage_delay: 0.0,
                hit_caps: Vec::new(),
            };
            r.units.get_mut("sniper").unwrap().skill_slots.insert(
                "aux".to_owned(),
                sample_slot(10, Some(sw), SlotScheduling::Independent, vec![1]),
            );
        },
        "`sweep` delivery is only allowed on `main`",
    );
    expect_invalid(
        |r| {
            let mut fog = base_instant_skill(0);
            fog.impact.splash_radius = 20.0;
            fog.effects.on_hit = vec![SkillEffectEntry::SpawnTerrain(SpawnTerrainEffect {
                kind: SkillTerrainKind::Fog,
                radius: None,
                life_time: None,
                fire_life_time: None,
                rounds: 1,
                buff: None,
            })];
            r.units.get_mut("sniper").unwrap().skill_slots.insert(
                "bad_fog".to_owned(),
                sample_slot(10, Some(fog), SlotScheduling::Independent, vec![1]),
            );
        },
        "`fog` terrain requires",
    );
}

#[test]
fn resolves_unit_skill_slots_deterministically_and_expands_policy_presets() {
    let mut rules = reference_rules();
    {
        let slots = &mut rules.units.get_mut("sniper").unwrap().skill_slots;
        let main = slots.get_mut("main").unwrap();
        main.topology.layout = WeaponLayout::Group;
        main.topology.indices = vec![0, 1];
        main.topology.per_skill = Some(1);
        main.topology.fusillade = Some(true);
        main.topology.allow_same_target = Some(false);

        let mut jg = sample_slot(
            30,
            None,
            SlotScheduling::JoinGroup {
                target_slot: "main".to_owned(),
            },
            vec![2],
        );
        jg.topology.layout = WeaponLayout::Group;
        jg.topology.per_skill = Some(1);
        jg.topology.fusillade = Some(true);
        jg.topology.allow_same_target = Some(false);
        slots.insert("wing".to_owned(), jg);

        let mut tech_extra = sample_slot(
            10,
            Some(base_instant_skill(100)),
            SlotScheduling::Independent,
            vec![3],
        );
        tech_extra.unlock = SlotUnlock::Tech {
            tech: "long_barrel".to_owned(),
        };
        slots.insert("aa_pod".to_owned(), tech_extra);
        slots.insert(
            "aux_gun".to_owned(),
            sample_slot(
                20,
                Some(base_instant_skill(200)),
                SlotScheduling::Independent,
                vec![4],
            ),
        );
    }
    validate_pack_skills(&rules).unwrap();
    let ids = ResolvedIds::resolve(&rules, None).unwrap();
    let tech_id = ids.technology_id("sniper", "long_barrel").unwrap();

    let summarize = |researched: &HashSet<i32>| -> Vec<(&str, u16, bool)> {
        resolve_unit_skill_slots(&rules, &ids, "sniper", researched)
            .iter()
            .map(|s| (s.slot_id, s.subslot_index, s.joins_main_group))
            .collect()
    };
    assert_eq!(
        summarize(&HashSet::new()),
        vec![
            ("main", 0, false),
            ("main", 1, false),
            ("aux_gun", 0, false),
            ("wing", 0, true),
        ]
    );
    assert_eq!(
        summarize(&HashSet::from([tech_id])),
        vec![
            ("main", 0, false),
            ("main", 1, false),
            ("aa_pod", 0, false),
            ("aux_gun", 0, false),
            ("wing", 0, true),
        ]
    );
}

#[test]
fn expands_slot_policy_presets_and_sparse_patches() {
    let rules = reference_rules();
    assert_eq!(
        rules.units["sniper"].skill_slots["main"]
            .effective_policy()
            .modifiers,
        ResolvedModifierPolicy::from_preset(ModifierPreset::Main)
    );
    let mut patched = sample_slot(
        40,
        Some(base_instant_skill(200)),
        SlotScheduling::Independent,
        vec![5],
    );
    patched.policy = Some(SlotPolicySpec {
        modifiers: Some(ModifierPolicySpec::Explicit(ModifierPolicyPatch {
            group: Some(ModifierGroup::Isolated),
            invert_air: Some(false),
            ..ModifierPolicyPatch::default()
        })),
        ..SlotPolicySpec::default()
    });
    let eff = patched.effective_policy();
    assert_eq!(eff.modifiers.group, ModifierGroup::Isolated);
    assert!(!eff.modifiers.invert_air);

    // Explicit `modifier_group` overrides preset/default without changing hit_callbacks or skill_effects.
    patched.modifier_group = Some(ModifierGroup::Main);
    let eff2 = patched.effective_policy();
    assert_eq!(eff2.modifiers.group, ModifierGroup::Main);
    assert!(!eff2.modifiers.invert_air);

    let corrected = ResolvedModifierPolicy::from_preset(ModifierPreset::MainCorrected);
    assert_eq!(
        (corrected.hit_callbacks, corrected.skill_effects),
        (HitCallbackScope::CorrectedMain, SkillEffectScope::Main)
    );
    let shared = ResolvedModifierPolicy::from_preset(ModifierPreset::MainCorrectedShared);
    assert_eq!(
        (shared.hit_callbacks, shared.skill_effects),
        (
            HitCallbackScope::CorrectedMain,
            SkillEffectScope::MainAndExtra
        )
    );
}

#[test]
fn join_group_rejects_deferred_and_non_active_and_resolves_per_skill_members() {
    let make_group_slot = |order: i32, indices: Vec<i32>, scheduling: SlotScheduling| {
        let mut slot = sample_slot(
            order,
            matches!(scheduling, SlotScheduling::Primary).then(|| base_instant_skill(100)),
            scheduling,
            indices,
        );
        slot.topology.layout = WeaponLayout::Group;
        slot.topology.per_skill = Some(2);
        slot.topology.fusillade = Some(false);
        slot.topology.allow_same_target = Some(true);
        slot
    };
    let make_join = || {
        make_group_slot(
            10,
            vec![4, 5],
            SlotScheduling::JoinGroup {
                target_slot: "main".into(),
            },
        )
    };

    for (deferred, locked, needle) in [
        (true, false, "does not support `deferred_on_travel`"),
        (false, true, "requires `initial_state = \"active\"`"),
    ] {
        expect_invalid(
            |r| {
                let u = r.units.get_mut("sniper").unwrap();
                u.skill_slots.insert(
                    "main".into(),
                    make_group_slot(0, vec![0, 1, 2, 3], SlotScheduling::Primary),
                );
                let mut j = make_join();
                j.deferred_on_travel = deferred;
                if locked {
                    j.initial_state = SlotInitialState::Locked;
                }
                u.skill_slots.insert("extra_pod".into(), j);
            },
            needle,
        );
    }

    let mut rules = reference_rules();
    let u = rules.units.get_mut("sniper").unwrap();
    u.skill_slots.insert(
        "main".into(),
        make_group_slot(0, vec![0, 1, 2, 3], SlotScheduling::Primary),
    );
    u.technologies.insert(
        "twin_pod".into(),
        crate::pack_rules::TechSpec {
            supply: 200,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: Vec::new(),
        },
    );
    let mut j = make_join();
    j.unlock = SlotUnlock::Tech {
        tech: "twin_pod".into(),
    };
    u.skill_slots.insert("twin_pod".into(), j);
    validate_pack_skills(&rules).unwrap();

    let ids = ResolvedIds::resolve(&rules, None).unwrap();
    let tid = ids.technology_id("sniper", "twin_pod").unwrap();
    let resolved = resolve_unit_skill_slots(&rules, &ids, "sniper", &HashSet::from([tid]));
    let summary: Vec<(u16, &str, bool, &[i32])> = resolved
        .iter()
        .map(|s| {
            (
                s.slot,
                s.slot_id,
                s.joins_main_group,
                s.weapon_indices.as_slice(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            (0, "main", false, &[0, 1][..]),
            (1, "main", false, &[2, 3][..]),
            (2, "twin_pod", true, &[4, 5][..]),
        ]
    );
}

#[test]
fn group_policy_alternating_validates_positive_and_fail_closed() {
    let make_alt = |order: i32, idx: i32, fire_delay: f64, search_range: f64| {
        let mut s = sample_slot(
            order,
            None,
            SlotScheduling::JoinGroup {
                target_slot: "main".into(),
            },
            vec![idx],
        );
        s.group = Some(GroupPolicySpec {
            firing: GroupFiringPolicy::Alternating { fire_delay },
            targeting: GroupTargetingPolicy::AroundMainTarget { search_range },
        });
        s.overrides = Some(SlotOverrides {
            range_offset: 0.0,
            attack_half_angle: Some(360.0),
        });
        s
    };
    let mut rules = reference_rules();
    let sniper = rules.units.get_mut("sniper").unwrap();
    sniper
        .skill_slots
        .insert("offhand".into(), make_alt(20, 2, 0.2, 40.0));
    sniper.skill_slots.insert(
        "early_extra".into(),
        sample_slot(
            10,
            Some(base_instant_skill(50)),
            SlotScheduling::Independent,
            vec![1],
        ),
    );
    validate_pack_skills(&rules).unwrap();

    let ids = ResolvedIds::resolve(&rules, None).unwrap();
    let order: Vec<(u16, &str, bool)> =
        resolve_unit_skill_slots(&rules, &ids, "sniper", &HashSet::new())
            .into_iter()
            .map(|s| (s.slot, s.slot_id, s.joins_main_group))
            .collect();
    assert_eq!(
        order,
        vec![
            (0, "main", false),
            (1, "early_extra", false),
            (2, "offhand", true)
        ]
    );

    expect_invalid(
        |r| {
            r.units
                .get_mut("sniper")
                .unwrap()
                .skill_slots
                .insert("bad_delay".into(), make_alt(10, 2, -0.1, 40.0));
        },
        "group.firing.fire_delay",
    );
    expect_invalid(
        |r| {
            r.units
                .get_mut("sniper")
                .unwrap()
                .skill_slots
                .insert("bad_range".into(), make_alt(10, 2, 0.2, -5.0));
        },
        "group.targeting.search_range",
    );
    expect_invalid(
        |r| {
            r.units.get_mut("sniper").unwrap().skill_slots.insert(
                "no_group".into(),
                sample_slot(
                    10,
                    None,
                    SlotScheduling::JoinGroup {
                        target_slot: "main".into(),
                    },
                    vec![2],
                ),
            );
        },
        "explicit `group` policy",
    );
    expect_invalid(
        |r| {
            let u = r.units.get_mut("sniper").unwrap();
            u.skill_slots
                .insert("offhand_a".into(), make_alt(10, 2, 0.2, 40.0));
            u.skill_slots
                .insert("offhand_b".into(), make_alt(20, 3, 0.2, 40.0));
        },
        "more than one `alternating` join_group slot",
    );
}
