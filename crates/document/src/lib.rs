//! The document format: layout, fight, state, action and match.
//!
//! One type system carries every kind, because they are one another's
//! parts. A match is a stream of state and action segments, and a layout is
//! the projection of a state onto what a fight simulates, and a fight is a
//! layout with its result written in.
//! `docs/spec/document/match.md`, `docs/spec/document/state.md`,
//! `docs/spec/document/action.md`, `docs/spec/document/layout.md` and
//! `docs/spec/document/fight.md` define them.
//!
//! [`layout`] and [`match`](mod@crate::match) define documents. [`catalog`]
//! resolves their names against the active pack and [`compile()`] turns a
//! layout into a plan a scene can install.

mod board;
pub mod catalog;
pub mod compile;
pub mod compiled_catalog;
pub mod coverage;
pub mod diff;
pub mod economy;
pub(crate) mod experience;
pub mod fight;
#[cfg(test)]
mod grants_tests;
pub(crate) mod kind;
pub(crate) mod landing;
pub mod layout;
#[cfg(test)]
mod layout_v2_tests;
pub(crate) mod ledger;
#[cfg(test)]
mod maps_tests;
pub mod r#match;
pub mod migrate;
pub(crate) mod mobility;
pub mod names;
pub mod normalize;
pub mod opening;
pub mod project;
pub mod random;
pub mod reactor_damage;
pub mod reinforcement;
pub mod rules;
pub mod skill_effects;
pub mod spelling;
pub mod standalone;
#[cfg(test)]
mod structures_tests;
pub mod targets;
pub mod territory;
pub mod transition;

pub use catalog::{
    NativeFormation, battle_skill_type_from_id, chain_blueprint, chain_officer,
    construction_type_from_id, contraption_kind, contraption_kind_from_id,
    contraption_type_from_id, unit_type_from_id,
};
pub use compile::{
    BattleSkill, Placement, Plan, SidePlan, StandingOil, StandingShield, compile, compile_layout,
};
pub use compiled_catalog::{
    CompiledCatalog, CompiledSideModifier, OilTacticSpec, UnitTimelineProfile, active_mode_refs,
    active_rules, canonical_fight_yaml_with, canonical_layout_json_with,
    canonical_layout_yaml_with, catalog_json, catalog_json_with, compile_layout_value_with,
    compile_layout_with, compile_placement_layout_with, fight_to_json_value_with,
    parse_embedded_layout_yaml_with, parse_fight_yaml_with, parse_layout_json_with,
    parse_layout_yaml_with, scope_document, scope_rules, validate_fight_with,
};
pub use economy::version;
pub use fight::{
    ConstructionOutcome, Fight, FightHash, FightKind, FightOutcome, InterceptorOutcome,
    InterceptorOutcomeStats, MissileOutcome, MissileOutcomeStats, MissileStatus, MissileTarget,
    OilOutcome, OutcomeSide, ShieldOutcome, ShieldOutcomeStats, ShieldSource, Source,
    SummonOutcome, TowerName, TowerOutcome, Trajectory, UnitOutcome, UnitOutcomeStats,
};
pub use kind::{DocumentKind, MCFR_HEADER, ReadFileError, identify, read_file};
pub use layout::{
    BattleSkillEntry, BattleSkillRelease, ContraptionPlacement, Experience, Layout,
    MAX_TOWER_STRENGTHEN_LEVEL, OilArea, Position, Region, Side, Standing, StandingBattleSkill,
    StaticPlacement, TOWER_COUNT, Team, Techs, UnitPlacement, UnitSource, canonical_embedded_yaml,
    canonical_yaml, parse_embedded_yaml, parse_yaml, rotate_oil_grid_rows_sized,
};
pub use mechcore_modpack::CompiledRules;
pub use mechcore_modpack::SideModifierOrigin;
pub use names::{ModeReferenceTable, OfferCardRef};
pub use rules::{
    BoardGeometry, ShopPrice, SideDeployer, battle_skill_area_legal, evaluate_match_result,
    formation_upgrade_price, unit_shop_price, validate_battle_skill_area,
};
pub use skill_effects::rotate_oil_grid_rows;

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    use super::*;
    use crate::catalog::{
        resolve_battle_skill_type, resolve_construction_type, resolve_contraption_type,
        resolve_unit_type,
    };
    use crate::compile::{grid_center_remainder, placement_footprint};
    use serde_json::{Value, json};

    fn yaml_fixture(source: &str) -> Value {
        yaml_serde::from_str(source).unwrap()
    }

    fn layout_with_blue_battle_skill(type_name: &str, positions: impl serde::Serialize) -> Value {
        json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {
                    "team": "blue",
                    "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}],
                    "tactics": [{"name": type_name, "positions": positions}]
                },
                "north": {
                    "team": "red",
                    "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]
                }
            }
        })
    }

    /// A layout whose blue side holds these standing Sticky Oil Bomb areas.
    fn layout_with_blue_oil(areas: &Value) -> Value {
        let entries: Vec<Value> = areas
            .as_array()
            .unwrap()
            .iter()
            .map(|area| json!({"name": "sticky_oil_bomb", "standing": area}))
            .collect();
        json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {
                    "team": "blue",
                    "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}],
                    "tactics": entries
                },
                "north": {
                    "team": "red",
                    "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]
                }
            }
        })
    }

    #[test]
    fn a_document_of_another_kind_is_rejected_as_that_kind() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let state = br"
kind: state
round: 1
blue:
  units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]
red:
  units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]
";
        let error = parse_embedded_yaml(state).unwrap_err();
        assert_eq!(error, "expected a layout document, found kind \"state\"");

        let untagged = br"
round: 1
sides:
  south:
    team: blue
    units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]
  north:
    team: red
    units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]
";
        assert_eq!(
            parse_embedded_yaml(untagged).unwrap_err(),
            "document does not name its kind: a layout starts with `kind: layout`"
        );

        // The JSON compiler checks the same discriminator.
        assert_eq!(
            compile(&json!({"kind": "turn", "round": 1, })).unwrap_err(),
            "expected a layout document, found kind \"turn\""
        );

        // Malformed YAML still reports the syntax problem, not the kind.
        assert!(
            parse_embedded_yaml(b"kind: layout\nround: [\n")
                .unwrap_err()
                .starts_with("invalid layout YAML:")
        );
    }

    #[test]
    fn a_document_of_another_build_is_refused() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let foreign = br"
kind: layout
game_build: 0.0.0.0.1
round: 1
sides:
  south:
    team: blue
    units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]
  north:
    team: red
    units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]
";
        let error = parse_embedded_yaml(foreign).unwrap_err();
        assert!(
            error.contains("unsupported game build 0.0.0.0.1"),
            "{error}"
        );

        let silent = br"
kind: layout
round: 1
sides:
  south:
    team: blue
    units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]
  north:
    team: red
    units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]
";
        assert_eq!(
            parse_embedded_yaml(silent).unwrap().game_build,
            crate::CompiledCatalog::test_mechabellum().build.as_str()
        );
    }

    #[test]
    fn requires_a_positive_round() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let missing = compile(&json!({
            "kind": "layout",
            "sides": {
                "south": {"team": "blue", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]},
                "north": {"team": "red", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]}
            }
        }))
        .unwrap_err();
        assert!(missing.contains("missing field `round`"));

        let invalid = compile(&json!({
            "kind": "layout",
            "round": 0,
            "sides": {
                "south": {"team": "blue", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]},
                "north": {"team": "red", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]}
            }
        }))
        .unwrap_err();
        assert_eq!(invalid, "layout round must be at least 1");

        // The staging budget belongs to the executor, so the schema accepts a
        // round that no Training Ground run can reach.
        assert_eq!(
            compile(&json!({
                "kind": "layout",
                "round": 40,
                "sides": {
                    "south": {"team": "blue", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]},
                    "north": {"team": "red", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]}
                }
            }))
            .unwrap()
            .round,
            40
        );
    }

    /// Every coordinate pair the schema holds is written on one line, and so
    /// is every list item that carries one.
    #[test]
    fn every_coordinate_pair_is_written_on_one_line() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let layout: Layout = serde_json::from_value(json!({
            "kind": "layout",
            "round": 2,
            "sides": {
                "south": {
                    "team": "blue",
                    "units": [
                        {"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}
                    ],
                    "tactics": [
                        {"name": "lightning_storm", "positions": [{"x": 20, "y": -150}]},
                        {"name": "shield_airdrop", "standing": {"position": {"x": -200, "y": -20}}},
                        {"name": "sticky_oil_bomb",
                         "standing": {"control_points": [{"x": 100, "y": 0}, {"x": 205, "y": 0}]}}
                    ]
                },
                "north": {"team": "red", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]}
            }
        }))
        .unwrap();

        let yaml = canonical_yaml(layout).unwrap();
        for line in [
            "    units:\n    - {name: marksman, index: 0, position: {x: 0, y: -50}}\n",
            "    tactics:\n    - {name: shield_airdrop, standing: {position: {x: -200, y: -20}}}\n",
            "    - {name: sticky_oil_bomb, standing: {control_points: [{x: 100, y: 0}, {x: 205, y: 0}]}}\n",
            "    - {name: lightning_storm, positions: [{x: 20, y: -150}]}\n",
        ] {
            assert!(yaml.contains(line), "{line:?} is not one line: {yaml}");
        }
        assert!(
            !yaml.contains(" y:\n") && !yaml.contains("\n    y:"),
            "a pair was left open: {yaml}"
        );
        assert_eq!(
            canonical_yaml(parse_yaml(yaml.as_bytes()).unwrap()).unwrap(),
            yaml,
            "folding a folded document changes nothing"
        );
    }

    #[test]
    fn normalization_reaches_its_fixed_point_in_one_pass() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let denormalized: Layout = serde_json::from_value(json!({
            "kind": "layout",
            "round": 2,
            "sides": {
                "south": {
                    "team": "blue",
                    "modifiers": ["high_mobility", "aerial_specialist", "attack_enhancement"],
                    "techs": {"marksman": ["range_enhancement"], "fortress": ["solid_shot"]},
                    "units": [
                        {"index": 4, "name": "marksman", "position": {"x": 40, "y": -50}, "level": 1},
                        {"index": 1, "name": "marksman", "position": {"x": 0, "y": -50},
                         "exp": "0/650", "rotated": false, "travelling": false}
                    ],
                    "contraptions": [
                        {"index": 3, "name": "shield", "position": {"x": 0, "y": -120}},
                        {"index": 2, "name": "shield", "position": {"x": 100, "y": -120}}
                    ],
                    "tactics": [
                        {"name": "missile_strike", "positions": [{"x": 0, "y": 40}]},
                        {"name": "sticky_oil_bomb",
                         "standing": {"control_points": [{"x": 100, "y": 0}, {"x": 120, "y": 0}]}},
                        {"name": "shield_airdrop", "standing": {"position": {"x": 200, "y": 20}}},
                        {"name": "lightning_storm", "positions": [{"x": 20, "y": -150}]},
                        {"name": "sticky_oil_bomb",
                         "standing": {"control_points": [{"x": -100, "y": 0}, {"x": -80, "y": 0}]}},
                        {"name": "shield_airdrop", "standing": {"position": {"x": -200, "y": 20}}}
                    ]
                },
                "north": {"team": "red", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]}
            }
        }))
        .unwrap();

        let once = denormalized.normalized();
        let blue = once.blue().unwrap();
        assert_eq!(
            blue.modifiers,
            ["aerial_specialist", "attack_enhancement", "high_mobility"]
        );
        assert_eq!(blue.techs, [10202, 10401]);
        assert_eq!(
            blue.units
                .iter()
                .map(|formation| formation.index)
                .collect::<Vec<_>>(),
            [1, 4]
        );
        assert_eq!(
            blue.contraptions
                .iter()
                .map(|contraption| contraption.index)
                .collect::<Vec<_>>(),
            [2, 3]
        );
        // Standing entries come first, by skill and then by where they
        // stand; the releases keep the order they were written in.
        let summary: Vec<(String, i32)> = blue
            .tactics
            .iter()
            .map(|entry| match entry {
                BattleSkillEntry::Standing(s) => match &s.standing {
                    Standing::Shield { position } => (s.type_name.clone(), position.x),
                    Standing::Oil(area) => (s.type_name.clone(), area.control_points[0].x),
                },
                BattleSkillEntry::Release(release) => {
                    (release.type_name.clone(), release.positions[0].x)
                }
            })
            .collect();
        assert_eq!(
            summary,
            [
                ("shield_airdrop".to_owned(), -200),
                ("shield_airdrop".to_owned(), 200),
                ("sticky_oil_bomb".to_owned(), -100),
                ("sticky_oil_bomb".to_owned(), 100),
                ("missile_strike".to_owned(), 0),
                ("lightning_storm".to_owned(), 20),
            ]
        );
        assert!(blue.units[0].level.is_none());
        assert!(blue.units[0].exp.is_none());
        assert!(blue.units[0].rotated.is_none());
        assert!(blue.units[0].travelling.is_none());

        assert_eq!(once.clone().normalized(), once);
    }

    #[test]
    fn map_slug_is_optional_valid_and_preserved() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let mut value = json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {"team": "blue", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]},
                "north": {"team": "red", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]}
            }
        });
        assert_eq!(compile(&value).unwrap().map, "training_base");
        for map_slug in ["railway_town", "forest_eye", "training_base"] {
            value["map"] = json!(map_slug);
            assert_eq!(compile(&value).unwrap().map, map_slug);
            let layout: Layout = serde_json::from_value(value.clone()).unwrap();
            let yaml = canonical_yaml(layout).unwrap();
            assert!(yaml.contains(&format!("map: {map_slug}")));
        }
        for bad in [json!(""), json!("unknown_map"), json!(1021)] {
            value["map"] = bad;
            assert!(compile(&value).is_err());
        }
    }

    #[test]
    fn leaves_an_unspecified_seed_absent_and_rejects_the_zero_sentinel() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let layout = |seed| {
            let mut value = json!({
                "kind": "layout",
                "round": 1,
                "sides": {
                    "south": {"team": "blue", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]},
                    "north": {"team": "red", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]}
                }
            });
            if let Some(seed) = seed {
                value["seed"] = json!(seed);
            }
            value
        };

        assert_eq!(compile(&layout(None)).unwrap().seed, None);
        assert_eq!(compile(&layout(Some(-17))).unwrap().seed, Some(-17));
        assert!(
            compile(&layout(Some(0)))
                .unwrap_err()
                .contains("native system-random request")
        );
    }

    #[test]
    fn compiles_and_counts_valid_standing_oil() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let plan = compile(&layout_with_blue_oil(&json!([
            {"control_points": [{"x": -50, "y": 40}, {"x": 55, "y": 40}]},
            {"control_points": [{"x": -50, "y": 40}, {"x": 55, "y": 40}], "grid_rows": {"0": [], "1": vec![0x0fff_u32; 12]}}
        ])))
        .unwrap();

        assert_eq!(plan.standing_oil_count(), 2);
        assert!(plan.blue.standing_oil[0].area.grid_rows.is_empty());
        assert_eq!(plan.blue.standing_oil[1].area.grid_rows[&0], [] as [u32; 0]);
        assert_eq!(
            plan.blue.standing_oil[1].area.grid_rows[&1],
            vec![0x0fff; 12]
        );
        assert_eq!(plan.red.standing_oil.as_slice(), []);
        assert_eq!(plan.blue.battle_skills.as_slice(), []);
    }

    #[test]
    fn standing_oil_fields_and_grid_shape_are_fail_closed() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        // Only two skills leave anything standing, and any other is refused by
        // name.
        let mut fire = layout_with_blue_oil(&json!([
            {"control_points": [{"x": 0, "y": 0}, {"x": 60, "y": 0}]}
        ]));
        fire["sides"]["south"]["tactics"][0]["name"] = json!("incendiary_bomb");
        let fire = compile(&fire).unwrap_err();
        assert!(
            fire.contains("battle skill incendiary_bomb leaves nothing standing"),
            "{fire}"
        );

        // A standing object carries its own skill's payload.
        let mut crossed = layout_with_blue_oil(&json!([{"position": {"x": 0, "y": 0}}]));
        let error = compile(&crossed).unwrap_err();
        assert!(
            error.contains("sticky_oil_bomb carries a shield_airdrop's standing object"),
            "{error}"
        );
        crossed["sides"]["south"]["tactics"][0]["standing"] =
            json!({"position": {"x": 0, "y": 0}, "control_points": []});
        let error = compile(&crossed).unwrap_err();
        assert!(error.contains("a standing object is a shield's"), "{error}");

        // An entry is a release or a standing object, never both or neither.
        let mut both = layout_with_blue_oil(&json!([
            {"control_points": [{"x": 0, "y": 0}, {"x": 60, "y": 0}]}
        ]));
        both["sides"]["south"]["tactics"][0]["positions"] = json!([{"x": 0, "y": 0}]);
        let error = compile(&both).unwrap_err();
        assert!(
            error.contains("states both positions and standing"),
            "{error}"
        );
        both["sides"]["south"]["tactics"][0] = json!({"name": "sticky_oil_bomb"});
        let error = compile(&both).unwrap_err();
        assert!(
            error.contains("states neither positions nor standing"),
            "{error}"
        );

        let outside = compile(&layout_with_blue_oil(&json!([
            {"control_points": [{"x": 431, "y": 0}, {"x": 536, "y": 0}]}
        ])))
        .unwrap_err();
        assert!(outside.contains("does not overlap the battlefield"));

        let wrong_length = compile(&layout_with_blue_oil(&json!([
            {"control_points": [{"x": 0, "y": 0}, {"x": 60, "y": 0}]}
        ])))
        .unwrap_err();
        assert!(
            wrong_length.contains("105 m fixed length"),
            "{wrong_length}"
        );

        let wrong_count = compile(&layout_with_blue_oil(&json!([
            {"control_points": [{"x": 0, "y": 0}]}
        ])))
        .unwrap_err();
        assert!(wrong_count.contains("control_points must contain exactly two points"));

        let wrong_height = compile(&layout_with_blue_oil(&json!([
            {"control_points": [{"x": 0, "y": 0}, {"x": 105, "y": 0}], "grid_rows": {"1": vec![1_u32; 11]}}
        ])))
        .unwrap_err();
        assert!(wrong_height.contains("exactly 12 rows"));

        let outside_width = compile(&layout_with_blue_oil(&json!([
            {"control_points": [{"x": 0, "y": 0}, {"x": 105, "y": 0}], "grid_rows": {"1": vec![0x1000_u32; 12]}}
        ])))
        .unwrap_err();
        assert!(outside_width.contains("uses bits outside width 12"));

        let empty_grid = compile(&layout_with_blue_oil(&json!([
            {"control_points": [{"x": 0, "y": 0}, {"x": 105, "y": 0}], "grid_rows": {"1": vec![0_u32; 12]}}
        ])))
        .unwrap_err();
        assert!(empty_grid.contains("must activate at least one cell"));

        let outside_index = compile(&layout_with_blue_oil(&json!([
            {"control_points": [{"x": 0, "y": 0}, {"x": 105, "y": 0}], "grid_rows": {"7": []}}
        ])))
        .unwrap_err();
        assert!(outside_index.contains("point index 7 must be within 0..6"));
    }

    #[test]
    fn compiles_formations_in_declaration_order() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let plan = compile(&json!({
            "kind": "layout",
            "round": 3,
            "sides": {
                "south": {"team": "blue", "units": [
                    {"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}, "source": "legacy"},
                    {"index": 1, "name": "marksman", "position": {"x": -310, "y": 20}, "source": "legacy"},
                    {"index": 2, "name": "arclight", "position": {"x": 310, "y": 20}, "travelling": true}
                ], "contraptions": [
                    {"index": 0, "name": "interceptor", "position": {"x": 5, "y": -85}}
                ]},
                "north": {"team": "red", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]}
            }
        }))
        .unwrap();

        assert_eq!(plan.round, 3);
        let types = plan
            .blue
            .units
            .iter()
            .map(|placement| placement.type_name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(types, ["marksman", "marksman", "arclight"]);
        assert!(!plan.blue.units[1].travelling);
        assert!(plan.blue.units[2].travelling);
        assert_eq!(plan.blue.contraptions[0].type_name, "interceptor");
    }

    #[test]
    fn enforces_round_rules_for_ambush_units() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let catalog = crate::CompiledCatalog::test_mechabellum();
        let map = catalog.resolve_1v1_map(None).unwrap();
        // Standalone Layout accepts flank placements on any round and honors
        // `travelling` directly without consulting mode history.
        let layout = |round, travelling| {
            json!({
                "kind": "layout",
                "round": round,
                "sides": {
                    "south": {"team": "blue", "units": [
                        {"index": 0, "name": "marksman", "position": {"x": -310, "y": 20}, "travelling": travelling, "source": "joined"}
                    ]},
                    "north": {"team": "red", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]}
                }
            })
        };
        assert!(!compile(&layout(1, false)).unwrap().blue.units[0].travelling);
        assert!(compile(&layout(1, true)).unwrap().blue.units[0].travelling);
        assert!(compile(&layout(2, true)).unwrap().blue.units[0].travelling);

        // Mode state enforces round-1 flank prohibition, round-2 travelling,
        // and non-legacy flank travelling.
        let state_with = |travelling: bool, source: UnitSource| crate::r#match::SideState {
            units: vec![crate::r#match::StateUnit {
                type_name: "marksman".into(),
                index: 0,
                value: None,
                level: None,
                exp: None,
                position: Some(Position { x: -310, y: 20 }),
                rotated: None,
                record_position: None,
                record_rotated: None,
                equipments: Vec::new(),
                travelling: Some(travelling),
                source,
                recovered: false,
            }],
            ..Default::default()
        };
        assert!(
            state_with(false, UnitSource::Joined)
                .check_flank_round(1, &map, false)
                .unwrap_err()
                .contains("in round 1")
        );
        assert!(
            state_with(true, UnitSource::Joined)
                .check_flank_round(1, &map, false)
                .unwrap_err()
                .contains("in round 1")
        );
        assert!(
            state_with(false, UnitSource::Joined)
                .check_flank_round(2, &map, false)
                .unwrap_err()
                .contains("first flank deployment")
        );
        assert!(
            state_with(true, UnitSource::Joined)
                .check_flank_round(2, &map, false)
                .is_ok()
        );
        assert!(
            state_with(false, UnitSource::Joined)
                .check_flank_round(3, &map, false)
                .unwrap_err()
                .contains("stands on a flank without travelling")
        );
        assert!(
            state_with(false, UnitSource::Legacy)
                .check_flank_round(3, &map, false)
                .is_ok()
        );
    }

    #[test]
    fn a_layout_omits_legacy_and_keeps_joined_sources() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let mut value = json!({
            "kind": "layout", "round": 2,
            "sides": {
                "south": {"team": "blue", "units": [{"name": "marksman", "index": 0, "position": {"x": 0, "y": -100}}]},
                "north": {"team": "red", "units": [{"name": "marksman", "index": 0, "position": {"x": 0, "y": -100}, "source": "joined"}]}
            }
        });
        let layout: crate::layout::Layout = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(layout.blue().unwrap().units[0].source, UnitSource::Legacy);
        let written = crate::canonical_yaml(layout.clone()).unwrap();
        assert!(!written.contains("source: legacy"));
        assert_eq!(written.matches("source: joined").count(), 1);
        assert_eq!(
            yaml_serde::from_str::<crate::layout::Layout>(&written).unwrap(),
            layout
        );
        value["round"] = json!(1);
        assert!(compile(&value).is_ok());
    }

    #[test]
    fn round_one_accepts_joined_and_legacy_units() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let mut layout = json!({
            "kind": "layout", "round": 1,
            "sides": {
                "south": {"team": "blue", "units": [{"name": "marksman", "index": 0, "position": {"x": 0, "y": -100}, "source": "joined"}]},
                "north": {"team": "red", "units": [{"name": "marksman", "index": 0, "position": {"x": 0, "y": -100}}]}
            }
        });
        assert!(compile(&layout).is_ok());
        layout["sides"]["south"]["units"][0]["source"] = json!("legacy");
        assert!(compile(&layout).is_ok());
        layout["round"] = json!(2);
        assert!(compile(&layout).is_ok());
    }

    #[test]
    fn travelling_requires_an_ambush_position() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let main_error = compile(&json!({
            "kind": "layout",
            "round": 3,
            "sides": {
                "south": {"team": "blue", "units": [
                    {"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}, "travelling": true}
                ]},
                "north": {"team": "red", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]}
            }
        }))
        .unwrap_err();
        assert!(main_error.contains("travelling=true outside the ambush zones"));
    }

    #[test]
    fn ambush_unit_footprint_must_fit_one_flank_region() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let error = compile(&json!({
            "kind": "layout",
            "round": 3,
            "sides": {
                "south": {"team": "blue", "units": [
                    {"index": 0, "name": "marksman", "position": {"x": -300, "y": 20}, "travelling": true}
                ]},
                "north": {"team": "red", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]}
            }
        }))
        .unwrap_err();
        assert!(error.contains("must fit completely inside one ambush zone"));
    }

    #[test]
    fn ambush_region_orientation_changes_the_effective_unit_footprint() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let plan = compile(&json!({
            "kind": "layout",
            "round": 3,
            "sides": {
                "south": {"team": "blue", "units": [
                    {"index": 0,
                        "name": "crawler", "position": {"x": 325, "y": 60},
                        "rotated": true, "travelling": true
                    }
                ]},
                "north": {"team": "red", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]}
            }
        }))
        .unwrap();
        assert_eq!(placement_footprint(&plan.blue.units[0]), Some((50, 20)));

        let error = compile(&json!({
            "kind": "layout",
            "round": 3,
            "sides": {
                "south": {"team": "blue", "units": [
                    {"index": 0,
                        "name": "crawler", "position": {"x": 310, "y": 65},
                        "rotated": true, "travelling": true
                    }
                ]},
                "north": {"team": "red", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]}
            }
        }))
        .unwrap_err();
        assert!(error.contains("footprint 50x20 requires center x≡5, y≡0"));
    }

    #[test]
    fn compiles_unit_defaults_for_both_sides() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let plan = compile(&json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {"team": "blue", "units": [{"index": 0,
                    "name": "marksman",
                    "position": {"x": -20, "y": -50}
                }]},
                "north": {"team": "red", "units": [{"index": 0,
                    "name": "marksman",
                    "position": {"x": 20, "y": -180}
                }]}
            }
        }))
        .unwrap();

        assert_eq!(plan.blue.units[0].level, Some(1));
        assert_eq!(plan.blue.units[0].index, Some(0));
        assert_eq!(plan.blue.units[0].exp, Some(0));
        assert!(!plan.blue.units[0].rotated);
        assert_eq!(plan.blue.units[0].equipment, Vec::<i32>::new());
        assert_eq!(plan.blue.units[0].type_name, "marksman");
        assert_eq!(plan.blue.units[0].native, NativeFormation::Unit(2));
        assert_eq!(plan.red.units[0].position, Position { x: 20, y: -180 });
        assert_eq!(plan.unit_count(), 2);
    }

    #[test]
    fn compiles_stable_unit_indices_and_experience() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let plan = compile(&json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {"team": "blue", "units": [
                    {"name": "marksman", "index": 0, "position": {"x": -20, "y": -50},
                     "exp": "7/650"},
                    {"name": "marksman", "index": 2, "position": {"x": 20, "y": -50}}
                ]},
                "north": {"team": "red", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -180}}]}
            }
        }))
        .unwrap();

        assert_eq!(plan.blue.units[0].index, Some(0));
        assert_eq!(plan.blue.units[0].exp, Some(7));
        assert_eq!(plan.blue.units[1].index, Some(2));
        assert_eq!(plan.blue.units[1].exp, Some(0));

        let duplicate = compile(&json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {"team": "blue", "units": [
                    {"name": "marksman", "index": 1, "position": {"x": -20, "y": -50}},
                    {"name": "marksman", "index": 1, "position": {"x": 20, "y": -50}}
                ]},
                "north": {"team": "red", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -180}}]}
            }
        }))
        .unwrap_err();
        assert!(duplicate.contains("indices must be strictly increasing"));

        let negative_exp = compile(&json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {"team": "blue", "units": [
                    {"index": 0, "name": "marksman", "position": {"x": 0, "y": -50},
                     "exp": "-1/650"}
                ]},
                "north": {"team": "red", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -180}}]}
            }
        }))
        .unwrap_err();
        assert!(negative_exp.contains("exp must be non-negative"));

        // The maximum is the level's bar, and a document cannot state another.
        let wrong_bar = compile(&json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {"team": "blue", "units": [
                    {"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}, "level": 2,
                     "exp": "7/650"}
                ]},
                "north": {"team": "red", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -180}}]}
            }
        }))
        .unwrap_err();
        assert!(
            wrong_bar.contains("exp maximum 650 is not its level 2 bar Some(1465)"),
            "{wrong_bar}"
        );
    }

    #[test]
    fn compiles_one_equipment_for_a_unit() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let plan = compile(&json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {"team": "blue", "units": [{"index": 0,
                    "name": "marksman", "position": {"x": 0, "y": -50},
                    "equipments": ["laser_sights"]
                }]},
                "north": {"team": "red", "units": [{"index": 0,
                    "name": "marksman", "position": {"x": 0, "y": -50}
                }]}
            }
        }))
        .unwrap();

        assert_eq!(plan.blue.units[0].equipment, vec![13_030_001]);
        assert_eq!(plan.red.units[0].equipment, Vec::<i32>::new());
    }

    /// Standalone layouts admit multiple equipment on a wearable formation;
    /// Mode (`SideState::check_board`) enforces the per-mode `equipment_slots` quota.
    #[test]
    fn a_second_equipment_needs_a_second_slot() {
        let catalog = crate::CompiledCatalog::test_mechabellum();
        let _scope = crate::CompiledCatalog::enter_scope(catalog);
        let layout = json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {"team": "blue", "units": [{"index": 0,
                    "name": "marksman", "position": {"x": 0, "y": -50},
                    "equipments": ["laser_sights", "heavy_armor"]
                }]},
                "north": {"team": "red", "units": [{"index": 0,
                    "name": "marksman", "position": {"x": 0, "y": -50}
                }]}
            }
        });
        let plan = compile(&layout).unwrap();
        assert_eq!(plan.blue.units[0].equipment, vec![13_030_001, 13_030_002]);

        let equip_exp_id = catalog.names.officers.id("equipment_expansion").unwrap();
        let mut state = crate::r#match::SideState {
            units: vec![crate::r#match::StateUnit {
                type_name: "marksman".into(),
                index: 0,
                value: None,
                level: None,
                exp: None,
                position: Some(Position { x: 0, y: -50 }),
                rotated: None,
                record_position: None,
                record_rotated: None,
                equipments: vec![13_030_001, 13_030_002],
                travelling: None,
                source: UnitSource::Legacy,
                recovered: false,
            }],
            ..Default::default()
        };
        let error = state.check_board(false).unwrap_err();
        assert!(error.contains("wears 2 equipment"), "{error}");
        state.officers.push(equip_exp_id);
        assert!(state.check_board(false).is_ok());
    }

    #[test]
    fn constructions_reject_unit_only_fields() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let error = compile(&json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {
                    "team": "blue",
                    "units": [{"index": 0, "name": "marksman", "position": {"x": 100, "y": -50}}],
                    "constructions": [{"index": 0, "name": "defensive_wall", "position": {"x": 0, "y": -55},
                     "equipments": ["laser_sights"]}]
                },
                "north": {"team": "red", "units": [{"index": 0,
                    "name": "marksman", "position": {"x": 0, "y": -50}
                }]}
            }
        }))
        .unwrap_err();

        assert!(error.contains("unknown field `equipments`"));
    }

    #[test]
    fn rejects_an_equipment_name_the_build_does_not_carry() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let error = compile(&json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {"team": "blue", "units": [{"index": 0,
                    "name": "marksman", "position": {"x": 0, "y": -50}, "equipments": ["not_an_item"]
                }]},
                "north": {"team": "red", "units": [{"index": 0,
                    "name": "marksman", "position": {"x": 0, "y": -50}
                }]}
            }
        }))
        .unwrap_err();

        assert!(
            error.contains("no equipment item of this build is named not_an_item"),
            "{error}"
        );
    }

    /// Mode (`SideState::check_board`) enforces non-repeatable officer card-pool
    /// limits and single-opening-specialist uniqueness.
    #[test]
    fn refuses_officers_no_standard_side_holds() {
        let catalog = crate::CompiledCatalog::test_mechabellum();
        let _scope = crate::CompiledCatalog::enter_scope(catalog);
        let quick_tp = catalog.names.officers.id("quick_teleport").unwrap();
        let supply_spec = catalog.names.officers.id("supply_specialist").unwrap();
        let cost_spec = catalog
            .names
            .officers
            .id("cost_control_specialist")
            .unwrap();

        let state = crate::r#match::SideState {
            officers: vec![quick_tp, quick_tp],
            ..Default::default()
        };
        let error = state.check_board(false).unwrap_err();
        assert!(
            error.contains("quick_teleport (10009) more than once"),
            "{error}"
        );

        let state = crate::r#match::SideState {
            officers: vec![supply_spec, cost_spec],
            ..Default::default()
        };
        let error = state.check_board(false).unwrap_err();
        assert!(
            error.contains(
                "opening specialists supply_specialist (10002) and cost_control_specialist (20034)"
            ),
            "{error}"
        );
    }

    #[test]
    fn validates_tech_ids() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let valid = compile(&json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {
                    "team": "blue",
                    "modifiers": ["improved_wasp"],
                    "techs": {"marksman": ["range_enhancement"]},
                    "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]
                },
                "north": {
                    "team": "red",
                    "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]
                }
            }
        }))
        .unwrap();
        assert_eq!(valid.blue.techs.officers, [30602]);
        assert_eq!(valid.blue.techs.units, [10202]);

        let error = compile(&json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {"team": "blue", "techs": {"marksman": ["range_enhancement", "range_enhancement"]}, "units": [{"index": 0,
                    "name": "marksman", "position": {"x": 0, "y": -50}
                }]},
                "north": {"team": "red", "units": [{"index": 0,
                    "name": "marksman", "position": {"x": 0, "y": -50}
                }]}
            }
        }))
        .unwrap_err();
        assert_eq!(error, "side blue techs contains duplicate ID 10202");

        // Combat specialist modifiers stack when repeated.
        let repeated = compile(&json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {"team": "blue", "modifiers": ["advanced_offensive_tactics", "advanced_offensive_tactics"], "units": [{"index": 0,
                    "name": "marksman", "position": {"x": 0, "y": -50}
                }]},
                "north": {"team": "red", "units": [{"index": 0,
                    "name": "marksman", "position": {"x": 0, "y": -50}
                }]}
            }
        }))
        .unwrap();
        assert_eq!(repeated.blue.techs.officers, [20002, 20002]);

        let error = compile(&json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {"team": "blue", "modifiers": ["not_a_modifier"], "units": [{"index": 0,
                    "name": "marksman", "position": {"x": 0, "y": -50}
                }]},
                "north": {"team": "red", "units": [{"index": 0,
                    "name": "marksman", "position": {"x": 0, "y": -50}
                }]}
            }
        }))
        .unwrap_err();
        assert!(error.contains("is unknown"), "{error}");

        // Facility upgrade modifiers compile into the officer table alongside
        // specialists; tactic-granting upgrades are rejected as economy-only.
        let chained = compile(&json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {"team": "blue", "modifiers": ["improved_wasp", "attack_enhancement_ii"],
                    "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]},
                "north": {"team": "red", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]}
            }
        }))
        .unwrap();
        assert_eq!(chained.blue.techs.officers, [20311, 30602]);
        let error = compile(&json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {"team": "blue", "modifiers": ["sticky_oil_bomb"],
                    "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]},
                "north": {"team": "red", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]}
            }
        }))
        .unwrap_err();
        assert!(error.contains("economy-only"), "{error}");
    }

    #[test]
    fn rejects_tower_levels_outside_the_runtime_catalog() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let error = compile(&json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {"team": "blue", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]},
                "north": {"team": "red", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]}
            },
            "structure_levels": {
                "south_research": 5
            }
        }))
        .unwrap_err();
        assert!(
            error.contains("south_research") && error.contains("0..=4"),
            "{error}"
        );
    }

    #[test]
    fn rejects_unknown_structure_level_instance() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let error = compile(&json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {"team": "blue", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]},
                "north": {"team": "red", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]}
            },
            "structure_levels": {
                "unknown_tower": 1
            }
        }))
        .unwrap_err();
        assert!(error.contains("unknown_tower"), "{error}");
    }

    #[test]
    fn compiles_red_tower_levels_from_document_to_native_order() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let plan = compile(&json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {"team": "blue", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]},
                "north": {"team": "red", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]}
            },
            "structure_levels": {
                "south_energy": 1,
                "south_research": 3,
                "north_energy": 1,
                "north_research": 3
            }
        }))
        .unwrap();
        assert_eq!(plan.blue.tower_strengthen_levels, [1, 3]);
        assert_eq!(plan.red.tower_strengthen_levels, [3, 1]);
    }

    #[test]
    fn rejects_an_energy_tower_skill_no_fight_can_see() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let error = compile(&json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {
                    "team": "blue",
                    "modifiers": ["rapid_resupply"],
                    "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]
                },
                "north": {
                    "team": "red",
                    "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]
                }
            }
        }))
        .unwrap_err();
        assert!(error.contains("economy-only"), "{error}");
    }

    #[test]
    fn rejects_construction_types_in_formations() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let error = compile(&json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {"team": "blue", "units": [{"index": 0,
                    "name": "defensive_wall",
                    "position": {"x": 0, "y": -55}
                }]},
                "north": {"team": "red", "units": [{"index": 0,
                    "name": "marksman", "position": {"x": 0, "y": -50}
                }]}
            }
        }))
        .unwrap_err();
        assert_eq!(
            error,
            "side blue unit type \"defensive_wall\" at (0, -55) belongs in constructions"
        );
    }

    #[test]
    fn requires_nonempty_formations_for_both_sides() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let missing = compile(&json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {"team": "blue"},
                "north": {"team": "red", "units": [{"index": 0,
                    "name": "marksman", "position": {"x": 0, "y": -50}
                }]}
            }
        }))
        .unwrap_err();
        assert!(missing.contains("missing field `units`"));

        let empty = compile(&json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {"team": "blue", "units": []},
                "north": {"team": "red", "units": [{"index": 0,
                    "name": "marksman", "position": {"x": 0, "y": -50}
                }]}
            }
        }))
        .unwrap_err();
        assert!(empty.contains("at least one valid unit"));
    }

    #[test]
    fn rejects_positive_area_unit_overlap_but_allows_edge_contact() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let layout = |second_x| {
            json!({
                "kind": "layout",
                "round": 1,
                "sides": {
                    "south": {"team": "blue", "units": [
                        {"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}},
                        {"index": 1, "name": "arclight", "position": {"x": second_x, "y": -50}}
                    ]},
                    "north": {"team": "red", "units": [{"index": 0,
                        "name": "marksman", "position": {"x": 0, "y": -50}
                    }]}
                }
            })
        };

        let error = compile(&layout(10)).unwrap_err();
        assert!(error.contains("placements collide"));
        assert!(error.contains("marksman"));
        assert!(error.contains("arclight"));
        compile(&layout(20)).unwrap();
    }

    #[test]
    fn rejects_fixture_whose_center_is_inside_but_footprint_crosses_boundary() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let value = yaml_fixture(include_str!(
            "../tests/fixtures/invalid-footprint-boundary.yaml"
        ));
        let error = compile(&value).unwrap_err();
        assert_eq!(
            error,
            "side blue placement type \"sledgehammer\" at (285, -60) footprint 50x20 exceeds the main deployment boundary x=[-300,300], y=[-310,-10]"
        );
    }

    #[test]
    fn rejects_a_placement_on_a_tower_but_allows_edge_contact() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        // Measured against the game: `CheckAction` answers `RegionLimit` (16)
        // for the rejected positions and places the others.
        let layout = |blue: (i32, i32), red: (i32, i32)| {
            json!({
                "kind": "layout",
                "round": 1,
                "sides": {
                    "south": {"team": "blue", "units": [
                        {"index": 0, "name": "marksman", "position": {"x": blue.0, "y": blue.1}}
                    ]},
                    "north": {"team": "red", "units": [
                        {"index": 0, "name": "arclight", "position": {"x": red.0, "y": red.1}}
                    ]}
                }
            })
        };

        assert_eq!(
            compile(&layout((-140, -160), (0, -50))).unwrap_err(),
            "placement collides with a tower: blue type \"marksman\" at (-140, -160) overlaps tower south_energy (energy_tower)"
        );
        assert_eq!(
            compile(&layout((-130, -170), (0, -50))).unwrap_err(),
            "placement collides with a tower: blue type \"marksman\" at (-130, -170) overlaps tower south_energy (energy_tower)"
        );
        assert_eq!(
            compile(&layout((0, -50), (140, -180))).unwrap_err(),
            "placement collides with a tower: red type \"arclight\" at (140, -180) overlaps tower north_research (research_center)"
        );
        compile(&layout((-140, -150), (140, -140))).unwrap();
        compile(&layout((-120, -170), (140, -220))).unwrap();
    }

    #[test]
    fn rejects_collision_fixture_and_names_both_units() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let value = yaml_fixture(include_str!(
            "../tests/fixtures/invalid-unit-collision.yaml"
        ));
        let error = compile(&value).unwrap_err();
        assert_eq!(
            error,
            "placements collide: blue type \"sledgehammer\" at (5, -100) and blue type \"crawler\" at (20, -95)"
        );
    }

    #[test]
    fn rejects_unit_construction_collision_and_names_both_placements() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let value = yaml_fixture(include_str!(
            "../tests/fixtures/invalid-unit-construction-collision.yaml"
        ));
        let error = compile(&value).unwrap_err();
        assert_eq!(
            error,
            "placements collide: blue type \"marksman\" at (140, -100) and blue type \"defensive_wall\" at (140, -105)"
        );
    }

    #[test]
    fn rejects_center_that_does_not_match_its_footprint_grid_class() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let error = compile(&json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {"team": "blue", "units": [{"index": 0,
                    "name": "marksman", "position": {"x": 5, "y": -50}
                }]},
                "north": {"team": "red", "units": [{"index": 0,
                    "name": "marksman", "position": {"x": 0, "y": -50}
                }]}
            }
        }))
        .unwrap_err();
        assert_eq!(
            error,
            "side blue placement type \"marksman\" at (5, -50) is off the native 10x10 grid: footprint 20x20 requires center x≡0, y≡0 (mod 10)"
        );
    }

    #[test]
    fn derives_center_grid_class_from_footprint_dimension() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        assert_eq!(grid_center_remainder(20), Some(0));
        assert_eq!(grid_center_remainder(40), Some(0));
        assert_eq!(grid_center_remainder(30), Some(5));
        assert_eq!(grid_center_remainder(50), Some(5));
        assert_eq!(grid_center_remainder(70), Some(5));
        assert_eq!(grid_center_remainder(25), None);
    }

    #[test]
    fn formation_specs_cover_all_public_unit_footprints() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let groups: &[(&[&str], (i64, i64))] = &[
            (&["marksman", "arclight", "vortex"], (20, 20)),
            (
                &[
                    "rhino",
                    "hacker",
                    "wraith",
                    "scorpion",
                    "sabertooth",
                    "tarantula",
                    "farseer",
                    "centurion",
                ],
                (30, 30),
            ),
            (&["phoenix", "typhoon", "hound", "void_eye"], (40, 20)),
            (
                &["fortress", "vulcan", "melting_point", "sandworm", "raiden"],
                (40, 40),
            ),
            (
                &[
                    "wasp",
                    "mustang",
                    "steel_ball",
                    "fang",
                    "crawler",
                    "stormcaller",
                    "sledgehammer",
                    "fire_badger",
                    "phantom_ray",
                ],
                (50, 20),
            ),
            (&["overlord"], (50, 50)),
            (&["war_factory", "abyss", "mountain"], (70, 70)),
        ];
        for &(type_names, footprint) in groups {
            for &type_name in type_names {
                let spec = resolve_unit_type(type_name).unwrap();
                assert!(matches!(spec.native, NativeFormation::Unit(_)));
                assert_eq!(spec.footprint, Some(footprint));
            }
        }
        assert_eq!(
            groups.iter().map(|(names, _)| names.len()).sum::<usize>(),
            33
        );
    }

    #[test]
    fn construction_specs_cover_the_three_constructions() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        for (type_name, footprint) in [
            ("defensive_wall", (60, 10)),
            ("anti_armor_turret", (20, 20)),
            ("rapid_fire_turret", (20, 20)),
        ] {
            let spec = resolve_construction_type(type_name).unwrap();
            assert!(matches!(spec.native, NativeFormation::Construction(_)));
            assert_eq!(spec.footprint, Some(footprint));
        }
    }

    #[test]
    fn contraption_specs_cover_all_public_types() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        assert_eq!(
            resolve_contraption_type("interceptor").unwrap().footprint,
            Some((30, 30))
        );
        assert_eq!(resolve_contraption_type("shield").unwrap().footprint, None);
        assert_eq!(resolve_contraption_type("missile").unwrap().footprint, None);
        assert_eq!(contraption_type_from_id(10_001).as_deref(), Some("shield"));
        assert_eq!(contraption_type_from_id(20_001).as_deref(), Some("missile"));
        assert_eq!(
            contraption_type_from_id(30_001).as_deref(),
            Some("interceptor")
        );
        assert_eq!(contraption_type_from_id(0), None);
    }

    #[test]
    fn battle_skill_reverse_catalog_matches_the_compiler_catalog() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        for id in [
            100_002, 200_001, 200_002, 200_003, 300_001, 300_003, 300_004, 300_005, 300_006,
            300_007, 300_016, 400_002, 500_002, 600_002, 800_001, 1_200_001, 1_200_002, 1_200_003,
            1_200_004, 1_200_005, 1_500_001, 1_500_002,
        ] {
            let type_name = battle_skill_type_from_id(id).unwrap();
            // A layout's release and a match's panel name a skill alike.
            let catalog = crate::CompiledCatalog::test_mechabellum();
            assert_eq!(catalog.power_key(id), Some(type_name.as_str()), "{id}");
            assert_eq!(
                resolve_battle_skill_type(&type_name)
                    .unwrap()
                    .commander_skill_id,
                id
            );
        }
        // The blueprint's Mobile Beacon and the card's are named apart.
        assert_eq!(
            battle_skill_type_from_id(1_500_001).as_deref(),
            Some("mobile_beacon")
        );
        assert_eq!(
            battle_skill_type_from_id(1_500_002).as_deref(),
            Some("mobile_beacon_card")
        );
        assert_eq!(battle_skill_type_from_id(0), None);
    }

    #[test]
    fn compiles_interceptor_and_reuses_formation_collision_validation() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let layout = |interceptor_y| {
            json!({
                "kind": "layout",
                "round": 1,
                "sides": {
                    "south": {
                        "team": "blue",
                        "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -100}}],
                        "contraptions": [{"index": 0, "name": "interceptor", "position": {"x": 5, "y": interceptor_y}}]
                    },
                    "north": {"team": "red", "units": [{"index": 0,
                        "name": "marksman", "position": {"x": 0, "y": -50}
                    }]}
                }
            })
        };

        let error = compile(&layout(-95)).unwrap_err();
        assert_eq!(
            error,
            "placements collide: blue type \"marksman\" at (0, -100) and blue type \"interceptor\" at (5, -95)"
        );

        let plan = compile(&layout(-125)).unwrap();
        assert_eq!(
            plan.blue.contraptions[0].native,
            NativeFormation::Contraption(30001)
        );
        assert_eq!(plan.blue.contraptions[0].level, None);
        assert!(!plan.blue.contraptions[0].rotated);
    }

    #[test]
    fn shield_and_missile_skip_grid_and_collision_validation() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let plan = compile(&json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {
                    "team": "blue",
                    "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -100}}],
                    "contraptions": [
                        {"index": 0, "name": "shield", "position": {"x": 1, "y": -101}},
                        {"index": 1, "name": "missile", "position": {"x": 1, "y": -101}}
                    ]
                },
                "north": {"team": "red", "units": [{"index": 0,
                    "name": "marksman", "position": {"x": 0, "y": -100}
                }]}
            }
        }))
        .unwrap();

        assert_eq!(plan.unit_count(), 2);
        assert_eq!(plan.contraption_count(), 2);
        assert_eq!(
            plan.blue
                .contraptions
                .iter()
                .map(|placement| placement.native)
                .collect::<Vec<_>>(),
            [
                NativeFormation::Contraption(10001),
                NativeFormation::Contraption(20001),
            ]
        );
    }

    /// A standing object preserves its skill name across YAML/JSON roundtrips.
    #[test]
    fn a_standing_object_names_its_skill_as_the_catalogue_does() {
        let catalog = crate::CompiledCatalog::test_mechabellum();
        let _scope = crate::CompiledCatalog::enter_scope(catalog);
        for (name, standing) in [
            (
                "shield_airdrop",
                Standing::Shield {
                    position: Position { x: 0, y: 0 },
                },
            ),
            (
                "sticky_oil_bomb",
                Standing::Oil(OilArea {
                    control_points: Vec::new(),
                    grid_rows: std::collections::BTreeMap::new(),
                }),
            ),
        ] {
            let entry = BattleSkillEntry::Standing(StandingBattleSkill {
                type_name: name.to_owned(),
                standing,
            });
            let json = serde_json::to_string(&entry).unwrap();
            let roundtripped: BattleSkillEntry = serde_json::from_str(&json).unwrap();
            assert_eq!(roundtripped, entry);
        }
    }

    #[test]
    fn standing_shields_are_not_contraptions() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let mut value = json!({
            "kind": "layout",
            "round": 2,
            "sides": {
                "south": {
                    "team": "blue",
                    "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -150}}],
                    "contraptions": [{"index": 0, "name": "shield", "position": {"x": 0, "y": -120}}],
                    "tactics": [
                        {"name": "shield_airdrop", "standing": {"position": {"x": 300, "y": 20}}},
                        {"name": "shield_airdrop", "standing": {"position": {"x": -300, "y": 20}}}
                    ]
                },
                "north": {
                    "team": "red",
                    "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -150}}]
                }
            }
        });
        let plan = compile(&value).unwrap();
        assert_eq!(plan.blue.contraptions.len(), 1);
        assert_eq!(plan.standing_shield_count(), 2);
        // They are restored in normal form's order, not as written.
        let positions: Vec<Position> = plan
            .blue
            .standing_shields
            .iter()
            .map(|s| s.position)
            .collect();
        assert_eq!(
            positions,
            [Position { x: -300, y: 20 }, Position { x: 300, y: 20 }]
        );
        assert_eq!(plan.blue.battle_skills.as_slice(), []);

        // A standing airdrop stands where it was released, not where a new
        // release could land, so only the battlefield bounds apply.
        value["sides"]["south"]["tactics"][0]["standing"]["position"]["x"] = json!(401);
        let error = compile(&value).unwrap_err();
        assert!(
            error
                .contains("standing shield_airdrop[0] center (401, 20) is outside the battlefield"),
            "{error}"
        );
    }

    #[test]
    fn shield_requires_its_complete_edge_inside_the_own_side() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let layout = |x, y| {
            json!({
                "kind": "layout",
                "round": 1,
                "sides": {
                    "south": {
                        "team": "blue",
                        "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -150}}],
                        "contraptions": [{"index": 0, "name": "shield", "position": {"x": x, "y": y}}]
                    },
                    "north": {"team": "red", "units": [{"index": 0,
                        "name": "marksman", "position": {"x": 0, "y": -150}
                    }]}
                }
            })
        };

        compile(&layout(230, -80)).unwrap();
        compile(&layout(-230, -240)).unwrap();
        let error = compile(&layout(231, -79)).unwrap_err();
        assert_eq!(
            error,
            "side blue placement type \"shield\" at (231, -79) places its radius-70 edge outside the own-side deployment boundary: center must be within x=[-230,230], y=[-240,-80]"
        );
    }

    #[test]
    fn missile_requires_only_its_center_inside_the_own_side() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let layout = |x, y| {
            json!({
                "kind": "layout",
                "round": 1,
                "sides": {
                    "south": {
                        "team": "blue",
                        "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -150}}],
                        "contraptions": [{"index": 0, "name": "missile", "position": {"x": x, "y": y}}]
                    },
                    "north": {"team": "red", "units": [{"index": 0,
                        "name": "marksman", "position": {"x": 0, "y": -150}
                    }]}
                }
            })
        };

        compile(&layout(300, -10)).unwrap();
        compile(&layout(-300, -310)).unwrap();
        let error = compile(&layout(301, -10)).unwrap_err();
        assert_eq!(
            error,
            "side blue placement type \"missile\" at (301, -10) is outside the own-side deployment boundary x=[-300,300], y=[-310,-10]"
        );
    }

    #[test]
    fn compiles_all_three_construction_types_in_document_order() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let plan = compile(&json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {
                    "team": "blue",
                    "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -150}}],
                    "constructions": [
                        {"index": 0, "name": "rapid_fire_turret", "position": {"x": 140, "y": -60}},
                        {"index": 1, "name": "defensive_wall", "position": {"x": 140, "y": -105}},
                        {"index": 2, "name": "anti_armor_turret", "position": {"x": -140, "y": -60}},
                    ]
                },
                "north": {"team": "red", "units": [{"index": 0,
                    "name": "marksman", "position": {"x": 0, "y": -50}
                }]}
            }
        }))
        .unwrap();

        assert_eq!(plan.unit_count(), 2);
        assert_eq!(plan.construction_count(), 3);
        assert_eq!(
            plan.blue
                .constructions
                .iter()
                .map(|placement| placement.index)
                .collect::<Vec<_>>(),
            [Some(0), Some(1), Some(2)]
        );
        assert_eq!(
            plan.blue
                .constructions
                .iter()
                .map(|placement| placement.native)
                .collect::<Vec<_>>(),
            [
                NativeFormation::Construction(3),
                NativeFormation::Construction(1),
                NativeFormation::Construction(2),
            ]
        );
    }

    #[test]
    fn construction_and_contraption_indices_are_required_and_ordered() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let layout = |constructions: Value, contraptions: Value| {
            json!({
                "kind": "layout",
                "round": 1,
                "sides": {
                    "south": {
                        "team": "blue",
                        "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -150}}],
                        "constructions": constructions,
                        "contraptions": contraptions
                    },
                    "north": {"team": "red", "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]}
                }
            })
        };
        let wall = |index: i32| json!({"index": index, "name": "defensive_wall", "position": {"x": 140, "y": -105}});
        let shield = |index: i32, x: i32| json!({"index": index, "name": "shield", "position": {"x": x, "y": -95}});

        let plan = compile(&layout(
            json!([wall(7)]),
            json!([shield(2, 5), shield(9, -105)]),
        ))
        .unwrap();
        assert_eq!(plan.blue.constructions[0].index, Some(7));
        assert_eq!(
            plan.blue
                .contraptions
                .iter()
                .map(|placement| placement.index)
                .collect::<Vec<_>>(),
            [Some(2), Some(9)]
        );

        // An index survives serialization, because it is the object's identity
        // rather than a position in the list.
        let definition: Layout =
            serde_json::from_value(layout(json!([wall(7)]), json!([]))).unwrap();
        let encoded = serde_json::to_value(definition).unwrap();
        assert_eq!(encoded["sides"]["south"]["constructions"][0]["index"], 7);

        let missing = json!({"name": "defensive_wall", "position": {"x": 140, "y": -105}});
        assert!(
            compile(&layout(json!([missing]), json!([])))
                .unwrap_err()
                .contains("missing field `index`")
        );
        assert!(
            compile(&layout(json!([]), json!([shield(9, 5), shield(2, -105)])))
                .unwrap_err()
                .contains("contraption indices must be strictly increasing")
        );
        assert!(
            compile(&layout(json!([wall(-1)]), json!([])))
                .unwrap_err()
                .contains("construction index must be non-negative")
        );
    }

    #[test]
    fn compiles_position_targeted_battle_skills_in_document_order() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let plan = compile(&json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {
                    "team": "blue",
                    "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}],
                    "tactics": [{
                        "name": "missile_strike",
                        "positions": [{"x": 55, "y": 60}]
                    }]
                },
                "north": {
                    "team": "red",
                    "units": [{"index": 0, "name": "fang", "position": {"x": -55, "y": -60}}],
                    "tactics": [{
                        "name": "mobile_beacon",
                        "positions": [
                            {"x": -55, "y": -60},
                            {"x": -105, "y": -90},
                            {"x": -105, "y": 20}
                        ]
                    }]
                }
            }
        }))
        .unwrap();

        assert_eq!(plan.blue.battle_skills[0].commander_skill_id, 300_001);
        assert_eq!(
            plan.red.battle_skills[0],
            BattleSkill {
                type_name: "mobile_beacon".into(),
                commander_skill_id: 1_500_001,
                positions: vec![
                    Position { x: -55, y: -60 },
                    Position { x: -105, y: -90 },
                    Position { x: -105, y: 20 },
                ],
            }
        );
    }

    #[test]
    fn battle_skill_circle_requires_only_map_overlap() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        compile(&layout_with_blue_battle_skill(
            "electromagnetic_impact",
            json!([{"x": 420, "y": 0}]),
        ))
        .unwrap();

        let error = compile(&layout_with_blue_battle_skill(
            "electromagnetic_impact",
            json!([{"x": 421, "y": 0}]),
        ))
        .unwrap_err();
        assert!(error.contains("violates its battlefield map rule"));
    }

    #[test]
    fn random_circle_overlap_includes_the_sub_effect_radius() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        compile(&layout_with_blue_battle_skill(
            "orbital_bombardment",
            json!([{"x": 520, "y": 0}]),
        ))
        .unwrap();

        let error = compile(&layout_with_blue_battle_skill(
            "orbital_bombardment",
            json!([{"x": 521, "y": 0}]),
        ))
        .unwrap_err();
        assert!(error.contains("violates its battlefield map rule"));
    }

    #[test]
    fn line_skill_requires_its_full_width_to_overlap_the_map() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        compile(&layout_with_blue_battle_skill(
            "ion_blast",
            json!([{"x": -90, "y": 320}, {"x": 90, "y": 320}]),
        ))
        .unwrap();

        let error = compile(&layout_with_blue_battle_skill(
            "ion_blast",
            json!([{"x": -90, "y": 321}, {"x": 90, "y": 321}]),
        ))
        .unwrap_err();
        assert!(error.contains("violates its battlefield map rule"));

        let wrong_len = compile(&layout_with_blue_battle_skill(
            "incendiary_bomb",
            json!([{"x": 115, "y": 85}, {"x": -165, "y": -70}]),
        ))
        .unwrap_err();
        assert!(wrong_len.contains("does not match its 140 m fixed length"));

        // Native projection projects arbitrary aim points onto fixed length and
        // stays bit-exact on endpoints already inside the truncation cell.
        let projected = crate::rules::project_line_endpoints(
            Position { x: 115, y: 85 },
            Position { x: -165, y: -70 },
            140,
        );
        assert_eq!(projected, Position { x: -7, y: 17 });
        assert_eq!(
            crate::rules::project_line_endpoints(Position { x: 115, y: 85 }, projected, 140),
            projected
        );
        assert_eq!(
            crate::rules::project_line_endpoints(
                Position { x: 0, y: 0 },
                Position { x: 0, y: 0 },
                140
            ),
            Position { x: 0, y: 140 }
        );
        compile(&layout_with_blue_battle_skill(
            "incendiary_bomb",
            json!([{"x": 115, "y": 85}, {"x": projected.x, "y": projected.y}]),
        ))
        .unwrap();
        // Rules area check accepts arbitrary bot aim points via auto-projection.
        assert!(crate::rules::battle_skill_area_legal(
            100_002,
            &[Position { x: 115, y: 85 }, Position { x: -165, y: -70 }]
        ));
    }

    #[test]
    fn shield_airdrop_requires_its_center_inside_the_map() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        compile(&layout_with_blue_battle_skill(
            "shield_airdrop",
            json!([{"x": 360, "y": 0}]),
        ))
        .unwrap();

        let error = compile(&layout_with_blue_battle_skill(
            "shield_airdrop",
            json!([{"x": 361, "y": 0}]),
        ))
        .unwrap_err();
        assert!(error.contains("violates its battlefield map rule"));
    }

    #[test]
    fn mobile_beacon_requires_its_half_width_inside_the_map() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        compile(&layout_with_blue_battle_skill(
            "mobile_beacon",
            json!([
                {"x": 340, "y": -100},
                {"x": 340, "y": 0},
                {"x": 340, "y": 100}
            ]),
        ))
        .unwrap();

        let error = compile(&layout_with_blue_battle_skill(
            "mobile_beacon",
            json!([
                {"x": 341, "y": -100},
                {"x": 340, "y": 0},
                {"x": 340, "y": 100}
            ]),
        ))
        .unwrap_err();
        assert!(error.contains("violates its battlefield map rule"));
    }

    #[test]
    fn beacon_segments_admit_native_truncation_but_refuse_unreachable_points() {
        use crate::compile::validate_battle_skill_path;
        use crate::layout::Position;
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        for name in ["mobile_beacon", "mobile_beacon_card"] {
            for (from, to, valid) in [
                ((0, 0), (200, 0), true),
                ((0, 0), (201, 0), false),
                ((-300, 0), (-99, 0), false),
                ((-307, 269), (-131, 172), true),
                ((307, -269), (131, -172), true),
                ((-307, 269), (-130, 172), false),
                ((-222, -83), (-101, 77), true),
                ((222, 83), (101, -77), true),
                ((-222, -83), (-100, 77), false),
                ((-222, -83), (-101, 78), false),
                ((-290, -130), (95, 240), false),
                ((i32::MIN, i32::MIN), (i32::MAX, i32::MAX), false),
            ] {
                let points = [
                    Position {
                        x: from.0,
                        y: from.1,
                    },
                    Position { x: to.0, y: to.1 },
                ];
                assert_eq!(
                    validate_battle_skill_path(name, &points).is_ok(),
                    valid,
                    "{name}: {points:?}"
                );
            }
            let error = compile(&layout_with_blue_battle_skill(
                name,
                json!([
                    {"x":0,"y":0},{"x":100,"y":0},{"x":-150,"y":0}
                ]),
            ))
            .unwrap_err();
            assert!(error.contains("segment 2"));
        }
    }

    #[test]
    #[allow(clippy::cast_possible_truncation)] // Mirrors MapVector(Vector3).
    fn native_float_beacon_clamp_can_cross_a_tangent_truncation_edge() {
        use crate::layout::Position;
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());

        // CalculateEffectPosition normalizes the mouse direction in floats,
        // scales it to 200, then MapVector(Vector3) truncates the endpoint.
        let (dx, dy) = (300.0_f32, 400.0_f32);
        let length = (dx * dx + dy * dy).sqrt();
        let endpoint = Position {
            x: (-222.0_f32 + dx / length * 200.0) as i32,
            y: (-83.0_f32 + dy / length * 200.0) as i32,
        };
        assert_eq!(endpoint, Position { x: -101, y: 77 });
        for name in ["mobile_beacon", "mobile_beacon_card"] {
            compile(&layout_with_blue_battle_skill(
                name,
                json!([
                    {"x": -222, "y": -83}, endpoint, {"x": 95, "y": 115}
                ]),
            ))
            .unwrap();
        }
    }

    #[test]
    fn summon_skills_use_their_effect_range_for_map_and_tower_clearance() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        compile(&layout_with_blue_battle_skill(
            "rhino_assault",
            json!([{"x": 340, "y": 0}]),
        ))
        .unwrap();
        let map_error = compile(&layout_with_blue_battle_skill(
            "rhino_assault",
            json!([{"x": 341, "y": 0}]),
        ))
        .unwrap_err();
        assert!(map_error.contains("violates its battlefield map rule"));

        let rhino_error = compile(&layout_with_blue_battle_skill(
            "rhino_assault",
            json!([{"x": -299, "y": 170}]),
        ))
        .unwrap_err();
        assert!(rhino_error.contains("must be more than 160 m"));
        compile(&layout_with_blue_battle_skill(
            "rhino_assault",
            json!([{"x": -300, "y": 170}]),
        ))
        .unwrap();

        let underground_error = compile(&layout_with_blue_battle_skill(
            "underground_threat",
            json!([{"x": -312, "y": 170}]),
        ))
        .unwrap_err();
        assert!(underground_error.contains("must be more than 172 m"));
        compile(&layout_with_blue_battle_skill(
            "underground_threat",
            json!([{"x": -313, "y": 170}]),
        ))
        .unwrap();

        let wasp_error = compile(&layout_with_blue_battle_skill(
            "wasp_swarm",
            json!([{"x": -304, "y": 170}]),
        ))
        .unwrap_err();
        assert!(wasp_error.contains("must be more than 165 m"));
        compile(&layout_with_blue_battle_skill(
            "wasp_swarm",
            json!([{"x": -305, "y": 170}]),
        ))
        .unwrap();

        let red_error = compile(&json!({
            "kind": "layout",
            "round": 1,
            "sides": {
                "south": {
                    "team": "blue",
                    "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]
                },
                "north": {
                    "team": "red",
                    "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}],
                    "tactics": [{
                        "name": "rhino_assault",
                        "positions": [{"x": -299, "y": 170}]
                    }]
                }
            }
        }))
        .unwrap_err();
        assert!(red_error.starts_with("side red battle skill"));
        assert!(red_error.contains("must be more than 160 m"));
    }

    #[test]
    fn shield_airdrop_uses_its_effect_range_for_tower_clearance() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let error = compile(&layout_with_blue_battle_skill(
            "shield_airdrop",
            json!([{"x": -349, "y": 170}]),
        ))
        .unwrap_err();
        assert!(error.contains("must be more than 210 m"));
        compile(&layout_with_blue_battle_skill(
            "shield_airdrop",
            json!([{"x": -350, "y": 170}]),
        ))
        .unwrap();
    }

    #[test]
    fn rejects_an_unknown_skill_and_a_wrong_length_release_and_allows_a_repeat() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let layout = |tactics| {
            json!({
                "kind": "layout",
                "round": 1,
                "sides": {
                    "south": {
                        "team": "blue",
                        "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}],
                        "tactics": tactics
                    },
                    "north": {
                        "team": "red",
                        "units": [{"index": 0, "name": "marksman", "position": {"x": 0, "y": -50}}]
                    }
                }
            })
        };

        let unknown = compile(&layout(json!([{
            "name": "not_a_skill", "positions": [{"x": 0, "y": 0}]
        }])))
        .unwrap_err();
        assert_eq!(
            unknown,
            "side blue battle skill type \"not_a_skill\" is unknown"
        );

        let wrong_length = compile(&layout(json!([{
            "name": "mobile_beacon", "positions": [{"x": 0, "y": 0}]
        }])))
        .unwrap_err();
        assert_eq!(
            wrong_length,
            "side blue battle skill type \"mobile_beacon\" requires 2..=3 positions, got 1"
        );
        let two_point_beacon = compile(&layout(json!([{
            "name": "mobile_beacon",
            "positions": [{"x": 0, "y": -50}, {"x": 0, "y": 50}]
        }])))
        .unwrap();
        assert_eq!(two_point_beacon.blue.battle_skills[0].positions.len(), 2);

        let wrong_line = compile(&layout(json!([{
            "name": "sticky_oil_bomb", "positions": [{"x": 0, "y": 0}]
        }])))
        .unwrap_err();
        assert_eq!(
            wrong_line,
            "side blue battle skill type \"sticky_oil_bomb\" requires 2 positions, got 1"
        );

        // A side holding two of one skill releases both in a round, which the
        // tracked set records, so the list is the round's releases in order
        // rather than a set of the types it used.
        let twice = compile(&layout(json!([
            {"name": "missile_strike", "positions": [{"x": 0, "y": 0}]},
            {"name": "missile_strike", "positions": [{"x": 10, "y": 10}]}
        ])))
        .unwrap();
        assert_eq!(twice.blue.battle_skills.len(), 2);
    }

    #[test]
    fn resolves_representative_public_formation_types() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let formations = [
            ("fortress", NativeFormation::Unit(1)),
            ("mountain", NativeFormation::Unit(2002)),
        ];
        for (type_name, native) in formations {
            assert_eq!(
                resolve_unit_type(type_name).map(|spec| spec.native),
                Some(native)
            );
        }
        let constructions = [("defensive_wall", NativeFormation::Construction(1))];
        for (type_name, native) in constructions {
            assert_eq!(
                resolve_construction_type(type_name).map(|spec| spec.native),
                Some(native)
            );
        }
        let contraptions = [
            ("shield", NativeFormation::Contraption(10001)),
            ("missile", NativeFormation::Contraption(20001)),
            ("interceptor", NativeFormation::Contraption(30001)),
        ];
        for (type_name, native) in contraptions {
            assert_eq!(
                resolve_contraption_type(type_name).map(|spec| spec.native),
                Some(native)
            );
        }
        assert_eq!(resolve_unit_type("unit"), None);
        assert_eq!(resolve_construction_type("unit"), None);
        assert_eq!(resolve_contraption_type("unit"), None);
    }
}
