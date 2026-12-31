use super::{BehaviorParamValue, BehaviorTemplate, CompiledBehaviorAction, Operand, dsl};
use std::collections::BTreeMap;

fn validated(source: &str) -> Result<BehaviorTemplate, String> {
    let tpl: BehaviorTemplate =
        serde_json::from_value(dsl::parse(source)?).map_err(|e| e.to_string())?;
    tpl.validate("sample")?;
    Ok(tpl)
}

#[test]
fn ordered_local_expansion_has_no_source_dependencies() {
    let source = "skill initial armed
        param enabled: boolean = true
        let allowed = enabled && !guard.emp_disabled() || guard.odd_tick()
        rule reset { on death -> armed }
        state armed {
            on death if allowed -> spent
            use reset
        }
        state spent { use reset }";
    let tpl = validated(source).unwrap();
    let tree = serde_json::to_value(&tpl).unwrap();
    let rows = tree["transitions"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["guard"]["kind"], "any");
    assert_eq!(rows[0]["guard"]["guards"][0]["kind"], "all");
    assert_eq!(rows[0]["to"], "spent");
    assert_eq!(rows[1]["from"], "armed");
    assert_eq!(rows[2]["from"], "spent");
    let restored: BehaviorTemplate = serde_json::from_value(tree).unwrap();
    assert_eq!(tpl, restored);
    assert_eq!(
        tpl,
        validated(&format!("// comment\n{source} # comment")).unwrap()
    );
}

#[test]
fn parameters_bind_defaults_and_index_typed_locals() {
    let tpl = validated(
        "skill
        param count: integer = 5
        param delay: seconds = 0.5s
        var hits: integer var speed: rate var distance: meters var enabled: boolean
        timer elapsed initial active
        state active {
            enter hits = count
            enter speed = 0.5x
            enter distance = 5m
            enter enabled = true
            on pre_step if exact(elapsed.next) >= delay -> active {
                hits = steps(delay) + hits * 2
                advance elapsed
            }
        }",
    )
    .unwrap();
    for (args, expected) in [
        (BTreeMap::new(), 5),
        (
            BTreeMap::from([("count".into(), BehaviorParamValue::Int(9))]),
            9,
        ),
    ] {
        let machine = tpl
            .as_skill()
            .unwrap()
            .compile_with_args("sample", &args)
            .unwrap();
        assert_eq!(machine.local_count, 5);
        assert!(
            matches!(machine.states[0].on_enter[0],CompiledBehaviorAction::Assign{value:Operand::Constant(v),..} if v==expected)
        );
    }
}

#[test]
fn invalid_declarations_and_expressions_fail_closed() {
    for source in [
        "initial a state a {}",
        "skill initial a state a {} state a {}",
        "skill initial a states [a,b] {}",
        "skill initial a on death -> a state a {}",
        "skill initial a state a { use missing }",
        "skill initial a rule x {use x} state a {use x}",
        "skill initial a let x = x state a {}",
        "skill initial a param n: integer = false state a {}",
        "skill initial a param n: meters = 1s state a {}",
        "skill initial a timer x var x: integer state a {}",
        "skill initial a var x: integer state a {enter advance x}",
        "skill initial a timer x state a {enter x = 1}",
        "skill initial a var x: integer state a {enter x = missing}",
        "skill initial a timer x state a {on pre_step if x.next >= 1m -> a}",
        "skill initial a var x: integer state a {enter x = steps(1m)}",
        "skill initial a var x: integer state a {enter x = 1 + false}",
        "skill initial a var x: integer state a {on pre_step if exact(x) == 0 -> a}",
        "skill initial a state a {enter set_counter(value: 3)}",
        "skill initial a state a {overlay export_siege_elapsed(source: unknown)}",
        "skill initial a state a {overlay export_siege_elapsed()}",
        "skill initial a state a {overlay scaled_stat_modifiers(damage_rate_per_counter: 0.1)}",
        "skill initial a state a {overlay guard.motion_stop()}",
        "skill initial a state a {enter guard.heal_self(life_rate: 0.1)}",
        "skill initial a var advance: integer state a {}",
        "skill initial a var steps: integer state a {}",
        "skill initial a var exact: integer state a {}",
        "skill initial stay state stay {}",
        "skill initial a state stay {}",
        "skill initial stay state a {}",
        "skill initial a state a {on death -> a {heal_self(life_rate: 1, life_rate: 2)}}",
        "movement initial a timer t state a {}",
    ] {
        assert!(validated(source).is_err(), "{source}");
    }
}

#[test]
fn parenthesized_arithmetic_comparisons_and_bool_param_equality_parse() {
    let tpl = validated(
        "skill
        param flag: boolean = true
        var a: integer
        var b: integer
        var forced: boolean
        initial ready
        state ready {
            on pre_step if (a + b) * 2 >= 4 && ((a + b) == 2 || flag == forced) -> ready {
                a += 1
            }
        }",
    )
    .unwrap();
    let machine = tpl
        .as_skill()
        .unwrap()
        .compile_with_args("sample", &BTreeMap::new())
        .unwrap();
    assert_eq!(machine.transitions.len(), 1);
}

#[test]
fn stay_target_binds_to_enclosing_state_in_rules_states_and_movement() {
    let skill = validated(
        "skill
        var hits: integer
        initial a
        rule bump {
            on death -> stay { hits += 1 }
            on fight_ending -> a
        }
        state a {
            use bump
            on pre_step -> stay
        }
        state b {
            use bump
        }",
    )
    .unwrap();
    let rows = serde_json::to_value(&skill).unwrap()["transitions"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[0]["from"], "a");
    assert_eq!(rows[0]["to"], "a");
    assert_eq!(rows[1]["from"], "a");
    assert_eq!(rows[1]["to"], "a");
    assert_eq!(rows[2]["from"], "a");
    assert_eq!(rows[2]["to"], "a");
    assert_eq!(rows[3]["from"], "b");
    assert_eq!(rows[3]["to"], "b");
    assert_eq!(rows[4]["from"], "b");
    assert_eq!(rows[4]["to"], "a");

    let movement = validated(
        "movement
        initial surface
        rule pass { on idle_to_attack -> stay pass_through }
        state surface {
            use pass
            on enter_moving -> moving
        }
        state moving {
            phase active
            on leave_moving -> surface
        }",
    )
    .unwrap();
    let mrows = serde_json::to_value(&movement).unwrap()["transitions"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(mrows[0]["from"], "surface");
    assert_eq!(mrows[0]["to"], "surface");
    assert_eq!(mrows[0]["mode"], "pass_through");
}

#[test]
fn syntax_errors_include_line_and_expansion_is_bounded() {
    assert!(
        dsl::parse("skill initial a\nstate a { use missing }")
            .unwrap_err()
            .contains("line 2")
    );
    assert!(
        dsl::parse("skill initial a\nvar x: integer\nstate a { enter x = missing }")
            .unwrap_err()
            .contains("line 3")
    );
    let mut src = String::from("skill initial a let g0 = guard.odd_tick()");
    for i in 0..20 {
        use std::fmt::Write;
        write!(src, " let g{} = g{i} && g{i}", i + 1).unwrap();
    }
    src.push_str(" state a {on pre_step if g20 -> a}");
    assert!(dsl::parse(&src).unwrap_err().contains("expansion"));
}
