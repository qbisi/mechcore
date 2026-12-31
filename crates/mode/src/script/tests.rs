use super::*;

fn builder() -> OrdinaryCatalogBuilder {
    let rules = mechcore_modpack::testing::sandbox_pack()
        .try_compiled_rules()
        .unwrap();
    OrdinaryCatalogBuilder::from_rules(&rules).unwrap()
}

fn sources(entry: &str) -> BTreeMap<String, String> {
    BTreeMap::from([("mode.star".to_owned(), entry.to_owned())])
}

#[test]
fn local_load_and_independent_transactions() {
    let mut files =
        sources("load('policy.star', 'bind')\ndef initialize(catalog):\n    bind(catalog)\n");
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
    let draft = builder();
    for _ in 0..2 {
        let catalog = program.initialize(draft.clone()).unwrap().freeze().unwrap();
        let card = catalog.get("range_optic").unwrap();
        assert_eq!((card.supply, card.level, card.repeatable), (210, 4, false));
        assert!(!catalog.contains("vital_core"));
    }
    assert!(draft.contains("vital_core"));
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
    let draft = builder();
    for body in [
        "return 1",
        "catalog.exclude('missing')",
        "catalog.exclude('vital_core')",
        "catalog.override_supply('range_optic', -1)",
        "catalog.override_repeatable('range_optic', 1)",
        "fail('abort')",
    ] {
        let entry =
            format!("def initialize(catalog):\n    catalog.exclude('vital_core')\n    {body}\n");
        let program = Script::compile("test", &sources(&entry)).unwrap();
        assert!(program.initialize(draft.clone()).is_err(), "{body}");
    }
    for entry in [
        "x = 1",
        "initialize = 1",
        "def initialize():\n    pass",
        "xs = []\ndef initialize(catalog):\n    xs.append(1)",
    ] {
        assert!(
            Script::compile("test", &sources(entry))
                .unwrap()
                .initialize(draft.clone())
                .is_err()
        );
    }
    assert!(draft.contains("vital_core"));
}

#[test]
fn standard_mode_binds_script_prices_before_building_economy() {
    let mut rules = mechcore_modpack::testing::sandbox_pack().rules.clone();
    let scripts = &mut std::sync::Arc::make_mut(&mut rules)
        .modes
        .get_mut("standard_1v1")
        .unwrap()
        .scripts;
    let entry = scripts.get_mut("mode.star").unwrap();
    entry.push_str("\n_original = initialize\ndef adjust(catalog):\n    _original(catalog)\n    catalog.override_supply('range_optic', 210)\ninitialize = adjust\n");
    let compiled = mechcore_modpack::CompiledRules::from_rules(rules, None).unwrap();
    let mode = crate::StandardMode::from_compiled_rules(compiled).unwrap();
    let card = mode.ordinary_catalog.get("range_optic").unwrap();
    assert_eq!(card.level, 4);
    assert_eq!(mode.economy.card(card.native_id), Some(210));
}

#[test]
fn required_hooks_are_checked_at_binding() {
    for source in [
        "x = 0",
        "def initialize(catalog):\n    pass",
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
