use super::{CombatEffect, PerkCatalog, WeaponGroups};
use serde_json::{Value, json};

fn fixture() -> Value {
    json!({
        "templates":{
            "structures":{"base":{"kind":"tower","singleton":true,"perks":{
                "upgrade":{"template":"upgrade","params":{"life":10,"loss":"slow","time":2.5},"mode_data":{"inner":{"b":2}}}
            }}},
            "perks":{"upgrade":{"scope":"owner","params":{"life":"integer","loss":"buff","time":"seconds"},
                "mode_data":{"inner":{"a":1}},
                "effects":[{"type":"stat_modifiers","max_life_add":{"param":"life"}},
                           {"type":"destroyed_buff","name":{"param":"loss"},"duration":{"param":"time"}}]}}
        },
        "structures":{"a":{"template":"base"},"b":{"template":"base"}},
        "maps":{"field":{"structures":{"one":{"type":"a","slot":"s"},"two":{"type":"a","slot":"n"}}}},
        "perks":{"free":{"scope":"global","supply":0}},
        "equipments":{"free":{"mode_data":{"deploy":true}}}
    })
}

#[test]
fn expanded_catalog_is_reusable_without_template_definitions() {
    let src = PerkCatalog::compile(fixture()).unwrap();
    let tree = src.expanded();
    assert!(tree.get("templates").is_none());
    let raw = &tree["structures"]["a"]["perks"]["upgrade"];
    assert_eq!(raw["scope"], "a");
    assert!(raw.get("params").is_none());
    assert!(PerkCatalog::compile(tree.clone()).is_err());
    let restored = PerkCatalog::reload(tree.clone()).unwrap();
    assert_eq!(src.fingerprint(), restored.fingerprint());
    for name in ["a", "b"] {
        let def = restored.perk(name, "upgrade").unwrap();
        assert_eq!(def.owner.as_deref(), Some(name));
        assert_eq!(def.template.as_deref(), Some("upgrade"));
        assert_eq!(def.mode_data["inner"], json!({"a":1,"b":2}));
        assert!(
            matches!(&def.effects[..],[CombatEffect::MaxLifeAdd(10),CombatEffect::DestroyedBuff{name,duration}] if name=="slow"&&(*duration-2.5).abs()<f64::EPSILON)
        );
    }
    assert_eq!(restored.equipment("free").unwrap().supply, None);
    assert_eq!(restored.perk("global", "free").unwrap().supply, Some(0));
    for (pointer, value) in [
        ("/equipments/free/supply", json!(0)),
        ("/equipments/free/mode_data/deploy", json!(false)),
        ("/perks/free/template", json!("other")),
    ] {
        let mut changed = tree.clone();
        let (path, key) = pointer.rsplit_once('/').unwrap();
        changed.pointer_mut(path).unwrap()[key] = value;
        assert_ne!(
            PerkCatalog::reload(changed).unwrap().fingerprint(),
            restored.fingerprint()
        );
    }
}

#[test]
fn invalid_parameters_and_inheritance_are_rejected() {
    for args in [
        json!({}),
        json!({"life":true,"loss":"x","time":3}),
        json!({"life":3,"loss":"x","time":0}),
        json!({"life":1,"loss":"x","time":1,"extra":1}),
    ] {
        let mut root = fixture();
        root["templates"]["structures"]["base"]["perks"]["upgrade"]["params"] = args;
        assert!(PerkCatalog::compile(root).is_err());
    }
    for bad in [
        json!({"scope":"global","params":{}}),
        json!({"template":"absent"}),
        json!({"scope":"owner"}),
        json!({"scope":"missing"}),
    ] {
        assert!(PerkCatalog::compile(json!({"perks":{"p":bad}})).is_err());
    }
    let mut root = fixture();
    root["templates"]["perks"]["upgrade"]["template"] = json!("other");
    assert!(PerkCatalog::compile(root).is_err());
    assert!(PerkCatalog::reload(fixture()).is_err());
}

#[test]
fn identities_and_singletons_are_checked_after_expansion() {
    let mut dup = fixture();
    dup["maps"]["field"]["structures"]["two"]["slot"] = json!("s");
    assert!(
        PerkCatalog::compile(dup)
            .unwrap_err()
            .contains("duplicate singleton")
    );
    for bad in [
        json!({"units":{"u":{"singleton":true}}}),
        json!({"structures":{"wall":{"kind":"fortification","singleton":true}}}),
        json!({"units":{"u":{}},"structures":{"u":{"kind":"tower"}}}),
        json!({"units":{"u":{"perks":{"p":{"scope":"global"}}}},"perks":{"p":{"scope":"global"}}}),
        json!({"equipments":{"e":{"scope":"global"}}}),
    ] {
        assert!(PerkCatalog::compile(bad).is_err());
    }
}

#[test]
fn combat_effects_remain_bound_to_their_perk() {
    let shot = json!({"type":"weapon","mounts":[1],"targets":"air","range":120,"attack_half_angle":360,
        "timing":{"interval":1.0},"delivery":{"type":"projectile","speed":300},"damage":250});
    let root = json!({"templates":{"perks":{"local":{"scope":"owner","emp_immune":true}}},
        "units":{"u":{"perks":{"gun":{"template":"local","effects":[shot,{"type":"rvo_team_group"}]}}},
            "v":{"perks":{"gun":{"template":"local","emp_immune":false,"effects":[shot]}}}},
        "perks":{"p":{"scope":"global","effects":[{"type":"deferred","reason":"unsupported"},
        {"type":"stat_modifiers","attack_range_add":5,"skill_scope":"all_skills"},
        {"type":"contraption_modifiers","shield_energy_rate":0.5},{"type":"flank_modifiers","travel_time_rate":-0.3}]}},
        "equipments":{"p":{"effects":[{"type":"stat_modifiers","attack_range_add":1}]}}
    });
    let c = PerkCatalog::compile(root).unwrap();
    let d = c.perk("u", "gun").unwrap();
    assert!(d.emp_immune);
    assert_eq!(d.weapon_slot.as_ref().unwrap().order, 10);
    assert!(!c.perk("v", "gun").unwrap().emp_immune);
    assert!(matches!(
        d.effects[..],
        [CombatEffect::Weapon(_), CombatEffect::RvoTeamGroup]
    ));
    assert!(matches!(
        c.equipment("p").unwrap().effects[0],
        CombatEffect::Unit(_, WeaponGroups::MainAndExtra)
    ));
    assert!(matches!(
        c.perk("global", "p").unwrap().effects[..],
        [
            CombatEffect::Deferred(_),
            CombatEffect::Unit(_, WeaponGroups::All),
            CombatEffect::Contraption { .. },
            CombatEffect::FlankTravel(_)
        ]
    ));
}

#[test]
fn incompatible_and_obsolete_effects_fail_closed() {
    for effect in [
        json!({"type":"unknown"}),
        json!({"type":"deferred","reason":""}),
        json!({"type":"rvo_team_group"}),
        json!({"type":"deployment_trait","trait":"free_redeploy"}),
        json!({"type":"stat_modifiers","max_life_add":4}),
        json!({"type":"stat_modifiers","mine_damage_rate":2}),
        json!({"type":"contraption_modifiers"}),
        json!({"type":"weapon"}),
    ] {
        assert!(
            PerkCatalog::compile(json!({"perks":{"p":{"scope":"global","effects":[effect]}}}))
                .is_err()
        );
    }
    for bad in [
        json!({"filter":{"non_unit":false}}),
        json!({"deferred":true}),
        json!({"card":{"supply":0}}),
    ] {
        assert!(PerkCatalog::compile(json!({"equipments":{"e":bad}})).is_err());
    }
}

#[test]
fn pins_keep_equipment_facilities_and_officers_distinct() {
    use super::{Identity, NativeSpace};
    use crate::pack_rules::{AliasesCatalog, NativeIds};
    let c = PerkCatalog::compile(fixture()).unwrap();
    let mut pins = NativeIds::default();
    pins.equipments.insert("free".into(), 4);
    pins.facility_upgrades.insert("free".into(), 4);
    pins.facility_upgrade_officers.insert("free".into(), 9);
    let ids = c.bind(Some(&pins), AliasesCatalog::default()).unwrap();
    assert_eq!(
        ids.native(NativeSpace::Card, 4),
        Some(&Identity::Equipment("free".into()))
    );
    assert_eq!(
        ids.native(NativeSpace::FacilityUpgrade, 4),
        ids.native(NativeSpace::Card, 9)
    );
    assert_ne!(ids.ordinal("a", "upgrade"), ids.ordinal("b", "upgrade"));
    pins.facility_upgrade_officers.insert("free".into(), 4);
    assert!(c.bind(Some(&pins), AliasesCatalog::default()).is_err());
    let mut aliases = AliasesCatalog::default();
    aliases.equipments.insert("old".into(), "missing".into());
    assert!(c.bind(None, aliases).is_err());
}

#[test]
fn gate_production_pin_requires_a_producing_weapon() {
    use crate::pack_rules::{AliasesCatalog, NativeIds};
    let c = PerkCatalog::compile(fixture()).unwrap();
    let mut pins = NativeIds::default();
    pins.skill_production_sources
        .entry("a".into())
        .or_default()
        .insert("upgrade".into(), 7);
    assert!(
        c.bind(Some(&pins), AliasesCatalog::default())
            .unwrap_err()
            .contains("production weapon")
    );
}

#[test]
fn card_order_and_variant_group_pins_are_independent() {
    use super::{Identity, NativeSpace};
    use crate::pack_rules::{AliasesCatalog, NativeIds};
    let c = PerkCatalog::compile(
        json!({"units":{"a":{},"b":{}},"tactics":{"shot":{}},"equipments":{"shot":{}}}),
    )
    .unwrap();
    let mut pins = NativeIds::default();
    pins.equipments.insert("shot".into(), 42);
    pins.tactics.insert("shot".into(), 5);
    pins.opening_groups.variant_groups.insert("a".into(), 7);
    let ids = c.bind(Some(&pins), AliasesCatalog::default()).unwrap();
    assert_eq!(
        ids.pins(NativeSpace::Card)
            .map(|(id, _)| id)
            .collect::<Vec<_>>(),
        vec![5, 42]
    );
    assert_eq!(
        ids.native(NativeSpace::Card, 5),
        Some(&Identity::Tactic("shot".into()))
    );
    assert_eq!(ids.variant_groups["a"], 7);
    pins.opening_groups.variant_groups.insert("b".into(), 7);
    assert!(c.bind(Some(&pins), AliasesCatalog::default()).is_err());
    pins.opening_groups.variant_groups.clear();
    pins.tactics.insert("shot".into(), 42);
    assert!(c.bind(Some(&pins), AliasesCatalog::default()).is_err());
}

#[test]
fn cumulative_tower_effects_lower_to_deltas_independent_of_name_order() {
    let base = json!({"name":"base","duration":9});
    let mut raw = fixture();
    let table = &mut raw["templates"]["structures"]["base"]["perks"];
    table["first"] = json!({"template":"upgrade","params":{"life":15,"loss":"brief","time":1}});
    let catalog = PerkCatalog::compile(raw.clone()).unwrap();
    let (levels, indices) = super::combat::tower_levels(&catalog, "a", &base).unwrap();
    assert_eq!(indices["upgrade"], 1);
    assert_eq!(indices["first"], 2);
    assert_eq!(levels[2]["life_add"], 5);
    assert_eq!(levels[2]["loss_buff"], "brief");
    assert_eq!(levels[1]["loss_duration"], 2.5);
    raw["templates"]["perks"]["upgrade"]["effects"]
        .as_array_mut()
        .unwrap()
        .pop();
    let invalid = PerkCatalog::compile(raw).unwrap();
    assert!(super::combat::tower_levels(&invalid, "a", &base).is_err());
}
