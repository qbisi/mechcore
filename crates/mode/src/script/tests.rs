use std::sync::Arc;

use super::*;
use crate::StandardMode;
use crate::opening;
use crate::reinforcement::OrdinaryCatalogBuilder;

fn draft_from_sandbox() -> (Arc<mechcore_modpack::CompiledRules>, ModeDraft) {
    let rules = mechcore_modpack::testing::sandbox_pack()
        .try_compiled_rules()
        .unwrap();
    let catalog = OrdinaryCatalogBuilder::from_rules(&rules).unwrap();
    (rules, ModeDraft::new(catalog))
}

fn sources(entry: &str) -> BTreeMap<String, String> {
    BTreeMap::from([("mode.star".to_owned(), entry.to_owned())])
}

#[test]
fn local_load_and_independent_transactions() {
    let mut files =
        sources("load('policy.star', 'bind')\ndef initialize(mode):\n    bind(mode.catalog)\n");
    files.insert(
        "policy.star".into(),
        r#"
def bind(catalog):
    if catalog.contains("range_optic"):
        catalog.override_supply("range_optic", 210)
        catalog.override_repeatable("range_optic", False)
    catalog.exclude("vital_core")
"#
        .into(),
    );
    let program = Script::compile("test", &files).unwrap();
    let (_, base_draft) = draft_from_sandbox();
    for _ in 0..2 {
        let out = program.initialize(base_draft.clone()).unwrap();
        let catalog = out.catalog.freeze().unwrap();
        let card = catalog.get("range_optic").unwrap();
        assert_eq!((card.supply, card.level, card.repeatable), (210, 4, false));
        assert!(!catalog.contains("vital_core"));
    }
    assert!(base_draft.catalog.contains("vital_core"));
}

#[test]
fn rejects_invalid_module_graphs_and_syntax() {
    for entry in [
        "load('mode.star', 'foo')",
        "load('../pool.star', 'foo')",
        "load('absent.star', 'foo')",
        "def bad(",
        "open('file')",
    ] {
        assert!(Script::compile("test", &sources(entry)).is_err(), "{entry}");
    }
    let mut files = sources("initialize = None");
    files.insert("unused.star".into(), "x = 0".into());
    assert!(Script::compile("test", &files).is_err());
}

#[test]
fn initialization_fails_closed() {
    let (_, base_draft) = draft_from_sandbox();
    for body in [
        "return 1",
        "mode.catalog.exclude('missing')",
        "mode.catalog.exclude('vital_core')",
        "mode.catalog.override_supply('range_optic', -1)",
        "mode.catalog.override_repeatable('range_optic', 1)",
        "mode.economy.set_reinforce_decline(-5)",
        "fail('abort')",
    ] {
        let entry =
            format!("def initialize(mode):\n    mode.catalog.exclude('vital_core')\n    {body}\n");
        let program = Script::compile("test", &sources(&entry)).unwrap();
        assert!(program.initialize(base_draft.clone()).is_err(), "{body}");
    }
    for entry in [
        "x = 1",
        "initialize = 1",
        "def initialize():\n    pass",
        "xs = []\ndef initialize(mode):\n    xs.append(1)",
    ] {
        assert!(
            Script::compile("test", &sources(entry))
                .unwrap()
                .initialize(base_draft.clone())
                .is_err()
        );
    }
    assert!(base_draft.catalog.contains("vital_core"));
}

#[test]
fn standard_mode_binds_script_prices_before_building_economy() {
    let mut rules = mechcore_modpack::testing::sandbox_pack().rules.clone();
    let scripts = &mut Arc::make_mut(&mut rules)
        .modes
        .get_mut("standard_1v1")
        .unwrap()
        .scripts;
    let entry = scripts.get_mut("mode.star").unwrap();
    entry.push_str("\n_original = initialize\ndef adjust(mode):\n    _original(mode)\n    mode.catalog.override_supply('range_optic', 210)\ninitialize = adjust\n");
    let compiled = mechcore_modpack::CompiledRules::from_rules(rules, None).unwrap();
    let mode = StandardMode::from_compiled_rules(compiled).unwrap();
    let card = mode.ordinary_catalog.get("range_optic").unwrap();
    assert_eq!(card.level, 4);
    assert_eq!(mode.economy.card(card.native_id), Some(210));
}

#[test]
fn required_hooks_are_checked_at_binding() {
    for source in [
        "x = 0",
        "def initialize(mode):\n    pass",
        "initialize = 42",
    ] {
        assert!(
            Script::compile("test", &sources(source))
                .unwrap()
                .validate_hooks()
                .is_err()
        );
    }
}

#[test]
fn registration_order_and_forward_references_produce_identical_ids_and_openings() {
    let mut pack = mechcore_modpack::testing::sandbox_pack().clone();
    let rules = Arc::make_mut(&mut pack.rules);
    let mode_a = r#"
def initialize(mode):
    mode.economy.set_technology_repeat_step(200)
    mode.economy.set_reinforce_decline(50)
    mode.economy.set_round_supply(first = 200, increase = 200, max = 4000)
    mode.opening.set_default_scenario("sc_b")
    mode.opening.add_scenario("sc_a", map = "arena_default", structure_groups = ["g_a"], centers = [(0, -160), (0, -160)], core_hp = [4000], max_round = 40)
    mode.opening.add_scenario("sc_b", map = "arena_default", structure_groups = ["g_b"], centers = [(0, -160), (0, -160)], core_hp = [4500], max_round = 13)
    mode.opening.add_structure_group("g_a", [("defensive_wall", 140, 105)])
    mode.opening.add_structure_group("g_b", [("defensive_wall", -140, 105)])
    mode.opening.add_starter("alpha_team", ["trooper", "sniper"], core_hp_delta = 100)
    mode.opening.add_starter("beta_team", ["brawler", "tank"], core_hp_delta = -50)
    mode.opening.add_specialist("supply_officer")
    mode.reinforcements.set_counts(ordinary = 4, unit = 4)
    mode.reinforcements.add_unit_pool("pool_a", [2, 5])
    mode.reinforcements.add_unit_pool("pool_b", [3, 6], decline_supply = [100, 250])
    mode.reinforcements.set_unit_decline_supply(2, 50)
    mode.reinforcements.set_unit_decline_supply(5, 150)
    mode.reinforcements.add_unit_card("trooper", 1, 1, 2, 50)
    mode.reinforcements.add_unit_card("sniper", 1, 1, 2, 50)
    mode.reinforcements.set_weights(2, [70, 30, 0, 0])
    mode.reinforcements.add_prevented("sniper.elite", ["sniper"])
    mode.catalog.override_repeatable("range_optic", False)

def refresh(catalog, pool, players, rng, round):
    pass

def eligible_cards(catalog, cards, round, previous):
    return cards

def on_choose(catalog, pool, card):
    if not catalog.repeatable(card):
        pool.remove(card)
"#;
    let mode_b = r#"
def initialize(mode):
    mode.catalog.override_repeatable("range_optic", False)
    mode.reinforcements.add_prevented("sniper.elite", ["sniper"])
    mode.reinforcements.set_weights(2, [70, 30, 0, 0])
    mode.reinforcements.add_unit_card("sniper", 1, 1, 2, 50)
    mode.reinforcements.add_unit_card("trooper", 1, 1, 2, 50)
    mode.reinforcements.set_unit_decline_supply(5, 150)
    mode.reinforcements.set_unit_decline_supply(2, 50)
    mode.reinforcements.add_unit_pool("pool_b", [3, 6], decline_supply = [100, 250])
    mode.reinforcements.add_unit_pool("pool_a", [2, 5])
    mode.reinforcements.set_counts(ordinary = 4, unit = 4)
    mode.opening.add_specialist("supply_officer")
    mode.opening.add_starter("beta_team", ["brawler", "tank"], core_hp_delta = -50)
    mode.opening.add_starter("alpha_team", ["trooper", "sniper"], core_hp_delta = 100)
    mode.opening.add_structure_group("g_b", [("defensive_wall", -140, 105)])
    mode.opening.add_structure_group("g_a", [("defensive_wall", 140, 105)])
    mode.opening.add_scenario("sc_b", map = "arena_default", structure_groups = ["g_b"], centers = [(0, -160), (0, -160)], core_hp = [4500], max_round = 13)
    mode.opening.add_scenario("sc_a", map = "arena_default", structure_groups = ["g_a"], centers = [(0, -160), (0, -160)], core_hp = [4000], max_round = 40)
    mode.opening.set_default_scenario("sc_b")
    mode.economy.set_round_supply(first = 200, increase = 200, max = 4000)
    mode.economy.set_reinforce_decline(50)
    mode.economy.set_technology_repeat_step(200)

def refresh(catalog, pool, players, rng, round):
    pass

def eligible_cards(catalog, cards, round, previous):
    return cards

def on_choose(catalog, pool, card):
    if not catalog.repeatable(card):
        pool.remove(card)
"#;

    let mut rules_a = rules.clone();
    rules_a.modes.get_mut("standard_1v1").unwrap().scripts = sources(mode_a);
    let mut rules_b = rules.clone();
    rules_b.modes.get_mut("standard_1v1").unwrap().scripts = sources(mode_b);

    let m_a = StandardMode::from_compiled_rules(
        mechcore_modpack::CompiledRules::from_rules(Arc::new(rules_a), None).unwrap(),
    )
    .unwrap();
    let m_b = StandardMode::from_compiled_rules(
        mechcore_modpack::CompiledRules::from_rules(Arc::new(rules_b), None).unwrap(),
    )
    .unwrap();

    assert_eq!(m_a.mode_ids, m_b.mode_ids);
    assert_eq!(m_a.name_refs, m_b.name_refs);
    assert_eq!(m_a.default_map_id(), m_b.default_map_id());
    assert_eq!(m_a.opening_maps(), m_b.opening_maps());
    assert_eq!(m_a.opening_max_round(m_a.default_map_id()).unwrap(), 13);
    let init_a = opening::initialize(&m_a, 42).unwrap();
    let init_b = opening::initialize(&m_b, 42).unwrap();
    assert_eq!(init_a.officers, init_b.officers);
    assert_eq!(init_a.unit_round_pool, init_b.unit_round_pool);
    assert_eq!(init_a.stream.state(), init_b.stream.state());
}

type RejectCase = (
    &'static str,
    &'static str,
    &'static str,
    Option<(&'static str, &'static str)>,
    &'static str,
);

const REJECT_CASES: &[RejectCase] = &[
    (
        "missing_economy",
        "opening.star",
        "",
        Some(("economy.star", "def configure(mode):\n    pass\n")),
        "missing required economy.technology_repeat_step",
    ),
    (
        "duplicate_starter",
        "opening.star",
        "    mode.opening.add_starter(\"vanguard_squad\", [\"trooper\"], core_hp_delta = 0)\n",
        None,
        "duplicate starter",
    ),
    (
        "reserved_starter_slug",
        "opening.star",
        "    mode.opening.add_starter(\"true\", [\"trooper\"], core_hp_delta = 0)\n",
        None,
        "reserved literal",
    ),
    (
        "unknown_starter_unit",
        "opening.star",
        "    mode.opening.add_starter(\"bad_team\", [\"ghost_unit\"])\n",
        None,
        "unknown unit",
    ),
    (
        "unknown_opening_specialist",
        "opening.star",
        "    mode.opening.add_specialist(\"ghost_perk\")\n",
        None,
        "unknown perk",
    ),
    (
        "supply_perk_as_opening_specialist",
        "opening.star",
        "    mode.opening.add_specialist(\"tactical_officer\")\n",
        None,
        "must be an opening perk",
    ),
    (
        "unknown_scenario_slot",
        "opening.star",
        "    mode.opening.add_scenario(\"bad_sc\", map = \"arena_default\", slots = [\"south\", \"missing\"])\n",
        None,
        "unknown slot",
    ),
    (
        "duplicate_scenario_slot",
        "opening.star",
        "    mode.opening.add_scenario(\"dup_slot\", map = \"arena_default\", slots = [\"south\", \"south\"])\n",
        None,
        "duplicate slot",
    ),
    (
        "unknown_structure_group",
        "opening.star",
        "    mode.opening.add_scenario(\"bad_grp\", map = \"arena_default\", structure_groups = [\"missing_grp\"])\n",
        None,
        "unknown structure group",
    ),
    (
        "unknown_prevented_variant",
        "reinforcements.star",
        "    mode.reinforcements.add_prevented(\"sniper.missing\", [\"sniper\"])\n",
        None,
        "unknown perk or variant",
    ),
    (
        "bad_unit_card_squads",
        "reinforcements.star",
        "    mode.reinforcements.add_unit_card(\"trooper\", 0, 1, 2, 50)\n",
        None,
        "squads must be >= 1",
    ),
    (
        "bad_unit_card_level",
        "reinforcements.star",
        "    mode.reinforcements.add_unit_card(\"trooper\", 1, 99, 2, 50)\n",
        None,
        "out of 1..=",
    ),
    (
        "pool_missing_decline_supply",
        "reinforcements.star",
        "    mode.reinforcements.add_unit_pool(\"pool_bad\", [99])\n",
        None,
        "missing unit_decline_supply",
    ),
    (
        "pool_mismatched_decline_supply",
        "reinforcements.star",
        "    mode.reinforcements.add_unit_pool(\"pool_bad\", [2, 5], decline_supply = [50])\n",
        None,
        "decline_supply length must match",
    ),
    (
        "reserved_pool_slug",
        "reinforcements.star",
        "    mode.reinforcements.add_unit_pool(\"null\", [2])\n",
        None,
        "invalid reinforcement pool slug",
    ),
    (
        "negative_weight",
        "reinforcements.star",
        "    mode.reinforcements.set_weights(3, [100, -1, 0, 0])\n",
        None,
        "must be non-negative",
    ),
    (
        "unknown_cost_override_unit",
        "reinforcements.star",
        "    mode.reinforcements.override_unit_cost(\"ghost\", supply = 100, upgrade = 50)\n",
        None,
        "unknown unit",
    ),
];

#[test]
fn mode_registration_rejects_duplicates_conflicts_and_invalid_references() {
    let base_pack = mechcore_modpack::testing::sandbox_pack();
    for &(name, append_file, append_line, replace_file, expected) in REJECT_CASES {
        let mut pack = base_pack.clone();
        let scripts = &mut Arc::make_mut(&mut pack.rules)
            .modes
            .get_mut("standard_1v1")
            .unwrap()
            .scripts;
        if let Some((file, content)) = replace_file {
            scripts.insert(file.into(), content.into());
        }
        if !append_line.is_empty() {
            scripts.get_mut(append_file).unwrap().push_str(append_line);
        }
        let compiled = pack.try_compiled_rules().unwrap();
        let err = StandardMode::from_compiled_rules(compiled).unwrap_err();
        assert!(
            err.contains(expected),
            "case {name}: expected {expected:?}, got {err:?}"
        );
    }
}
