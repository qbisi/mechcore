use super::*;

fn parse_effect(json: &str) -> Effect {
    serde_json::from_str(json).expect("valid effect JSON")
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
        let effect: Effect = serde_json::from_str(raw).expect("valid effect JSON");
        effect.validate("test").expect("effect validates");
        let encoded = serde_json::to_string(&effect).expect("serialize effect");
        let decoded: Effect = serde_json::from_str(&encoded).expect("roundtrip effect");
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
fn buff_trigger_immunity_and_siege_mode_validate_fail_closed() {
    let valid = [
        r#"{"type":"buff_trigger","trigger":"on_hit","target":"enemies","probability":0.5,"buff":{"slug":"emp_slow","duration":4,"debuff":true,"disable_technology":true,"move_speed_rate":-0.4}}"#,
        r#"{"type":"buff_trigger","trigger":"on_hit","target":"enemies","buff":{"slug":"acid_hit","duration":1,"debuff":true,"amplify_damage_rate":2.5},"spawn_terrain":{"kind":"acid","radius":15,"life_time":20,"buff":{"slug":"acid_hit","duration":1,"debuff":true,"amplify_damage_rate":2.5}}}"#,
        r#"{"type":"buff_trigger","trigger":"on_be_hit","target":"enemies","queued":true,"buff":{"slug":"emp_retaliate","duration":3,"debuff":true,"disable_technology":true}}"#,
        r#"{"type":"buff_trigger","trigger":"on_battle_start","target":"self","buff":{"slug":"distance_boost","duration":9999,"step_time":0.5,"attack_range_value":1,"stacking":{"condition":"distance_moved","condition_param":7,"max_stacks":100}}}"#,
        r#"{"type":"buff_trigger","trigger":"on_battle_start","target":"other_allies","range":100,"include_target_radius":true,"delay":0.6,"buff":{"slug":"photon_aura","duration":20,"invincible":true,"amplify_damage_rate":-0.3}}"#,
        r#"{"type":"buff_trigger","trigger":"periodic","target":"allies_and_self","range":100,"include_target_radius":true,"interval":2,"continuous":true,"buff":{"slug":"radar_aura","duration":2,"attack_range_value":10}}"#,
        r#"{"type":"buff_immunity","ignore_control_beam":true,"ignore_emp_buffs":true,"ignore_tower_loss_buffs":true,"ignore_buff_slugs":["emp_slow"]}"#,
        r#"{"type":"siege_mode","max_life_rate":0.5,"attack_interval_rate":-0.2,"attack_range_add":30,"duration":7,"animation_delay":0.3}"#,
    ];
    for json in valid {
        let effect = parse_effect(json);
        effect
            .validate("test")
            .unwrap_or_else(|e| panic!("should accept {json}: {e}"));
        let encoded = serde_json::to_string(&effect).expect("serialize");
        let decoded: Effect = serde_json::from_str(&encoded).expect("deserialize");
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
        // Out-of-bounds siege_mode.
        r#"{"type":"siege_mode","duration":7}"#,
        r#"{"type":"siege_mode","max_life_rate":0.5,"duration":0}"#,
        r#"{"type":"siege_mode","max_life_rate":0.5,"duration":1e-12}"#,
        r#"{"type":"siege_mode","max_life_rate":-1.0,"duration":7}"#,
        r#"{"type":"siege_mode","attack_interval_rate":-1.0,"duration":7}"#,
        r#"{"type":"siege_mode","max_life_rate":0.5,"duration":7,"animation_delay":-0.1}"#,
    ];
    for json in invalid {
        let effect = parse_effect(json);
        assert!(effect.validate("test").is_err(), "should reject {json}");
    }
}

#[test]
fn pack_rules_buff_slug_collectors_cover_triggers_terrains_and_immunities() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
    let pack = crate::ModPack::load(dir).expect("load reference pack");
    let mut rules = (*pack.rules).clone();
    rules.equipments.insert(
        "test_eq".to_owned(),
        EquipmentSpec {
            card: None,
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

#[test]
fn terrain_power_validates_counts_clocks_and_ignition() {
    let validate = |json| {
        let effect: PowerEffectSpec = serde_json::from_value(json).unwrap();
        effect.validate(&BTreeMap::new(), "zone")
    };
    let valid = serde_json::json!({
        "category":"terrain", "kind":"oil", "count":MAX_POWER_SUB_EFFECT_COUNT,
        "start_time":0, "fire_life_time":1, "rounds":2
    });
    validate(valid.clone()).unwrap();
    for (field, value) in [
        ("count", 0),
        ("count", MAX_POWER_SUB_EFFECT_COUNT + 1),
        ("rounds", 0),
        ("fire_life_time", 0),
    ] {
        let mut bad = valid.clone();
        bad[field] = value.into();
        assert!(validate(bad).unwrap_err().contains(field));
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
            assert!(validate(bad).unwrap_err().contains(field));
        }
    }
    let mut bad = valid;
    bad["buff"] = serde_json::json!({"slug":"slow","duration":-1});
    assert!(validate(bad).is_err());
}

#[test]
fn power_spec_validation_enforces_bounds_fail_closed() {
    let parse_power = |json: &str| -> PowerSpec {
        serde_json::from_str(json).unwrap_or_else(|e| panic!("failed to parse {json}: {e}"))
    };
    let validate_power = |spec: &PowerSpec| -> std::result::Result<(), String> {
        if let Some(dep) = &spec.deployment {
            dep.validate("test_power")?;
        }
        spec.effect.validate(&BTreeMap::new(), "test_power")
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
