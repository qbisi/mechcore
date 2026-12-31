use mechcore_modpack::{
    pack_rules::{PerkSpec, TacticSpec},
    skills::WeaponLayout,
};

use super::*;
use crate::{
    rules::UnitDomain,
    test_support::{LayoutDraft, PackDraft, sandbox_catalog},
};

fn compile_yaml(catalog: &crate::SimulationCatalog, yaml: &str) -> Result<CompiledLayout> {
    let parsed = mechcore_document::parse_layout_yaml_with(&catalog.rules, yaml.as_bytes())
        .map_err(Error::new)?;
    compile_deployment(parsed, catalog, false).map(|(_, layout)| layout)
}

#[test]
fn compiles_side_local_positions_into_one_world() {
    let layout = compile_yaml(
        sandbox_catalog(),
        &LayoutDraft::new()
            .blue("sniper", 0, -50)
            .red("sniper", 0, -50)
            .to_yaml(),
    )
    .unwrap();
    assert_eq!(layout.placements[0].world_z, -50);
    assert_eq!(layout.placements[1].world_z, 50);
    assert_eq!(layout.placements[1].rotation, 180_000);
    assert_eq!(layout.placements[0].unit_id, 0);
    assert_eq!(layout.placements[1].unit_id, 0);
    assert_eq!(layout.placements[0].formation_index, 0);
}

#[test]
fn formation_index_is_the_stated_unit_index_across_a_gap() {
    let yaml = "\
kind: layout
round: 1
sides:
  south:
    team: blue
    units:
      - {name: sniper, index: 0, position: {x: 20, y: -100}}
      - {name: brawler, index: 5, position: {x: -15, y: -105}}
  north:
    team: red
    units: [{name: sniper, index: 0, position: {x: 0, y: -50}}]
";
    let layout = compile_yaml(sandbox_catalog(), yaml).unwrap();
    assert_eq!(layout.placements[1].type_name, "brawler");
    assert_eq!(layout.placements[1].formation_index, 5);
}

#[test]
fn formation_index_preserves_declaration_order_before_seeded_generation() {
    let layout = compile_yaml(
        sandbox_catalog(),
        &LayoutDraft::new()
            .blue("sniper", 20, -100)
            .blue("brawler", -15, -105)
            .red("sniper", 0, -50)
            .to_yaml(),
    )
    .unwrap();
    assert_eq!(layout.placements.len(), 3);
    assert_eq!(layout.placements[0].type_name, "sniper");
    assert_eq!(layout.placements[0].formation_index, 0);
    assert_eq!(layout.placements[1].type_name, "brawler");
    assert_eq!(layout.placements[1].formation_index, 1);
    assert_eq!(layout.placements[2].formation_index, 0);
    assert!(
        layout
            .placements
            .iter()
            .all(|placement| placement.unit_id == 0 && placement.formation_id == 0)
    );
}

/// Economy-only specialists write no overlays, combat specialists and facility
/// upgrades apply stat modifiers, contraption specialists scale contraptions,
/// and behavior specialists bind onto matching units only.
#[test]
fn specialists_and_facility_upgrades_compile_across_effect_kinds() {
    let mut draft = PackDraft::sandbox();
    draft.rules_mut(|rules| {
        for (slug, json) in [
            (
                "missile_boost",
                r#"{"supply":0,"effects":[{"type":"stat_modifiers","mine_damage_rate":2.0}]}"#,
            ),
            (
                "shield_boost",
                r#"{"supply":0,"effects":[{"type":"stat_modifiers","shield_energy_rate":0.4}]}"#,
            ),
            (
                "berserk_brawler",
                r#"{"supply":0,"filter":{"units":["brawler"]},"effects":[{"type":"behavior","template":"proximity_stance","params":{"threshold":25,"damage_rate":0.5,"move_speed_add":4}}]}"#,
            ),
        ] {
            let spec: PerkSpec = mechcore_modpack::testing::decode_rule(json).expect("valid perk JSON");
            rules.perks.insert(slug.to_owned(), spec);
        }
    });
    let catalog = draft.compile();

    for noop in ["supply_officer", "command_officer"] {
        assert!(
            compile_yaml(
                &catalog,
                &LayoutDraft::new()
                    .blue_raw(&format!("modifiers: [{noop}]"))
                    .blue("sniper", 0, -50)
                    .red("sniper", 0, -50)
                    .to_yaml(),
            )
            .is_err()
        );
    }

    let combat = compile_yaml(
        &catalog,
        &LayoutDraft::new()
            .blue_raw("modifiers: [tactical_officer, attack_boost]")
            .blue("sniper", 0, -50)
            .red("sniper", 0, -50)
            .to_yaml(),
    )
    .unwrap();
    assert_eq!(combat.placements[0].corrections.len(), 2);

    let boosted = compile_yaml(
        &catalog,
        &LayoutDraft::new()
            .blue_raw("modifiers: [missile_boost]")
            .blue_contraption("{name: missile, index: 0, position: {x: 0, y: -100}}")
            .blue("sniper", 0, -50)
            .red("sniper", 0, -50)
            .to_yaml(),
    )
    .unwrap();
    assert_eq!(boosted.missiles.len(), 1);
    assert_eq!(boosted.missiles[0].damage, 15_000);

    let shielded = compile_yaml(
        &catalog,
        &LayoutDraft::new()
            .blue_raw("modifiers: [shield_boost]")
            .blue_contraption("{name: shield, index: 1, position: {x: 0, y: -80}}")
            .blue("sniper", 0, -50)
            .red("sniper", 0, -50)
            .to_yaml(),
    )
    .unwrap();
    assert_eq!(shielded.shield_contraptions.len(), 1);
    assert_eq!(shielded.shield_contraptions[0].energy, 55_999);

    let berserk = compile_yaml(
        &catalog,
        &LayoutDraft::new()
            .blue_raw("modifiers: [berserk_brawler]")
            .blue("brawler", 5, -55)
            .red("sniper", 0, -50)
            .to_yaml(),
    )
    .unwrap();
    assert_eq!(berserk.behaviors[&(0, 0)].len(), 1);
}

#[test]
fn a_technology_writes_onto_the_unit_that_researched_it() {
    let layout = compile_yaml(
        sandbox_catalog(),
        &LayoutDraft::new()
            .blue_tech("sniper", &["long_barrel"])
            .blue("sniper", 0, -50)
            .red("sniper", 0, -50)
            .to_yaml(),
    )
    .unwrap();
    let blue = &layout.placements[0];
    assert_eq!(blue.type_name, "sniper");
    assert_eq!(blue.corrections.len(), 1);
    assert_eq!(blue.corrections[0].0, Channel::Skill);
    assert_eq!(layout.placements[1].corrections.as_slice(), []);
}

#[test]
fn compiles_multi_member_formations_as_one_deployment_placement() {
    let layout = compile_yaml(
        sandbox_catalog(),
        &LayoutDraft::new()
            .blue("trooper", 5, -50)
            .red("sniper", 0, -50)
            .to_yaml(),
    )
    .unwrap();
    assert_eq!(layout.placements.len(), 2);
    assert_eq!(layout.placements[0].type_name, "trooper");
}

#[test]
fn rotated_formation_swaps_config_footprint_without_rotating_unit_facing() {
    let layout = compile_yaml(
        sandbox_catalog(),
        &LayoutDraft::new()
            .blue("sniper", 0, -50)
            .red_opts("trooper", 0, -105, "rotated: true")
            .to_yaml(),
    )
    .unwrap();
    let red = &layout.placements[1];
    assert!(red.rotated);
    assert_eq!((red.world_x, red.world_z), (0, 105));
    assert_eq!(red.rotation, 180_000);
}

#[test]
fn non_combat_and_invalid_waypoint_powers_fail_closed() {
    let mut draft = PackDraft::sandbox();
    draft.rules_mut(|rules| {
        let beacon: TacticSpec = mechcore_modpack::testing::decode_rule(
            r#"{
                "cooldown": {"initial": 0, "spent": 0},
                "card": {"supply": 0},
                "deployment": {
                    "positions": 3,
                    "shape": {"type": "path", "width": 40, "max_segment": 200},
                    "map_rule": "contained"
                },
                "effect": {"category": "waypoint"}
            }"#,
        )
        .unwrap();
        rules.tactics.insert("mobile_beacon".to_owned(), beacon);
    });
    let catalog = draft.compile();

    let valid = LayoutDraft::new()
        .blue_power(
            "{name: mobile_beacon, positions: [{x: 0, y: -100}, {x: 0, y: 0}, {x: 0, y: 100}]}",
        )
        .blue("sniper", 0, -50)
        .red("sniper", 0, -50)
        .to_yaml();
    let compiled = compile_yaml(&catalog, &valid).expect("valid mobile_beacon compiles");
    assert_eq!(compiled.battle_skills.len(), 1);

    let cases = [
        (
            "waypoint_too_few_positions",
            LayoutDraft::new()
                .blue_power("{name: mobile_beacon, positions: [{x: 0, y: -100}]}")
                .blue("sniper", 0, -50)
                .red("sniper", 0, -50)
                .to_yaml(),
        ),
        (
            "deployment_action_power",
            LayoutDraft::new()
                .blue_power("{name: redeploy, positions: [{x: 0, y: -100}]}")
                .blue("sniper", 0, -50)
                .red("sniper", 0, -50)
                .to_yaml(),
        ),
    ];
    for (label, yaml) in cases {
        assert!(
            compile_yaml(&catalog, &yaml).is_err(),
            "expected invalid/non-combat power case {label} to fail closed"
        );
    }
}

/// Facility actions filter by attack kind (`enhanced_range` reaches ranged
/// units including every grouped weapon slot while leaving melee `brawler`
/// untouched; `high_mobility` reaches every unit).
#[test]
fn facility_actions_compile_filter_and_apply_across_all_grouped_slots() {
    let mut draft = PackDraft::sandbox();
    draft.rules_mut(|rules| {
        let main = rules
            .units
            .get_mut("guardian")
            .unwrap()
            .skill_slots
            .get_mut("main")
            .unwrap();
        main.topology.layout = WeaponLayout::Group;
        main.topology.indices = vec![0, 1, 2, 3];
        main.topology.per_skill = Some(1);
        main.topology.fusillade = Some(false);
        main.topology.allow_same_target = Some(true);
        main.topology.rotation_speed = Some(90.0);
    });
    let catalog = draft.compile();

    let supported = catalog.modifiers.supported_facility_actions();
    assert_eq!(supported.len(), 3);
    assert_eq!(supported.iter().filter(|&&(_, _, vis)| vis).count(), 2);

    let both = [
        catalog.rules.ids.facility_actions["enhanced_range"],
        catalog.rules.ids.facility_actions["high_mobility"],
    ];
    let sniper = catalog.config.units.get("sniper").unwrap();
    let mut entries = Vec::new();
    let mut exp = ExperienceRate::default();
    catalog
        .modifiers
        .apply_facility_actions(&both, sniper, 1, &mut entries, &mut exp)
        .unwrap();
    let buffed_sniper = Stats::corrected(sniper, 1, &entries).unwrap();
    assert_eq!(
        buffed_sniper.attack_range_against(UnitDomain::Ground),
        sniper.attack.range() + 15_000
    );
    assert_eq!(
        buffed_sniper.move_speed_q32(),
        crate::fight::space_to_q32(sniper.move_speed()) + (3_i64 << 32)
    );

    let brawler = catalog.config.units.get("brawler").unwrap();
    let plain_brawler = Stats::of(brawler).unwrap();
    entries.clear();
    catalog
        .modifiers
        .apply_facility_actions(&both, brawler, 1, &mut entries, &mut exp)
        .unwrap();
    let buffed_brawler = Stats::corrected(brawler, 1, &entries).unwrap();
    assert_eq!(
        buffed_brawler.attack_range_against(UnitDomain::Ground),
        plain_brawler.attack_range_against(UnitDomain::Ground)
    );
    assert_eq!(
        buffed_brawler.move_speed_q32(),
        plain_brawler.move_speed_q32() + (3_i64 << 32)
    );

    let base_rec = LayoutDraft::new()
        .seed(4242)
        .blue("guardian", 0, -60)
        .red("sniper", 0, -60)
        .record(&catalog);
    let buffed_rec = LayoutDraft::new()
        .seed(4242)
        .blue_raw("modifiers: [enhanced_range, high_mobility]")
        .blue("guardian", 0, -60)
        .red("sniper", 0, -60)
        .record(&catalog);

    let base_u = base_rec
        .state(0)
        .unwrap()
        .live_units
        .iter()
        .find(|u| u.team_id == 0)
        .unwrap()
        .clone();
    let buffed_u = buffed_rec
        .state(0)
        .unwrap()
        .live_units
        .iter()
        .find(|u| u.team_id == 0)
        .unwrap()
        .clone();
    assert_eq!(buffed_u.skills.len(), 4);
    assert_eq!(buffed_u.move_speed, base_u.move_speed + (3_i64 << 32));
    for (base_slot, buffed_slot) in base_u.skills.iter().zip(&buffed_u.skills) {
        let base_range = base_slot.enabled.as_ref().unwrap().attack_range;
        let buffed_range = buffed_slot.enabled.as_ref().unwrap().attack_range;
        assert_eq!(buffed_range, base_range + (15_i64 << 32));
    }
}

#[test]
fn travelling_formation_compiles_and_combines_with_facility_actions() {
    let catalog = sandbox_catalog();
    let draft = LayoutDraft::new()
        .round(2)
        .seed(4242)
        .blue_raw("modifiers: [enhanced_range, high_mobility]")
        .blue_opts("sniper", -330, 150, "travelling: true")
        .red("sniper", 0, -50);
    let layout = compile_yaml(catalog, &draft.to_yaml()).unwrap();
    assert!(layout.placements[0].travelling);
    assert!(!layout.placements[1].travelling);

    let parsed =
        mechcore_document::parse_layout_yaml_with(&catalog.rules, draft.to_yaml().as_bytes())
            .unwrap();
    let result =
        crate::test_support::hash_layout(catalog, &parsed, &crate::SimulationOptions::default())
            .unwrap();
    assert!(result.steps > 161);
}

#[test]
fn historical_pose_defaults_each_component_independently() {
    let catalog = sandbox_catalog();
    let layout = compile_yaml(
        catalog,
        &LayoutDraft::new()
            .blue("sniper", 0, -50)
            .red_opts("sniper", 0, -100, "rotated: true, recordRotated: false")
            .to_yaml(),
    )
    .unwrap();
    assert_eq!(
        layout.placements[1].record_origin,
        Some((0, 100, 180_000, false))
    );

    let layout = compile_yaml(
        catalog,
        &LayoutDraft::new()
            .blue("sniper", 0, -50)
            .red_opts(
                "sniper",
                0,
                -100,
                "rotated: true, recordPosition: {x: 40, y: -100}",
            )
            .to_yaml(),
    )
    .unwrap();
    assert_eq!(
        layout.placements[1].record_origin,
        Some((-40, 100, 180_000, true))
    );
}

#[test]
fn burning_extra_weapons_auto_derive_and_stack_without_double_counting() {
    const Q32: i64 = 1_i64 << 32;
    let mut draft = PackDraft::sandbox();
    draft
        .rules_mut(|rules| {
            let g = rules.units.get_mut("guardian").unwrap();
            for (slot, order, terrain_json) in [
                (
                    "fire_bomb",
                    1,
                    r#"{"type":"spawn_terrain","kind":"fire","radius":18,"life_time":12}"#,
                ),
                (
                    "oil_bomb",
                    2,
                    r#"{"type":"spawn_terrain","kind":"oil","radius":18,"fire_life_time":12,"rounds":1,"buff":{"slug":"oil_slow","duration":1,"move_speed_rate":-0.5}}"#,
                ),
                (
                    "fog_bomb",
                    3,
                    r#"{"type":"spawn_terrain","kind":"fog","radius":25,"life_time":9,"buff":{"slug":"fog_slow","duration":1,"move_speed_rate":-0.3}}"#,
                ),
            ] {
                g.skill_slots.insert(
                    slot.to_owned(),
                    mechcore_modpack::testing::decode_rule(&format!(
                        r#"{{"order":{order},"unlock":{{"tech":"{slot}"}},"scheduling":"independent","mounts":[0],"targets":"ground","range":160,"attack_half_angle":180,"timing":{{"interval":16}},"delivery":{{"type":"projectile","speed":100}},"splash_radius":18,"on_hit":[{{"type":"damage","amount":{{"kind":"flat","value":0}}}},{terrain_json}]}}"#
                    ))
                    .unwrap(),
                );
            }
        })
        .tech("guardian", "fire_bomb", Vec::new())
        .tech("guardian", "oil_bomb", Vec::new())
        .tech("guardian", "fog_bomb", Vec::new())
        .tech_json(
            "guardian",
            "standalone_fire_boost",
            r#"{"supply":100,"effects":[{"type":"stat_modifiers","fire_range_add":5,"fire_life_time_add":2}]}"#,
        )
        .tech_json(
            "guardian",
            "main_napalm",
            r#"{"supply":100,"effects":[{"type":"stat_modifiers","fire_range_add":12,"fire_life_time_add":8},{"type":"damage_rule","trigger":"on_hit","action":{"kind":"spawn_ground_fire"}}]}"#,
        );
    let catalog = draft.compile();
    let fire_stats = |techs: &[&str], tech_disabled: bool| {
        let yaml = LayoutDraft::new()
            .blue_tech("guardian", techs)
            .blue("guardian", 0, -100)
            .red("sniper", 0, -100)
            .to_yaml();
        let compiled = compile_yaml(&catalog, &yaml).unwrap();
        let p = &compiled.placements[0];
        let rules = catalog.config.units.get("guardian").unwrap();
        let stats = Stats::corrected(rules, p.level, &p.corrections).unwrap();
        stats.ground_fire_stats(tech_disabled)
    };

    // Single burning / oil extra weapons derive their own ground fire; fog derives zero.
    assert_eq!(fire_stats(&["fire_bomb"], false), (18 * Q32, 12 * Q32));
    assert_eq!(fire_stats(&["oil_bomb"], false), (18 * Q32, 12 * Q32));
    assert_eq!(fire_stats(&["fog_bomb"], false), (0, 0));
    // Double-tech fire + oil extra weapons sum to 36m / 24s (480 ticks).
    assert_eq!(
        fire_stats(&["fire_bomb", "oil_bomb"], false),
        (36 * Q32, 24 * Q32)
    );
    // Standalone ground-fire modifier stacks cleanly on top without double-counting.
    assert_eq!(
        fire_stats(&["fire_bomb", "oil_bomb", "standalone_fire_boost"], false),
        (41 * Q32, 26 * Q32)
    );
    // Main-weapon ground-fire tech uses its own stat_modifiers and is disabled under EMP,
    // while derived extra-weapon entries remain intact when EMP suppresses tech modifiers.
    assert_eq!(fire_stats(&["main_napalm"], false), (12 * Q32, 8 * Q32));
    assert_eq!(fire_stats(&["main_napalm"], true), (0, 0));
    assert_eq!(
        fire_stats(&["fire_bomb", "oil_bomb", "standalone_fire_boost"], true),
        (36 * Q32, 24 * Q32)
    );
}

#[test]
fn modeless_layout_preserves_modifier_order_stacking_scopes_and_round1_flank_travel() {
    let mut draft = PackDraft::sandbox();
    draft.rules_mut(|rules| {
        rules.modes.clear();
        rules.perks.insert(
            "berserk_brawler".to_owned(),
            mechcore_modpack::testing::decode_rule(
                r#"{"supply":0,"filter":{"units":["brawler"]},"effects":[{"type":"behavior","template":"proximity_stance","params":{"threshold":25,"damage_rate":0.5,"move_speed_add":4}}]}"#,
            )
            .unwrap(),
        );
    });
    let catalog = draft.compile();

    // 1. Reordering unified `modifiers` produces identical compiled corrections & hashes.
    let order_a = LayoutDraft::new()
        .seed(123)
        .blue_raw("modifiers: [enhanced_range, tactical_officer, attack_boost, tactical_officer, berserk_brawler]")
        .blue_tech("sniper", &["long_barrel"])
        .blue_opts("sniper", 0, -50, "equipments: [range_optic]")
        .blue("brawler", 35, -55)
        .red("sniper", 0, -50)
        .to_yaml();
    let order_b = LayoutDraft::new()
        .seed(123)
        .blue_raw("modifiers: [berserk_brawler, tactical_officer, enhanced_range, tactical_officer, attack_boost]")
        .blue_tech("sniper", &["long_barrel"])
        .blue_opts("sniper", 0, -50, "equipments: [range_optic]")
        .blue("brawler", 35, -55)
        .red("sniper", 0, -50)
        .to_yaml();
    let plan_a = compile_yaml(&catalog, &order_a).unwrap();
    let plan_b = compile_yaml(&catalog, &order_b).unwrap();
    assert_eq!(
        plan_a.placements[0].corrections,
        plan_b.placements[0].corrections
    );
    assert_eq!(
        plan_a.behaviors[&(0, 1)][0].source_id,
        catalog.rules.ids.perks["berserk_brawler"]
    );
    // Two stacked copies of `tactical_officer` (+20% each) + `attack_boost` (+15%) produce
    // strictly higher attack damage than a single copy.
    let single_yaml = LayoutDraft::new()
        .seed(123)
        .blue_raw("modifiers: [tactical_officer, attack_boost]")
        .blue("sniper", 0, -50)
        .red("sniper", 0, -50)
        .to_yaml();
    let single = compile_yaml(&catalog, &single_yaml).unwrap();
    let sniper = catalog.config.units.get("sniper").unwrap();
    let dmg_stacked = Stats::corrected(sniper, 1, &plan_a.placements[0].corrections)
        .unwrap()
        .attack_damage_against(UnitDomain::Ground);
    let dmg_single = Stats::corrected(sniper, 1, &single.placements[0].corrections)
        .unwrap()
        .attack_damage_against(UnitDomain::Ground);
    assert!(dmg_stacked > dmg_single, "{dmg_stacked} > {dmg_single}");

    // 2. Round-1 flank executes strictly by `travelling` without mode history:
    // `travelling: true` starts at 40% HP with disabled skills; `travelling: false` starts full HP with enabled skills.
    let travelling_rec = LayoutDraft::new()
        .round(1)
        .seed(7)
        .blue_opts("sniper", -330, 150, "travelling: true")
        .red("brawler", -265, -285)
        .record(&catalog);
    let standing_rec = LayoutDraft::new()
        .round(1)
        .seed(7)
        .blue_opts("sniper", -330, 150, "travelling: false")
        .red("brawler", -265, -285)
        .record(&catalog);
    let t_s0 = travelling_rec
        .state(0)
        .unwrap()
        .live_units
        .iter()
        .find(|u| u.team_id == 0)
        .unwrap()
        .clone();
    let s_s0 = standing_rec
        .state(0)
        .unwrap()
        .live_units
        .iter()
        .find(|u| u.team_id == 0)
        .unwrap()
        .clone();
    assert!(t_s0.life.current < t_s0.life.maximum);
    assert!(t_s0.skills.iter().all(|s| s.enabled.is_none()));
    assert_eq!(s_s0.life.current, s_s0.life.maximum);
    assert!(s_s0.skills.iter().all(|s| s.enabled.is_some()));
}
