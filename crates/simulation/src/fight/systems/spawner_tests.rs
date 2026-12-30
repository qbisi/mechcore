use mechcore_frame::{EventPayload, ObjectKind, ProductionCause, UnitOrigin};
use mechcore_modpack::testing::{BURROW_TEMPLATE_JSON, TestMovementBuilder};

use crate::{
    fight::SkillSlot,
    layout::prepare,
    test_support::{LayoutDraft, PackDraft, unit_on},
};

fn add_gate_slot(
    draft: &mut PackDraft,
    slot: &str,
    tech: &str,
    order: i32,
    level: u32,
    interval: f64,
) {
    draft
        .rules_mut(|rules| {
            rules.units.get_mut("guardian").unwrap().skill_slots.insert(
                slot.to_owned(),
                serde_json::from_str(&format!(
                    r#"{{"order":{order},"unlock":{{"tech":"{tech}"}},"scheduling":"transient_preemptive","mounts":[],"targets":"none","range":50,"attack_half_angle":360,"lock_target":false,"quick_switch_target":false,"timing":{{"prepare":0.2}},"delivery":{{"type":"gate_production","line":{{"unit":"trooper","level":{level},"max_batch":1,"max_alive":1,"per_time":1,"interval":{interval},"appear":0.2,"frame":"parent_body","offsets":[{{"x":0,"y":15}}]}}}}}}"#
                ))
                .unwrap(),
            );
        })
        .tech("guardian", tech, Vec::new());
}

fn add_burrow_surface_spawn(draft: &mut PackDraft, level_json: &str) {
    draft
        .rules_mut(|rules| {
            rules.behaviors.insert(
                "burrow".to_owned(),
                serde_json::from_str(BURROW_TEMPLATE_JSON).unwrap(),
            );
            rules.units.get_mut("brawler").unwrap().locomotion =
                Some(TestMovementBuilder::burrow_call(0.5, 0.5, 0.2, 30.0));
        })
        .tech_json(
            "brawler",
            "surface_spawn",
            &format!(
                r#"{{"supply":100,"effects":[{{"type":"production","trigger":{{"machine":"movement","event":"emerge_start"}},"spec":{{"unit":"trooper","level":{level_json},"max_batch":1,"max_alive":10,"per_time":1,"appear":"underground_emerge","produce_time":0.5,"offsets":[{{"x":0,"z":15}}],"summon_time":0.5}}}}]}}"#
            ),
        );
}

#[test]
fn periodic_gated_and_recursive_production_respect_limits_and_fail_closed() {
    let mut draft = PackDraft::sandbox();
    draft
        .tech_json(
            "guardian",
            "periodic_troopers",
            r#"{"supply":100,"effects":[{"type":"production","trigger":"periodic","spec":{"unit":"trooper","level":"parent","max_batch":2,"max_alive":1,"per_time":1,"appear":"immediate","interval":0.5,"produce_time":0.5,"offsets":[{"x":0,"z":10}]}}]}"#,
        )
        .tech_json(
            "guardian",
            "self_loop",
            r#"{"supply":100,"effects":[{"type":"production","trigger":"periodic","spec":{"unit":"guardian","level":1,"max_batch":1,"max_alive":1,"per_time":1,"appear":"immediate","interval":1,"produce_time":1}}]}"#,
        )
        .tech_json(
            "trooper",
            "make_guardians",
            r#"{"supply":100,"effects":[{"type":"production","trigger":"periodic","spec":{"unit":"guardian","level":1,"max_batch":1,"max_alive":1,"per_time":1,"appear":"immediate","interval":1,"produce_time":1}}]}"#,
        );
    add_gate_slot(&mut draft, "mine_drop", "gated_troopers", 1, 1, 0.5);
    let catalog = draft.compile();

    // 1. Periodic production spawns on tick 1 with parent level and pauses under max_alive=1.
    let mut sim = LayoutDraft::new()
        .blue_tech("guardian", &["periodic_troopers"])
        .blue_opts("guardian", 0, -200, "level: 3")
        .red("guardian", 0, -200)
        .sim(&catalog);
    let mut created = Vec::new();
    for step in 0..30 {
        for ev in sim.step(step).unwrap().events {
            if matches!(ev.payload, EventPayload::UnitCreated { .. }) {
                created.push(ev.subject.unwrap().id);
            }
        }
    }
    assert_eq!(created.len(), 1);
    assert_eq!(sim.actors[&created[0]].placement.level, 3);
    assert!(sim.is_summoned(created[0]));

    // 2. GateProduction spawns via its extra support slot and respects max_batch=1.
    let mut sim_gated = LayoutDraft::new()
        .blue_tech("guardian", &["gated_troopers"])
        .blue("guardian", 0, -200)
        .red("guardian", 0, -200)
        .sim(&catalog);
    let gated_created: usize = (0..30)
        .map(|s| {
            sim_gated
                .step(s)
                .unwrap()
                .events
                .iter()
                .filter(|ev| matches!(ev.payload, EventPayload::UnitCreated { .. }))
                .count()
        })
        .sum();
    assert_eq!(gated_created, 1);

    // 3a. Direct self-production drops child's self-producing lines.
    let self_yaml = LayoutDraft::new()
        .blue_tech("guardian", &["self_loop"])
        .blue("guardian", 0, -200)
        .red("guardian", 0, -200)
        .to_yaml();
    let (_, compiled_self, _) = prepare(
        catalog
            .document
            .parse_layout_yaml(self_yaml.as_bytes())
            .unwrap(),
        &catalog,
    )
    .unwrap();
    assert_eq!(
        compiled_self.productions[&(0, 0)][0]
            .child
            .productions
            .len(),
        0
    );

    // 3b. Mutual recursive cycle (guardian <-> trooper) fails closed.
    let loop_yaml = LayoutDraft::new()
        .blue_tech("guardian", &["periodic_troopers"])
        .blue_tech("trooper", &["make_guardians"])
        .blue("guardian", 0, -200)
        .red("guardian", 0, -200)
        .to_yaml();
    let err = prepare(
        catalog
            .document
            .parse_layout_yaml(loop_yaml.as_bytes())
            .unwrap(),
        &catalog,
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("recursive"), "{err}");
}

#[test]
fn surfacing_death_split_and_parasitic_buff_summons_work_without_chaining() {
    let mut draft = PackDraft::sandbox();
    add_burrow_surface_spawn(&mut draft, r#""parent""#);
    draft
        .tech_json(
            "brawler",
            "death_split",
            r#"{"supply":100,"effects":[{"type":"production","trigger":"on_death","unit":"trooper","count":2,"level":"parent"}]}"#,
        )
        .tech_json(
            "trooper",
            "parasite_bite",
            r#"{"supply":100,"effects":[{"type":"buff_trigger","trigger":"on_hit","target":"enemies","buff":{"slug":"parasite_mark","duration":5,"debuff":true,"on_death_summon":{"unit":"self"}}}]}"#,
        );
    let catalog = draft.compile();

    // 1. Surfacing + on-death split spawn troopers with parent level and DeathSplit origin.
    let rec = LayoutDraft::new()
        .blue_tech("brawler", &["surface_spawn", "death_split"])
        .blue_opts("brawler", 5, -125, "level: 2")
        .red_opts("guardian", 0, -80, "level: 5")
        .red_opts("guardian", 50, -80, "level: 5")
        .record(&catalog);
    let splits: Vec<_> = rec
        .identities()
        .units
        .iter()
        .filter(|u| {
            matches!(
                u.origin,
                UnitOrigin::Produced {
                    cause: ProductionCause::DeathSplit,
                    ..
                }
            )
        })
        .collect();
    assert_eq!(splits.len(), 2);
    assert!(splits.iter().all(|u| u.level == 2));

    // 2. Parasitic on-death buff summons at rotation 0 and marks child parasitic (no chaining).
    let mut sim = LayoutDraft::new()
        .blue_tech("trooper", &["parasite_bite"])
        .blue_opts("trooper", 5, -30, "level: 3")
        .red_tech("trooper", &["parasite_bite"])
        .red_opts("trooper", 5, -30, "level: 1")
        .sim(&catalog);
    let mut summons = Vec::new();
    for step in 0..200 {
        for ev in sim.step(step).unwrap().events {
            if matches!(ev.payload, EventPayload::UnitCreated { .. })
                && let Some(subj) = ev.subject
                && subj.kind == ObjectKind::Unit
            {
                summons.push(subj.id);
            }
        }
        if sim.naturally_finished() {
            break;
        }
    }
    assert_ne!(summons.len(), 0);
    for id in summons {
        assert!(sim.spawner.parasitic_units.contains(&id));
        assert_eq!(sim.actors[&id].placement.rotation, 0);
    }
}

#[test]
fn gate_production_fixed_level_multi_slot_matching_and_surfacing_owner_cleanup() {
    // 1. GateProduction fixed level < product.max_level spawns at that exact level,
    //    while fixed level >= product.max_level fails closed (36-I).
    let mut fixed_ok = PackDraft::sandbox();
    add_gate_slot(&mut fixed_ok, "lv3_gate", "lv3_gate_tech", 1, 3, 0.5);
    let fixed_cat = fixed_ok.compile();
    let mut sim_lv3 = LayoutDraft::new()
        .blue_tech("guardian", &["lv3_gate_tech"])
        .blue("guardian", 0, -200)
        .red("guardian", 0, -200)
        .sim(&fixed_cat);
    let mut lv3_ids = Vec::new();
    for step in 0..30 {
        for ev in sim_lv3.step(step).unwrap().events {
            if matches!(ev.payload, EventPayload::UnitCreated { .. }) {
                lv3_ids.push(ev.subject.unwrap().id);
            }
        }
    }
    assert_eq!(lv3_ids.len(), 1);
    assert_eq!(sim_lv3.actors[&lv3_ids[0]].placement.level, 3);

    let mut bad = PackDraft::sandbox();
    add_gate_slot(&mut bad, "bad_gate", "bad_gate_tech", 1, 9, 1.0);
    let bad_pack = bad.into_pack();
    assert!(bad_pack.rules.validate().unwrap_err().contains("max_level"));
    let bad_cat = crate::SimulationCatalog::from_pack(&bad_pack).unwrap();
    let bad_yaml = LayoutDraft::new()
        .blue_tech("guardian", &["bad_gate_tech"])
        .blue("guardian", 0, -200)
        .red("guardian", 0, -200)
        .to_yaml();
    let err = prepare(
        bad_cat
            .document
            .parse_layout_yaml(bad_yaml.as_bytes())
            .unwrap(),
        &bad_cat,
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("max_level"), "{err}");

    // 2. Two gate_production extra slots (including two sharing the same unlocking
    //    technology, 36-E) get distinct production source_ids, match their own clocks,
    //    and report strictly ascending MCFR production_lines.
    let mut draft = PackDraft::sandbox();
    add_gate_slot(&mut draft, "slow_gate", "shared_gate_tech", 1, 1, 10.0);
    add_gate_slot(&mut draft, "fast_gate", "shared_gate_tech", 2, 1, 0.5);
    add_burrow_surface_spawn(&mut draft, "1");
    let catalog = draft.compile();

    let mut sim_multi = LayoutDraft::new()
        .blue_tech("guardian", &["shared_gate_tech"])
        .blue("guardian", 0, -200)
        .red("guardian", 0, -200)
        .sim(&catalog);
    let blue = unit_on(&sim_multi, 0);
    for creator in &mut sim_multi.spawner.lines {
        if creator.owner == Some(blue) {
            creator.counter = if creator.interval_ticks == 10 { 9 } else { 0 };
        }
    }
    let lines = sim_multi.production_line_states(blue);
    assert_eq!(lines.len(), 2);
    assert!(lines[0].source_id < lines[1].source_id);
    assert!(!sim_multi.support_gate(blue, SkillSlot::Extra(0)));
    assert!(sim_multi.support_gate(blue, SkillSlot::Extra(1)));

    let mut sim_surf = LayoutDraft::new()
        .blue_tech("brawler", &["surface_spawn"])
        .blue("brawler", 5, -125)
        .red("guardian", 0, -120)
        .sim(&catalog);
    let brawler = unit_on(&sim_surf, 0);
    let emerge_start = sim_surf.actors[&brawler]
        .rules
        .movement_ability
        .as_deref()
        .unwrap()
        .exports
        .resolve_event("emerge_start")
        .unwrap();
    sim_surf.trigger_movement_event_productions(brawler, emerge_start);
    assert!(sim_surf.spawner.has_active_summons());
    sim_surf.actors.get_mut(&brawler).unwrap().life = 0;
    sim_surf.drop_dead_owners_lines();
    assert!(!sim_surf.spawner.has_active_summons());
}
