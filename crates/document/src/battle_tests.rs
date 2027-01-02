use super::*;

fn catalog() -> PerkCatalog {
    PerkCatalog::compile(json!({
        "perks":{
            "income":{"scope":"global"},
            "mixed":{"scope":"global","mode_data":{"income":7},"effects":[{"type":"stat_modifiers","attack_range_add":5}]},
            "pending":{"scope":"global","effects":[{"type":"deferred","reason":"unsupported"}]}
        },
        "units":{"u":{"perks":{"gun":{"scope":"u","effects":[{"type":"weapon","mounts":[1],"targets":"air","range":120,"attack_half_angle":360,
            "timing":{"interval":1.0},"delivery":{"type":"projectile","speed":300},"damage":250}]}}}},
        "equipments":{"income":{"effects":[{"type":"stat_modifiers","attack_range_add":1}]},"mixed":{"mode_data":{"move":true}}}
    })).unwrap()
}

#[test]
fn projection_preserves_multiplicity_order_and_equipment_namespace() {
    let mut side = json!({"perks":{"global":["mixed","income","pending","mixed"],"u":["gun"]},
        "units":[{"index":0,"value":1,"equipments":["income","mixed","income"]},{"index":1,"recovered":true},{"index":2}]});
    let groups = filter_side(&catalog(), &mut side, true).unwrap();
    assert_eq!(
        groups,
        json!({"global":["mixed","pending","mixed"],"u":["gun"]})
    );
    assert_eq!(
        side,
        json!({"units":[{"index":0,"equipments":["income","income"]},{"index":2}]})
    );
}

#[test]
fn activation_refuses_deferred_economic_and_unknown_names() {
    let c = catalog();
    for mut side in [
        json!({"perks":{"global":["bad"]}}),
        json!({"perks":{"u":["mixed"]}}),
        json!({"units":[{"equipments":["bad"]}]}),
    ] {
        assert!(filter_side(&c, &mut side.clone(), true).is_err());
        assert!(filter_side(&c, &mut side, false).is_err());
    }
    for mut side in [
        json!({"perks":{"global":["income"]}}),
        json!({"perks":{"global":["pending"]}}),
        json!({"units":[{"equipments":["mixed"]}]}),
    ] {
        assert!(filter_side(&c, &mut side, false).is_err());
    }
    let mut live = json!({"perks":{"global":["mixed"]},"units":[{"equipments":["income"]}]});
    assert!(filter_side(&c, &mut live, false).is_ok());
}

fn scoped() -> std::sync::Arc<CompiledRules> {
    let mut root = mechcore_modpack::testing::scoped_rules();
    let map = &mut root["maps"]["arena_default"];
    for (from, to) in [("south", "blue"), ("north", "red")] {
        map["slots"][to] = map["slots"].as_object_mut().unwrap().remove(from).unwrap();
        for tower in map["structures"].as_object_mut().unwrap().values_mut() {
            if tower["slot"] == from {
                tower["slot"] = json!(to);
            }
        }
    }
    root["structures"]["energy_tower"]["perks"] = json!({"fort":{"scope":"energy_tower","supply":10,"effects":[{"type":"stat_modifiers","max_life_add":10},{"type":"destroyed_buff","name":"tower_loss_lv1","duration":7}]}});
    mechcore_modpack::ModPack::from_json(None, &root.to_string())
        .unwrap()
        .compiled_rules()
}

#[test]
fn slots_and_towers_round_trip_without_exposing_placement_tables() {
    crate::scope_rules(&scoped(), || {
        let raw = b"kind: layout\nround: 1\nblue: {perks: {energy_tower: [fort]}}\nred: {}";
        let parsed = crate::layout::parse_embedded_yaml(raw).unwrap();
        assert_eq!(parsed.structure_levels["south_energy"], 1);
        for format in [MatchFormat::Compact, MatchFormat::Expanded] {
            let public = encode(yaml_serde::to_value(&parsed).unwrap(), format).unwrap();
            assert!(public.get("sides").is_none() && public.get("structure_levels").is_none());
            assert_eq!(
                public["red"].get("team").is_some(),
                format == MatchFormat::Expanded
            );
            let bytes = yaml_serde::to_string(&public).unwrap();
            assert_eq!(
                crate::layout::parse_embedded_yaml(bytes.as_bytes()).unwrap(),
                parsed
            );
        }
    });
}

#[test]
fn refuse_ambiguous_seats_and_inactive_perks() {
    crate::scope_rules(&scoped(), || {
        for parts in [
            "blue: {}",
            "blue: {}\nred: {}\nred: {}",
            "blue: {}\nred: {}\ngreen: {}",
            "slots: {}",
            "sides: {}",
            "blue: {team: null}\nred: {}",
            "blue: {modifiers: []}\nred: {}",
            "blue: {perks: {global: [policy]}}\nred: {}",
            "blue: {perks: {energy_tower: [fort, fort]}}\nred: {}",
        ] {
            let text = format!("kind: layout\nround: 1\n{parts}");
            assert!(
                crate::layout::parse_embedded_yaml(text.as_bytes()).is_err(),
                "{parts}"
            );
        }
    });
}
