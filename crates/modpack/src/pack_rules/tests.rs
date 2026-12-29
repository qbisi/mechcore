use super::*;

fn reference_pack() -> &'static crate::ModPack {
    static PACK: std::sync::OnceLock<crate::ModPack> = std::sync::OnceLock::new();
    PACK.get_or_init(|| {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
        crate::ModPack::load(dir).expect("load reference pack")
    })
}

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

#[test]
#[allow(clippy::too_many_lines)]
fn unit_locomotion_roundtrips_derives_exports_and_validates_fail_closed() {
    let minimal_inline = r#"{
        "initial": "idle",
        "states": {
            "idle": {},
            "entering": {
                "phase": "transitioning",
                "overlays": [{"type": "lock_agent"}, {"type": "suspend_skills"}],
                "on_enter": [
                    {"kind": "start_timer", "duration": 0.5},
                    {"kind": "emit_event", "event": "enter_start"}
                ]
            },
            "active": {
                "phase": "active",
                "export_states": ["active"],
                "overlays": [{"type": "suppress_main_attack"}]
            },
            "exiting": {
                "phase": "transitioning",
                "overlays": [{"type": "lock_agent"}, {"type": "suspend_skills"}],
                "on_enter": [
                    {"kind": "start_timer", "duration": 1.0},
                    {"kind": "emit_event", "event": "exit_start"}
                ]
            }
        },
        "transitions": [
            {"from": "idle", "on": "enter_moving", "to": "entering"},
            {"from": "entering", "on": "timer_complete", "actions": [{"kind": "emit_event", "event": "enter_finish"}], "to": "active"},
            {"from": "active", "on": "leave_moving", "to": "exiting"},
            {"from": "exiting", "on": "timer_complete", "actions": [{"kind": "emit_event", "event": "exit_finish"}], "to": "idle"}
        ]
    }"#;

    let custom_inline = r#"{
        "initial": "grounded",
        "states": {
            "grounded": {},
            "leaping": {
                "phase": "transitioning",
                "on_enter": [
                    {"kind": "start_timer", "duration": 0.5},
                    {"kind": "emit_event", "event": "jump_start"}
                ]
            },
            "airborne": {
                "phase": "active",
                "export_states": ["airborne", "jump_layer"],
                "overlays": [
                    {"type": "rvo_channel", "channel": {"kind": "subterranean"}},
                    {"type": "visibility", "visibility": "hide"}
                ]
            },
            "landing_hidden": {
                "phase": "transitioning",
                "export_states": ["jump_layer"],
                "overlays": [
                    {"type": "rvo_channel", "channel": {"kind": "subterranean"}},
                    {"type": "visibility", "visibility": "hide"}
                ],
                "on_enter": [
                    {"kind": "start_timer", "duration": 1.0, "milestone": 0.5},
                    {"kind": "emit_event", "event": "land_start"}
                ]
            },
            "landing_visible": {
                "phase": "transitioning",
                "export_states": ["jump_layer"],
                "overlays": [
                    {"type": "rvo_channel", "channel": {"kind": "subterranean"}}
                ]
            }
        },
        "transitions": [
            {"from": "grounded", "on": "enter_moving", "to": "leaping"},
            {"from": "leaping", "on": "timer_complete", "actions": [{"kind": "emit_event", "event": "jump_airborne"}], "to": "airborne"},
            {"from": "airborne", "on": "leave_moving", "to": "landing_hidden"},
            {"from": "landing_hidden", "on": "timer_milestone", "to": "landing_visible"},
            {"from": ["landing_hidden", "landing_visible"], "on": "timer_complete", "actions": [{"kind": "emit_event", "event": "land_finish"}], "to": "grounded"},
            {"from": ["landing_hidden", "landing_visible"], "on": "death", "actions": [{"kind": "emit_event", "event": "land_finish"}], "to": "grounded"},
            {"from": "airborne", "on": "fight_exit", "actions": [{"kind": "keep_agent_locked"}], "to": "grounded"},
            {"from": "grounded", "on": "idle_to_attack", "mode": "pass_through", "to": "grounded"}
        ],
        "exposed_actions": {
            "scale_windup": {"op": "scale_active_timer", "allowed_on_event": "jump_start"},
            "scale_landing": {"op": "scale_active_timer", "allowed_on_event": "land_start"}
        },
        "arrival": {"exit_range": 20, "check_lock_under_waypoint": true},
        "combat": {
            "idle_touch_radius_multiplier": 6,
            "reaches_hidden_non_stealth": true,
            "waypoint_immediate_research": true,
            "defer_fight_end_drain": true
        }
    }"#;

    // Asymmetric movement machine: timed enter, immediate exit (no exit timer).
    let enter_only_inline = r#"{
        "initial": "ready",
        "states": {
            "ready": {},
            "charging": {
                "phase": "transitioning",
                "overlays": [{"type": "lock_agent"}],
                "on_enter": [{"kind": "start_timer", "duration": 0.25}]
            },
            "dashing": {
                "phase": "active",
                "overlays": [
                    {"type": "rvo_channel", "channel": {"kind": "isolated", "channel": "phase_walk"}},
                    {"type": "visibility", "visibility": "stealth"}
                ]
            }
        },
        "transitions": [
            {"from": "ready", "on": "enter_moving", "to": "charging"},
            {"from": "charging", "on": "timer_complete", "to": "dashing"},
            {"from": "dashing", "on": "leave_moving", "to": "ready"}
        ]
    }"#;

    let empty_templates = std::collections::BTreeMap::new();
    for raw in [minimal_inline, custom_inline, enter_only_inline] {
        let spec: UnitLocomotionSpec = serde_json::from_str(raw).expect("valid locomotion JSON");
        let _ = spec
            .resolve("test_unit", &empty_templates)
            .unwrap_or_else(|e| panic!("should accept {raw}: {e}"));
        let encoded = serde_json::to_string(&spec).expect("serialize locomotion");
        let decoded: UnitLocomotionSpec =
            serde_json::from_str(&encoded).expect("roundtrip locomotion");
        assert_eq!(decoded, spec);
    }

    // Template invocation roundtrips and compiles identically to inline machine.
    let burrow_tpl: crate::behaviors::MovementBehaviorTemplateSpec = serde_json::from_str(
        r#"{
            "kind": "movement",
            "params": {
                "enter": "seconds",
                "exit": "seconds",
                "exit_keep": "seconds",
                "attack_range": "meters"
            },
            "initial": "surface",
            "states": {
                "surface": {},
                "burrowing": {
                    "phase": "transitioning",
                    "overlays": [{"type": "lock_agent"}, {"type": "suspend_skills"}],
                    "on_enter": [
                        {"kind": "start_timer", "duration": {"param": "enter"}},
                        {"kind": "emit_event", "event": "burrow_start"}
                    ]
                },
                "underground": {
                    "phase": "active",
                    "export_states": ["underground"],
                    "overlays": [
                        {"type": "rvo_channel", "channel": {"kind": "subterranean"}},
                        {"type": "visibility", "visibility": "hide"},
                        {"type": "suppress_main_attack"}
                    ]
                },
                "emerging_hidden": {
                    "phase": "transitioning",
                    "overlays": [
                        {"type": "lock_agent"},
                        {"type": "suspend_skills"},
                        {"type": "rvo_channel", "channel": {"kind": "subterranean"}},
                        {"type": "visibility", "visibility": "hide"}
                    ],
                    "on_enter": [
                        {"kind": "start_timer", "duration": {"param": "exit"}, "milestone": {"param": "exit_keep"}},
                        {"kind": "emit_event", "event": "emerge_start"}
                    ]
                },
                "emerging_visible": {
                    "phase": "transitioning",
                    "overlays": [
                        {"type": "lock_agent"},
                        {"type": "suspend_skills"},
                        {"type": "rvo_channel", "channel": {"kind": "subterranean"}}
                    ]
                }
            },
            "transitions": [
                {"from": "surface", "on": "enter_moving", "to": "burrowing"},
                {"from": "burrowing", "on": "timer_complete", "actions": [{"kind": "emit_event", "event": "burrow_finish"}], "to": "underground"},
                {"from": "underground", "on": "leave_moving", "to": "emerging_hidden"},
                {"from": "emerging_hidden", "on": "timer_milestone", "to": "emerging_visible"},
                {"from": ["emerging_hidden", "emerging_visible"], "on": "timer_complete", "actions": [{"kind": "emit_event", "event": "emerge_finish"}], "to": "surface"},
                {"from": ["emerging_hidden", "emerging_visible"], "on": "death", "actions": [{"kind": "emit_event", "event": "emerge_finish"}], "to": "surface"},
                {"from": "burrowing", "on": "death", "to": "surface"},
                {"from": "underground", "on": "fight_exit", "actions": [{"kind": "keep_agent_locked"}], "to": "surface"},
                {"from": "surface", "on": "idle_to_attack", "mode": "pass_through", "to": "surface"}
            ],
            "exposed_actions": {
                "scale_transition_time": {"op": "scale_active_timer", "allowed_on_event": "emerge_start"}
            },
            "arrival": {"exit_range": {"param": "attack_range"}, "check_lock_under_waypoint": true},
            "combat": {
                "idle_touch_radius_multiplier": 10,
                "reaches_hidden_non_stealth": true,
                "waypoint_immediate_research": true,
                "defer_fight_end_drain": true
            }
        }"#,
    )
    .expect("valid movement behavior template");
    burrow_tpl
        .validate("burrow")
        .expect("movement template validates");
    let movement_templates = std::collections::BTreeMap::from([(
        "burrow".to_owned(),
        crate::behaviors::BehaviorTemplate::from(burrow_tpl.clone()),
    )]);

    let tpl_call_raw =
        r#"{"template":"burrow","params":{"enter":1,"exit":1.5,"exit_keep":1,"attack_range":30}}"#;
    let tpl_call: UnitLocomotionSpec =
        serde_json::from_str(tpl_call_raw).expect("template call parses");
    assert_eq!(
        serde_json::from_str::<UnitLocomotionSpec>(&serde_json::to_string(&tpl_call).unwrap())
            .unwrap(),
        tpl_call
    );
    let compiled = tpl_call
        .resolve("test_unit", &movement_templates)
        .expect("template call compiles");
    assert!(compiled.is_subterranean());
    assert_eq!(compiled.enter_duration(), Some(1.0));
    assert_eq!(compiled.exit_duration(), Some(1.5));
    assert_eq!(compiled.exit_reveal_at(), Some(1.0));
    assert_eq!(compiled.enter_start_event(), Some("burrow_start"));
    assert_eq!(compiled.enter_finish_event(), Some("burrow_finish"));
    assert_eq!(compiled.exit_start_event(), Some("emerge_start"));
    assert_eq!(compiled.exit_finish_event(), Some("emerge_finish"));
    assert_eq!(compiled.enter_scale_pair(), None);
    assert_eq!(
        compiled.exit_scale_pair(),
        Some(("emerge_start", "scale_transition_time"))
    );
    assert!(compiled.idle_to_attack_pass_through());
    assert_eq!(
        compiled.finish_event_state_values(false),
        vec![("underground", true)]
    );
    assert_eq!(
        compiled.finish_event_state_values(true),
        vec![("underground", false)]
    );

    // Derived exports for minimal, custom, and asymmetric machines.
    let minimal_spec: UnitLocomotionSpec = serde_json::from_str(minimal_inline).unwrap();
    let minimal = minimal_spec.resolve("test_unit", &empty_templates).unwrap();
    assert!(!minimal.is_subterranean());
    assert_eq!(minimal.enter_start_event(), Some("enter_start"));
    assert_eq!(minimal.enter_finish_event(), Some("enter_finish"));
    assert_eq!(minimal.exit_start_event(), Some("exit_start"));
    assert_eq!(minimal.exit_finish_event(), Some("exit_finish"));
    assert_eq!(minimal.enter_scale_pair(), None);
    assert_eq!(minimal.exit_scale_pair(), None);

    let custom_spec: UnitLocomotionSpec = serde_json::from_str(custom_inline).unwrap();
    let custom = custom_spec.resolve("test_unit", &empty_templates).unwrap();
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

    let enter_only_spec: UnitLocomotionSpec = serde_json::from_str(enter_only_inline).unwrap();
    let enter_only = enter_only_spec
        .resolve("test_unit", &empty_templates)
        .unwrap();
    assert_eq!(enter_only.enter_duration(), Some(0.25));
    assert_eq!(enter_only.exit_duration(), None);

    // Legacy `kind: "burrow"`, legacy `kind: "transition"`, mixed template/inline
    // fields, and unknown fields must fail serde deserialization.
    let rejected_deser_cases = [
        r#"{"kind":"burrow","enter":1,"exit":1.5,"exit_keep":1,"attack_range":30}"#,
        r#"{"kind":"transition","enter":0.5,"exit":1.0}"#,
        r#"{"template":"burrow","initial":"a","states":{"a":{}}}"#,
        r#"{"template":"burrow","params":{},"extra":1}"#,
        r#"{"initial":"a","states":{"a":{}},"extra":true}"#,
        r#"{"initial":"a","states":{"a":{"overlays":[{"type":"rvo_channel","channel":{"kind":"subterranean","extra":1}}]}}}"#,
        r#"{"initial":"a","states":{"a":{"overlays":[{"type":"rvo_channel","channel":{"kind":"isolated","channel":"a","extra":1}}]}}}"#,
        r#"{"initial":"a","states":{"a":{}},"combat":{"unknown_flag":true}}"#,
    ];
    for raw in rejected_deser_cases {
        assert!(
            serde_json::from_str::<UnitLocomotionSpec>(raw).is_err(),
            "invalid/legacy/unknown-field locomotion must be rejected: {raw}"
        );
    }

    // Template kind separation: movement templates require `"kind": "movement"`
    // and skill behavior templates reject `"kind": "movement"`.
    assert!(
        serde_json::from_str::<crate::behaviors::MovementBehaviorTemplateSpec>(
            r#"{"initial":"a","states":{"a":{}}}"#
        )
        .is_err(),
        "movement template without explicit kind discriminator must fail"
    );
    let wrong_movement_kind: crate::behaviors::MovementBehaviorTemplateSpec =
        serde_json::from_str(r#"{"kind":"skill","initial":"a","states":{"a":{}}}"#).unwrap();
    assert!(wrong_movement_kind.validate("bad_kind").is_err());

    let wrong_skill_kind: crate::behaviors::BehaviorTemplateSpec = serde_json::from_str(
        r#"{"kind":"movement","initial":"a","states":{"a":{}},"transitions":[]}"#,
    )
    .unwrap();
    assert!(wrong_skill_kind.validate("bad_skill").is_err());

    // Unified BehaviorTemplate enforces strict cross-kind call separation:
    // locomotion cannot reference a skill template, and Effect::Behavior cannot
    // reference a movement template.
    let skill_tpl: crate::behaviors::BehaviorTemplate =
        serde_json::from_str(r#"{"initial":"a","states":{"a":{}},"transitions":[]}"#).unwrap();
    assert!(skill_tpl.as_skill().is_some());
    assert!(
        serde_json::from_str::<crate::behaviors::BehaviorTemplate>(
            r#"{"kind":"bogus","initial":"a","states":{"a":{}},"transitions":[]}"#
        )
        .is_err(),
        "unknown behavior template kind must fail deserialization"
    );
    let mixed_templates = std::collections::BTreeMap::from([
        (
            "burrow".to_owned(),
            crate::behaviors::BehaviorTemplate::from(burrow_tpl),
        ),
        ("stance".to_owned(), skill_tpl),
    ]);
    let loco_calls_skill: UnitLocomotionSpec =
        serde_json::from_str(r#"{"template":"stance","params":{}}"#).unwrap();
    let loco_err = loco_calls_skill
        .resolve("test_unit", &mixed_templates)
        .unwrap_err();
    assert!(loco_err.contains("has kind \"skill\""), "{loco_err}");

    let beh_calls_movement: crate::behaviors::BehaviorEffect =
        serde_json::from_str(r#"{"template":"burrow","params":{}}"#).unwrap();
    let beh_err = beh_calls_movement
        .compile("test_effect", &mixed_templates)
        .unwrap_err();
    assert!(beh_err.contains("has kind \"movement\""), "{beh_err}");

    // Movement template call failures (missing template, missing/extra/wrong-type param,
    // post-expansion milestone > duration, off-grid param).
    for bad_call in [
        r#"{"template":"nonexistent","params":{}}"#,
        r#"{"template":"burrow","params":{"enter":1,"exit":1.5,"exit_keep":1}}"#,
        r#"{"template":"burrow","params":{"enter":1,"exit":1.5,"exit_keep":1,"attack_range":30,"extra":1}}"#,
        r#"{"template":"burrow","params":{"enter":true,"exit":1.5,"exit_keep":1,"attack_range":30}}"#,
        r#"{"template":"burrow","params":{"enter":1,"exit":1.5,"exit_keep":2.0,"attack_range":30}}"#,
        r#"{"template":"burrow","params":{"enter":0.3333,"exit":1.5,"exit_keep":1,"attack_range":30}}"#,
    ] {
        let call: UnitLocomotionSpec = serde_json::from_str(bad_call).unwrap();
        assert!(
            call.resolve("test_unit", &movement_templates).is_err(),
            "should reject bad movement template call: {bad_call}"
        );
    }

    // Structural & semantic validation must fail closed on malformed movement state machines.
    let invalid_cases = [
        // Missing enter_moving transition.
        r#"{"initial":"idle","states":{"idle":{}},"transitions":[]}"#,
        // Initial state is not resting.
        r#"{"initial":"a","states":{"a":{"phase":"active"}},"transitions":[]}"#,
        // Active state missing leave_moving transition (would trap unit in active state).
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"}]}"#,
        // Secondary resting state missing enter_moving transition.
        r#"{"initial":"idle","states":{"idle":{},"rest2":{},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"rest2"}]}"#,
        // Resting state with overlay.
        r#"{"initial":"idle","states":{"idle":{"overlays":[{"type":"lock_agent"}]},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        // lock_agent / suspend_skills on Active state; suppress_main_attack on Transitioning state.
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active","overlays":[{"type":"lock_agent"}]}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active","overlays":[{"type":"suspend_skills"}]}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        r#"{"initial":"idle","states":{"idle":{},"t":{"phase":"transitioning","overlays":[{"type":"suppress_main_attack"}],"on_enter":[{"kind":"start_timer","duration":0.5}]},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"t"},{"from":"t","on":"timer_complete","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        // Transitioning state without timer_complete.
        r#"{"initial":"idle","states":{"idle":{},"t":{"phase":"transitioning","on_enter":[{"kind":"start_timer","duration":0.5}]},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"t"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        // Start timer with milestone but no timer_milestone edge.
        r#"{"initial":"idle","states":{"idle":{},"t":{"phase":"transitioning","on_enter":[{"kind":"start_timer","duration":0.5,"milestone":0.25}]},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"t"},{"from":"t","on":"timer_complete","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        // Milestone > duration.
        r#"{"initial":"idle","states":{"idle":{},"t":{"phase":"transitioning","on_enter":[{"kind":"start_timer","duration":0.5,"milestone":0.75}]},"m":{"phase":"transitioning"},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"t"},{"from":"t","on":"timer_milestone","to":"m"},{"from":["t","m"],"on":"timer_complete","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        // Milestone sibling completes to a different target state than entry state.
        r#"{"initial":"idle","states":{"idle":{},"t":{"phase":"transitioning","on_enter":[{"kind":"start_timer","duration":0.5,"milestone":0.25}]},"m":{"phase":"transitioning"},"act":{"phase":"active"},"act2":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"t"},{"from":"t","on":"timer_milestone","to":"m"},{"from":"t","on":"timer_complete","to":"act"},{"from":"m","on":"timer_complete","to":"act2"},{"from":["act","act2"],"on":"leave_moving","to":"idle"}]}"#,
        // Milestone transition or milestone target emitting events (forbids re-entrancy on timer scaling).
        r#"{"initial":"idle","states":{"idle":{},"t":{"phase":"transitioning","on_enter":[{"kind":"start_timer","duration":0.5,"milestone":0.25}]},"m":{"phase":"transitioning"},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"t"},{"from":"t","on":"timer_milestone","actions":[{"kind":"emit_event","event":"mid"}],"to":"m"},{"from":["t","m"],"on":"timer_complete","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        r#"{"initial":"idle","states":{"idle":{},"t":{"phase":"transitioning","on_enter":[{"kind":"start_timer","duration":0.5,"milestone":0.25}]},"m":{"phase":"transitioning","on_enter":[{"kind":"emit_event","event":"mid"}]},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"t"},{"from":"t","on":"timer_milestone","to":"m"},{"from":["t","m"],"on":"timer_complete","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        // Death trigger on Active state; FightExit trigger on Transitioning or with emit_event.
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"},{"from":"act","on":"death","to":"idle"}]}"#,
        r#"{"initial":"idle","states":{"idle":{},"t":{"phase":"transitioning","on_enter":[{"kind":"start_timer","duration":0.5}]},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"t"},{"from":"t","on":"timer_complete","to":"act"},{"from":"t","on":"fight_exit","to":"idle"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"},{"from":"act","on":"fight_exit","actions":[{"kind":"emit_event","event":"bye"}],"to":"idle"}]}"#,
        // Off-grid timer duration.
        r#"{"initial":"idle","states":{"idle":{},"t":{"phase":"transitioning","on_enter":[{"kind":"start_timer","duration":0.3333}]},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"t"},{"from":"t","on":"timer_complete","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        // Non-positive timer duration.
        r#"{"initial":"idle","states":{"idle":{},"t":{"phase":"transitioning","on_enter":[{"kind":"start_timer","duration":0}]},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"t"},{"from":"t","on":"timer_complete","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        // Exposed scale_active_timer bound to event emitted BEFORE start_timer.
        r#"{"initial":"idle","states":{"idle":{},"t":{"phase":"transitioning","on_enter":[{"kind":"emit_event","event":"early"},{"kind":"start_timer","duration":0.5}]},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"t"},{"from":"t","on":"timer_complete","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}],"exposed_actions":{"scale":{"op":"scale_active_timer","allowed_on_event":"early"}}}"#,
        // Exposed scale_active_timer bound to transition completion event (non-timed).
        r#"{"initial":"idle","states":{"idle":{},"t":{"phase":"transitioning","on_enter":[{"kind":"start_timer","duration":0.5}]},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"t"},{"from":"t","on":"timer_complete","actions":[{"kind":"emit_event","event":"done"}],"to":"act"},{"from":"act","on":"leave_moving","to":"idle"}],"exposed_actions":{"scale":{"op":"scale_active_timer","allowed_on_event":"done"}}}"#,
        // Non-deterministic duplicate (from, on) transition.
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        // defer_fight_end_drain without any rvo_channel overlay.
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}],"combat":{"defer_fight_end_drain":true}}"#,
        // Invalid isolated channel slug.
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active","overlays":[{"type":"rvo_channel","channel":{"kind":"isolated","channel":"Bad Channel!"}}]}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        // Arrival & combat bounds.
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}],"arrival":{"exit_range":0}}"#,
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}],"arrival":{"check_lock_under_waypoint":true}}"#,
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}],"combat":{"idle_touch_radius_multiplier":1}}"#,
        r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}],"combat":{"idle_touch_radius_multiplier":101}}"#,
        // Inline machine referencing template parameter fails closed.
        r#"{"initial":"idle","states":{"idle":{},"t":{"phase":"transitioning","on_enter":[{"kind":"start_timer","duration":{"param":"d"}}]},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"t"},{"from":"t","on":"timer_complete","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
    ];
    for raw in invalid_cases {
        let spec: UnitLocomotionSpec =
            serde_json::from_str(raw).unwrap_or_else(|e| panic!("expected parse for {raw}: {e}"));
        assert!(
            spec.resolve("test_unit", &empty_templates).is_err(),
            "should reject semantically invalid locomotion: {raw}"
        );
    }

    // CompiledMovementMachine metadata extraction must handle post-milestone
    // completion edges, non-None visibility transitions (`hide -> stealth`),
    // and `on_enter` events not shadowed by edge `actions`.
    {
        let spec: UnitLocomotionSpec = serde_json::from_str(
            r#"{
                "initial": "idle",
                "states": {
                    "idle": {},
                    "enter_a": {
                        "phase": "transitioning",
                        "on_enter": [
                            {"kind": "start_timer", "duration": 0.5, "milestone": 0.25},
                            {"kind": "emit_event", "event": "enter_go"}
                        ]
                    },
                    "enter_b": {"phase": "transitioning"},
                    "act": {
                        "phase": "active",
                        "overlays": [{"type": "visibility", "visibility": "hide"}]
                    },
                    "exit_a": {
                        "phase": "transitioning",
                        "overlays": [{"type": "visibility", "visibility": "hide"}],
                        "on_enter": [
                            {"kind": "start_timer", "duration": 1.0, "milestone": 0.4},
                            {"kind": "emit_event", "event": "exit_go"}
                        ]
                    },
                    "exit_b": {
                        "phase": "transitioning",
                        "overlays": [{"type": "visibility", "visibility": "stealth"}]
                    }
                },
                "transitions": [
                    {"from": "idle", "on": "enter_moving", "actions": [{"kind": "emit_event", "event": "edge_enter"}], "to": "enter_a"},
                    {"from": "enter_a", "on": "timer_milestone", "to": "enter_b"},
                    {"from": "enter_a", "on": "timer_complete", "to": "act"},
                    {"from": "enter_b", "on": "timer_complete", "actions": [{"kind": "emit_event", "event": "entered"}], "to": "act"},
                    {"from": "act", "on": "leave_moving", "to": "exit_a"},
                    {"from": "exit_a", "on": "timer_milestone", "to": "exit_b"},
                    {"from": "exit_a", "on": "timer_complete", "to": "idle"},
                    {"from": "exit_b", "on": "timer_complete", "actions": [{"kind": "emit_event", "event": "exited"}], "to": "idle"}
                ],
                "exposed_actions": {
                    "scale_enter": {"op": "scale_active_timer", "allowed_on_event": "enter_go"},
                    "scale_exit": {"op": "scale_active_timer", "allowed_on_event": "exit_go"}
                }
            }"#,
        )
        .unwrap();
        let compiled = spec
            .resolve("test_unit", &empty_templates)
            .expect("post-milestone completion machine should compile");
        assert_eq!(
            compiled.enter_scale_pair(),
            Some(("enter_go", "scale_enter")),
            "edge emit_event must not shadow on_enter scalable event"
        );
        assert_eq!(compiled.exit_scale_pair(), Some(("exit_go", "scale_exit")));
        assert_eq!(
            compiled.enter_finish_event(),
            Some("entered"),
            "enter_finish_event must follow TimerMilestone to post-milestone TimerComplete"
        );
        assert_eq!(
            compiled.exit_finish_event(),
            Some("exited"),
            "exit_finish_event must follow TimerMilestone to post-milestone TimerComplete"
        );
        assert_eq!(
            compiled.exit_reveal_at(),
            Some(0.4),
            "exit_reveal_at must treat Hide -> Stealth as dropping active Hide visibility"
        );
    }

    // Cross-field PackRules::validate check: exit_range <= positive main skill min_range fails closed.
    let mut rules = (*reference_pack().rules).clone();
    let brawler = rules.units.get_mut("brawler").unwrap();
    brawler
        .skill_slots
        .get_mut("main")
        .unwrap()
        .skill
        .as_mut()
        .unwrap()
        .targeting
        .min_range = 15.0;
    for bad_exit_range in [10.0, 15.0] {
        rules.units.get_mut("brawler").unwrap().locomotion = Some(
            serde_json::from_str(&format!(
                r#"{{"initial":"idle","states":{{"idle":{{}},"act":{{"phase":"active"}}}},"transitions":[{{"from":"idle","on":"enter_moving","to":"act"}},{{"from":"act","on":"leave_moving","to":"idle"}}],"arrival":{{"exit_range":{bad_exit_range}}}}}"#
            ))
            .unwrap(),
        );
        let err = rules
            .validate()
            .expect_err("exit_range <= positive main.min_range must fail PackRules::validate");
        assert!(err.contains("min_range"), "got: {err}");
    }

    // Self-searching unit with `min_range >= range - 1.0` has no overlap with
    // `< range - 1 m` self-search reach and must fail closed.
    let mut mech_rules = (*reference_pack().rules).clone();
    let mb = mech_rules.units.get_mut("brawler").unwrap();
    mb.mech_search = true;
    let main_slot = mb.skill_slots.get_mut("main").unwrap();
    main_slot.topology.layout = crate::skills::WeaponLayout::Group;
    main_slot.topology.per_skill = Some(1);
    main_slot.topology.fusillade = Some(true);
    main_slot.topology.allow_same_target = Some(true);
    let targeting = &mut main_slot.skill.as_mut().unwrap().targeting;
    targeting.range = 20.0;
    targeting.min_range = 19.5;
    mb.locomotion = Some(
        serde_json::from_str(
            r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}],"arrival":{"exit_range":20}}"#,
        )
        .unwrap(),
    );
    let err = mech_rules
        .validate()
        .expect_err("unreachable self-searching exit band must fail PackRules::validate");
    assert!(err.contains("self-searching reach"), "got: {err}");

    // Same self-searching check must also fail when min_range == 0 and range <= 1.0.
    let mb_zero = mech_rules.units.get_mut("brawler").unwrap();
    let targeting_zero = &mut mb_zero
        .skill_slots
        .get_mut("main")
        .unwrap()
        .skill
        .as_mut()
        .unwrap()
        .targeting;
    targeting_zero.range = 1.0;
    targeting_zero.min_range = 0.0;
    let err_zero = mech_rules
        .validate()
        .expect_err("zero-width self-searching reach at min_range=0 must fail PackRules::validate");
    assert!(err_zero.contains("self-searching reach"), "got: {err_zero}");

    // Same self-searching check must also apply when `exit_range` is omitted
    // (`ArrivalPolicy::Default`), and must use quantized mm arithmetic so
    // IEEE-754 pairs like `range = 16.3, min_range = 15.3` (where `16.3 - 1.0 > 15.3`
    // in f64 despite equal mm) are rejected identically to simulation compile.
    let mb_default = mech_rules.units.get_mut("brawler").unwrap();
    mb_default.locomotion = Some(
        serde_json::from_str(
            r#"{"initial":"idle","states":{"idle":{},"act":{"phase":"active"}},"transitions":[{"from":"idle","on":"enter_moving","to":"act"},{"from":"act","on":"leave_moving","to":"idle"}]}"#,
        )
        .unwrap(),
    );
    let targeting_ieee = &mut mb_default
        .skill_slots
        .get_mut("main")
        .unwrap()
        .skill
        .as_mut()
        .unwrap()
        .targeting;
    targeting_ieee.range = 16.3;
    targeting_ieee.min_range = 15.3;
    let err_ieee = mech_rules.validate().expect_err(
        "default-arrival self-searching unit with 16.3 - 1.0 == 15.3 mm must fail PackRules::validate",
    );
    assert!(err_ieee.contains("self-searching reach"), "got: {err_ieee}");
}
