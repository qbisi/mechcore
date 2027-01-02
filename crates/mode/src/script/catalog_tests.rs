use super::{ModeCatalog, PerkCatalog};
use serde_json::json;

pub(super) fn compile(source: &str) -> anyhow::Result<ModeCatalog> {
    let rules = PerkCatalog::compile(json!({
        "templates":{"perks":{"local":{"scope":"owner","mode_data":{"amount":2}}}},
        "units":{"bot":{"perks":{"x":{"template":"local","supply":0}}}},
        "perks":{"x":{"scope":"global","mode_data":{"label":"ok"}}},
        "equipments":{"x":{}},
        "modes":{"sandbox":{"scripts":{"mode.star":source}}}
    }))
    .map_err(anyhow::Error::msg)?;
    let bindings = rules
        .bind(
            None,
            mechcore_modpack::pack_rules::AliasesCatalog::default(),
        )
        .map_err(anyhow::Error::msg)?;
    ModeCatalog::compile(&rules, &bindings, "sandbox")
}

#[test]
fn script_can_group_and_interpret_private_data() {
    let mode=compile(r#"
def initialize(mode):
    p = mode.rules["perks"]
    entry = p["bot"]["x"]
    mode.register("custom", [entry["template"], entry["owner"], entry["mode_data"]["amount"] * 5, entry["supply"], mode.rules["equipments"]["x"].get("supply"), p["global"]["x"]["mode_data"]["label"]])

def query(catalog, request):
    return catalog["custom"][request]
"#).unwrap();
    assert_eq!(
        mode.registrations().unwrap(),
        json!({"custom":["local","bot",10,0,null,"ok"]})
    );
    assert_eq!(mode.query(&json!(2)).unwrap(), json!(10));
}

#[test]
fn initialization_rejects_invalid_and_partial_publication() {
    for bad in [
        "mode.register('x', 2)",
        "fail('abort')",
        "mode.rules['equipments']['x']['supply'] = 0",
        "return 3",
        "mode.register('bad', {1: 2})",
        "mode.register('bad', mode.register)",
        "mode.register('bad', float('inf'))",
    ] {
        let script = format!("def initialize(mode):\n    mode.register('x', 1)\n    {bad}\n");
        assert!(compile(&script).is_err(), "{bad}");
    }
    let good = compile("def initialize(mode):\n    mode.register('x', 2)\n").unwrap();
    assert_eq!(good.registrations().unwrap(), json!({"x":2}));
}

#[test]
fn query_is_frozen_and_registration_is_a_snapshot() {
    let mode = compile(
        r#"
def initialize(mode):
    data = [1]
    mode.register("x", data)
    data.append(2)

def query(catalog, request):
    if request["op"] == "write":
        catalog["x"].append(3)
    if request["op"] == "mutate":
        request["op"] = "read"
    return catalog["x"]
"#,
    )
    .unwrap();
    for op in ["write", "mutate"] {
        assert!(mode.query(&json!({"op":op})).is_err());
    }
    assert_eq!(mode.query(&json!({"op":"read"})).unwrap(), json!([1]));
}
