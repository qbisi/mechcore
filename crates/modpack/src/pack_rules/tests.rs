use super::*;

fn reference_pack() -> &'static crate::ModPack {
    crate::testing::sandbox_pack()
}

fn parse_effect(json: &str) -> Effect {
    crate::testing::decode_rule(json).expect("valid effect JSON")
}

#[test]
fn effect_primitives_roundtrip_and_validate() {
    let cases = [
        r#"{"type":"stat_modifiers","min_attack_range_add":75,"projectile_speed_add":-200,"projectile_count_add":3,"projectile_release_interval_add":0.5,"projectile_scatter_radius_add":29}"#,
        r#"{"type":"targeting_rule","skill_scope":"main","toggle_air_attack":true,"keep_air_attack":true}"#,
        r#"{"type":"targeting_rule","air_range_add":30,"air_score_offset":-30,"air_damage_rate":0.9,"inverse_lock_target":true,"priority":"highest_life"}"#,
        r#"{"type":"sweep_override","perpendicular":false,"reverse":true,"disable_direction_change":true,"length_add":10,"width_add":2}"#,
        r#"{"type":"deployment_trait","trait":"rvo_team_group"}"#,
        r#"{"type":"intercept_missile","attack":55000,"range_min":25,"range_max":150,"prepare_time":0.1,"interval":0.1,"cooling_time":0,"rise_interval":0.1,"decline":0.05,"lower_limit":0.3,"rise":0.001,"probability":1,"weapon_count":4}"#,
        r#"{"type":"intercept_missile","attack":21067,"range_min":25,"range_max":150,"prepare_time":0.2,"interval":0.4,"cooling_time":0,"rise_interval":0.1,"decline":0.08,"lower_limit":0.4,"rise":0.001,"probability":1,"preemptive":true}"#,
        r#"{"type":"stat_modifiers","mine_damage_rate":2}"#,
        r#"{"type":"behavior","initial":"spread","states":{"spread":{"overlays":[{"type":"rvo_team_radius","radius":3.4}]},"engaged":{}},"transitions":[{"from":"spread","on":"on_post_move","guard":{"kind":"lock_target_edge_distance","op":"le","value":25},"to":"engaged"}]}"#,
    ];
    for raw in cases {
        let effect: Effect = crate::testing::decode_rule(raw).expect("valid effect JSON");
        effect.validate("test").expect("effect validates");
        let encoded = serde_json::to_string(&effect).expect("serialize effect");
        let decoded: Effect = crate::testing::decode_rule(&encoded).expect("roundtrip effect");
        assert_eq!(decoded, effect);
    }
}

#[test]
fn effect_validation_rejects_empty_and_out_of_bounds_configs() {
    let invalid_effects = [
        Effect::TargetingRule(TargetingRuleEffect::default()),
        Effect::TargetingRule(TargetingRuleEffect {
            keep_air_attack: true,
            ..TargetingRuleEffect::default()
        }),
        Effect::SweepOverride(SweepOverrideEffect::default()),
        Effect::StatModifiers(StatModifiersEffect {
            projectile_count_add: Some(ScalarOrByLevel::ByLevel(Vec::new())),
            ..StatModifiersEffect::default()
        }),
        Effect::StatModifiers(StatModifiersEffect {
            projectile_speed_add: Some(ScalarOrByLevel::Scalar(f64::NAN)),
            ..StatModifiersEffect::default()
        }),
    ];
    for effect in invalid_effects {
        assert!(
            effect.validate("invalid").is_err(),
            "expected invalid effect to fail closed: {effect:?}"
        );
    }
}

#[test]
fn stat_modifiers_armor_add_validates_scalar_and_by_level_fail_closed() {
    let scalar = parse_effect(r#"{"type":"stat_modifiers","armor_add":60}"#);
    assert!(scalar.validate("test").is_ok());

    let by_level = parse_effect(r#"{"type":"stat_modifiers","armor_add":[60,120,180,240,300]}"#);
    assert!(by_level.validate("test").is_ok());

    let negative = parse_effect(r#"{"type":"stat_modifiers","armor_add":-10}"#);
    assert!(negative.validate("test").is_err());

    let empty = parse_effect(r#"{"type":"stat_modifiers","armor_add":[]}"#);
    assert!(empty.validate("test").is_err());

    let negative_entry = parse_effect(r#"{"type":"stat_modifiers","armor_add":[60,-1,180]}"#);
    assert!(negative_entry.validate("test").is_err());
}

#[test]
fn damage_rule_validates_all_actions_and_rejects_invalid_bounds() {
    let valid_cases = [
        r#"{"type":"damage_rule","trigger":"on_damage_dealt","guard":{"exclusivity_group":"life_leech","priority":100},"action":{"kind":"heal_attacker","ratio":0.9}}"#,
        r#"{"type":"damage_rule","trigger":"on_pre_damage","guard":{"target_kind":"unit"},"action":{"kind":"execute","threshold":[320,520,720],"ignores_shield":true}}"#,
        r#"{"type":"damage_rule","trigger":"on_hit","skill_scope":"all_skills","guard":{"target_kind":"unit"},"action":{"kind":"percent_remaining_life","rate":0.5}}"#,
        r#"{"type":"damage_rule","trigger":"on_hit","action":{"kind":"secondary_splash","damage":75,"splash_radius":30,"hits_main_target":false,"affected_by_buff":true}}"#,
        r#"{"type":"damage_rule","trigger":"on_hit","action":{"kind":"chain_bounce","select_range":60,"preferred_range":25,"delay":0.2,"max_hops":1,"damage_rate_per_hop":0.35}}"#,
    ];
    for json in valid_cases {
        let effect = parse_effect(json);
        assert!(effect.validate("test").is_ok(), "should accept {json}");
    }

    let invalid_cases = [
        // Incompatible trigger/action combinations.
        r#"{"type":"damage_rule","trigger":"on_hit","action":{"kind":"heal_attacker","ratio":0.8}}"#,
        r#"{"type":"damage_rule","trigger":"on_damage_dealt","action":{"kind":"execute","threshold":320}}"#,
        r#"{"type":"damage_rule","trigger":"on_pre_damage","action":{"kind":"percent_remaining_life","rate":0.5}}"#,
        r#"{"type":"damage_rule","trigger":"on_damage_dealt","action":{"kind":"secondary_splash","damage":75,"splash_radius":30}}"#,
        r#"{"type":"damage_rule","trigger":"on_pre_damage","action":{"kind":"chain_bounce","select_range":60,"preferred_range":25,"delay":0.2,"max_hops":1,"damage_rate_per_hop":0.35}}"#,
        // Invalid exclusivity group slug.
        r#"{"type":"damage_rule","trigger":"on_damage_dealt","guard":{"exclusivity_group":"Bad Group!"},"action":{"kind":"heal_attacker","ratio":0.8}}"#,
        // Non-positive or sub-quantum bounds.
        r#"{"type":"damage_rule","trigger":"on_damage_dealt","action":{"kind":"heal_attacker","ratio":0.0}}"#,
        r#"{"type":"damage_rule","trigger":"on_damage_dealt","action":{"kind":"heal_attacker","ratio":1e-12}}"#,
        r#"{"type":"damage_rule","trigger":"on_pre_damage","action":{"kind":"execute","threshold":0}}"#,
        r#"{"type":"damage_rule","trigger":"on_pre_damage","action":{"kind":"execute","threshold":[]}}"#,
        r#"{"type":"damage_rule","trigger":"on_hit","action":{"kind":"percent_remaining_life","rate":1.5}}"#,
        r#"{"type":"damage_rule","trigger":"on_hit","action":{"kind":"percent_remaining_life","rate":1e-12}}"#,
        r#"{"type":"damage_rule","trigger":"on_hit","action":{"kind":"secondary_splash","damage":-1,"splash_radius":30}}"#,
        r#"{"type":"damage_rule","trigger":"on_hit","action":{"kind":"secondary_splash","damage":75,"splash_radius":0.0}}"#,
        r#"{"type":"damage_rule","trigger":"on_hit","action":{"kind":"chain_bounce","select_range":25,"preferred_range":30,"delay":0.2,"max_hops":1,"damage_rate_per_hop":0.35}}"#,
        r#"{"type":"damage_rule","trigger":"on_hit","action":{"kind":"chain_bounce","select_range":60,"preferred_range":25,"delay":0.0,"max_hops":1,"damage_rate_per_hop":0.35}}"#,
        r#"{"type":"damage_rule","trigger":"on_hit","action":{"kind":"chain_bounce","select_range":60,"preferred_range":25,"delay":0.2,"max_hops":0,"damage_rate_per_hop":0.35}}"#,
        r#"{"type":"damage_rule","trigger":"on_hit","action":{"kind":"chain_bounce","select_range":60,"preferred_range":25,"delay":0.2,"max_hops":65,"damage_rate_per_hop":0.35}}"#,
        r#"{"type":"damage_rule","trigger":"on_hit","action":{"kind":"chain_bounce","select_range":60,"preferred_range":25,"delay":0.2,"max_hops":1,"damage_rate_per_hop":0.0}}"#,
    ];
    for json in invalid_cases {
        let effect = parse_effect(json);
        assert!(effect.validate("test").is_err(), "should reject {json}");
    }
}

#[test]
fn squad_link_validates_modes_and_rejects_invalid_bounds() {
    let share =
        parse_effect(r#"{"type":"squad_link","link_distance":25,"mode":{"kind":"share_damage"}}"#);
    assert!(share.validate("test").is_ok());

    let scale = parse_effect(
        r#"{"type":"squad_link","link_distance":35,"max_group_size":2,"mode":{"kind":"scale_damage","damage_rate_per_link":0.8}}"#,
    );
    assert!(scale.validate("test").is_ok());

    let invalid_cases = [
        r#"{"type":"squad_link","link_distance":0,"mode":{"kind":"share_damage"}}"#,
        r#"{"type":"squad_link","link_distance":1e-12,"mode":{"kind":"share_damage"}}"#,
        r#"{"type":"squad_link","link_distance":25,"max_group_size":1,"mode":{"kind":"share_damage"}}"#,
        r#"{"type":"squad_link","link_distance":35,"max_group_size":2,"mode":{"kind":"scale_damage","damage_rate_per_link":0.0}}"#,
        r#"{"type":"squad_link","link_distance":35,"max_group_size":2,"mode":{"kind":"scale_damage","damage_rate_per_link":1e-12}}"#,
    ];
    for json in invalid_cases {
        let effect = parse_effect(json);
        assert!(effect.validate("test").is_err(), "should reject {json}");
    }
}

#[test]
fn intercept_missile_validates_bounds_and_rejects_invalid_configs() {
    let valid = parse_effect(
        r#"{"type":"intercept_missile","attack":55000,"range_min":25,"range_max":150,"prepare_time":0.1,"interval":0.1,"cooling_time":0,"rise_interval":0.1,"decline":0.05,"lower_limit":0.3,"rise":0.001,"probability":1}"#,
    );
    assert!(valid.validate("test").is_ok());

    let invalid_cases = [
        // Non-positive attack.
        r#"{"type":"intercept_missile","attack":0,"range_min":25,"range_max":150,"prepare_time":0.1,"interval":0.1,"cooling_time":0,"rise_interval":0.1,"decline":0.05,"lower_limit":0.3,"rise":0.001,"probability":1}"#,
        // Inverted range.
        r#"{"type":"intercept_missile","attack":55000,"range_min":150,"range_max":150,"prepare_time":0.1,"interval":0.1,"cooling_time":0,"rise_interval":0.1,"decline":0.05,"lower_limit":0.3,"rise":0.001,"probability":1}"#,
        // Interval shorter than prepare_time.
        r#"{"type":"intercept_missile","attack":55000,"range_min":25,"range_max":150,"prepare_time":0.2,"interval":0.1,"cooling_time":0,"rise_interval":0.1,"decline":0.05,"lower_limit":0.3,"rise":0.001,"probability":1}"#,
        // Zero rise_interval.
        r#"{"type":"intercept_missile","attack":55000,"range_min":25,"range_max":150,"prepare_time":0.1,"interval":0.1,"cooling_time":0,"rise_interval":0,"decline":0.05,"lower_limit":0.3,"rise":0.001,"probability":1}"#,
        // Out-of-range lower_limit / probability.
        r#"{"type":"intercept_missile","attack":55000,"range_min":25,"range_max":150,"prepare_time":0.1,"interval":0.1,"cooling_time":0,"rise_interval":0.1,"decline":0.05,"lower_limit":0,"rise":0.001,"probability":1}"#,
        r#"{"type":"intercept_missile","attack":55000,"range_min":25,"range_max":150,"prepare_time":0.1,"interval":0.1,"cooling_time":0,"rise_interval":0.1,"decline":0.05,"lower_limit":0.3,"rise":0.001,"probability":1.5}"#,
        // Zero weapon_count.
        r#"{"type":"intercept_missile","attack":55000,"range_min":25,"range_max":150,"prepare_time":0.1,"interval":0.1,"cooling_time":0,"rise_interval":0.1,"decline":0.05,"lower_limit":0.3,"rise":0.001,"probability":1,"weapon_count":0}"#,
    ];
    for json in invalid_cases {
        let effect = parse_effect(json);
        assert!(effect.validate("test").is_err(), "should reject {json}");
    }
}

#[test]
fn shield_and_shield_energy_rate_effects_validate_fail_closed() {
    let valid = [
        r#"{"type":"stat_modifiers","shield_energy_rate":0.4}"#,
        r#"{"type":"shield","kind":"personal","life_rate":1.0,"priority":1}"#,
        r#"{"type":"shield","kind":"personal","life_rate":1.0}"#,
        r#"{"type":"shield","kind":"carried_dome","radius":65,"energy":60000,"priority":1}"#,
        r#"{"type":"shield","kind":"carried_dome","radius":65,"energy":80000,"recover_time":20,"priority":1}"#,
        r#"{"type":"shield","kind":"carried_dome","radius":60,"energy":[40000,80000,120000]}"#,
    ];
    for json in valid {
        let effect = parse_effect(json);
        effect
            .validate("test")
            .unwrap_or_else(|e| panic!("should accept {json}: {e}"));
    }

    let invalid = [
        r#"{"type":"stat_modifiers","shield_energy_rate":[]}"#,
        r#"{"type":"shield","kind":"personal","life_rate":0.0}"#,
        r#"{"type":"shield","kind":"personal","life_rate":-0.5}"#,
        r#"{"type":"shield","kind":"carried_dome","radius":0,"energy":60000}"#,
        r#"{"type":"shield","kind":"carried_dome","radius":60,"energy":0}"#,
        r#"{"type":"shield","kind":"carried_dome","radius":60,"energy":[]}"#,
        r#"{"type":"shield","kind":"carried_dome","radius":60,"energy":[40000,-1]}"#,
        r#"{"type":"shield","kind":"carried_dome","radius":60,"energy":60000,"recover_time":0}"#,
        r#"{"type":"shield","kind":"carried_dome","radius":60,"energy":60000,"recover_time":-5}"#,
    ];
    for json in invalid {
        let effect = parse_effect(json);
        assert!(effect.validate("test").is_err(), "should reject {json}");
    }
}

#[test]
fn buff_trigger_and_immunity_validate_fail_closed() {
    let valid = [
        r#"{"type":"buff_trigger","trigger":"on_hit","target":"enemies","probability":0.5,"buff":{"slug":"emp_slow","duration":4,"debuff":true,"disable_technology":true,"move_speed_rate":-0.4}}"#,
        r#"{"type":"buff_trigger","trigger":"on_hit","target":"enemies","buff":{"slug":"acid_hit","duration":1,"debuff":true,"amplify_damage_rate":2.5},"spawn_terrain":{"kind":"acid","radius":15,"life_time":20,"buff":{"slug":"acid_hit","duration":1,"debuff":true,"amplify_damage_rate":2.5}}}"#,
        r#"{"type":"buff_trigger","trigger":"on_be_hit","target":"enemies","queued":true,"buff":{"slug":"emp_retaliate","duration":3,"debuff":true,"disable_technology":true}}"#,
        r#"{"type":"buff_trigger","trigger":"on_battle_start","target":"self","buff":{"slug":"distance_boost","duration":9999,"step_time":0.5,"attack_range_value":1,"stacking":{"condition":"distance_moved","condition_param":7,"max_stacks":100}}}"#,
        r#"{"type":"buff_trigger","trigger":"on_battle_start","target":"other_allies","range":100,"include_target_radius":true,"delay":0.6,"buff":{"slug":"photon_aura","duration":20,"invincible":true,"amplify_damage_rate":-0.3}}"#,
        r#"{"type":"buff_trigger","trigger":"periodic","target":"allies_and_self","range":100,"include_target_radius":true,"interval":2,"continuous":true,"buff":{"slug":"radar_aura","duration":2,"attack_range_value":10}}"#,
        r#"{"type":"buff_immunity","ignore_control_beam":true,"ignore_emp_buffs":true,"ignore_tower_loss_buffs":true,"ignore_buff_slugs":["emp_slow"]}"#,
    ];
    for json in valid {
        let effect = parse_effect(json);
        effect
            .validate("test")
            .unwrap_or_else(|e| panic!("should accept {json}: {e}"));
        let encoded = serde_json::to_string(&effect).expect("serialize");
        let decoded: Effect = crate::testing::decode_rule(&encoded).expect("deserialize");
        assert_eq!(decoded, effect);
    }

    let invalid = [
        // Sub-quantum or out-of-range probability.
        r#"{"type":"buff_trigger","trigger":"on_hit","target":"enemies","probability":0.0,"buff":{"slug":"a","duration":1}}"#,
        r#"{"type":"buff_trigger","trigger":"on_hit","target":"enemies","probability":1e-12,"buff":{"slug":"a","duration":1}}"#,
        r#"{"type":"buff_trigger","trigger":"on_hit","target":"enemies","probability":1.1,"buff":{"slug":"a","duration":1}}"#,
        // Trigger/target/option mismatches.
        r#"{"type":"buff_trigger","trigger":"on_hit","target":"self","buff":{"slug":"a","duration":1}}"#,
        r#"{"type":"buff_trigger","trigger":"on_hit","target":"enemies","queued":true,"buff":{"slug":"a","duration":1}}"#,
        r#"{"type":"buff_trigger","trigger":"on_hit","target":"enemies","range":10,"buff":{"slug":"a","duration":1}}"#,
        r#"{"type":"buff_trigger","trigger":"on_hit","target":"enemies","include_target_radius":true,"buff":{"slug":"a","duration":1}}"#,
        r#"{"type":"buff_trigger","trigger":"on_battle_start","target":"self","range":10,"buff":{"slug":"a","duration":1}}"#,
        r#"{"type":"buff_trigger","trigger":"on_battle_start","target":"other_allies","buff":{"slug":"a","duration":1}}"#,
        r#"{"type":"buff_trigger","trigger":"periodic","target":"self","buff":{"slug":"a","duration":1}}"#,
        r#"{"type":"buff_trigger","trigger":"periodic","target":"self","interval":1e-12,"buff":{"slug":"a","duration":1}}"#,
        r#"{"type":"buff_trigger","trigger":"periodic","target":"self","interval":1,"delay":0.5,"buff":{"slug":"a","duration":1}}"#,
        r#"{"type":"buff_trigger","trigger":"periodic","target":"enemies","continuous":true,"buff":{"slug":"a","duration":1}}"#,
        r#"{"type":"buff_trigger","trigger":"on_battle_start","target":"self","buff":{"slug":"a","duration":1},"spawn_terrain":{"kind":"acid","radius":10,"life_time":5,"buff":{"slug":"a","duration":1}}}"#,
        // Invalid stacking config.
        r#"{"type":"buff_trigger","trigger":"on_battle_start","target":"self","buff":{"slug":"a","duration":10,"stacking":{"condition":"distance_moved","max_stacks":10}}}"#,
        r#"{"type":"buff_trigger","trigger":"on_battle_start","target":"self","buff":{"slug":"a","duration":10,"stacking":{"condition":"distance_moved","condition_param":0,"max_stacks":10}}}"#,
        r#"{"type":"buff_trigger","trigger":"on_battle_start","target":"self","buff":{"slug":"a","duration":10,"stacking":{"condition":"periodic_step","max_stacks":0}}}"#,
        // Empty or invalid buff_immunity.
        r#"{"type":"buff_immunity"}"#,
        r#"{"type":"buff_immunity","ignore_buff_slugs":["Bad Slug!"]}"#,
    ];
    for json in invalid {
        let effect = parse_effect(json);
        assert!(effect.validate("test").is_err(), "should reject {json}");
    }
}

#[test]
fn pack_rules_buff_slug_collectors_cover_triggers_terrains_and_immunities() {
    let mut rules = (*reference_pack().rules).clone();
    rules.equipments.insert(
        "test_eq".to_owned(),
        EquipmentSpec {
            card: None,
            economy: None,
            filter: None,
            deferred: false,
            effects: vec![
                parse_effect(
                    r#"{"type":"buff_trigger","trigger":"on_hit","target":"enemies","buff":{"slug":"emp_hit","duration":4,"debuff":true,"disable_technology":true},"spawn_terrain":{"kind":"acid","radius":10,"life_time":15,"buff":{"slug":"acid_pool","duration":1,"debuff":true}}}"#,
                ),
                parse_effect(
                    r#"{"type":"buff_immunity","ignore_buff_slugs":["ignored_extra"]}"#,
                ),
            ],
        },
    );
    let all = rules.collect_all_buff_slugs();
    assert!(all.contains("emp_hit"));
    assert!(all.contains("acid_pool"));
    assert!(all.contains("ignored_extra"));
    let emp = rules.collect_emp_buff_slugs();
    assert!(emp.contains("emp_hit"));
    assert!(!emp.contains("acid_pool"));
}

fn validate_terrain_power_json(
    dep: BattleSkillDeploymentSpec,
    json: serde_json::Value,
) -> Result<(), String> {
    let power = TacticSpec {
        cooldown: TacticCooldownSpec {
            initial: 0,
            spent: 1,
        },
        card: None,
        deployment: Some(dep),
        effect: serde_json::from_value(json).unwrap(),
    };
    power.validate(&BTreeMap::new(), "zone")
}

#[test]
fn terrain_power_validates_counts_clocks_and_ignition() {
    let line_dep = BattleSkillDeploymentSpec {
        positions: 2,
        shape: BattleSkillShapeSpec::Line {
            width: 30,
            length: 105,
        },
        map_rule: BattleSkillMapRuleSpec::Overlap,
        tower_exclusion_radius: None,
    };
    let valid = serde_json::json!({
        "category":"terrain", "kind":"oil", "count":MAX_POWER_SUB_EFFECT_COUNT,
        "start_time":0, "fire_life_time":1, "rounds":2
    });
    validate_terrain_power_json(line_dep, valid.clone()).unwrap();

    // Representable sub-tick positive fire_life_time is accepted; sub-quantum 1e-12 is rejected (33-B).
    let mut sub_tick = valid.clone();
    sub_tick["fire_life_time"] = serde_json::json!(1e-6);
    validate_terrain_power_json(line_dep, sub_tick).unwrap();
    let mut sub_quantum = valid.clone();
    sub_quantum["fire_life_time"] = serde_json::json!(1e-12);
    assert!(
        validate_terrain_power_json(line_dep, sub_quantum)
            .unwrap_err()
            .contains("fire_life_time")
    );

    for (field, value) in [
        ("count", 0),
        ("count", MAX_POWER_SUB_EFFECT_COUNT + 1),
        ("rounds", 0),
        ("fire_life_time", 0),
    ] {
        let mut bad = valid.clone();
        bad[field] = value.into();
        assert!(
            validate_terrain_power_json(line_dep, bad)
                .unwrap_err()
                .contains(field)
        );
    }
    for field in [
        "start_time",
        "move_speed",
        "move_time",
        "interval",
        "life_time",
        "fire_life_time",
    ] {
        for value in [-0.01, 1e20] {
            let mut bad = valid.clone();
            bad[field] = value.into();
            assert!(
                validate_terrain_power_json(line_dep, bad)
                    .unwrap_err()
                    .contains(field)
            );
        }
    }
    let mut bad = valid;
    bad["buff"] = serde_json::json!({"slug":"slow","duration":-1});
    assert!(validate_terrain_power_json(line_dep, bad).is_err());
}

#[test]
fn terrain_power_enforces_cross_round_scope_and_burning_derivation() {
    let line_dep = BattleSkillDeploymentSpec {
        positions: 2,
        shape: BattleSkillShapeSpec::Line {
            width: 30,
            length: 105,
        },
        map_rule: BattleSkillMapRuleSpec::Overlap,
        tower_exclusion_radius: None,
    };
    let circle_dep = BattleSkillDeploymentSpec {
        positions: 1,
        shape: BattleSkillShapeSpec::Circle { radius: 30 },
        map_rule: BattleSkillMapRuleSpec::Overlap,
        tower_exclusion_radius: None,
    };
    let oil_2 = serde_json::json!({
        "category":"terrain", "kind":"oil", "count":4, "start_time":0, "fire_life_time":1, "rounds":2
    });
    let mut oil_1 = oil_2.clone();
    oil_1["rounds"] = serde_json::json!(1);
    validate_terrain_power_json(circle_dep, oil_1).unwrap();
    assert!(
        validate_terrain_power_json(circle_dep, oil_2.clone())
            .unwrap_err()
            .contains("line deployment")
    );
    let mut oil_3 = oil_2;
    oil_3["rounds"] = serde_json::json!(3);
    assert!(
        validate_terrain_power_json(line_dep, oil_3)
            .unwrap_err()
            .contains("rounds")
    );
    for kind in ["fire", "fog", "acid", "sandstorm"] {
        let mut non_oil = serde_json::json!({
            "category":"terrain", "kind":kind, "count":1, "start_time":0, "rounds":2
        });
        assert!(
            validate_terrain_power_json(line_dep, non_oil.clone())
                .unwrap_err()
                .contains("rounds > 1")
        );
        non_oil["rounds"] = serde_json::json!(1);
        validate_terrain_power_json(line_dep, non_oil).unwrap();
    }

    let oil = TerrainSpec::validate_and_compile(
        "oil",
        TerrainKind::Oil,
        30.0,
        None,
        Some(35.0),
        2,
        2,
        0.0,
        None,
    )
    .unwrap();
    let fire = oil.burning().expect("oil produces burning fire");
    assert_eq!(
        (fire.kind, fire.radius_q32, fire.life_time_q32, fire.rounds),
        (TerrainKind::Fire, oil.radius_q32, oil.fire_life_time_q32, 2)
    );
    assert!(fire.burning().is_none());
}

#[test]
fn semantic_bindings_collect_multiple_standing_powers_without_overwrite() {
    let mut rules = (*reference_pack().rules).clone();
    let shield_base = rules.tactics["shield_drop"].clone();
    let oil_base = rules.tactics["oil_drop"].clone();
    rules.tactics.insert("zz_shield".to_owned(), shield_base);
    rules.tactics.insert("zz_oil".to_owned(), oil_base);
    // Single-round circle oil is NOT a recoverable standing oil power.
    rules.tactics.insert(
        "zz_single_oil".to_owned(),
        crate::testing::decode_rule(
            r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":20},"map_rule":"overlap"},"effect":{"category":"terrain","kind":"oil","count":1,"rounds":1,"start_time":0,"fire_life_time":5}}"#,
        )
        .unwrap(),
    );
    rules.validate().unwrap();
    let ids = ResolvedIds::resolve(&rules, None).unwrap();
    let bindings = derive_semantic_bindings(&rules, &ids);
    assert!(
        bindings
            .standing_shield_skills
            .contains(&ids.tactics["shield_drop"])
            && bindings
                .standing_shield_skills
                .contains(&ids.tactics["zz_shield"])
    );
    assert!(
        bindings
            .standing_oil_skills
            .contains(&ids.tactics["oil_drop"])
            && bindings
                .standing_oil_skills
                .contains(&ids.tactics["zz_oil"])
    );
    assert!(
        !bindings
            .standing_oil_skills
            .contains(&ids.tactics["zz_single_oil"])
    );
}

#[test]
fn power_spec_validation_enforces_bounds_fail_closed() {
    let parse_power = |json: &str| -> TacticSpec {
        crate::testing::decode_rule(json).unwrap_or_else(|e| panic!("failed to parse {json}: {e}"))
    };
    let validate_power = |spec: &TacticSpec| -> std::result::Result<(), String> {
        spec.validate(&BTreeMap::new(), "test_power")
    };
    let valid = [
        r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":30},"map_rule":"overlap"},"effect":{"category":"damage","damage":1000,"count":1,"start_time":2,"move_speed":200,"move_time":1}}"#,
        r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":2,"shape":{"type":"line","width":25,"length":100},"map_rule":"overlap"},"effect":{"category":"damage","damage":500,"count":3,"start_time":1,"interval":0.5,"crosses_shields":true,"direct_hit":true}}"#,
        r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"random_circle","outer_radius":60,"radius":20},"map_rule":"overlap"},"effect":{"category":"damage","damage":400,"count":5,"start_time":1,"interval":0.2}}"#,
        r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":40},"map_rule":"overlap"},"effect":{"category":"buff","shield_damage":5000,"start_time":1.5,"buff":{"slug":"emp_zone","duration":5,"debuff":true,"disable_technology":true}}}"#,
        r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":70},"map_rule":"overlap"},"effect":{"category":"shield","energy":40000,"start_time":1,"move_speed":300,"move_time":1}}"#,
    ];
    for json in valid {
        let spec = parse_power(json);
        validate_power(&spec).unwrap_or_else(|e| panic!("should accept {json}: {e}"));
    }

    let invalid = [
        // Non-positive or excessive damage / count / energy.
        r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":30},"map_rule":"overlap"},"effect":{"category":"damage","damage":0,"count":1,"start_time":1}}"#,
        r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":30},"map_rule":"overlap"},"effect":{"category":"damage","damage":100,"count":0,"start_time":1}}"#,
        r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":30},"map_rule":"overlap"},"effect":{"category":"damage","damage":100,"count":1025,"start_time":1}}"#,
        r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":70},"map_rule":"overlap"},"effect":{"category":"shield","energy":0,"start_time":1}}"#,
        // Negative timing or shield_damage.
        r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":30},"map_rule":"overlap"},"effect":{"category":"damage","damage":100,"count":1,"start_time":-0.5}}"#,
        r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":30},"map_rule":"overlap"},"effect":{"category":"damage","damage":100,"count":1,"start_time":1,"move_speed":-1}}"#,
        r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":30},"map_rule":"overlap"},"effect":{"category":"damage","damage":100,"count":1,"start_time":1,"interval":-0.1}}"#,
        r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":30},"map_rule":"overlap"},"effect":{"category":"buff","shield_damage":-1,"start_time":1,"buff":{"slug":"emp_zone","duration":5,"debuff":true}}}"#,
        // Invalid deployment shape dimensions & position counts.
        r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":0,"shape":{"type":"circle","radius":30},"map_rule":"overlap"},"effect":{"category":"damage","damage":100,"count":1,"start_time":1}}"#,
        r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":0},"map_rule":"overlap"},"effect":{"category":"damage","damage":100,"count":1,"start_time":1}}"#,
        r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"random_circle","outer_radius":20,"radius":30},"map_rule":"overlap"},"effect":{"category":"damage","damage":100,"count":1,"start_time":1}}"#,
        r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"random_circle","outer_radius":30,"radius":30},"map_rule":"overlap"},"effect":{"category":"damage","damage":100,"count":1,"start_time":1}}"#,
        r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":2,"shape":{"type":"line","width":0,"length":100},"map_rule":"overlap"},"effect":{"category":"damage","damage":100,"count":1,"start_time":1}}"#,
        r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":2,"shape":{"type":"line","width":20,"length":0},"map_rule":"overlap"},"effect":{"category":"damage","damage":100,"count":1,"start_time":1}}"#,
    ];
    for json in invalid {
        let spec = parse_power(json);
        assert!(
            validate_power(&spec).is_err(),
            "should reject invalid power {json}"
        );
    }
}

fn burrow_movement_template() -> crate::behaviors::MovementBehaviorTemplateSpec {
    let tpl: crate::behaviors::MovementBehaviorTemplateSpec =
        crate::testing::decode_rule(crate::testing::BURROW_TEMPLATE_JSON)
            .expect("burrow template JSON");
    tpl.validate("burrow").expect("burrow template validates");
    tpl
}

#[test]
fn unit_locomotion_inline_roundtrips_and_derives_exports() {
    let empty = BTreeMap::new();
    let minimal_inline = r#"{"initial":"idle","states":{"idle":{},"entering":{"phase":"transitioning","overlays":[{"type":"lock_agent"},{"type":"suspend_skills"}],"on_enter":[{"kind":"start_timer","duration":0.5},{"kind":"emit_event","event":"enter_start"}]},"active":{"phase":"active","export_states":["active"],"overlays":[{"type":"suppress_main_attack"}]},"exiting":{"phase":"transitioning","overlays":[{"type":"lock_agent"},{"type":"suspend_skills"}],"on_enter":[{"kind":"start_timer","duration":1},{"kind":"emit_event","event":"exit_start"}]}},"transitions":[{"from":"idle","on":"enter_moving","to":"entering"},{"from":"entering","on":"timer_complete","actions":[{"kind":"emit_event","event":"enter_finish"}],"to":"active"},{"from":"active","on":"leave_moving","to":"exiting"},{"from":"exiting","on":"timer_complete","actions":[{"kind":"emit_event","event":"exit_finish"}],"to":"idle"}]}"#;
    let custom_inline = r#"{"initial":"grounded","states":{"grounded":{},"leaping":{"phase":"transitioning","on_enter":[{"kind":"start_timer","duration":0.5},{"kind":"emit_event","event":"jump_start"}]},"airborne":{"phase":"active","export_states":["airborne","jump_layer"],"overlays":[{"type":"rvo_channel","channel":{"kind":"subterranean"}},{"type":"visibility","visibility":"hide"}]},"landing_hidden":{"phase":"transitioning","export_states":["jump_layer"],"overlays":[{"type":"rvo_channel","channel":{"kind":"subterranean"}},{"type":"visibility","visibility":"hide"}],"on_enter":[{"kind":"start_timer","duration":1,"milestone":0.5},{"kind":"emit_event","event":"land_start"}]},"landing_visible":{"phase":"transitioning","export_states":["jump_layer"],"overlays":[{"type":"rvo_channel","channel":{"kind":"subterranean"}}]}},"transitions":[{"from":"grounded","on":"enter_moving","to":"leaping"},{"from":"leaping","on":"timer_complete","actions":[{"kind":"emit_event","event":"jump_airborne"}],"to":"airborne"},{"from":"airborne","on":"leave_moving","to":"landing_hidden"},{"from":"landing_hidden","on":"timer_milestone","to":"landing_visible"},{"from":["landing_hidden","landing_visible"],"on":"timer_complete","actions":[{"kind":"emit_event","event":"land_finish"}],"to":"grounded"},{"from":["landing_hidden","landing_visible"],"on":"death","actions":[{"kind":"emit_event","event":"land_finish"}],"to":"grounded"},{"from":"airborne","on":"fight_exit","actions":[{"kind":"keep_agent_locked"}],"to":"grounded"},{"from":"grounded","on":"idle_to_attack","mode":"pass_through","to":"grounded"}],"exposed_actions":{"scale_windup":{"op":"scale_active_timer","allowed_on_event":"jump_start"},"scale_landing":{"op":"scale_active_timer","allowed_on_event":"land_start"}},"arrival":{"exit_range":20,"check_lock_under_waypoint":true},"combat":{"idle_touch_radius_multiplier":6,"reaches_hidden_non_stealth":true,"waypoint_immediate_research":true,"defer_fight_end_drain":true}}"#;
    let enter_only_inline = r#"{"initial":"ready","states":{"ready":{},"charging":{"phase":"transitioning","overlays":[{"type":"lock_agent"}],"on_enter":[{"kind":"start_timer","duration":0.25}]},"dashing":{"phase":"active","overlays":[{"type":"rvo_channel","channel":{"kind":"isolated","channel":"phase_walk"}},{"type":"visibility","visibility":"stealth"}]}},"transitions":[{"from":"ready","on":"enter_moving","to":"charging"},{"from":"charging","on":"timer_complete","to":"dashing"},{"from":"dashing","on":"leave_moving","to":"ready"}]}"#;

    for raw in [minimal_inline, custom_inline, enter_only_inline] {
        let spec: UnitLocomotionSpec = crate::testing::decode_rule(raw).unwrap();
        let _ = spec.resolve("test_unit", &empty).unwrap();
        assert_eq!(
            crate::testing::decode_rule::<UnitLocomotionSpec>(
                &serde_json::to_string(&spec).unwrap()
            )
            .unwrap(),
            spec
        );
    }

    let minimal = crate::testing::decode_rule::<UnitLocomotionSpec>(minimal_inline)
        .unwrap()
        .resolve("u", &empty)
        .unwrap();
    assert!(
        !minimal.is_subterranean()
            && minimal.enter_scale_pair().is_none()
            && minimal.exit_scale_pair().is_none()
    );
    assert_eq!(
        (
            minimal.enter_start_event(),
            minimal.enter_finish_event(),
            minimal.exit_start_event(),
            minimal.exit_finish_event()
        ),
        (
            Some("enter_start"),
            Some("enter_finish"),
            Some("exit_start"),
            Some("exit_finish")
        )
    );

    let custom = crate::testing::decode_rule::<UnitLocomotionSpec>(custom_inline)
        .unwrap()
        .resolve("u", &empty)
        .unwrap();
    assert_eq!(
        custom.enter_scale_pair(),
        Some(("jump_start", "scale_windup"))
    );
    assert_eq!(
        custom.exit_scale_pair(),
        Some(("land_start", "scale_landing"))
    );
    assert_eq!(
        custom.start_event_state_values(true),
        vec![("airborne", false), ("jump_layer", true)]
    );

    let enter_only = crate::testing::decode_rule::<UnitLocomotionSpec>(enter_only_inline)
        .unwrap()
        .resolve("u", &empty)
        .unwrap();
    assert_eq!(
        (enter_only.enter_duration(), enter_only.exit_duration()),
        (Some(0.25), None)
    );
}

#[test]
fn unit_locomotion_burrow_template_roundtrips_and_derives_exports() {
    let templates = BTreeMap::from([(
        "burrow".to_owned(),
        crate::behaviors::BehaviorTemplate::from(burrow_movement_template()),
    )]);
    let tpl_call: UnitLocomotionSpec = crate::testing::decode_rule(
        r#"{"template":"burrow","params":{"enter":1,"exit":1.5,"exit_keep":1,"attack_range":30}}"#,
    )
    .unwrap();
    assert_eq!(
        crate::testing::decode_rule::<UnitLocomotionSpec>(
            &serde_json::to_string(&tpl_call).unwrap()
        )
        .unwrap(),
        tpl_call
    );
    let compiled = tpl_call.resolve("test_unit", &templates).unwrap();
    assert!(compiled.is_subterranean() && compiled.idle_to_attack_pass_through());
    assert_eq!(
        (
            compiled.enter_duration(),
            compiled.exit_duration(),
            compiled.exit_reveal_at()
        ),
        (Some(1.0), Some(1.5), Some(1.0))
    );
    assert_eq!(
        (
            compiled.enter_start_event(),
            compiled.enter_finish_event(),
            compiled.exit_start_event(),
            compiled.exit_finish_event()
        ),
        (
            Some("burrow_start"),
            Some("burrow_finish"),
            Some("emerge_start"),
            Some("emerge_finish")
        )
    );
    assert_eq!(
        (compiled.enter_scale_pair(), compiled.exit_scale_pair()),
        (None, Some(("emerge_start", "scale_transition_time")))
    );
    assert_eq!(
        (
            compiled.finish_event_state_values(false),
            compiled.finish_event_state_values(true)
        ),
        (vec![("underground", true)], vec![("underground", false)])
    );
}

#[test]
fn unit_locomotion_rejects_legacy_unknown_fields_and_cross_kind_templates() {
    for raw in [
        r#"{"kind":"burrow","enter":1,"exit":1.5,"exit_keep":1,"attack_range":30}"#,
        r#"{"kind":"transition","enter":0.5,"exit":1.0}"#,
        r#"{"template":"burrow","initial":"a","states":{"a":{}}}"#,
        r#"{"template":"burrow","params":{},"extra":1}"#,
        r#"{"initial":"a","states":{"a":{}},"extra":true}"#,
        r#"{"initial":"a","states":{"a":{"overlays":[{"type":"rvo_channel","channel":{"kind":"subterranean","extra":1}}]}}}"#,
        r#"{"initial":"a","states":{"a":{"overlays":[{"type":"rvo_channel","channel":{"kind":"isolated","channel":"a","extra":1}}]}}}"#,
        r#"{"initial":"a","states":{"a":{}},"combat":{"unknown_flag":true}}"#,
    ] {
        assert!(
            crate::testing::decode_rule::<UnitLocomotionSpec>(raw).is_err(),
            "reject {raw}"
        );
    }

    assert!(
        crate::testing::decode_rule::<crate::behaviors::MovementBehaviorTemplateSpec>(
            r#"{"initial":"a","states":{"a":{}}}"#
        )
        .is_err()
    );
    assert!(
        crate::testing::decode_rule::<crate::behaviors::MovementBehaviorTemplateSpec>(
            r#"{"kind":"skill","initial":"a","states":{"a":{}}}"#
        )
        .unwrap()
        .validate("bad_kind")
        .is_err()
    );
    assert!(
        crate::testing::decode_rule::<crate::behaviors::BehaviorTemplateSpec>(
            r#"{"kind":"movement","initial":"a","states":{"a":{}},"transitions":[]}"#
        )
        .unwrap()
        .validate("bad_skill")
        .is_err()
    );
    assert!(
        crate::testing::decode_rule::<crate::behaviors::BehaviorTemplate>(
            r#"{"kind":"bogus","initial":"a","states":{"a":{}},"transitions":[]}"#
        )
        .is_err()
    );

    let skill_tpl: crate::behaviors::BehaviorTemplate =
        crate::testing::decode_rule(r#"{"initial":"a","states":{"a":{}},"transitions":[]}"#)
            .unwrap();
    assert!(skill_tpl.as_skill().is_some());
    let mixed = BTreeMap::from([
        (
            "burrow".to_owned(),
            crate::behaviors::BehaviorTemplate::from(burrow_movement_template()),
        ),
        ("stance".to_owned(), skill_tpl),
    ]);
    assert!(
        crate::testing::decode_rule::<UnitLocomotionSpec>(r#"{"template":"stance","params":{}}"#)
            .unwrap()
            .resolve("u", &mixed)
            .unwrap_err()
            .contains("has kind \"skill\"")
    );
    assert!(
        crate::testing::decode_rule::<crate::behaviors::BehaviorEffect>(
            r#"{"template":"burrow","params":{}}"#
        )
        .unwrap()
        .compile("e", &mixed)
        .unwrap_err()
        .contains("has kind \"movement\"")
    );

    for bad_call in [
        r#"{"template":"nonexistent","params":{}}"#,
        r#"{"template":"burrow","params":{"enter":1,"exit":1.5,"exit_keep":1}}"#,
        r#"{"template":"burrow","params":{"enter":1,"exit":1.5,"exit_keep":1,"attack_range":30,"extra":1}}"#,
        r#"{"template":"burrow","params":{"enter":true,"exit":1.5,"exit_keep":1,"attack_range":30}}"#,
        r#"{"template":"burrow","params":{"enter":1,"exit":1.5,"exit_keep":2.0,"attack_range":30}}"#,
        r#"{"template":"burrow","params":{"enter":0.3333,"exit":1.5,"exit_keep":1,"attack_range":30}}"#,
    ] {
        let call: UnitLocomotionSpec = crate::testing::decode_rule(bad_call).unwrap();
        assert!(call.resolve("u", &mixed).is_err(), "reject {bad_call}");
    }
}

#[test]
fn unit_locomotion_rejects_malformed_movement_state_machines() {
    let empty = BTreeMap::new();
    for raw in [
        r#"{"initial":"idle","states":{"idle":{}},"transitions":[]}"#,
        r#"{"initial":"a","states":{"a":{"phase":"active"}},"transitions":[]}"#,
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"}]}"#,
        r#"{"initial":"idle","states":{"idle":{},"rest2":{},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"rest2"}]}"#,
        r#"{"initial":"idle","states":{"idle":{"overlays":[{"type":"lock_agent"}]},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active","overlays":[{"type":"lock_agent"}]}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active","overlays":[{"type":"suspend_skills"}]}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        r#"{"initial":"idle","states":{"idle":{},"t":{"phase":"transitioning","overlays":[{"type":"suppress_main_attack"}],"on_enter":[{"kind":"start_timer","duration":0.5}]},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"t"},{"from":"t","on":"timer_complete","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        r#"{"initial":"idle","states":{"idle":{},"t":{"phase":"transitioning","on_enter":[{"kind":"start_timer","duration":0.5}]},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"t"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        r#"{"initial":"idle","states":{"idle":{},"t":{"phase":"transitioning","on_enter":[{"kind":"start_timer","duration":0.5,"milestone":0.25}]},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"t"},{"from":"t","on":"timer_complete","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        r#"{"initial":"idle","states":{"idle":{},"t":{"phase":"transitioning","on_enter":[{"kind":"start_timer","duration":0.5,"milestone":0.75}]},"m":{"phase":"transitioning"},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"t"},{"from":"t","on":"timer_milestone","to":"m"},{"from":["t","m"],"on":"timer_complete","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        r#"{"initial":"idle","states":{"idle":{},"t":{"phase":"transitioning","on_enter":[{"kind":"start_timer","duration":0.5,"milestone":0.25}]},"m":{"phase":"transitioning"},"act":{"phase":"active"},"act2":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"t"},{"from":"t","on":"timer_milestone","to":"m"},{"from":"t","on":"timer_complete","to":"act"},{"from":"m","on":"timer_complete","to":"act2"},{"from":["act","act2"],"on":"leave_moving","to":"idle"}]}"#,
        r#"{"initial":"idle","states":{"idle":{},"t":{"phase":"transitioning","on_enter":[{"kind":"start_timer","duration":0.5,"milestone":0.25}]},"m":{"phase":"transitioning"},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"t"},{"from":"t","on":"timer_milestone","actions":[{"kind":"emit_event","event":"mid"}],"to":"m"},{"from":["t","m"],"on":"timer_complete","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        r#"{"initial":"idle","states":{"idle":{},"t":{"phase":"transitioning","on_enter":[{"kind":"start_timer","duration":0.5,"milestone":0.25}]},"m":{"phase":"transitioning","on_enter":[{"kind":"emit_event","event":"mid"}]},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"t"},{"from":"t","on":"timer_milestone","to":"m"},{"from":["t","m"],"on":"timer_complete","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"},{"from":"act","on":"death","to":"idle"}]}"#,
        r#"{"initial":"idle","states":{"idle":{},"t":{"phase":"transitioning","on_enter":[{"kind":"start_timer","duration":0.5}]},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"t"},{"from":"t","on":"timer_complete","to":"act"},{"from":"t","on":"fight_exit","to":"idle"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"},{"from":"act","on":"fight_exit","actions":[{"kind":"emit_event","event":"bye"}],"to":"idle"}]}"#,
        r#"{"initial":"idle","states":{"idle":{},"t":{"phase":"transitioning","on_enter":[{"kind":"start_timer","duration":0.3333}]},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"t"},{"from":"t","on":"timer_complete","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        r#"{"initial":"idle","states":{"idle":{},"t":{"phase":"transitioning","on_enter":[{"kind":"start_timer","duration":0}]},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"t"},{"from":"t","on":"timer_complete","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        r#"{"initial":"idle","states":{"idle":{},"t":{"phase":"transitioning","on_enter":[{"kind":"emit_event","event":"early"},{"kind":"start_timer","duration":0.5}]},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"t"},{"from":"t","on":"timer_complete","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}],"exposed_actions":{"scale":{"op":"scale_active_timer","allowed_on_event":"early"}}}"#,
        r#"{"initial":"idle","states":{"idle":{},"t":{"phase":"transitioning","on_enter":[{"kind":"start_timer","duration":0.5}]},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"t"},{"from":"t","on":"timer_complete","actions":[{"kind":"emit_event","event":"done"}],"to":"act"},{"from":"act","on":"leave_moving","to":"idle"}],"exposed_actions":{"scale":{"op":"scale_active_timer","allowed_on_event":"done"}}}"#,
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}],"combat":{"defer_fight_end_drain":true}}"#,
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active","overlays":[{"type":"rvo_channel","channel":{"kind":"isolated","channel":"Bad Channel!"}}]}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}],"arrival":{"exit_range":0}}"#,
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}],"arrival":{"check_lock_under_waypoint":true}}"#,
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}],"combat":{"idle_touch_radius_multiplier":1}}"#,
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}],"combat":{"idle_touch_radius_multiplier":101}}"#,
        r#"{"initial":"idle","states":{"idle":{},"t":{"phase":"transitioning","on_enter":[{"kind":"start_timer","duration":{"param":"d"}}]},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"t"},{"from":"t","on":"timer_complete","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
    ] {
        let spec: UnitLocomotionSpec = crate::testing::decode_rule(raw).unwrap();
        assert!(spec.resolve("u", &empty).is_err(), "reject {raw}");
    }
}

#[test]
fn unit_locomotion_post_milestone_metadata_and_cross_field_range_validation() {
    let empty = BTreeMap::new();
    let spec: UnitLocomotionSpec = crate::testing::decode_rule(
        r#"{"initial":"idle","states":{"idle":{},"enter_a":{"phase":"transitioning","on_enter":[{"kind":"start_timer","duration":0.5,"milestone":0.25},{"kind":"emit_event","event":"enter_go"}]},"enter_b":{"phase":"transitioning"},"act":{"phase":"active","overlays":[{"type":"visibility","visibility":"hide"}]},"exit_a":{"phase":"transitioning","overlays":[{"type":"visibility","visibility":"hide"}],"on_enter":[{"kind":"start_timer","duration":1,"milestone":0.4},{"kind":"emit_event","event":"exit_go"}]},"exit_b":{"phase":"transitioning","overlays":[{"type":"visibility","visibility":"stealth"}]}},"transitions":[{"from":"idle","on":"enter_moving","actions":[{"kind":"emit_event","event":"edge_enter"}],"to":"enter_a"},{"from":"enter_a","on":"timer_milestone","to":"enter_b"},{"from":"enter_a","on":"timer_complete","to":"act"},{"from":"enter_b","on":"timer_complete","actions":[{"kind":"emit_event","event":"entered"}],"to":"act"},{"from":"act","on":"leave_moving","to":"exit_a"},{"from":"exit_a","on":"timer_milestone","to":"exit_b"},{"from":"exit_a","on":"timer_complete","to":"idle"},{"from":"exit_b","on":"timer_complete","actions":[{"kind":"emit_event","event":"exited"}],"to":"idle"}],"exposed_actions":{"scale_enter":{"op":"scale_active_timer","allowed_on_event":"enter_go"},"scale_exit":{"op":"scale_active_timer","allowed_on_event":"exit_go"}}}"#,
    )
    .unwrap();
    let compiled = spec.resolve("u", &empty).unwrap();
    assert_eq!(
        compiled.enter_scale_pair(),
        Some(("enter_go", "scale_enter"))
    );
    assert_eq!(compiled.exit_scale_pair(), Some(("exit_go", "scale_exit")));
    assert_eq!(compiled.enter_finish_event(), Some("entered"));
    assert_eq!(compiled.exit_finish_event(), Some("exited"));
    assert_eq!(compiled.exit_reveal_at(), Some(0.4));

    // Cross-field PackRules::validate checks: exit_range <= min_range and self-searching reach.
    let mut rules = (*reference_pack().rules).clone();
    rules
        .units
        .get_mut("brawler")
        .unwrap()
        .skill_slots
        .get_mut("main")
        .unwrap()
        .skill
        .as_mut()
        .unwrap()
        .min_range = 15.0;
    for bad_exit in [10.0, 15.0] {
        rules.units.get_mut("brawler").unwrap().locomotion = Some(
            crate::testing::decode_rule(&format!(
                r#"{{"initial":"idle","states":{{"idle":{{}},"act":{{"phase":"active"}}}},"transitions":[{{"from":"idle","on":"enter_moving","to":"act"}},{{"from":"act","on":"leave_moving","to":"idle"}}],"arrival":{{"exit_range":{bad_exit}}}}}"#
            ))
            .unwrap(),
        );
        assert!(rules.validate().unwrap_err().contains("min_range"));
    }

    let mut mech_rules = (*reference_pack().rules).clone();
    let mb = mech_rules.units.get_mut("brawler").unwrap();
    mb.mech_search = true;
    let main_slot = mb.skill_slots.get_mut("main").unwrap();
    main_slot.topology.layout = crate::skills::WeaponLayout::Group;
    main_slot.topology.per_skill = Some(1);
    main_slot.topology.fusillade = Some(true);
    main_slot.topology.allow_same_target = Some(true);
    for (range, min_range, arrival) in [
        (20.0, 19.5, r#","arrival":{"exit_range":20}"#),
        (1.0, 0.0, r#","arrival":{"exit_range":20}"#),
        (16.3, 15.3, ""),
    ] {
        let mb = mech_rules.units.get_mut("brawler").unwrap();
        let t = mb
            .skill_slots
            .get_mut("main")
            .unwrap()
            .skill
            .as_mut()
            .unwrap();
        (t.range, t.min_range) = (range, min_range);
        mb.locomotion = Some(
            crate::testing::decode_rule(&format!(
                r#"{{"initial":"idle","states":{{"idle":{{}},"act":{{"phase":"active"}}}},"transitions":[{{"from":"idle","on":"enter_moving","to":"act"}},{{"from":"act","on":"leave_moving","to":"idle"}}]{arrival}}}"#
            ))
            .unwrap(),
        );
        assert!(
            mech_rules
                .validate()
                .unwrap_err()
                .contains("self-searching reach")
        );
    }
}

#[test]
fn production_source_ids_avoid_cross_source_collisions_and_reject_pinned_conflicts() {
    let mut rules = (*reference_pack().rules).clone();
    let prod_effect: Effect = crate::testing::decode_rule(
        r#"{"type":"production","trigger":"periodic","spec":{"unit":"trooper","level":1,"max_batch":1,"max_alive":1,"per_time":1,"interval":5,"appear":"immediate"}}"#,
    )
    .unwrap();
    let gate_slot = |order: i32| -> crate::skills::SkillSlotSpec {
        crate::testing::decode_rule(&format!(
            r#"{{"order":{order},"unlock":{{"tech":"prod_tech"}},"scheduling":"transient_preemptive","mounts":[],"targets":"none","range":50,"attack_half_angle":360,"lock_target":false,"quick_switch_target":false,"timing":{{"prepare":0.2}},"delivery":{{"type":"gate_production","line":{{"unit":"trooper","level":1,"max_batch":1,"max_alive":1,"per_time":1,"interval":5,"appear":0.2,"frame":"parent_body","offsets":[{{"x":0,"y":15}}]}}}}}}"#
        ))
        .unwrap()
    };

    let guardian = rules.units.get_mut("guardian").unwrap();
    guardian.technologies.insert(
        "prod_tech".into(),
        TechSpec {
            supply: 200,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: vec![prod_effect.clone()],
        },
    );
    guardian.skill_slots.insert("gate_a".into(), gate_slot(10));
    guardian.skill_slots.insert("gate_b".into(), gate_slot(20));
    rules.equipments.insert(
        "prod_equip".into(),
        EquipmentSpec {
            card: None,
            economy: None,
            filter: None,
            deferred: false,
            effects: vec![prod_effect],
        },
    );

    // Without native_ids: all four actual production sources receive distinct source_ids.
    let ids = ResolvedIds::resolve(&rules, None).unwrap();
    let all_ids = [
        ids.technology_id("guardian", "prod_tech").unwrap(),
        ids.equipments["prod_equip"],
        ids.skill_production_source_id("guardian", "gate_a")
            .unwrap(),
        ids.skill_production_source_id("guardian", "gate_b")
            .unwrap(),
    ];
    let unique: std::collections::BTreeSet<i32> = all_ids.iter().copied().collect();
    assert_eq!(
        unique.len(),
        4,
        "expected 4 distinct production source_ids: {all_ids:?}"
    );

    // With explicit native_ids conflict between producing tech and producing equipment: fails closed.
    let mut native = NativeIds::default();
    native
        .technologies
        .entry("guardian".into())
        .or_default()
        .insert("prod_tech".into(), 777);
    native.equipments.insert("prod_equip".into(), 777);
    let err = ResolvedIds::resolve(&rules, Some(&native)).unwrap_err();
    assert!(err.contains("production source_id conflict"), "{err}");

    // With explicit native_ids conflict between gate_a and gate_b: fails closed.
    native.equipments.insert("prod_equip".into(), 778);
    native
        .skill_production_sources
        .entry("guardian".into())
        .or_default()
        .insert("gate_a".into(), 779);
    native
        .skill_production_sources
        .entry("guardian".into())
        .or_default()
        .insert("gate_b".into(), 779);
    let err = ResolvedIds::resolve(&rules, Some(&native)).unwrap_err();
    assert!(err.contains("production source_id conflict"), "{err}");
}

#[test]
fn production_rebirth_schema_cleanup_and_unit_max_level_bounds() {
    // 36-F: ProductionSpec rejects ignored `start_time` and `inherit_technology`.
    for bad in [
        r#"{"trigger":"periodic","spec":{"unit":"trooper","level":1,"max_batch":1,"max_alive":1,"per_time":1,"appear":"immediate","start_time":2,"interval":5}}"#,
        r#"{"trigger":"periodic","spec":{"unit":"trooper","level":1,"max_batch":1,"max_alive":1,"per_time":1,"appear":"immediate","inherit_technology":true,"interval":5}}"#,
    ] {
        assert!(crate::testing::decode_rule::<ProductionEffect>(bad).is_err());
    }
    // Battlefield support power retains `start_time`.
    let support: TacticSpec = crate::testing::decode_rule(
        r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":20},"map_rule":"overlap"},"effect":{"category":"support","unit":"trooper","max_count":4,"per_time":1,"appear":"immediate","start_time":3,"create_interval":0.5}}"#,
    )
    .unwrap();
    let rules = (*crate::testing::sandbox_pack().rules).clone();
    support.validate(&rules.units, "support_power").unwrap();

    // 36-I & 36-J: RebirthEffect rejects `unit`/`unit_count`, RebirthFollowSpec rejects `follow_rotate_rate`.
    let ok_rebirth: RebirthEffect =
        crate::testing::decode_rule(r#"{"count":1,"cost_time":3,"rebirthing_time":1.5}"#).unwrap();
    ok_rebirth.validate("rebirth").unwrap();
    for bad in [
        r#"{"unit":"guardian","count":1,"cost_time":3,"rebirthing_time":1.5}"#,
        r#"{"unit_count":1,"count":1,"cost_time":3,"rebirthing_time":1.5}"#,
        r#"{"count":1,"cost_time":3,"rebirthing_time":1.5,"follow":{"follow_rate":0.04,"follow_rotate_rate":0.1,"follow_start_offset_range":[5,5,5],"interval_from_center_z":10,"interval_x":5,"interval_z":5,"per_r":0.04,"random_offset_range":[5,5,5],"speed_in_transfer":40,"transfer_distance_min":50}}"#,
    ] {
        assert!(crate::testing::decode_rule::<RebirthEffect>(bad).is_err());
    }

    // 36-I: UnitSpec.max_level >= 1; fixed production level allows 1 or < product.max_level (and "parent").
    let mut bad_unit = rules.clone();
    bad_unit.units.get_mut("trooper").unwrap().max_level = 0;
    assert!(bad_unit.validate().unwrap_err().contains("max_level"));

    let check_prod = |max_level: u32, level_json: &str| {
        let mut r = rules.clone();
        r.units.get_mut("trooper").unwrap().max_level = max_level;
        r.units.get_mut("guardian").unwrap().technologies.insert(
            "maker".into(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![
                    crate::testing::decode_rule(&format!(
                        r#"{{"type":"production","trigger":"periodic","spec":{{"unit":"trooper","level":{level_json},"max_batch":1,"max_alive":1,"per_time":1,"appear":"immediate","interval":1}}}}"#
                    ))
                    .unwrap(),
                ],
            },
        );
        r.validate()
    };
    check_prod(1, "1").unwrap();
    check_prod(1, r#""parent""#).unwrap();
    assert!(check_prod(1, "2").unwrap_err().contains("max_level"));
    check_prod(4, "3").unwrap();
    assert!(check_prod(4, "4").unwrap_err().contains("max_level"));
    assert!(check_prod(4, "5").unwrap_err().contains("max_level"));

    // GateProduction & on_death production enforce the same fixed level < product.max_level bound.
    let mut bad_death = rules.clone();
    bad_death.units.get_mut("trooper").unwrap().max_level = 3;
    bad_death.units.get_mut("guardian").unwrap().technologies.insert(
        "split".into(),
        TechSpec {
            supply: 100,
            emp_immune: false,
            deferred: false,
            init_order: None,
            effects: vec![
                crate::testing::decode_rule(
                    r#"{"type":"production","trigger":"on_death","unit":"trooper","count":2,"level":3}"#,
                )
                .unwrap(),
            ],
        },
    );
    assert!(bad_death.validate().unwrap_err().contains("max_level"));

    let mut bad_gate = rules;
    bad_gate.units.get_mut("trooper").unwrap().max_level = 3;
    bad_gate.units.get_mut("guardian").unwrap().skill_slots.insert(
        "mine_gate".into(),
        crate::testing::decode_rule(
            r#"{"order":1,"unlock":"always","scheduling":"independent","mounts":[],"targets":"none","range":50,"attack_half_angle":360,"lock_target":false,"quick_switch_target":false,"timing":{"prepare":0.2},"delivery":{"type":"gate_production","line":{"unit":"trooper","level":3,"max_batch":1,"max_alive":1,"per_time":1,"interval":1,"appear":0.2,"frame":"parent_body","offsets":[{"x":0,"y":10}]}}}"#,
        )
        .unwrap(),
    );
    assert!(bad_gate.validate().unwrap_err().contains("max_level"));
}

#[test]
fn unit_max_level_upper_bound_and_unit_cards_bounds_fail_closed() {
    let rules = (*crate::testing::sandbox_pack().rules).clone();

    for bad_max in [0, (i32::MAX as u32) + 1, u32::MAX] {
        let mut bad_unit = rules.clone();
        bad_unit.units.get_mut("trooper").unwrap().max_level = bad_max;
        assert!(
            bad_unit.validate().unwrap_err().contains("max_level"),
            "max_level={bad_max}"
        );
    }
    let mut high_max = rules.clone();
    high_max.units.get_mut("trooper").unwrap().max_level = i32::MAX as u32;
    high_max.validate().unwrap();

    for (mutate, expected) in [
        (
            Box::new(|r: &mut PackRules| {
                r.units.get_mut("trooper").unwrap().max_level = 1;
                r.modes
                    .get_mut("standard_1v1")
                    .unwrap()
                    .reinforcements
                    .unit_cards[0]
                    .level = 2;
            }) as Box<dyn FnOnce(&mut PackRules)>,
            "1..=1",
        ),
        (
            Box::new(|r: &mut PackRules| {
                r.modes
                    .get_mut("standard_1v1")
                    .unwrap()
                    .reinforcements
                    .unit_cards[0]
                    .level = 0;
            }),
            "1..=",
        ),
        (
            Box::new(|r: &mut PackRules| {
                r.modes
                    .get_mut("standard_1v1")
                    .unwrap()
                    .reinforcements
                    .unit_cards[0]
                    .squads = 0;
            }),
            "squads",
        ),
        (
            Box::new(|r: &mut PackRules| {
                r.units.get_mut("trooper").unwrap().deployable = false;
            }),
            "non-deployable",
        ),
    ] {
        let mut bad_card = rules.clone();
        mutate(&mut bad_card);
        assert!(bad_card.validate().unwrap_err().contains(expected));
    }
}

#[test]
fn unit_experience_tables_must_be_non_empty() {
    let rules = (*crate::testing::sandbox_pack().rules).clone();

    let mut empty_upgrade = rules.clone();
    empty_upgrade
        .units
        .get_mut("trooper")
        .unwrap()
        .experience
        .upgrade_exp
        .clear();
    assert!(
        empty_upgrade
            .validate()
            .unwrap_err()
            .contains("upgrade_exp")
    );

    let mut empty_loot = rules;
    empty_loot
        .units
        .get_mut("trooper")
        .unwrap()
        .experience
        .loot_exp
        .clear();
    assert!(empty_loot.validate().unwrap_err().contains("loot_exp"));
}

#[test]
fn unit_wears_equipment_and_equipment_economy_schema_validate_fail_closed() {
    let mut rules = (*reference_pack().rules).clone();

    assert!(rules.units["trooper"].wears_equipment);
    let trooper_val = serde_json::to_value(&rules.units["trooper"]).unwrap();
    assert!(trooper_val.get("wears_equipment").is_none());

    let mut reward_unit = rules.units["trooper"].clone();
    reward_unit.price = None;
    reward_unit.wears_equipment = false;
    let reward_json = serde_json::to_string(&reward_unit).unwrap();
    assert!(reward_json.contains(r#""wears_equipment":false"#));
    let decoded: UnitSpec = crate::testing::decode_rule(&reward_json).unwrap();
    assert!(!decoded.wears_equipment && decoded.price.is_none());
    rules.units.insert("reward_trooper".to_owned(), decoded);

    let mut bad_unit = serde_json::to_value(&rules.units["trooper"]).unwrap();
    bad_unit["price"]["wears_equipment"] = serde_json::json!(false);
    assert!(
        serde_json::from_value::<UnitSpec>(bad_unit)
            .unwrap_err()
            .to_string()
            .contains("unknown field `wears_equipment`")
    );

    let eq: EquipmentSpec =
        crate::testing::decode_rule(r#"{"economy":{"round_supply":50,"upgrade_supply":-100}}"#)
            .unwrap();
    assert_eq!(eq.economy.unwrap().round_supply, 50);
    assert_eq!(eq.economy.unwrap().upgrade_supply, -100);
    assert!(
        crate::testing::decode_rule::<EquipmentSpec>(r#"{"card":{"supply":50,"round_supply":50}}"#)
            .unwrap_err()
            .to_string()
            .contains("unknown field `round_supply`")
    );
    assert!(
        crate::testing::decode_rule::<EquipmentSpec>(
            r#"{"card":{"supply":200,"upgrade_supply":-100}}"#
        )
        .unwrap_err()
        .to_string()
        .contains("unknown field `upgrade_supply`")
    );

    rules.equipments.insert("grant_only_core".to_owned(), eq);
    rules
        .validate()
        .expect("valid pack with unpriced unit and equipment economy");
}

#[test]
fn grant_spec_roundtrips_valid_forms_and_rejects_invalid_schemas_and_targets() {
    let valid_cases = [
        (
            r#"{"round":1,"unlock":"trooper"}"#,
            GrantSpec {
                timing: GrantTiming::Round(1),
                payload: GrantPayload::Unlock {
                    unit: "trooper".to_owned(),
                },
            },
        ),
        (
            r#"{"round":4,"unit":"trooper","level":2}"#,
            GrantSpec {
                timing: GrantTiming::Round(4),
                payload: GrantPayload::Unit {
                    unit: "trooper".to_owned(),
                    level: 2,
                },
            },
        ),
        (
            r#"{"round":3,"unit":"trooper"}"#,
            GrantSpec {
                timing: GrantTiming::Round(3),
                payload: GrantPayload::Unit {
                    unit: "trooper".to_owned(),
                    level: 1,
                },
            },
        ),
        (
            r#"{"every_round":true,"random_equipment":["vital_core","range_optic"]}"#,
            GrantSpec {
                timing: GrantTiming::EveryRound,
                payload: GrantPayload::RandomEquipment {
                    pool: vec!["vital_core".to_owned(), "range_optic".to_owned()],
                },
            },
        ),
        (
            r#"{"on":"acquire","equipment":"vital_core","count":3}"#,
            GrantSpec {
                timing: GrantTiming::OnAcquire,
                payload: GrantPayload::Equipment {
                    equipment: "vital_core".to_owned(),
                    count: 3,
                },
            },
        ),
        (
            r#"{"on":"acquire","equipment":"vital_core","count":64}"#,
            GrantSpec {
                timing: GrantTiming::OnAcquire,
                payload: GrantPayload::Equipment {
                    equipment: "vital_core".to_owned(),
                    count: 64,
                },
            },
        ),
        (
            r#"{"round":2,"tactic":"orbital_strike"}"#,
            GrantSpec {
                timing: GrantTiming::Round(2),
                payload: GrantPayload::Tactic {
                    tactic: "orbital_strike".to_owned(),
                },
            },
        ),
    ];
    for (raw, expected) in valid_cases {
        let parsed: GrantSpec = crate::testing::decode_rule(raw).unwrap();
        assert_eq!(parsed, expected);
        let serialized = serde_json::to_string(&parsed).unwrap();
        let reparsed: GrantSpec = crate::testing::decode_rule(&serialized).unwrap();
        assert_eq!(reparsed, expected);
    }
}

#[test]
fn grant_spec_rejects_missing_or_conflicting_wire_fields() {
    let bad_wire = [
        (r#"{"unlock":"trooper"}"#, "exactly one timing"),
        (
            r#"{"round":1,"every_round":true,"tactic":"orbital_strike"}"#,
            "conflicting timing",
        ),
        (
            r#"{"round":1,"on":"acquire","tactic":"orbital_strike"}"#,
            "conflicting timing",
        ),
        (
            r#"{"every_round":false,"tactic":"orbital_strike"}"#,
            "must be `true`",
        ),
        (r#"{"round":0,"tactic":"orbital_strike"}"#, "must be >= 1"),
        (r#"{"round":1}"#, "exactly one reward"),
        (
            r#"{"round":1,"unlock":"trooper","unit":"trooper"}"#,
            "multiple rewards",
        ),
        (
            r#"{"round":1,"unlock":"trooper","level":2}"#,
            "`level` is only valid with `unit`",
        ),
        (
            r#"{"round":1,"unit":"trooper","count":2}"#,
            "`count` is only valid with `equipment`",
        ),
        (
            r#"{"round":1,"unit":"trooper","level":0}"#,
            "level must be >= 1",
        ),
        (
            r#"{"on":"acquire","equipment":"vital_core","count":0}"#,
            "count must be in 1..=",
        ),
        (
            r#"{"on":"acquire","equipment":"vital_core","count":65}"#,
            "count must be in 1..=",
        ),
        (
            r#"{"on":"acquire","equipment":"vital_core","count":4294967295}"#,
            "count must be in 1..=",
        ),
        (
            r#"{"every_round":true,"random_equipment":[]}"#,
            "must not be empty",
        ),
    ];
    for (raw, token) in bad_wire {
        let err = crate::testing::decode_rule::<GrantSpec>(raw)
            .unwrap_err()
            .to_string();
        assert!(err.contains(token), "case {raw}: got {err}");
    }
}

#[test]
fn grant_spec_validate_enforces_targets_bounds_and_executor_coverage() {
    let mut base = (*reference_pack().rules).clone();
    let mut non_deployable = base.units["trooper"].clone();
    non_deployable.deployable = false;
    non_deployable.price = None;
    base.units.insert("summon_only".to_owned(), non_deployable);
    let mut unpriced = base.units["trooper"].clone();
    unpriced.price = None;
    base.units.insert("reward_only".to_owned(), unpriced);

    let valid_reward: GrantSpec =
        crate::testing::decode_rule(r#"{"round":3,"unit":"reward_only","level":2}"#).unwrap();
    valid_reward.validate(&base, "test", true).unwrap();

    let bad_semantic = [
        (
            r#"{"round":1,"unlock":"missing_unit"}"#,
            true,
            "unknown unit",
        ),
        (
            r#"{"round":1,"unlock":"summon_only"}"#,
            true,
            "non-deployable",
        ),
        (r#"{"round":1,"unlock":"reward_only"}"#, true, "unpriced"),
        (
            r#"{"round":2,"unit":"summon_only"}"#,
            true,
            "non-deployable",
        ),
        (
            r#"{"round":2,"unit":"trooper","level":99}"#,
            true,
            "out of 1..=",
        ),
        (
            r#"{"on":"acquire","equipment":"missing_eq"}"#,
            true,
            "unknown equipment",
        ),
        (
            r#"{"every_round":true,"random_equipment":["vital_core","missing_eq"]}"#,
            true,
            "unknown equipment",
        ),
        (
            r#"{"round":2,"tactic":"missing_tactic"}"#,
            true,
            "unknown tactic",
        ),
        (
            r#"{"on":"acquire","random_equipment":["vital_core"]}"#,
            true,
            "not supported",
        ),
        (
            r#"{"every_round":true,"unlock":"trooper"}"#,
            true,
            "not supported",
        ),
        (
            r#"{"on":"acquire","equipment":"vital_core"}"#,
            false,
            "opening specialists",
        ),
    ];
    for (raw, allow_on_acquire, token) in bad_semantic {
        let grant: GrantSpec = crate::testing::decode_rule(raw).unwrap();
        let err = grant.validate(&base, "test", allow_on_acquire).unwrap_err();
        assert!(err.contains(token), "case {raw}: got {err}");
    }
}
