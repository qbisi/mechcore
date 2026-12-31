use std::fmt::Write as _;

use serde_json::{Value, json};

use crate::pack_rules::ReinforcementModeSpec;
use crate::skills::is_valid_skill_slug;
use crate::yaml::{MAX_YAML_NESTING_DEPTH, parse_str};

#[test]
fn probes_distinguish_implicit_empty_explicit_null_and_quoted_empty() {
    let err = parse_str("probe.yaml", "a: ").unwrap_err();
    assert!(err.contains("probe.yaml:"), "{err}");
    assert!(err.contains("(a)"), "{err}");
    assert!(err.contains("implicit empty"), "{err}");

    let inline_err = parse_str("probe.yaml", "{a: }").unwrap_err();
    assert!(inline_err.contains("probe.yaml:1:3 (a)"), "{inline_err}");

    assert_eq!(
        parse_str("probe.yaml", "a: null").unwrap(),
        json!({"a": null})
    );
    assert_eq!(parse_str("probe.yaml", "a: ''").unwrap(), json!({"a": ""}));
    assert_eq!(
        parse_str("probe.yaml", "a: \"\"").unwrap(),
        json!({"a": ""})
    );
    assert_eq!(
        parse_str("probe.yaml", "a: |-\n").unwrap(),
        json!({"a": ""})
    );
}

#[test]
fn l1_c1_and_c2_scalar_keys_duplicate_rejection_and_forbidden_key_forms() {
    // L1-C 1: scalar keys decode directly as string keys.
    let val = parse_str(
        "keys.yaml",
        "2: two\ntrue: yes_key\nnull: null_key\n02: leading_zero\n\"\": empty_quoted\n",
    )
    .unwrap();
    assert_eq!(
        val,
        json!({
            "2": "two",
            "true": "yes_key",
            "null": "null_key",
            "02": "leading_zero",
            "": "empty_quoted",
        })
    );

    // L1-C 2: duplicates after decoding/unescaping are rejected, never overwritten.
    for (src, dup) in [
        ("a: 1\na: 2\n", "\"a\""),
        ("2: a\n\"2\": b\n", "\"2\""),
        ("2: a\n'2': b\n", "\"2\""),
        ("true: a\n\"true\": b\n", "\"true\""),
        ("\"a\": 1\n\"\\u0061\": 2\n", "\"a\""),
        ("nested:\n  x: 1\n  x: 2\n", "\"x\""),
    ] {
        let err = parse_str("dup.yaml", src).unwrap_err();
        assert!(
            err.contains("duplicate key") && err.contains(dup),
            "{src} -> {err}"
        );
    }

    // Implicit empty key, merge key <<, and container keys fail closed.
    for (src, expect) in [
        (": 1\n", "implicit empty key"),
        ("<<: {a: 1}\n", "merge key"),
        ("[1, 2]: a\n", "container keys"),
        ("{a: 1}: b\n", "container keys"),
        ("? [1, 2]\n: a\n", "container keys"),
        ("? {k: v}\n: a\n", "container keys"),
    ] {
        let err = parse_str("badkey.yaml", src).unwrap_err();
        assert!(err.contains(expect), "{src} -> {err}");
    }
}

#[test]
fn l1_c3_integer_map_canonical_keys_enforced_at_type_boundary() {
    // At the YAML layer, "02" and "2" remain distinct text keys.
    let raw = parse_str("intmap.yaml", "02: 50\n2: 100\n").unwrap();
    assert_eq!(raw, json!({"02": 50, "2": 100}));

    // At the ReinforcementModeSpec integer-map boundary, canonical keys pass
    // while non-canonical forms (02, +2, -0, whitespace, overflow) fail closed.
    let make = |decline_yaml: &str, weights_yaml: &str| {
        let src = format!(
            "ordinary_count: 1\nunit_count: 1\ncards: {{}}\nunit_cards: []\n\
             unit_decline_supply:\n{decline_yaml}\npools: {{}}\nweights:\n{weights_yaml}\n"
        );
        let val = parse_str("reinforcements.yaml", &src).unwrap();
        serde_json::from_value::<ReinforcementModeSpec>(val)
    };

    let ok = make("  0: 10\n  2: 50\n  -1: 5\n", "  2: [100, 0, 0, 0]\n").unwrap();
    assert_eq!(ok.unit_decline_supply.get(&2), Some(&50));
    assert_eq!(ok.unit_decline_supply.get(&-1), Some(&5));
    assert_eq!(ok.weights.get(&2), Some(&[100, 0, 0, 0]));

    for bad_key in [
        "  02: 50\n",
        "  \"02\": 50\n",
        "  +2: 50\n",
        "  \"-0\": 50\n",
        "  -0: 50\n",
        "  \" 2\": 50\n",
        "  2147483648: 50\n",
        "  -2147483649: 50\n",
    ] {
        assert!(
            make(bad_key, "  2: [100, 0, 0, 0]\n").is_err(),
            "expected unit_decline_supply reject for {bad_key:?}"
        );
    }
    assert!(make("  2: 50\n", "  02: [100, 0, 0, 0]\n").is_err());
    assert!(make("  2: 50\n", "  +2: [100, 0, 0, 0]\n").is_err());
}

#[test]
fn l1_c4_and_c5_scalar_typing_and_quoted_block_strings() {
    let val = parse_str(
        "scalars.yaml",
        "\
b_true: true
b_false: false
int_zero: 0
int_neg_zero: -0
int_pos: 42
int_neg: -17
int_i64_min: -9223372036854775808
int_u64_max: 18446744073709551615
flt_dec: 0.5
flt_neg: -0.015
flt_exp: 1.5e-2
flt_big_exp: 1E3
s_upper_true: TRUE
s_title_false: False
s_on: on
s_off: off
s_yes: yes
s_no: no
s_lead_zero: 01
s_neg_lead_zero: -01
s_dot_five: .5
s_plus_two: +2
s_hex: 0x10
s_oct: 0o10
s_bin: 0b10
s_under: 1_000
s_trailing_dot: 1.
s_version: 0.0.0.0.42
q_true: 'true'
q_null: \"null\"
q_num: \"42\"
q_inf: \".inf\"
q_nan: 'NaN'
blk_lit: |
  true
blk_fold: >
  123
",
    )
    .unwrap();

    assert_eq!(val["b_true"], json!(true));
    assert_eq!(val["b_false"], json!(false));
    assert_eq!(val["int_zero"].as_u64(), Some(0));
    assert_eq!(val["int_neg_zero"].as_i64(), Some(0));
    assert_eq!(val["int_pos"].as_u64(), Some(42));
    assert_eq!(val["int_neg"].as_i64(), Some(-17));
    assert_eq!(val["int_i64_min"].as_i64(), Some(i64::MIN));
    assert_eq!(val["int_u64_max"].as_u64(), Some(u64::MAX));
    assert_eq!(val["flt_dec"].as_f64(), Some(0.5));
    assert_eq!(val["flt_neg"].as_f64(), Some(-0.015));
    assert_eq!(val["flt_exp"].as_f64(), Some(0.015));
    assert_eq!(val["flt_big_exp"].as_f64(), Some(1000.0));

    for (k, expected) in [
        ("s_upper_true", "TRUE"),
        ("s_title_false", "False"),
        ("s_on", "on"),
        ("s_off", "off"),
        ("s_yes", "yes"),
        ("s_no", "no"),
        ("s_lead_zero", "01"),
        ("s_neg_lead_zero", "-01"),
        ("s_dot_five", ".5"),
        ("s_plus_two", "+2"),
        ("s_hex", "0x10"),
        ("s_oct", "0o10"),
        ("s_bin", "0b10"),
        ("s_under", "1_000"),
        ("s_trailing_dot", "1."),
        ("s_version", "0.0.0.0.42"),
        ("q_true", "true"),
        ("q_null", "null"),
        ("q_num", "42"),
        ("q_inf", ".inf"),
        ("q_nan", "NaN"),
        ("blk_lit", "true\n"),
        ("blk_fold", "123\n"),
    ] {
        assert_eq!(val[k], Value::String(expected.to_owned()), "key {k}");
    }
}

#[test]
fn l1_c6_only_lowercase_null_is_null_and_implicit_empty_fails() {
    let val = parse_str(
        "nulls.yaml",
        "n_null: null\ns_tilde: ~\ns_cap_null: Null\ns_upper_null: NULL\n",
    )
    .unwrap();
    assert_eq!(val["n_null"], Value::Null);
    assert_eq!(val["s_tilde"], Value::String("~".to_owned()));
    assert_eq!(val["s_cap_null"], Value::String("Null".to_owned()));
    assert_eq!(val["s_upper_null"], Value::String("NULL".to_owned()));

    for bad in [
        "",
        "# comment only\n",
        "---\n",
        "---\n...\n",
        "a:\n",
        "a: # only comment\n",
        "{a}\n",
        "{a: }\n",
        "items:\n  -\n  - 1\n",
        "items: [1, , 2]\n",
    ] {
        assert!(
            parse_str("empty.yaml", bad).is_err(),
            "should fail: {bad:?}"
        );
    }
}

#[test]
fn l1_c7_non_finite_and_numeric_overflow_fail_closed() {
    for bad in [
        "x: .inf\n",
        "x: .Inf\n",
        "x: .INF\n",
        "x: +.inf\n",
        "x: -.inf\n",
        "x: .nan\n",
        "x: .NaN\n",
        "x: .NAN\n",
        "x: inf\n",
        "x: +inf\n",
        "x: -inf\n",
        "x: Infinity\n",
        "x: -Infinity\n",
        "x: nan\n",
        "x: NaN\n",
        "x: 18446744073709551616\n",
        "x: -9223372036854775809\n",
        "x: 99999999999999999999999999999999\n",
        "x: 1e309\n",
        "x: -1e309\n",
    ] {
        let err = parse_str("num.yaml", bad).unwrap_err();
        assert!(
            err.contains("num.yaml:1:") && err.contains("(x)"),
            "{bad} -> {err}"
        );
    }
}

#[test]
fn anchors_aliases_tags_multidoc_trailing_and_depth_fail_closed() {
    for (bad, expect) in [
        ("a: &anc 1\n", "anchor"),
        ("a: &anc [1, 2]\n", "anchor"),
        ("a: &anc {x: 1}\n", "anchor"),
        ("&anc a: 1\n", "anchor"),
        ("a: *missing\n", "unknown anchor"),
        ("a: !!str 1\n", "tag"),
        ("!!str a: 1\n", "tag"),
        ("a: !custom 1\n", "tag"),
        ("a: ! 1\n", "tag"),
        ("a: !!seq [1]\n", "tag"),
        ("a: !!map {x: 1}\n", "tag"),
        ("a: 1\n---\nb: 2\n", "multiple YAML documents"),
        ("a: 1\n...\nb: 2\n", "multiple YAML documents"),
        ("a: 1\n...\n---\n", "multiple YAML documents"),
        ("{a: 1} trailing\n", ""),
    ] {
        let err = parse_str("bad.yaml", bad).unwrap_err();
        assert!(err.contains(expect), "{bad:?} -> {err}");
    }

    // Explicit single document markers `---` and `...` are valid.
    assert_eq!(
        parse_str("doc.yaml", "---\na: 1\n...\n# trailing comment\n").unwrap(),
        json!({"a": 1})
    );

    // Nesting depth boundary: MAX_YAML_NESTING_DEPTH succeeds, +1 fails (arrays and maps).
    let ok_arr = format!(
        "{}1{}",
        "[".repeat(MAX_YAML_NESTING_DEPTH),
        "]".repeat(MAX_YAML_NESTING_DEPTH)
    );
    assert!(parse_str("depth.yaml", &ok_arr).is_ok());

    let bad_arr = format!(
        "{}1{}",
        "[".repeat(MAX_YAML_NESTING_DEPTH + 1),
        "]".repeat(MAX_YAML_NESTING_DEPTH + 1)
    );
    let err = parse_str("depth.yaml", &bad_arr).unwrap_err();
    assert!(err.contains("nesting depth"), "{err}");

    let mut bad_map = String::new();
    for i in 0..=MAX_YAML_NESTING_DEPTH {
        let _ = write!(bad_map, "{{\"k{i}\": ");
    }
    bad_map.push('1');
    bad_map.push_str(&"}".repeat(MAX_YAML_NESTING_DEPTH + 1));
    let err = parse_str("depth.yaml", &bad_map).unwrap_err();
    assert!(
        err.contains("nesting depth") && err.contains("k0.k1"),
        "{err}"
    );
}

#[test]
fn l1_c8_and_c9_schema_independence_and_reserved_slugs() {
    // L1-C 8: identical YAML produces identical Value regardless of caller context.
    let src = "units:\n  trooper:\n    max_life: 100\n    obsolete: null\n    tags: [a, b]\n";
    assert_eq!(
        parse_str("base.yaml", src).unwrap(),
        parse_str("overlay.yaml", src).unwrap()
    );

    // L1-C 9: canonical slugs reject true/false/null while external identifiers keep working.
    assert!(is_valid_skill_slug("trooper"));
    assert!(is_valid_skill_slug("true_shot"));
    assert!(is_valid_skill_slug("nullable"));
    for reserved in ["true", "false", "null"] {
        assert!(!is_valid_skill_slug(reserved), "{reserved}");
    }

    let rules = (*crate::testing::sandbox_pack().rules).clone();
    for reserved in ["true", "false", "null"] {
        let mut bad_unit = rules.clone();
        let u = bad_unit.units["trooper"].clone();
        bad_unit.units.insert(reserved.to_owned(), u);
        assert!(bad_unit.validate().is_err(), "unit slug {reserved}");

        let mut bad_tech = rules.clone();
        let t = bad_tech.units["brawler"].technologies["heavy_plating"].clone();
        bad_tech
            .units
            .get_mut("brawler")
            .unwrap()
            .technologies
            .insert(reserved.to_owned(), t);
        assert!(bad_tech.validate().is_err(), "tech slug {reserved}");

        let mut bad_mode = rules.clone();
        let m = bad_mode.modes["standard_1v1"].clone();
        bad_mode.modes.insert(reserved.to_owned(), m);
        assert!(bad_mode.validate().is_err(), "mode slug {reserved}");

        let mut bad_pool = rules.clone();
        let p = bad_pool.modes["standard_1v1"].reinforcements.pools["pool_1"].clone();
        bad_pool
            .modes
            .get_mut("standard_1v1")
            .unwrap()
            .reinforcements
            .pools
            .insert(reserved.to_owned(), p);
        assert!(bad_pool.validate().is_err(), "pool slug {reserved}");
    }
}
