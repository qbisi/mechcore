use std::collections::BTreeMap;

use super::*;

const DYNAMIC_RVO_TEMPLATE: &str = r#"{
    "params": {
        "move_radius": "meters",
        "near_target_threshold": "meters"
    },
    "initial": "spread",
    "states": {
        "spread": {
            "overlays": [
                {"type": "rvo_team_radius", "radius": {"param": "move_radius"}}
            ]
        },
        "engaged": {}
    },
    "transitions": [
        {
            "from": "spread",
            "on": "on_post_move",
            "guard": {
                "kind": "lock_target_edge_distance",
                "op": "le",
                "value": {"param": "near_target_threshold"}
            },
            "to": "engaged"
        },
        {
            "from": "engaged",
            "on": "on_post_move",
            "guard": {
                "kind": "not",
                "guard": {
                    "kind": "lock_target_edge_distance",
                    "op": "le",
                    "value": {"param": "near_target_threshold"}
                }
            },
            "to": "spread"
        }
    ]
}"#;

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
        ("radius", serde_json::json!(0)),
        ("life_time", serde_json::json!(1)),
        ("remote_damage_reduction", serde_json::json!(1)),
        ("terrain", serde_json::json!("oil")),
    ] {
        let mut bad = spawn.clone();
        bad[key] = value;
        assert!(compile(serde_json::json!("on_death"), bad).is_err());
    }
    let oil_tpl: BehaviorTemplateSpec = serde_json::from_value(serde_json::json!({
        "params": {},
        "initial": "ready",
        "states": {"ready": {}},
        "transitions": [{
            "from": "ready",
            "on": "on_death",
            "actions": [{"kind": "spawn_terrain", "terrain": "oil", "radius": 5, "rounds": 1}],
            "to": "ready"
        }]
    }))
    .unwrap();
    assert!(oil_tpl.validate("oil_tpl").is_err());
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
    let tpl: BehaviorTemplateSpec =
        serde_json::from_str(DYNAMIC_RVO_TEMPLATE).expect("parse template");
    tpl.validate("dynamic_rvo_spacing")
        .expect("template validates");
    let mut templates = BTreeMap::new();
    templates.insert("dynamic_rvo_spacing".to_owned(), tpl.into());

    let from_template: BehaviorEffect = serde_json::from_str(
        r#"{
            "template": "dynamic_rvo_spacing",
            "params": {"move_radius": 3.4, "near_target_threshold": 25}
        }"#,
    )
    .expect("parse template ref");
    let inline: BehaviorEffect = serde_json::from_str(
        r#"{
            "initial": "spread",
            "states": {
                "spread": {
                    "overlays": [{"type": "rvo_team_radius", "radius": 3.4}]
                },
                "engaged": {}
            },
            "transitions": [
                {
                    "from": "spread",
                    "on": "on_post_move",
                    "guard": {"kind": "lock_target_edge_distance", "op": "le", "value": 25},
                    "to": "engaged"
                },
                {
                    "from": "engaged",
                    "on": "on_post_move",
                    "guard": {
                        "kind": "not",
                        "guard": {"kind": "lock_target_edge_distance", "op": "le", "value": 25}
                    },
                    "to": "spread"
                }
            ]
        }"#,
    )
    .expect("parse inline");

    let compiled_tpl = from_template
        .compile("from_template", &templates)
        .expect("compile template");
    let compiled_inline = inline
        .compile("inline", &templates)
        .expect("compile inline");
    assert_eq!(compiled_tpl, compiled_inline);
    assert_eq!(compiled_tpl.emp_policy, BehaviorEmpPolicy::Suspend);
    assert_eq!(compiled_tpl.states.len(), 2);
    assert_eq!(compiled_tpl.transitions.len(), 2);
}

#[test]
fn template_validation_and_expansion_reject_invalid_schemas_fail_closed() {
    let tpl: BehaviorTemplateSpec =
        serde_json::from_str(DYNAMIC_RVO_TEMPLATE).expect("parse template");
    let mut templates = BTreeMap::new();
    templates.insert("dynamic_rvo_spacing".to_owned(), tpl.into());

    // Unknown template, missing param, extra param, wrong-type param, non-positive radius, negative distance.
    for raw in [
        r#"{"template":"unknown","params":{}}"#,
        r#"{"template":"dynamic_rvo_spacing","params":{"move_radius":3.4}}"#,
        r#"{"template":"dynamic_rvo_spacing","params":{"move_radius":3.4,"near_target_threshold":25,"extra":1}}"#,
        r#"{"template":"dynamic_rvo_spacing","params":{"move_radius":true,"near_target_threshold":25}}"#,
        r#"{"template":"dynamic_rvo_spacing","params":{"move_radius":0,"near_target_threshold":25}}"#,
        r#"{"template":"dynamic_rvo_spacing","params":{"move_radius":-1,"near_target_threshold":25}}"#,
        r#"{"template":"dynamic_rvo_spacing","params":{"move_radius":3.4,"near_target_threshold":-5}}"#,
    ] {
        let effect: BehaviorEffect = serde_json::from_str(raw).expect("parse call");
        assert!(
            effect.compile("bad_call", &templates).is_err(),
            "expected failure for {raw}"
        );
    }

    // Inline machines must fail closed on any `{"param": ...}` reference.
    let inline_with_param: BehaviorEffect = serde_json::from_str(
        r#"{
            "initial": "spread",
            "states": {"spread": {"overlays": [{"type": "rvo_team_radius", "radius": {"param": "r"}}]}},
            "transitions": []
        }"#,
    )
    .expect("parse inline with param");
    let err = inline_with_param
        .compile("inline_param", &templates)
        .expect_err("inline behavior must reject template param refs");
    assert!(
        err.contains("inline behavior cannot reference template parameter"),
        "{err}"
    );

    // Strict integer & boolean param type checking.
    let typed_tpl: BehaviorTemplateSpec = serde_json::from_str(
        r#"{
            "params": {"armor": "integer", "flag": "boolean"},
            "initial": "on",
            "states": {"on": {"overlays": [{"type": "stat_modifiers", "armor_add": {"param": "armor"}}]}},
            "transitions": []
        }"#,
    )
    .expect("parse typed template");
    typed_tpl.validate("typed").expect("validates");
    let mut typed_map = BTreeMap::new();
    typed_map.insert("typed".to_owned(), typed_tpl.into());
    let ok: BehaviorEffect =
        serde_json::from_str(r#"{"template":"typed","params":{"armor":50,"flag":true}}"#).unwrap();
    assert!(ok.compile("ok", &typed_map).is_ok());
    for bad in [
        r#"{"template":"typed","params":{"armor":50.5,"flag":true}}"#,
        r#"{"template":"typed","params":{"armor":50,"flag":1}}"#,
        r#"{"template":"typed","params":{"armor":-1,"flag":true}}"#,
    ] {
        let eff: BehaviorEffect = serde_json::from_str(bad).unwrap();
        assert!(eff.compile("bad", &typed_map).is_err(), "reject {bad}");
    }

    // Undeclared param ref, wrong param dimension, invalid state refs, empty states, wildcard in list,
    // invalid literal modifiers, and invalid hook placement on uninstantiated templates.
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
        let parsed: BehaviorTemplateSpec =
            serde_json::from_str(bad_tpl).expect("deserialize bad template");
        assert!(
            parsed.validate("bad").is_err(),
            "expected template validation failure for {bad_tpl}"
        );
    }

    // Mixing template & inline fields or injecting unknown fields (including on empty
    // guard variants) fails closed during deserialization.
    assert!(
        serde_json::from_str::<BehaviorEffect>(
            r#"{"template":"x","initial":"a","states":{"a":{}}}"#
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<BehaviorTemplateSpec>(
            r#"{"initial":"a","states":{"a":{}},"machine":{}}"#
        )
        .is_err()
    );
    for bad_guard in [
        r#"{"kind":"always","guard":{"kind":"always"}}"#,
        r#"{"kind":"has_lock_target","extra":1}"#,
        r#"{"kind":"emp_disabled","foo":true}"#,
    ] {
        assert!(
            serde_json::from_str::<BehaviorGuardSpec>(bad_guard).is_err(),
            "expected BehaviorGuardSpec to reject unknown fields: {bad_guard}"
        );
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn charged_damage_reduction_and_hit_counter_shield_templates_compile_and_reject_bad_args() {
    let charged_tpl: BehaviorTemplateSpec = serde_json::from_str(
        r#"{
            "params": {"charges": "integer", "damage_taken_rate": "rate"},
            "initial": "charged",
            "emp_policy": "suspend",
            "states": {
                "charged": {
                    "on_enter": [{"kind": "set_counter", "value": {"param": "charges"}}],
                    "overlays": [
                        {"type": "stat_modifiers", "amplify_damage_rate": {"param": "damage_taken_rate"}}
                    ]
                },
                "depleted": {}
            },
            "transitions": [
                {
                    "from": "charged",
                    "on": "on_damaged",
                    "guard": {"kind": "counter", "op": "le", "value": 1},
                    "actions": [{"kind": "set_counter", "value": 0}],
                    "to": "depleted"
                },
                {
                    "from": "charged",
                    "on": "on_damaged",
                    "guard": {"kind": "counter", "op": "gt", "value": 1},
                    "actions": [{"kind": "add_counter", "by": -1}],
                    "to": "charged"
                }
            ]
        }"#,
    )
    .expect("parse charged template");
    charged_tpl
        .validate("charged_damage_reduction")
        .expect("validate charged template");

    let hit_counter_tpl: BehaviorTemplateSpec = serde_json::from_str(
        r#"{
            "params": {
                "first_hits": "integer",
                "hits_step": "integer",
                "max_spawns": "integer",
                "radius": "meters",
                "energy": "integer_curve"
            },
            "initial": "counting",
            "emp_policy": "suspend",
            "states": {
                "counting": {
                    "on_enter": [{"kind": "set_counter", "value": {"param": "first_hits"}}]
                },
                "exhausted": {}
            },
            "transitions": [
                {
                    "from": "counting",
                    "on": "on_primary_hit",
                    "guard": {
                        "kind": "all",
                        "guards": [
                            {"kind": "counter", "op": "le", "value": 1},
                            {"kind": "cycles", "op": "lt", "value": {"param": "max_spawns"}}
                        ]
                    },
                    "actions": [
                        {"kind": "spawn_temporary_shield", "radius": {"param": "radius"}, "energy": {"param": "energy"}},
                        {"kind": "add_cycles", "by": 1},
                        {"kind": "set_counter_linear", "base": {"param": "first_hits"}, "step": {"param": "hits_step"}}
                    ],
                    "to": "counting"
                },
                {
                    "from": "counting",
                    "on": "on_primary_hit",
                    "guard": {"kind": "counter", "op": "gt", "value": 1},
                    "actions": [{"kind": "add_counter", "by": -1}],
                    "to": "counting"
                }
            ]
        }"#,
    )
    .expect("parse hit_counter template");
    hit_counter_tpl
        .validate("hit_counter_spawn_shield")
        .expect("validate hit_counter template");

    let mut templates = BTreeMap::new();
    templates.insert("charged_damage_reduction".to_owned(), charged_tpl.into());
    templates.insert(
        "hit_counter_spawn_shield".to_owned(),
        hit_counter_tpl.into(),
    );

    let reactive: BehaviorEffect = serde_json::from_str(
        r#"{"template":"charged_damage_reduction","params":{"charges":7,"damage_taken_rate":-0.8}}"#,
    )
    .expect("parse reactive call");
    let compiled_reactive = reactive
        .compile("reactive", &templates)
        .expect("compile reactive");
    assert_eq!(compiled_reactive.states.len(), 2);
    assert_eq!(compiled_reactive.transitions.len(), 2);

    let accumulator: BehaviorEffect = serde_json::from_str(
        r#"{"template":"hit_counter_spawn_shield","params":{"first_hits":3,"hits_step":5,"max_spawns":100,"radius":40,"energy":[2500,5000,7500]}}"#,
    )
    .expect("parse accumulator call");
    let compiled_acc = accumulator
        .compile("accumulator", &templates)
        .expect("compile accumulator");
    assert_eq!(
        compiled_acc.transitions[0].on,
        CompiledTrigger::Hook(BehaviorHook::OnPrimaryHit)
    );

    // Fail-closed checks: empty energy list, non-positive energy, non-positive radius, float energy.
    for bad in [
        r#"{"template":"hit_counter_spawn_shield","params":{"first_hits":3,"hits_step":5,"max_spawns":100,"radius":40,"energy":[]}}"#,
        r#"{"template":"hit_counter_spawn_shield","params":{"first_hits":3,"hits_step":5,"max_spawns":100,"radius":40,"energy":[2500,0]}}"#,
        r#"{"template":"hit_counter_spawn_shield","params":{"first_hits":3,"hits_step":5,"max_spawns":100,"radius":0,"energy":2500}}"#,
        r#"{"template":"hit_counter_spawn_shield","params":{"first_hits":3,"hits_step":5,"max_spawns":100,"radius":40,"energy":2500.5}}"#,
    ] {
        let eff: BehaviorEffect = serde_json::from_str(bad).expect("parse bad call");
        assert!(
            eff.compile("bad", &templates).is_err(),
            "expected failure for {bad}"
        );
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn phase6_behavior_primitives_compile_compute_hit_windows_and_fail_closed() {
    // 1. Timer, bool_param folding, life_below_max, underground, heal_self.
    let recovery_tpl: BehaviorTemplateSpec = serde_json::from_str(
        r#"{
            "params": {
                "start_time": "seconds",
                "interval": "seconds",
                "life_rate": "rate",
                "underground_only": "boolean"
            },
            "initial": "warmup",
            "states": {
                "warmup": {
                    "on_enter": [
                        {"kind": "set_timer", "slot": "delay", "value": -1.0},
                        {"kind": "set_timer", "slot": "primary", "value": 0.0}
                    ]
                }
            },
            "transitions": [
                {
                    "from": "warmup",
                    "on": "on_post_deployment_tick",
                    "guard": {
                        "kind": "all",
                        "guards": [
                            {"kind": "life_below_max"},
                            {
                                "kind": "any",
                                "guards": [
                                    {"kind": "not", "guard": {"kind": "bool_param", "value": {"param": "underground_only"}}},
                                    {"kind": "in_state", "machine": "movement", "state": "underground"}
                                ]
                            },
                            {"kind": "timer", "slot": "delay", "op": "ge", "value": {"param": "start_time"}, "after_step": true},
                            {"kind": "timer", "slot": "primary", "op": "ge", "value": {"param": "interval"}, "after_step": true}
                        ]
                    },
                    "actions": [
                        {"kind": "set_timer", "slot": "primary", "value": 0.0},
                        {"kind": "heal_self", "life_rate": {"param": "life_rate"}}
                    ],
                    "to": "warmup"
                }
            ]
        }"#,
    )
    .expect("parse recovery template");
    recovery_tpl.validate("auto_recovery").expect("validates");
    let mut templates = BTreeMap::new();
    templates.insert("auto_recovery".to_owned(), recovery_tpl.into());

    let rec_call: BehaviorEffect = serde_json::from_str(
        r#"{"template":"auto_recovery","params":{"start_time":0,"interval":0.1,"life_rate":0.0045,"underground_only":false}}"#,
    )
    .unwrap();
    let rec_ir = rec_call.compile("rec", &templates).expect("compile rec");
    assert!(rec_ir.subscribes_hook(BehaviorHook::OnPostDeploymentTick));
    assert_eq!(rec_ir.hit_history_window_q32(), None);
    assert!(
        !rec_ir.has_machine_refs(),
        "constant folding must eliminate dead in_state guard when underground_only=false"
    );
    let rec_ug_call: BehaviorEffect = serde_json::from_str(
        r#"{"template":"auto_recovery","params":{"start_time":0,"interval":0.1,"life_rate":0.02,"underground_only":true}}"#,
    )
    .unwrap();
    let rec_ug_ir = rec_ug_call
        .compile("rec_ug", &templates)
        .expect("compile underground rec");
    assert_eq!(
        rec_ug_ir.machine_states,
        vec![MachineStateRef {
            machine: BehaviorMachineKind::Movement,
            state: "underground".to_owned(),
        }]
    );

    // 2. Bounded vs unbounded hit_history_window_q32.
    let bounded: BehaviorEffect = serde_json::from_str(
        r#"{
            "initial": "tracking",
            "states": {"tracking": {}},
            "transitions": [{
                "from": "tracking",
                "on": "on_hit_target_died",
                "guard": {
                    "kind": "all",
                    "guards": [
                        {"kind": "life_below_max"},
                        {"kind": "hit_context", "max_window": 2.0, "max_distance": 15.0}
                    ]
                },
                "actions": [{"kind": "recycle_wreckage_heal"}],
                "to": "tracking"
            }]
        }"#,
    )
    .unwrap();
    let bounded_ir = bounded.compile("bounded", &templates).unwrap();
    assert_eq!(bounded_ir.hit_history_window_q32(), Some(Some(2_i64 << 32)));

    let unbounded: BehaviorEffect = serde_json::from_str(
        r#"{
            "initial": "active",
            "emp_policy": "explicit",
            "states": {
                "active": {
                    "overlays": [{"type": "scaled_stat_modifiers", "damage_rate_per_counter": 0.1}]
                }
            },
            "transitions": [{
                "from": "active",
                "on": "on_hit_target_killed",
                "actions": [{"kind": "add_counter", "by": 1}],
                "to": "active"
            }]
        }"#,
    )
    .unwrap();
    let unbounded_ir = unbounded.compile("unbounded", &templates).unwrap();
    assert_eq!(unbounded_ir.hit_history_window_q32(), Some(None));

    // 3. Fail-closed bounds on new guards, overlays, and actions.
    for bad_inline in [
        // bool_param is rejected in inline machines (must use bool_literal)
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","guard":{"kind":"bool_param","value":true},"to":"a"}]}"#,
        // life_ratio outside [0, 1]
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_damaged","guard":{"kind":"life_ratio","op":"le","value":1.5},"to":"a"}]}"#,
        // hit_context with both main_skill and extra_skill false
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_lethal_hit","guard":{"kind":"hit_context","main_skill":false,"extra_skill":false},"to":"a"}]}"#,
        // non-positive max_window
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_hit_target_died","guard":{"kind":"hit_context","max_window":0},"to":"a"}]}"#,
        // negative max_distance
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_hit_target_died","guard":{"kind":"hit_context","max_distance":-1},"to":"a"}]}"#,
        // duplicate visibility overlay
        r#"{"initial":"a","states":{"a":{"overlays":[{"type":"visibility","visibility":"stealth"},{"type":"visibility","visibility":"normal"}]}},"transitions":[]}"#,
        // duplicate team_anchor overlay
        r#"{"initial":"a","states":{"a":{"overlays":[{"type":"team_anchor"},{"type":"team_anchor"}]}},"transitions":[]}"#,
        // zero damage_rate_per_counter
        r#"{"initial":"a","states":{"a":{"overlays":[{"type":"scaled_stat_modifiers","damage_rate_per_counter":0}]}},"transitions":[]}"#,
        // zero heal_self
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_post_deployment_tick","actions":[{"kind":"heal_self","life_rate":0,"flat":0}],"to":"a"}]}"#,
        // zero heal_area
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_late_healing_tick","actions":[{"kind":"heal_area","range":10,"flat_heal":0,"max_life_rate":0,"units_only":true,"include_air":true,"include_enemies":false}],"to":"a"}]}"#,
        // non-positive detonate_target damage_base or range
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_lethal_hit","actions":[{"kind":"detonate_target","damage_base":0,"range":12,"include_allies":true,"scale_with_modifiers":true}],"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_lethal_hit","actions":[{"kind":"detonate_target","damage_base":100,"range":0,"include_allies":true,"scale_with_modifiers":true}],"to":"a"}]}"#,
        // heal_area with units_only: false fails closed
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_late_healing_tick","actions":[{"kind":"heal_area","range":10,"flat_heal":100,"max_life_rate":0,"units_only":false,"include_air":true,"include_enemies":false}],"to":"a"}]}"#,
        // heal_self on non-event hook or state on_enter fails closed
        r#"{"initial":"a","states":{"a":{"on_enter":[{"kind":"heal_self","life_rate":0.1}]}},"transitions":[]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","actions":[{"kind":"heal_self","life_rate":0.1}],"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_damaged","actions":[{"kind":"heal_area","range":10,"flat_heal":100,"max_life_rate":0,"units_only":true,"include_air":true,"include_enemies":false}],"to":"a"}]}"#,
        // recycle_wreckage_heal outside on_hit_target_died (e.g. on_hit_target_killed) fails closed
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_hit_target_killed","actions":[{"kind":"recycle_wreckage_heal"}],"to":"a"}]}"#,
        // detonate_target outside on_lethal_hit fails closed
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_primary_hit","actions":[{"kind":"detonate_target","damage_base":100,"range":12,"include_allies":true,"scale_with_modifiers":true}],"to":"a"}]}"#,
        // collapse_team_if_last_anchor outside on_death / on_team_changed fails closed
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","actions":[{"kind":"collapse_team_if_last_anchor","reason":"dominion_core"}],"to":"a"}]}"#,
    ] {
        let eff: BehaviorEffect =
            serde_json::from_str(bad_inline).expect("parse bad inline machine");
        assert!(
            eff.compile("bad_inline", &templates).is_err(),
            "expected fail-closed rejection for {bad_inline}"
        );
    }
}

#[test]
fn inline_and_template_canonical_serialization_and_explicit_null_rejection() {
    let templates = BTreeMap::new();

    // 1. Canonical inline serialization preserves `bool_literal` tag and omits
    //    explicit default booleans on `hit_context` (true) and `clear_terrain` (false).
    let inline_bool: BehaviorMachineSpec = serde_json::from_str(
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","guard":{"kind":"bool_literal","value":true},"to":"a"}]}"#,
    )
    .expect("parse bool_literal");
    let serialized_bool = serde_json::to_string(&inline_bool).expect("serialize bool_literal");
    assert!(
        serialized_bool.contains(r#""kind":"bool_literal""#),
        "got: {serialized_bool}"
    );
    assert!(
        !serialized_bool.contains("bool_param"),
        "got: {serialized_bool}"
    );
    assert!(
        BehaviorEffect::Inline(inline_bool)
            .compile("inline_bool", &templates)
            .is_ok()
    );

    let inline_hit: BehaviorMachineSpec = serde_json::from_str(
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_lethal_hit","guard":{"kind":"hit_context","main_skill":true,"extra_skill":true,"allow_secondary":true},"to":"a"}]}"#,
    )
    .expect("parse hit_context");
    let serialized_hit = serde_json::to_string(&inline_hit).expect("serialize hit_context");
    assert!(
        !serialized_hit.contains("main_skill")
            && !serialized_hit.contains("extra_skill")
            && !serialized_hit.contains("allow_secondary"),
        "explicit default true flags should be omitted canonically, got: {serialized_hit}"
    );

    let inline_clear: BehaviorMachineSpec = serde_json::from_str(
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_post_collision_tick","actions":[{"kind":"clear_terrain","radius":5,"add_collision_radius":false,"kinds":["fire"]}],"to":"a"}]}"#,
    )
    .expect("parse clear_terrain");
    let serialized_clear = serde_json::to_string(&inline_clear).expect("serialize clear_terrain");
    assert!(
        !serialized_clear.contains("add_collision_radius"),
        "explicit default false add_collision_radius should be omitted canonically, got: {serialized_clear}"
    );

    // 2. Template `bool_param` round-trips canonically; `bool_literal` fails closed in templates.
    let tpl_param: BehaviorTemplateSpec = serde_json::from_str(
        r#"{"params":{"flag":"boolean"},"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","guard":{"kind":"bool_param","value":{"param":"flag"}},"to":"a"}]}"#,
    )
    .expect("parse template bool_param");
    let serialized_tpl = serde_json::to_string(&tpl_param).expect("serialize template");
    assert!(
        serialized_tpl.contains(r#""kind":"bool_param""#),
        "got: {serialized_tpl}"
    );
    assert!(tpl_param.validate("tpl_param").is_ok());

    let tpl_literal: BehaviorTemplateSpec = serde_json::from_str(
        r#"{"params":{},"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","guard":{"kind":"bool_literal","value":true},"to":"a"}]}"#,
    )
    .expect("parse template bool_literal");
    assert!(tpl_literal.validate("tpl_literal").is_err());

    // 3. Explicit JSON `null` in defaulted boolean fields fails deserialization fail-closed.
    for null_json in [
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_lethal_hit","guard":{"kind":"hit_context","main_skill":null},"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_lethal_hit","guard":{"kind":"hit_context","extra_skill":null},"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_lethal_hit","guard":{"kind":"hit_context","allow_secondary":null},"to":"a"}]}"#,
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_post_collision_tick","actions":[{"kind":"clear_terrain","radius":5,"add_collision_radius":null,"kinds":["fire"]}],"to":"a"}]}"#,
    ] {
        assert!(
            serde_json::from_str::<BehaviorMachineSpec>(null_json).is_err(),
            "expected explicit null to fail deserialization: {null_json}"
        );
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn slot_control_and_preemption_primitives_compile_and_reject_bad_hooks_and_slots() {
    let templates = BTreeMap::new();
    // 1. Valid transient slot-control + permanent preemption machine compiles cleanly.
    let valid: BehaviorMachineSpec = serde_json::from_str(
        r#"{
            "initial": "ready",
            "emp_policy": "explicit",
            "states": {
                "ready": {},
                "active": {}
            },
            "transitions": [
                {
                    "from": "ready",
                    "on": "on_slot_start_check",
                    "guard": {
                        "kind": "all",
                        "guards": [
                            {"kind": "slot_is", "slot": "special"},
                            {"kind": "can_preempt"},
                            {"kind": "main_at_rest"},
                            {"kind": "slot_target_in_range", "slot": "special"}
                        ]
                    },
                    "actions": [{"kind": "authorize_slot_start"}],
                    "to": "ready"
                },
                {
                    "from": "ready",
                    "on": "on_slot_leave_idle",
                    "guard": {"kind": "slot_is", "slot": "special"},
                    "actions": [
                        {"kind": "try_preempt", "slot": "special", "mode": "transient"},
                        {"kind": "set_motion_driver", "slot": "special"}
                    ],
                    "to": "active"
                },
                {
                    "from": "active",
                    "on": "on_slot_blow_committed",
                    "guard": {"kind": "slot_is", "slot": "special"},
                    "actions": [{"kind": "add_counter", "by": 1}],
                    "to": "active"
                },
                {
                    "from": "active",
                    "on": "on_slot_enter_idle",
                    "guard": {"kind": "slot_is", "slot": "special"},
                    "actions": [
                        {"kind": "release_preemption", "slot": "special"},
                        {"kind": "enter_motion_idle"}
                    ],
                    "to": "ready"
                },
                {
                    "from": "ready",
                    "on": "on_preemptive_check",
                    "guard": {
                        "kind": "all",
                        "guards": [
                            {"kind": "not", "guard": {"kind": "has_permanent_preemption"}},
                            {"kind": "life_ratio", "op": "le", "value": 0.5}
                        ]
                    },
                    "actions": [
                        {"kind": "try_preempt", "slot": "charge", "mode": "permanent"},
                        {"kind": "reset_slot", "slot": "charge"},
                        {"kind": "apply_self_buff", "buff": {"slug": "charge_rush", "duration": "permanent", "move_speed_value": 20}}
                    ],
                    "to": "active"
                }
            ]
        }"#,
    )
    .expect("parse valid slot-control machine");
    let compiled = BehaviorEffect::Inline(valid)
        .compile("valid_slot_control", &templates)
        .expect("valid slot-control machine compiles");

    // 2. Unit slot-reference validation accepts declared slots and rejects unknown slots.
    let declared: BTreeMap<String, u8> = ["main", "special", "charge"]
        .into_iter()
        .map(|s| (s.to_owned(), 1))
        .collect();
    validate_unit_slot_refs("unit_ok", &compiled, &declared)
        .expect("declared slot references pass");
    let missing_charge: BTreeMap<String, u8> = ["main", "special"]
        .into_iter()
        .map(|s| (s.to_owned(), 1))
        .collect();
    let err = validate_unit_slot_refs("unit_missing", &compiled, &missing_charge)
        .expect_err("undeclared slot reference must fail closed");
    assert!(err.contains("charge"), "got: {err}");

    // 3. Hook-placement guardrails reject `authorize_slot_start` and `slot_is` off slot hooks.
    let bad_auth: BehaviorMachineSpec = serde_json::from_str(
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","actions":[{"kind":"authorize_slot_start"}],"to":"a"}]}"#,
    )
    .expect("parse bad_auth");
    assert!(
        BehaviorEffect::Inline(bad_auth)
            .compile("bad_auth", &templates)
            .is_err()
    );

    let bad_slot_is: BehaviorMachineSpec = serde_json::from_str(
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","guard":{"kind":"slot_is","slot":"special"},"to":"a"}]}"#,
    )
    .expect("parse bad_slot_is");
    assert!(
        BehaviorEffect::Inline(bad_slot_is)
            .compile("bad_slot_is", &templates)
            .is_err()
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn track8a_guards_actions_overlays_and_fail_closed_validation() {
    let templates = BTreeMap::new();
    let valid: BehaviorMachineSpec = serde_json::from_str(
        r#"{
            "initial": "idle",
            "start_phase": "early",
            "emp_policy": "explicit",
            "states": {
                "idle": {},
                "cloaked": {
                    "overlays": [
                        {"type": "visibility", "visibility": "disappear"},
                        {"type": "motion_stop"}
                    ]
                }
            },
            "transitions": [
                {
                    "from": "idle",
                    "on": "on_fight_start",
                    "guard": {"kind": "has_slot", "slot": "main"},
                    "actions": [
                        {"kind": "set_physical_domain", "domain": "opposite"},
                        {"kind": "set_modifier_domain", "domain": "opposite"},
                        {"kind": "schedule_timer", "delay": 1.5, "allow_dead": true}
                    ],
                    "to": "cloaked"
                },
                {
                    "from": "idle",
                    "on": "on_unit_joined",
                    "guard": {"kind": "from_travel"},
                    "to": "cloaked"
                },
                {
                    "from": "cloaked",
                    "on": "on_post_hit_expiry_tick",
                    "guard": {
                        "kind": "all",
                        "guards": [
                            {"kind": "alive"},
                            {"kind": "main_searcher_active"},
                            {"kind": "has_target", "target": "nearest"},
                            {"kind": "target_distance", "target": "nearest", "metric": "edge2d", "op": "le", "to_main_range": true},
                            {"kind": "domain_is", "domain": "opposite"},
                            {"kind": "has_enemy_in_main_range"}
                        ]
                    },
                    "to": "idle"
                },
                {
                    "from": "cloaked",
                    "on": "on_timer_fired",
                    "actions": [
                        {"kind": "lock_slot", "slot": "melee"},
                        {"kind": "unlock_slot", "slot": "melee"},
                        {"kind": "set_body_enabled", "enabled": false},
                        {"kind": "clear_command"}
                    ],
                    "to": "idle"
                },
                {
                    "from": "cloaked",
                    "on": "on_slot_cycle_completed",
                    "actions": [
                        {"kind": "restore_life", "max_life_rate": 1, "ignore_disable": true}
                    ],
                    "to": "idle"
                },
                {
                    "from": "*",
                    "on": "on_fight_end",
                    "actions": [{"kind": "cancel_timers"}],
                    "to": "idle"
                }
            ]
        }"#,
    )
    .expect("parse Track 8A machine");
    let compiled = BehaviorEffect::Inline(valid)
        .compile("track8a_valid", &templates)
        .expect("Track 8A machine compiles");
    assert_eq!(compiled.start_phase, BehaviorStartPhase::Early);
    assert!(compiled.changes_domain());

    // Reject duplicate `motion_stop` in one state.
    let dup_motion_stop: BehaviorMachineSpec = serde_json::from_str(
        r#"{"initial":"a","states":{"a":{"overlays":[{"type":"motion_stop"},{"type":"motion_stop"}]}},"transitions":[]}"#,
    )
    .unwrap();
    assert!(
        BehaviorEffect::Inline(dup_motion_stop)
            .compile("dup_motion_stop", &templates)
            .is_err()
    );

    // Reject `target_distance` specifying both `value` and `to_main_range: true` or neither.
    let both_rhs: BehaviorMachineSpec = serde_json::from_str(
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","guard":{"kind":"target_distance","target":"nearest","metric":"edge2d","op":"le","value":5,"to_main_range":true},"to":"a"}]}"#,
    )
    .unwrap();
    assert!(
        BehaviorEffect::Inline(both_rhs)
            .compile("both_rhs", &templates)
            .is_err()
    );
    let neither_rhs: BehaviorMachineSpec = serde_json::from_str(
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_pre_step","guard":{"kind":"target_distance","target":"nearest","metric":"edge2d","op":"le"},"to":"a"}]}"#,
    )
    .unwrap();
    assert!(
        BehaviorEffect::Inline(neither_rhs)
            .compile("neither_rhs", &templates)
            .is_err()
    );

    // Reject `restore_life` on hooks without an event sink.
    let bad_restore_hook: BehaviorMachineSpec = serde_json::from_str(
        r#"{"initial":"a","states":{"a":{}},"transitions":[{"from":"a","on":"on_timer_fired","actions":[{"kind":"restore_life","max_life_rate":1,"ignore_disable":false}],"to":"a"}]}"#,
    )
    .unwrap();
    assert!(
        BehaviorEffect::Inline(bad_restore_hook)
            .compile("bad_restore_hook", &templates)
            .is_err()
    );

    // Reject undeclared slot referenced by `lock_slot`/`unlock_slot`.
    let only_main: BTreeMap<String, u8> = [("main".to_owned(), 1)].into_iter().collect();
    let err = validate_unit_slot_refs("unit_missing_melee", &compiled, &only_main)
        .expect_err("undeclared melee slot must fail closed");
    assert!(err.contains("melee"), "got: {err}");

    // Accept `export_siege_elapsed` + `on_post_terrain_tick` + `combat_active`, and reject duplicates in one state.
    let valid_siege: BehaviorMachineSpec = serde_json::from_str(
        r#"{
            "initial": "a",
            "states": {"a": {"overlays": [{"type": "motion_stop"}, {"type": "export_siege_elapsed"}]}},
            "transitions": [
                {"from": "a", "on": "on_post_terrain_tick", "actions": [{"kind": "advance_timer"}], "to": "a"},
                {"from": "a", "on": "on_pre_step", "guard": {"kind": "combat_active"}, "to": "a"}
            ]
        }"#,
    )
    .unwrap();
    let compiled_siege = BehaviorEffect::Inline(valid_siege)
        .compile("valid_siege", &templates)
        .expect("export_siege_elapsed + on_post_terrain_tick compiles");
    assert_eq!(compiled_siege.states[0].overlays.len(), 2);

    let dup_siege: BehaviorMachineSpec = serde_json::from_str(
        r#"{"initial":"a","states":{"a":{"overlays":[{"type":"export_siege_elapsed"},{"type":"export_siege_elapsed"}]}},"transitions":[]}"#,
    )
    .unwrap();
    assert!(
        BehaviorEffect::Inline(dup_siege)
            .compile("dup_siege", &templates)
            .is_err()
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn machine_event_state_action_and_production_trigger_validate_and_compile() {
    use crate::pack_rules::{BuiltinProductionTrigger, ProductionEffect, ProductionTrigger};

    let tpl: BehaviorTemplateSpec = serde_json::from_str(
        r#"{
            "params": {"exit_rate": "rate", "bad_curve": "integer_curve"},
            "initial": "idle",
            "states": {"idle": {}},
            "transitions": [
                {
                    "from": "idle",
                    "on": {"machine": "movement", "event": "emerge_start"},
                    "actions": [{
                        "kind": "machine_action",
                        "machine": "movement",
                        "action": "scale_transition_time",
                        "params": {"rate": {"param": "exit_rate"}}
                    }],
                    "to": "idle"
                },
                {
                    "from": "idle",
                    "on": {"machine": "movement", "event": "emerge_finish"},
                    "actions": [
                        {"kind": "heal_self", "life_rate": 0.1},
                        {"kind": "restore_life", "max_life_rate": 0.2},
                        {"kind": "apply_self_buff", "buff": {"slug": "b", "duration": 1.0, "move_speed_rate": 0.1}}
                    ],
                    "to": "idle"
                }
            ]
        }"#,
    )
    .unwrap();
    tpl.validate("scale_tpl").expect("template validates");
    let templates = BTreeMap::from([("scale_tpl".to_owned(), tpl.into())]);
    let call: BehaviorEffect = serde_json::from_str(
        r#"{"template": "scale_tpl", "params": {"exit_rate": -0.5, "bad_curve": 1}}"#,
    )
    .unwrap();
    let compiled = call.compile("scale_call", &templates).unwrap();
    assert_eq!(compiled.machine_events.len(), 2);
    assert_eq!(compiled.machine_actions.len(), 1);
    assert_eq!(
        compiled.machine_actions[0].params.get("rate"),
        Some(&CompiledMachineArg::ScalarQ32 {
            q32: -(crate::fixed::Q32_ONE / 2),
            dimension: Some(BehaviorParamType::Rate),
        })
    );
    assert_eq!(
        compiled.movement_transition_time_factor("emerge_start", "scale_transition_time"),
        Some(0.5)
    );
    assert_eq!(
        compiled.movement_transition_time_factor("other_event", "scale_transition_time"),
        None
    );

    // Reject machine_action on built-in hooks and on_enter.
    let bad_hook: BehaviorMachineSpec = serde_json::from_str(
        r#"{
            "initial": "a",
            "states": {"a": {}},
            "transitions": [{
                "from": "a",
                "on": "on_pre_step",
                "actions": [{"kind": "machine_action", "machine": "movement", "action": "scale_transition_time", "params": {"rate": -0.5}}],
                "to": "a"
            }]
        }"#,
    )
    .unwrap();
    assert!(bad_hook.compile("bad_hook").is_err());

    let bad_on_enter: BehaviorMachineSpec = serde_json::from_str(
        r#"{
            "initial": "a",
            "states": {"a": {"on_enter": [{"kind": "machine_action", "machine": "movement", "action": "scale_transition_time"}]}},
            "transitions": []
        }"#,
    )
    .unwrap();
    assert!(bad_on_enter.compile("bad_on_enter").is_err());

    // Reject invalid slugs and integer_curve param inside machine_action.
    let bad_curve_tpl: BehaviorTemplateSpec = serde_json::from_str(
        r#"{
            "params": {"curve": "integer_curve"},
            "initial": "a",
            "states": {"a": {}},
            "transitions": [{
                "from": "a",
                "on": {"machine": "movement", "event": "emerge_start"},
                "actions": [{"kind": "machine_action", "machine": "movement", "action": "scale_transition_time", "params": {"rate": {"param": "curve"}}}],
                "to": "a"
            }]
        }"#,
    )
    .unwrap();
    assert!(bad_curve_tpl.validate("bad_curve").is_err());

    // ProductionTrigger parses builtin strings and machine event objects cleanly.
    let periodic: ProductionEffect = serde_json::from_str(
        r#"{"trigger":"periodic","spec":{"unit":"trooper","level":1,"max_batch":1,"max_alive":2,"per_time":1,"appear":"immediate","interval":5}}"#,
    )
    .unwrap();
    assert_eq!(
        periodic.trigger,
        ProductionTrigger::Builtin(BuiltinProductionTrigger::Periodic)
    );
    periodic.validate("periodic").unwrap();

    let on_event: ProductionEffect = serde_json::from_str(
        r#"{"trigger":{"machine":"movement","event":"emerge_start"},"spec":{"unit":"larva","level":"parent","max_batch":1,"max_alive":99,"per_time":1,"appear":"underground_emerge","produce_time":1,"summon_time":2}}"#,
    )
    .unwrap();
    assert_eq!(
        on_event.trigger,
        ProductionTrigger::MachineEvent(MachineEventRef::movement("emerge_start"))
    );
    on_event.validate("on_event").unwrap();

    let bad_event: ProductionEffect = serde_json::from_str(
        r#"{"trigger":{"machine":"movement","event":"BAD EVENT"},"spec":{"unit":"larva","level":"parent","max_batch":1,"max_alive":99,"per_time":1,"appear":"underground_emerge","produce_time":1,"summon_time":2}}"#,
    )
    .unwrap();
    assert!(bad_event.validate("bad_event").is_err());

    // Statically disabled transitions (`bool_param: false` -> `Not(Always)`) are
    // pruned after full static validation so they never pollute slot-start checks,
    // hit-history retention windows, or movement machine symbol tables.
    let gated_tpl: BehaviorTemplateSpec = serde_json::from_str(
        r#"{
            "params": {"enabled": "boolean"},
            "initial": "a",
            "states": {"a": {}},
            "transitions": [
                {
                    "from": "a",
                    "on": "on_slot_start_check",
                    "guard": {"kind": "all", "guards": [
                        {"kind": "bool_param", "value": {"param": "enabled"}},
                        {"kind": "slot_is", "slot": "main"}
                    ]},
                    "actions": [{"kind": "authorize_slot_start"}],
                    "to": "a"
                },
                {
                    "from": "a",
                    "on": "on_hit_target_died",
                    "guard": {"kind": "all", "guards": [
                        {"kind": "bool_param", "value": {"param": "enabled"}},
                        {"kind": "hit_context", "max_window": 5.0}
                    ]},
                    "actions": [{"kind": "recycle_wreckage_heal"}],
                    "to": "a"
                },
                {
                    "from": "a",
                    "on": {"machine": "movement", "event": "emerge_start"},
                    "guard": {"kind": "all", "guards": [
                        {"kind": "bool_param", "value": {"param": "enabled"}},
                        {"kind": "in_state", "machine": "movement", "state": "underground"}
                    ]},
                    "actions": [{
                        "kind": "machine_action",
                        "machine": "movement",
                        "action": "scale_transition_time",
                        "params": {"rate": -0.5}
                    }],
                    "to": "a"
                }
            ]
        }"#,
    )
    .unwrap();
    gated_tpl.validate("gated_tpl").unwrap();
    let gated_templates = BTreeMap::from([("gated_tpl".to_owned(), gated_tpl.into())]);
    let disabled_ir = serde_json::from_str::<BehaviorEffect>(
        r#"{"template": "gated_tpl", "params": {"enabled": false}}"#,
    )
    .unwrap()
    .compile("disabled_gated", &gated_templates)
    .unwrap();
    assert_eq!(disabled_ir.transitions.len(), 0);
    assert!(!disabled_ir.has_machine_refs());
    assert_eq!(disabled_ir.hit_history_window_q32(), None);
    assert_eq!(
        disabled_ir.movement_transition_time_factor("emerge_start", "scale_transition_time"),
        None
    );

    // State-gated, runtime-guarded, or shadowed scaling transitions must NOT be
    // projected as unconditional static multipliers.
    let state_gated: BehaviorMachineSpec = serde_json::from_str(
        r#"{
            "initial": "ready",
            "states": {"ready": {}, "boosted": {}},
            "transitions": [
                {"from": "ready", "on": "on_pre_step", "to": "boosted"},
                {
                    "from": "boosted",
                    "on": {"machine": "movement", "event": "emerge_start"},
                    "actions": [{
                        "kind": "machine_action",
                        "machine": "movement",
                        "action": "scale_transition_time",
                        "params": {"rate": -0.5}
                    }],
                    "to": "boosted"
                }
            ]
        }"#,
    )
    .unwrap();
    let state_gated_ir = BehaviorEffect::Inline(state_gated)
        .compile("state_gated", &BTreeMap::new())
        .unwrap();
    assert_eq!(
        state_gated_ir.movement_transition_time_factor("emerge_start", "scale_transition_time"),
        None
    );

    let guarded: BehaviorMachineSpec = serde_json::from_str(
        r#"{
            "initial": "ready",
            "states": {"ready": {}},
            "transitions": [{
                "from": "ready",
                "on": {"machine": "movement", "event": "emerge_start"},
                "guard": {"kind": "has_lock_target"},
                "actions": [{
                    "kind": "machine_action",
                    "machine": "movement",
                    "action": "scale_transition_time",
                    "params": {"rate": -0.5}
                }],
                "to": "ready"
            }]
        }"#,
    )
    .unwrap();
    let guarded_ir = BehaviorEffect::Inline(guarded)
        .compile("guarded", &BTreeMap::new())
        .unwrap();
    assert_eq!(
        guarded_ir.movement_transition_time_factor("emerge_start", "scale_transition_time"),
        None
    );
    assert_eq!(
        guarded_ir.possible_movement_transition_scale_multipliers_q32(
            "emerge_start",
            "scale_transition_time",
            false
        ),
        vec![vec![], vec![1_i64 << 31]]
    );
    assert_eq!(
        guarded_ir.possible_movement_transition_scale_multipliers_q32(
            "emerge_start",
            "scale_transition_time",
            true
        ),
        vec![Vec::<i64>::new()]
    );

    let state_conditional_scaled: BehaviorMachineSpec = serde_json::from_str(
        r#"{
            "initial": "idle",
            "states": {"idle": {}, "armed": {}},
            "transitions": [
                {
                    "from": "idle",
                    "on": "on_fight_start",
                    "to": "armed"
                },
                {
                    "from": "armed",
                    "on": {"machine": "movement", "event": "emerge_start"},
                    "actions": [{
                        "kind": "machine_action",
                        "machine": "movement",
                        "action": "scale_transition_time",
                        "params": {"rate": -0.5}
                    }],
                    "to": "idle"
                }
            ]
        }"#,
    )
    .unwrap();
    let state_conditional_ir = BehaviorEffect::Inline(state_conditional_scaled)
        .compile("state_conditional_scaled", &BTreeMap::new())
        .unwrap();
    assert_eq!(
        state_conditional_ir
            .movement_transition_time_factor("emerge_start", "scale_transition_time"),
        None
    );
    assert_eq!(
        state_conditional_ir.possible_movement_transition_scale_multipliers_q32(
            "emerge_start",
            "scale_transition_time",
            false
        ),
        vec![vec![], vec![1_i64 << 31]]
    );

    let idle_only: BehaviorMachineSpec = serde_json::from_str(
        r#"{
            "initial": "ready",
            "states": {"ready": {}},
            "transitions": [{
                "from": "ready",
                "on": "on_timer_fired",
                "actions": [{"kind": "enter_motion_idle"}],
                "to": "ready"
            }]
        }"#,
    )
    .unwrap();
    let idle_only_ir = BehaviorEffect::Inline(idle_only)
        .compile("idle_only", &BTreeMap::new())
        .unwrap();
    assert!(idle_only_ir.has_enter_motion_idle());
    assert!(!idle_only_ir.has_preemption_enter_motion_idle());
    assert!(!idle_only_ir.has_visibility_overlay());

    let preempt_idle: BehaviorMachineSpec = serde_json::from_str(
        r#"{
            "initial": "ready",
            "states": {
                "ready": {},
                "active": {"overlays": [{"type": "visibility", "visibility": "stealth"}]}
            },
            "transitions": [{
                "from": "ready",
                "on": "on_preemptive_check",
                "actions": [
                    {"kind": "try_preempt", "slot": "charge", "mode": "permanent"},
                    {"kind": "enter_motion_idle"}
                ],
                "to": "active"
            }]
        }"#,
    )
    .unwrap();
    let preempt_idle_ir = BehaviorEffect::Inline(preempt_idle)
        .compile("preempt_idle", &BTreeMap::new())
        .unwrap();
    assert!(preempt_idle_ir.has_enter_motion_idle());
    assert!(preempt_idle_ir.has_preemption_enter_motion_idle());
    assert!(preempt_idle_ir.has_visibility_overlay());
    assert!(!preempt_idle_ir.has_movement_event_motion_stop("enter_finish"));

    let finish_stop: BehaviorMachineSpec = serde_json::from_str(
        r#"{
            "initial": "ready",
            "states": {
                "ready": {},
                "pinned": {"overlays": [{"type": "motion_stop"}]}
            },
            "transitions": [{
                "from": "ready",
                "on": {"machine": "movement", "event": "enter_finish"},
                "to": "pinned"
            }]
        }"#,
    )
    .unwrap();
    let finish_stop_ir = BehaviorEffect::Inline(finish_stop)
        .compile("finish_stop", &BTreeMap::new())
        .unwrap();
    assert!(finish_stop_ir.has_movement_event_motion_stop("enter_finish"));
    assert!(!finish_stop_ir.has_movement_event_motion_stop("exit_finish"));

    let shadowed: BehaviorMachineSpec = serde_json::from_str(
        r#"{
            "initial": "ready",
            "states": {"ready": {}},
            "transitions": [
                {
                    "from": "ready",
                    "on": {"machine": "movement", "event": "emerge_start"},
                    "to": "ready"
                },
                {
                    "from": "ready",
                    "on": {"machine": "movement", "event": "emerge_start"},
                    "actions": [{
                        "kind": "machine_action",
                        "machine": "movement",
                        "action": "scale_transition_time",
                        "params": {"rate": -0.5}
                    }],
                    "to": "ready"
                }
            ]
        }"#,
    )
    .unwrap();
    let shadowed_ir = BehaviorEffect::Inline(shadowed)
        .compile("shadowed", &BTreeMap::new())
        .unwrap();
    assert_eq!(
        shadowed_ir.movement_transition_time_factor("emerge_start", "scale_transition_time"),
        None
    );

    // Invalid action placement inside a statically disabled transition still fails closed.
    let bad_dead_action: BehaviorMachineSpec = serde_json::from_str(
        r#"{
            "initial": "a",
            "states": {"a": {}},
            "transitions": [{
                "from": "a",
                "on": "on_pre_step",
                "guard": {"kind": "bool_literal", "value": false},
                "actions": [{"kind": "recycle_wreckage_heal"}],
                "to": "a"
            }]
        }"#,
    )
    .unwrap();
    assert!(bad_dead_action.compile("bad_dead_action").is_err());
}
