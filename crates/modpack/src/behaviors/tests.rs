use std::collections::BTreeMap;

use super::*;

const DYNAMIC_RVO_TEMPLATE: &str = r#"{"params":{"move_radius":"meters","near_target_threshold":"meters"},"initial":"spread","states":{"spread":{"overlays":[{"type":"rvo_team_radius","radius":{"param":"move_radius"}}]},"engaged":{}},"transitions":[{"from":"spread","on":"on_post_move","guard":{"kind":"lock_target_edge_distance","op":"le","value":{"param":"near_target_threshold"}},"to":"engaged"},{"from":"engaged","on":"on_post_move","guard":{"kind":"not","guard":{"kind":"lock_target_edge_distance","op":"le","value":{"param":"near_target_threshold"}}},"to":"spread"}]}"#;

fn compile_inline(json: &str) -> Result<CompiledBehavior, String> {
    crate::testing::decode_rule::<BehaviorEffect>(json)
        .unwrap_or_else(|e| panic!("invalid JSON {json}: {e}"))
        .compile("test", &BTreeMap::new())
}

fn tpl_map(entries: &[(&str, &str)]) -> BTreeMap<String, BehaviorTemplate> {
    entries
        .iter()
        .map(|(name, json)| {
            let tpl: BehaviorTemplateSpec =
                crate::testing::decode_rule(json).unwrap_or_else(|e| panic!("bad tpl {name}: {e}"));
            tpl.validate(name).unwrap_or_else(|e| panic!("{name}: {e}"));
            ((*name).to_owned(), tpl.into())
        })
        .collect()
}

fn compile_call(
    templates: &BTreeMap<String, BehaviorTemplate>,
    json: &str,
) -> Result<CompiledBehavior, String> {
    crate::testing::decode_rule::<BehaviorEffect>(json)
        .unwrap_or_else(|e| panic!("invalid call JSON {json}: {e}"))
        .compile("call", templates)
}

#[test]
fn terrain_actions_require_valid_lifetimes_masks_and_hooks() {
    let compile = |trigger: serde_json::Value, action: serde_json::Value| {
        let effect: BehaviorEffect = serde_json::from_value(serde_json::json!({
            "initial":"ready", "states":{"ready":{}},
            "transitions":[{"from":"ready","on":trigger,"actions":[action],"to":"ready"}]
        }))
        .unwrap();
        effect.compile("test", &BTreeMap::new())
    };
    let mut spawn =
        serde_json::json!({"kind":"spawn_terrain","terrain":"acid","radius":5,"rounds":1});
    compile(serde_json::json!("on_death"), spawn.clone()).unwrap();
    assert!(compile(serde_json::json!("on_pre_step"), spawn.clone()).is_err());
    for (key, value) in [
        ("rounds", serde_json::json!(0)),
        ("rounds", serde_json::json!(2)),
        ("radius", serde_json::json!(0)),
        ("life_time", serde_json::json!(1)),
        ("remote_damage_reduction", serde_json::json!(1)),
        ("remote_damage_reduction", serde_json::json!(-0.3)),
        ("terrain", serde_json::json!("oil")),
    ] {
        let mut bad = spawn.clone();
        bad[key] = value;
        assert!(
            compile(serde_json::json!("on_death"), bad).is_err(),
            "expected error for {key}"
        );
    }
    // Parameterized `rounds` in FSM templates: concrete `1` succeeds, concrete `2` fails closed (30-C3).
    let param_rounds_tpl = tpl_map(&[(
        "acid_death",
        r#"{"params":{"r":"integer"},"initial":"ready","states":{"ready":{}},"transitions":[{"from":"ready","on":"on_death","actions":[{"kind":"spawn_terrain","terrain":"acid","radius":5,"rounds":{"param":"r"}}],"to":"ready"}]}"#,
    )]);
    compile_call(
        &param_rounds_tpl,
        r#"{"template":"acid_death","params":{"r":1}}"#,
    )
    .unwrap();
    assert!(
        compile_call(
            &param_rounds_tpl,
            r#"{"template":"acid_death","params":{"r":2}}"#,
        )
        .unwrap_err()
        .contains("rounds")
    );
    let oil_tpl: BehaviorTemplateSpec = crate::testing::decode_rule(
        r#"{"params":{},"initial":"r","states":{"r":{}},"transitions":[{"from":"r","on":"on_death","actions":[{"kind":"spawn_terrain","terrain":"oil","radius":5,"rounds":1}],"to":"r"}]}"#,
    )
    .unwrap();
    assert!(oil_tpl.validate("oil_tpl").is_err());

    // Sandstorm supports negative remote_damage_reduction in [-1, 0].
    compile(
        serde_json::json!({"machine": "movement", "event": "emerge_finish"}),
        serde_json::json!({"kind":"spawn_terrain","terrain":"sandstorm","radius":20,"life_time":4,"remote_damage_reduction":-0.3}),
    )
    .unwrap();

    spawn.as_object_mut().unwrap().remove("rounds");
    assert!(compile(serde_json::json!("on_death"), spawn.clone()).is_err());
    spawn["life_time"] = 2.into();
    compile(
        serde_json::json!({"machine": "movement", "event": "emerge_finish"}),
        spawn,
    )
    .unwrap();

    let mut clear = serde_json::json!({"kind":"clear_terrain","radius":5,"kinds":["fire"]});
    compile(serde_json::json!("on_post_collision_tick"), clear.clone()).unwrap();
    assert!(compile(serde_json::json!("on_death"), clear.clone()).is_err());
    clear["kinds"] = serde_json::json!([]);
    assert!(compile(serde_json::json!("on_post_collision_tick"), clear).is_err());
}

#[test]
fn template_expansion_matches_inline_compiled_ir_identically() {
    let templates = tpl_map(&[("dynamic_rvo_spacing", DYNAMIC_RVO_TEMPLATE)]);
    let compiled_tpl = compile_call(
        &templates,
        r#"{"template":"dynamic_rvo_spacing","params":{"move_radius":3.4,"near_target_threshold":25}}"#,
    )
    .unwrap();
    let compiled_inline = compile_inline(
        r#"{"initial":"spread","states":{"spread":{"overlays":[{"type":"rvo_team_radius","radius":3.4}]},"engaged":{}},"transitions":[{"from":"spread","on":"on_post_move","guard":{"kind":"lock_target_edge_distance","op":"le","value":25},"to":"engaged"},{"from":"engaged","on":"on_post_move","guard":{"kind":"not","guard":{"kind":"lock_target_edge_distance","op":"le","value":25}},"to":"spread"}]}"#,
    )
    .unwrap();
    assert_eq!(compiled_tpl, compiled_inline);
    assert_eq!(compiled_tpl.emp_policy, BehaviorEmpPolicy::Suspend);
    assert_eq!(
        (compiled_tpl.states.len(), compiled_tpl.transitions.len()),
        (2, 2)
    );
}

#[test]
fn template_validation_and_expansion_reject_invalid_schemas_fail_closed() {
    let templates = tpl_map(&[
        ("dynamic_rvo_spacing", DYNAMIC_RVO_TEMPLATE),
        (
            "typed",
            r#"{"params":{"armor":"integer","flag":"boolean"},"initial":"on","states":{"on":{"overlays":[{"type":"stat_modifiers","armor_add":{"param":"armor"}}]}},"transitions":[]}"#,
        ),
    ]);

    for bad in [
        r#"{"template":"unknown","params":{}}"#,
        r#"{"template":"dynamic_rvo_spacing","params":{"move_radius":3.4}}"#,
        r#"{"template":"dynamic_rvo_spacing","params":{"move_radius":3.4,"near_target_threshold":25,"extra":1}}"#,
        r#"{"template":"dynamic_rvo_spacing","params":{"move_radius":true,"near_target_threshold":25}}"#,
        r#"{"template":"dynamic_rvo_spacing","params":{"move_radius":0,"near_target_threshold":25}}"#,
        r#"{"template":"dynamic_rvo_spacing","params":{"move_radius":-1,"near_target_threshold":25}}"#,
        r#"{"template":"dynamic_rvo_spacing","params":{"move_radius":3.4,"near_target_threshold":-5}}"#,
        r#"{"template":"typed","params":{"armor":50.5,"flag":true}}"#,
        r#"{"template":"typed","params":{"armor":50,"flag":1}}"#,
        r#"{"template":"typed","params":{"armor":-1,"flag":true}}"#,
    ] {
        assert!(compile_call(&templates, bad).is_err(), "reject {bad}");
    }
    assert!(
        compile_call(
            &templates,
            r#"{"template":"typed","params":{"armor":50,"flag":true}}"#
        )
        .is_ok()
    );

    let err = compile_inline(
        r#"{"initial":"s","states":{"s":{"overlays":[{"type":"rvo_team_radius","radius":{"param":"r"}}]}},"transitions":[]}"#,
    )
    .unwrap_err();
    assert!(
        err.contains("inline behavior cannot reference template parameter"),
        "{err}"
    );

    for bad_tpl in [
        r#"{"params":{},"initial":"a","states":{"a":{"overlays":[{"type":"rvo_team_radius","radius":{"param":"missing"}}]}},"transitions":[]}"#,
        r#"{"params":{"r":"seconds"},"initial":"a","states":{"a":{"overlays":[{"type":"rvo_team_radius","radius":{"param":"r"}}]}},"transitions":[]}"#,
        r#"{"params":{},"initial":"missing","states":{"a":{}},"transitions":[]}"#,
        r#"{"params":{},"initial":"a","states":{},"transitions":[]}"#,
        r#"{"params":{},"initial":"a","states":{"a":{}},"transitions":[{"from":"missing","on":"on_pre_step","to":"a"}]}"#,
        r#"{"params":{},"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","to":"missing"}]}"#,
        r#"{"params":{},"initial":"a","states":{"a":{}},"transitions":[{"from":["*","a"],"on":"on_pre_step","to":"a"}]}"#,
        r#"{"params":{},"initial":"a","states":{"a":{"overlays":[{"type":"stat_modifiers"}]}},"transitions":[]}"#,
        r#"{"params":{},"initial":"a","states":{"a":{"overlays":[{"type":"stat_modifiers","damage_rate":0}]}},"transitions":[]}"#,
        r#"{"params":{},"initial":"a","states":{"a":{"overlays":[{"type":"stat_modifiers","projectile_count_add":2147483648}]}},"transitions":[]}"#,
        r#"{"params":{},"initial":"a","states":{"a":{"overlays":[{"type":"rvo_team_radius","radius":2},{"type":"rvo_team_radius","radius":3}]}},"transitions":[]}"#,
        r#"{"params":{},"initial":"a","states":{"a":{"on_enter":[{"kind":"heal_self","life_rate":0.1}]}},"transitions":[]}"#,
    ] {
        let parsed: BehaviorTemplateSpec = crate::testing::decode_rule(bad_tpl).unwrap();
        assert!(parsed.validate("bad").is_err(), "reject {bad_tpl}");
    }

    assert!(
        crate::testing::decode_rule::<BehaviorEffect>(
            r#"{"template":"x","initial":"a","states":{"a":{}}}"#
        )
        .is_err()
    );
    assert!(
        crate::testing::decode_rule::<BehaviorTemplateSpec>(
            r#"{"initial":"a","states":{"a":{}},"machine":{}}"#
        )
        .is_err()
    );
    for bad_guard in [
        r#"{"kind":"always","guard":{"kind":"always"}}"#,
        r#"{"kind":"has_lock_target","extra":1}"#,
        r#"{"kind":"emp_disabled","foo":true}"#,
    ] {
        assert!(crate::testing::decode_rule::<BehaviorGuardSpec>(bad_guard).is_err());
    }
}

#[test]
fn charged_damage_reduction_and_hit_counter_shield_templates_compile_and_reject_bad_args() {
    let templates = tpl_map(&[
        (
            "charged_damage_reduction",
            r#"{"params":{"charges":"integer","damage_taken_rate":"rate"},"initial":"charged","emp_policy":"suspend","states":{"charged":{"on_enter":[{"kind":"set_counter","value":{"param":"charges"}}],"overlays":[{"type":"stat_modifiers","amplify_damage_rate":{"param":"damage_taken_rate"}}]},"depleted":{}},"transitions":[{"from":"charged","on":"on_damaged","guard":{"kind":"counter","op":"le","value":1},"actions":[{"kind":"set_counter","value":0}],"to":"depleted"},{"from":"charged","on":"on_damaged","guard":{"kind":"counter","op":"gt","value":1},"actions":[{"kind":"add_counter","by":-1}],"to":"charged"}]}"#,
        ),
        (
            "hit_counter_spawn_shield",
            &dsl::parse(
                "skill param first_hits: integer param hits_step: integer param max_spawns: integer
                param radius: meters param energy: integer_curve
                var hits: integer var spawns: integer initial counting
                state counting {
                    enter hits = first_hits
                    on primary_hit if hits <= 1 && spawns < max_spawns -> counting {
                        spawn_temporary_shield(radius, energy)
                        spawns += 1
                        hits = first_hits + spawns * hits_step
                    }
                }",
            )
            .unwrap()
            .to_string(),
        ),
    ]);

    let reactive = compile_call(
        &templates,
        r#"{"template":"charged_damage_reduction","params":{"charges":7,"damage_taken_rate":-0.8}}"#,
    )
    .unwrap();
    assert_eq!((reactive.states.len(), reactive.transitions.len()), (2, 2));

    let acc = compile_call(
        &templates,
        r#"{"template":"hit_counter_spawn_shield","params":{"first_hits":3,"hits_step":5,"max_spawns":100,"radius":40,"energy":[2500,5000,7500]}}"#,
    )
    .unwrap();
    assert_eq!(
        acc.transitions[0].on,
        CompiledTrigger::Hook(BehaviorHook::OnPrimaryHit)
    );

    for bad in [
        r#"{"template":"hit_counter_spawn_shield","params":{"first_hits":3,"hits_step":5,"max_spawns":100,"radius":40,"energy":[]}}"#,
        r#"{"template":"hit_counter_spawn_shield","params":{"first_hits":3,"hits_step":5,"max_spawns":100,"radius":40,"energy":[2500,0]}}"#,
        r#"{"template":"hit_counter_spawn_shield","params":{"first_hits":3,"hits_step":5,"max_spawns":100,"radius":0,"energy":2500}}"#,
        r#"{"template":"hit_counter_spawn_shield","params":{"first_hits":3,"hits_step":5,"max_spawns":100,"radius":40,"energy":2500.5}}"#,
    ] {
        assert!(compile_call(&templates, bad).is_err(), "reject {bad}");
    }
}

#[test]
fn behavior_primitives_fold_bool_params_compute_hit_windows_and_fail_closed() {
    let templates = tpl_map(&[(
        "auto_recovery",
        r#"{"params":{"start_time":"seconds","interval":"seconds","life_rate":"rate","underground_only":"boolean"},"initial":"w","states":{"w":{"on_enter":[{"kind":"set_timer","slot":"delay","value":-1},{"kind":"set_timer","slot":"primary","value":0}]}},"transitions":[{"from":"w","on":"on_post_deployment_tick","guard":{"kind":"all","guards":[{"kind":"life_below_max"},{"kind":"any","guards":[{"kind":"not","guard":{"kind":"bool_param","value":{"param":"underground_only"}}},{"kind":"in_state","machine":"movement","state":"underground"}]},{"kind":"timer","slot":"delay","op":"ge","value":{"param":"start_time"},"after_step":true},{"kind":"timer","slot":"primary","op":"ge","value":{"param":"interval"},"after_step":true}]},"actions":[{"kind":"set_timer","slot":"primary","value":0},{"kind":"heal_self","life_rate":{"param":"life_rate"}}],"to":"w"}]}"#,
    )]);

    let rec_ir = compile_call(
        &templates,
        r#"{"template":"auto_recovery","params":{"start_time":0,"interval":0.1,"life_rate":0.0045,"underground_only":false}}"#,
    )
    .unwrap();
    assert!(rec_ir.subscribes_hook(BehaviorHook::OnPostDeploymentTick));
    assert_eq!(rec_ir.hit_history_window_q32(), None);
    assert!(!rec_ir.has_machine_refs());

    let rec_ug = compile_call(
        &templates,
        r#"{"template":"auto_recovery","params":{"start_time":0,"interval":0.1,"life_rate":0.02,"underground_only":true}}"#,
    )
    .unwrap();
    assert_eq!(
        rec_ug.machine_states,
        vec![MachineStateRef {
            machine: BehaviorMachineKind::Movement,
            state: "underground".to_owned(),
        }]
    );

    let bounded = compile_inline(
        r#"{"initial":"t","states":{"t":{}},"transitions":[{"from":"t","on":"on_hit_target_died","guard":{"kind":"all","guards":[{"kind":"life_below_max"},{"kind":"hit_context","max_window":2,"max_distance":15}]},"actions":[{"kind":"recycle_wreckage_heal"}],"to":"t"}]}"#,
    )
    .unwrap();
    assert_eq!(bounded.hit_history_window_q32(), Some(Some(2_i64 << 32)));

    let unbounded = compile_inline(
        r#"{"initial":"a","emp_policy":"explicit","states":{"a":{"overlays":[{"type":"scaled_stat_modifiers","damage_rate_per_counter":0.1}]}},"transitions":[{"from":"a","on":"on_hit_target_killed","actions":[{"kind":"add_counter","by":1}],"to":"a"}]}"#,
    )
    .unwrap();
    assert_eq!(unbounded.hit_history_window_q32(), Some(None));

    for bad in [
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","guard":{"kind":"bool_param","value":true},"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_damaged","guard":{"kind":"life_ratio","op":"le","value":1.5},"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_lethal_hit","guard":{"kind":"hit_context","main_skill":false,"extra_skill":false},"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_hit_target_died","guard":{"kind":"hit_context","max_window":0},"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_hit_target_died","guard":{"kind":"hit_context","max_distance":-1},"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{"overlays":[{"type":"visibility","visibility":"stealth"},{"type":"visibility","visibility":"normal"}]}},"transitions":[]}"#,
        r#"{"initial":"a","states":{"a":{"overlays":[{"type":"team_anchor"},{"type":"team_anchor"}]}},"transitions":[]}"#,
        r#"{"initial":"a","states":{"a":{"overlays":[{"type":"scaled_stat_modifiers","damage_rate_per_counter":0}]}},"transitions":[]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_post_deployment_tick","actions":[{"kind":"heal_self","life_rate":0,"flat":0}],"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_late_healing_tick","actions":[{"kind":"heal_area","range":10,"flat_heal":0,"max_life_rate":0,"units_only":true,"include_air":true,"include_enemies":false}],"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_lethal_hit","actions":[{"kind":"detonate_target","damage_base":0,"range":12,"include_allies":true,"scale_with_tower":true}],"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_lethal_hit","actions":[{"kind":"detonate_target","damage_base":[100,0],"range":12,"include_allies":true,"scale_with_tower":true}],"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_lethal_hit","actions":[{"kind":"detonate_target","damage_base":[],"range":12,"include_allies":true,"scale_with_tower":true}],"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_lethal_hit","actions":[{"kind":"detonate_target","damage_base":100,"range":0,"include_allies":true,"scale_with_tower":true}],"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_late_healing_tick","actions":[{"kind":"heal_area","range":10,"flat_heal":100,"max_life_rate":0,"units_only":false,"include_air":true,"include_enemies":false}],"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{"on_enter":[{"kind":"heal_self","life_rate":0.1}]}},"transitions":[]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","actions":[{"kind":"heal_self","life_rate":0.1}],"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_damaged","actions":[{"kind":"heal_area","range":10,"flat_heal":100,"max_life_rate":0,"units_only":true,"include_air":true,"include_enemies":false}],"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_hit_target_killed","actions":[{"kind":"recycle_wreckage_heal"}],"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_primary_hit","actions":[{"kind":"detonate_target","damage_base":100,"range":12,"include_allies":true,"scale_with_tower":true}],"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","actions":[{"kind":"collapse_team_if_last_anchor","reason":"dominion_core"}],"to":"a"}]}"#,
    ] {
        assert!(compile_inline(bad).is_err(), "reject {bad}");
    }
}

#[test]
fn inline_and_template_canonical_serialization_and_explicit_null_rejection() {
    let inline_bool: BehaviorMachineSpec = crate::testing::decode_rule(
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","guard":{"kind":"bool_literal","value":true},"to":"a"}]}"#,
    )
    .unwrap();
    let ser = serde_json::to_string(&inline_bool).unwrap();
    assert!(ser.contains(r#""kind":"bool_literal""#) && !ser.contains("bool_param"));
    assert!(
        BehaviorEffect::Inline(inline_bool)
            .compile("ok", &BTreeMap::new())
            .is_ok()
    );

    let inline_hit: BehaviorMachineSpec = crate::testing::decode_rule(
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_lethal_hit","guard":{"kind":"hit_context","main_skill":true,"extra_skill":true,"allow_secondary":true},"to":"a"}]}"#,
    )
    .unwrap();
    let ser_hit = serde_json::to_string(&inline_hit).unwrap();
    assert!(
        !ser_hit.contains("main_skill")
            && !ser_hit.contains("extra_skill")
            && !ser_hit.contains("allow_secondary")
    );

    let inline_clear: BehaviorMachineSpec = crate::testing::decode_rule(
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_post_collision_tick","actions":[{"kind":"clear_terrain","radius":5,"add_collision_radius":false,"kinds":["fire"]}],"to":"a"}]}"#,
    )
    .unwrap();
    assert!(
        !serde_json::to_string(&inline_clear)
            .unwrap()
            .contains("add_collision_radius")
    );

    let tpl_param: BehaviorTemplateSpec = crate::testing::decode_rule(
        r#"{"params":{"flag":"boolean"},"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","guard":{"kind":"bool_param","value":{"param":"flag"}},"to":"a"}]}"#,
    )
    .unwrap();
    assert!(
        serde_json::to_string(&tpl_param)
            .unwrap()
            .contains(r#""kind":"bool_param""#)
    );
    assert!(tpl_param.validate("tpl_param").is_ok());

    let tpl_lit: BehaviorTemplateSpec = crate::testing::decode_rule(
        r#"{"params":{},"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","guard":{"kind":"bool_literal","value":true},"to":"a"}]}"#,
    )
    .unwrap();
    assert!(tpl_lit.validate("tpl_lit").is_err());

    for null_json in [
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_lethal_hit","guard":{"kind":"hit_context","main_skill":null},"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_lethal_hit","guard":{"kind":"hit_context","extra_skill":null},"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_lethal_hit","guard":{"kind":"hit_context","allow_secondary":null},"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_post_collision_tick","actions":[{"kind":"clear_terrain","radius":5,"add_collision_radius":null,"kinds":["fire"]}],"to":"a"}]}"#,
    ] {
        assert!(crate::testing::decode_rule::<BehaviorMachineSpec>(null_json).is_err());
    }
}

#[test]
fn slot_control_and_preemption_primitives_compile_and_reject_bad_hooks_and_slots() {
    let compiled = compile_inline(
        r#"{"initial":"ready","emp_policy":"explicit","states":{"ready":{},"active":{}},"transitions":[{"from":"ready","on":"on_slot_start_check","guard":{"kind":"all","guards":[{"kind":"slot_is","slot":"special"},{"kind":"can_preempt"},{"kind":"main_at_rest"},{"kind":"slot_target_in_range","slot":"special"}]},"actions":[{"kind":"authorize_slot_start"}],"to":"ready"},{"from":"ready","on":"on_slot_leave_idle","guard":{"kind":"slot_is","slot":"special"},"actions":[{"kind":"try_preempt","slot":"special","mode":"transient"},{"kind":"set_motion_driver","slot":"special"}],"to":"active"},{"from":"active","on":"on_slot_blow_committed","guard":{"kind":"slot_is","slot":"special"},"actions":[{"kind":"add_counter","by":1}],"to":"active"},{"from":"active","on":"on_slot_enter_idle","guard":{"kind":"slot_is","slot":"special"},"actions":[{"kind":"release_preemption","slot":"special"},{"kind":"enter_motion_idle"}],"to":"ready"},{"from":"ready","on":"on_preemptive_check","guard":{"kind":"all","guards":[{"kind":"not","guard":{"kind":"has_permanent_preemption"}},{"kind":"life_ratio","op":"le","value":0.5}]},"actions":[{"kind":"try_preempt","slot":"charge","mode":"permanent"},{"kind":"reset_slot","slot":"charge"},{"kind":"apply_self_buff","buff":{"slug":"charge_rush","duration":"permanent","move_speed_value":20}}],"to":"active"}]}"#,
    )
    .unwrap();

    let declared: BTreeMap<String, u8> = ["main", "special", "charge"]
        .into_iter()
        .map(|s| (s.to_owned(), 1))
        .collect();
    validate_unit_slot_refs("unit_ok", &compiled, &declared).unwrap();
    let missing: BTreeMap<String, u8> = ["main", "special"]
        .into_iter()
        .map(|s| (s.to_owned(), 1))
        .collect();
    assert!(
        validate_unit_slot_refs("unit_missing", &compiled, &missing)
            .unwrap_err()
            .contains("charge")
    );

    for bad in [
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","actions":[{"kind":"authorize_slot_start"}],"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","guard":{"kind":"slot_is","slot":"special"},"to":"a"}]}"#,
    ] {
        assert!(compile_inline(bad).is_err());
    }
}

#[test]
fn domain_timer_motion_stop_and_siege_primitives_validate_fail_closed() {
    let compiled = compile_inline(
        r#"{"initial":"idle","start_phase":"early","emp_policy":"explicit","states":{"idle":{},"cloaked":{"overlays":[{"type":"visibility","visibility":"disappear"},{"type":"motion_stop"}]}},"transitions":[{"from":"idle","on":"on_fight_start","guard":{"kind":"has_slot","slot":"main"},"actions":[{"kind":"set_physical_domain","domain":"opposite"},{"kind":"set_modifier_domain","domain":"opposite"},{"kind":"schedule_timer","delay":1.5,"allow_dead":true}],"to":"cloaked"},{"from":"idle","on":"on_unit_joined","guard":{"kind":"from_travel"},"to":"cloaked"},{"from":"cloaked","on":"on_post_hit_expiry_tick","guard":{"kind":"all","guards":[{"kind":"alive"},{"kind":"main_searcher_active"},{"kind":"has_target","target":"nearest"},{"kind":"target_distance","target":"nearest","metric":"edge2d","op":"le","to_main_range":true},{"kind":"domain_is","domain":"opposite"},{"kind":"has_enemy_in_main_range"}]},"to":"idle"},{"from":"cloaked","on":"on_timer_fired","actions":[{"kind":"lock_slot","slot":"melee"},{"kind":"unlock_slot","slot":"melee"},{"kind":"set_body_enabled","enabled":false},{"kind":"clear_command"}],"to":"idle"},{"from":"cloaked","on":"on_slot_cycle_completed","actions":[{"kind":"heal_self","life_rate":1,"ignore_disable":true}],"to":"idle"},{"from":"*","on":"on_fight_end","actions":[{"kind":"cancel_timers"}],"to":"idle"}]}"#,
    )
    .unwrap();
    assert_eq!(compiled.start_phase, BehaviorStartPhase::Early);
    assert!(compiled.changes_domain());

    let only_main: BTreeMap<String, u8> = [("main".to_owned(), 1)].into_iter().collect();
    assert!(
        validate_unit_slot_refs("u", &compiled, &only_main)
            .unwrap_err()
            .contains("melee")
    );

    let siege = compile_inline(
        r#"{"initial":"a","states":{"a":{"overlays":[{"type":"motion_stop"},{"type":"export_siege_elapsed"}]}},"transitions":[{"from":"a","on":"on_post_terrain_tick","actions":[{"kind":"advance_timer"}],"to":"a"},{"from":"a","on":"on_pre_step","guard":{"kind":"combat_active"},"to":"a"}]}"#,
    )
    .unwrap();
    assert_eq!(siege.states[0].overlays.len(), 2);

    for bad in [
        r#"{"initial":"a","states":{"a":{"overlays":[{"type":"motion_stop"},{"type":"motion_stop"}]}},"transitions":[]}"#,
        r#"{"initial":"a","states":{"a":{"overlays":[{"type":"export_siege_elapsed"},{"type":"export_siege_elapsed"}]}},"transitions":[]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","guard":{"kind":"target_distance","target":"nearest","metric":"edge2d","op":"le","value":5,"to_main_range":true},"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","guard":{"kind":"target_distance","target":"nearest","metric":"edge2d","op":"le"},"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_timer_fired","actions":[{"kind":"heal_self","life_rate":1,"ignore_disable":false}],"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_late_healing_tick","actions":[{"kind":"heal_self","life_rate":1.01,"ignore_disable":true}],"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","actions":[{"kind":"begin_slot_reload","slot":"main"}],"to":"a"}]}"#,
    ] {
        assert!(compile_inline(bad).is_err(), "reject {bad}");
    }
}

#[test]
fn machine_event_actions_and_production_triggers_validate_and_compile() {
    use crate::pack_rules::{BuiltinProductionTrigger, ProductionEffect, ProductionTrigger};

    let templates = tpl_map(&[(
        "scale_tpl",
        r#"{"params":{"exit_rate":"rate","bad_curve":"integer_curve"},"initial":"idle","states":{"idle":{}},"transitions":[{"from":"idle","on":{"machine":"movement","event":"emerge_start"},"actions":[{"kind":"machine_action","machine":"movement","action":"scale_transition_time","params":{"rate":{"param":"exit_rate"}}}],"to":"idle"},{"from":"idle","on":{"machine":"movement","event":"emerge_finish"},"actions":[{"kind":"heal_self","life_rate":0.1},{"kind":"heal_self","life_rate":0.2,"ignore_disable":true},{"kind":"apply_self_buff","buff":{"slug":"b","duration":1,"move_speed_rate":0.1}}],"to":"idle"}]}"#,
    )]);
    let compiled = compile_call(
        &templates,
        r#"{"template":"scale_tpl","params":{"exit_rate":-0.5,"bad_curve":1}}"#,
    )
    .unwrap();
    assert_eq!(
        (
            compiled.machine_events.len(),
            compiled.machine_actions.len()
        ),
        (2, 1)
    );
    assert_eq!(
        compiled.machine_actions[0].params.get("rate"),
        Some(&CompiledMachineArg::ScalarQ32 {
            q32: -(crate::fixed::Q32_ONE / 2),
            dimension: Some(BehaviorParamType::Rate),
        })
    );

    for bad in [
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","actions":[{"kind":"machine_action","machine":"movement","action":"scale_transition_time","params":{"rate":-0.5}}],"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{"on_enter":[{"kind":"machine_action","machine":"movement","action":"scale_transition_time"}]}},"transitions":[]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","guard":{"kind":"bool_literal","value":false},"actions":[{"kind":"recycle_wreckage_heal"}],"to":"a"}]}"#,
    ] {
        assert!(compile_inline(bad).is_err(), "reject {bad}");
    }
    let bad_curve: BehaviorTemplateSpec = crate::testing::decode_rule(
        r#"{"params":{"curve":"integer_curve"},"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":{"machine":"movement","event":"emerge_start"},"actions":[{"kind":"machine_action","machine":"movement","action":"scale_transition_time","params":{"rate":{"param":"curve"}}}],"to":"a"}]}"#,
    )
    .unwrap();
    assert!(bad_curve.validate("bad_curve").is_err());

    let periodic: ProductionEffect = crate::testing::decode_rule(
        r#"{"trigger":"periodic","spec":{"unit":"trooper","level":1,"max_batch":1,"max_alive":2,"per_time":1,"appear":"immediate","interval":5}}"#,
    )
    .unwrap();
    assert_eq!(
        periodic.trigger,
        ProductionTrigger::Builtin(BuiltinProductionTrigger::Periodic)
    );
    periodic.validate("periodic").unwrap();

    let on_event: ProductionEffect = crate::testing::decode_rule(
        r#"{"trigger":{"machine":"movement","event":"emerge_start"},"spec":{"unit":"larva","level":"parent","max_batch":1,"max_alive":99,"per_time":1,"appear":"underground_emerge","produce_time":1,"summon_time":2}}"#,
    )
    .unwrap();
    assert_eq!(
        on_event.trigger,
        ProductionTrigger::MachineEvent(MachineEventRef::movement("emerge_start"))
    );
    on_event.validate("on_event").unwrap();

    let bad_event: ProductionEffect = crate::testing::decode_rule(
        r#"{"trigger":{"machine":"movement","event":"BAD EVENT"},"spec":{"unit":"larva","level":"parent","max_batch":1,"max_alive":99,"per_time":1,"appear":"underground_emerge","produce_time":1,"summon_time":2}}"#,
    )
    .unwrap();
    assert!(bad_event.validate("bad_event").is_err());
}

#[test]
fn static_pruning_drops_disabled_guarded_transitions_and_machine_refs() {
    let gated = tpl_map(&[(
        "gated_tpl",
        r#"{"params":{"enabled":"boolean"},"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_slot_start_check","guard":{"kind":"all","guards":[{"kind":"bool_param","value":{"param":"enabled"}},{"kind":"slot_is","slot":"main"}]},"actions":[{"kind":"authorize_slot_start"}],"to":"a"},{"from":"a","on":"on_hit_target_died","guard":{"kind":"all","guards":[{"kind":"bool_param","value":{"param":"enabled"}},{"kind":"hit_context","max_window":5}]},"actions":[{"kind":"recycle_wreckage_heal"}],"to":"a"},{"from":"a","on":{"machine":"movement","event":"emerge_start"},"guard":{"kind":"all","guards":[{"kind":"bool_param","value":{"param":"enabled"}},{"kind":"in_state","machine":"movement","state":"underground"}]},"actions":[{"kind":"machine_action","machine":"movement","action":"scale_transition_time","params":{"rate":-0.5}}],"to":"a"}]}"#,
    )]);
    let disabled = compile_call(
        &gated,
        r#"{"template":"gated_tpl","params":{"enabled":false}}"#,
    )
    .unwrap();
    assert_eq!(disabled.transitions.len(), 0);
    assert!(!disabled.has_machine_refs() && disabled.hit_history_window_q32().is_none());
}

#[test]
fn detonate_target_accepts_integer_curve_and_rejects_legacy_scale_with_modifiers() {
    let tpl = tpl_map(&[(
        "det",
        r#"{"params":{"dmg":"integer_curve","range":"meters","tower":"boolean"},"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_lethal_hit","actions":[{"kind":"detonate_target","damage_base":{"param":"dmg"},"range":{"param":"range"},"include_allies":true,"scale_with_tower":{"param":"tower"}}],"to":"a"}]}"#,
    )]);
    let scalar = compile_call(
        &tpl,
        r#"{"template":"det","params":{"dmg":115,"range":12,"tower":true}}"#,
    )
    .unwrap();
    assert!(matches!(
        &scalar.transitions[0].actions[0],
        CompiledBehaviorAction::DetonateTarget {
            damage_base: crate::pack_rules::ScalarOrByLevel::Scalar(115),
            scale_with_tower: true,
            ..
        }
    ));
    let curve = compile_call(
        &tpl,
        r#"{"template":"det","params":{"dmg":[100,200,300],"range":12,"tower":false}}"#,
    )
    .unwrap();
    assert!(matches!(
        &curve.transitions[0].actions[0],
        CompiledBehaviorAction::DetonateTarget {
            damage_base: crate::pack_rules::ScalarOrByLevel::ByLevel(rows),
            scale_with_tower: false,
            ..
        } if rows.as_slice() == [100, 200, 300]
    ));
    assert!(
        crate::testing::decode_rule::<BehaviorMachineSpec>(
            r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_lethal_hit","actions":[{"kind":"detonate_target","damage_base":100,"range":12,"include_allies":true,"scale_with_modifiers":true}],"to":"a"}]}"#,
        )
        .is_err()
    );
}

#[test]
fn template_validate_and_compile_with_args_both_enforce_declared_param_dimensions() {
    let cases = [
        (
            r#"{"params":{"dist":"meters"},"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","actions":[{"kind":"set_timer","value":{"param":"dist"}}],"to":"a"}]}"#,
            r#"{"dist": 2}"#,
            "expected seconds",
        ),
        (
            r#"{"params":{"wait":"seconds"},"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_post_move","guard":{"kind":"lock_target_edge_distance","op":"le","value":{"param":"wait"}},"to":"a"}]}"#,
            r#"{"wait": 5}"#,
            "expected meters",
        ),
        (
            r#"{"params":{"ratio":"rate"},"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","actions":[{"kind":"set_timer","value":{"param":"ratio"}}],"to":"a"}]}"#,
            r#"{"ratio": 0.5}"#,
            "expected seconds",
        ),
        (
            r#"{"params":{"n":"integer"},"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","actions":[{"kind":"set_counter","value":{"param":"undeclared"}}],"to":"a"}]}"#,
            r#"{"n": 1}"#,
            "undeclared parameter",
        ),
    ];
    for (tpl_json, args_json, expected_err) in cases {
        let tpl: BehaviorTemplateSpec = crate::testing::decode_rule(tpl_json).unwrap();
        let args: BTreeMap<String, BehaviorParamValue> =
            crate::testing::decode_rule(args_json).unwrap();
        let validate_err = tpl.validate("tpl").unwrap_err();
        let compile_err = tpl.compile_with_args("tpl", &args).unwrap_err();
        assert!(
            validate_err.contains(expected_err),
            "validate: {validate_err}"
        );
        assert!(
            compile_err.contains(expected_err),
            "compile_with_args: {compile_err}"
        );
    }
}

#[test]
fn slot_reloading_guard_compiles_on_slot_pre_update_and_fails_closed_elsewhere() {
    let valid: BehaviorMachineSpec = crate::testing::decode_rule(
        r#"{"initial":"reloading","states":{"reloading":{}},"transitions":[{"from":"reloading","on":"on_slot_pre_update","guard":{"kind":"all","guards":[{"kind":"slot_is","slot":"main"},{"kind":"not","guard":{"kind":"slot_reloading"}}]},"actions":[{"kind":"begin_slot_reload","slot":"main"}],"to":"reloading"}]}"#,
    )
    .unwrap();
    let compiled = valid.compile("reload_guard_ok").unwrap();
    assert_eq!(
        compiled.transitions[0].guard,
        CompiledGuard::All(vec![
            CompiledGuard::SlotIs {
                slot: "main".to_owned(),
            },
            CompiledGuard::Not(Box::new(CompiledGuard::SlotReloading)),
        ])
    );

    for bad_hook in ["on_slot_blow_committed", "on_pre_step"] {
        let invalid: BehaviorMachineSpec = crate::testing::decode_rule(&format!(
            r#"{{"initial":"reloading","states":{{"reloading":{{}}}},"transitions":[{{"from":"reloading","on":"{bad_hook}","guard":{{"kind":"slot_reloading"}},"to":"reloading"}}]}}"#
        ))
        .unwrap();
        let err = invalid.compile("reload_guard_bad").unwrap_err();
        assert!(
            err.contains("slot_reloading guard is only valid on on_slot_pre_update"),
            "{bad_hook}: {err}"
        );
    }
}

#[test]
fn scaled_stat_modifiers_reject_conflicting_named_and_legacy_sources() {
    for overlays in [
        r#"[{"type":"scaled_stat_modifiers","source":"kills","damage_rate_per_counter":0.1},{"type":"scaled_stat_modifiers","damage_rate_per_counter":0.2}]"#,
        r#"[{"type":"scaled_stat_modifiers","damage_rate_per_counter":0.2},{"type":"scaled_stat_modifiers","source":"kills","damage_rate_per_counter":0.1}]"#,
        r#"[{"type":"scaled_stat_modifiers","source":"kills","damage_rate_per_counter":0.1},{"type":"scaled_stat_modifiers","source":"other","damage_rate_per_counter":0.2}]"#,
    ] {
        let tpl: BehaviorTemplateSpec = crate::testing::decode_rule(&format!(
            r#"{{"variables":{{"kills":"integer","other":"integer"}},"initial":"active","states":{{"active":{{"overlays":{overlays}}}}},"transitions":[]}}"#
        ))
        .unwrap();
        let err = tpl.validate("conflict_scaled").unwrap_err();
        assert!(err.contains("conflicting scaled sources"), "{err}");
    }
}
