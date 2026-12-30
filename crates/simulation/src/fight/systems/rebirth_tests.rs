use super::*;
use crate::{
    layout::prepare,
    test_support::{LayoutDraft, PackDraft, unit_by_index, unit_on},
};

#[test]
fn in_place_rebirth_holds_battle_revives_once_and_respects_emp() {
    let mut draft = PackDraft::sandbox();
    draft
        .tech_json(
            "guardian",
            "self_rebirth",
            r#"{"supply":100,"effects":[{"type":"rebirth","unit":"guardian","unit_count":1,"count":1,"cost_time":1.0,"rebirthing_time":0.5}]}"#,
        )
        .tech_json(
            "guardian",
            "emp_aura",
            r#"{"supply":100,"effects":[{"type":"buff_trigger","trigger":"on_battle_start","target":"self","buff":{"slug":"test_emp_lock","duration":10,"debuff":true,"disable_technology":true}}]}"#,
        );
    let catalog = draft.compile();

    let mut sim = LayoutDraft::new()
        .blue_tech("guardian", &["self_rebirth"])
        .blue("guardian", 0, -150)
        .red("guardian", 0, -150)
        .sim(&catalog);
    let blue = unit_on(&sim, 0);
    let max_life = sim.actors[&blue].stats.max_life();

    sim.actors.get_mut(&blue).unwrap().life = 0;
    sim.step_rebirths(&[blue]).unwrap();
    assert!(sim.is_rebirthing(blue));
    for _ in 0..25 {
        sim.step_rebirths(&[]).unwrap();
        if sim.actors[&blue].alive() {
            break;
        }
    }
    assert!(sim.actors[&blue].alive() && !sim.is_rebirthing(blue));
    assert_eq!(
        (sim.actors[&blue].life, sim.unit_rebirth_count(blue)),
        (max_life, 1)
    );

    // Second death exceeds count=1.
    sim.actors.get_mut(&blue).unwrap().life = 0;
    sim.step_rebirths(&[blue]).unwrap();
    assert!(!sim.is_rebirthing(blue));

    // EMP suppresses rebirth on death when !emp_immune.
    let mut sim_emp = LayoutDraft::new()
        .blue_tech("guardian", &["self_rebirth", "emp_aura"])
        .blue("guardian", 0, -150)
        .red("guardian", 0, -150)
        .sim(&catalog);
    let blue_emp = unit_on(&sim_emp, 0);
    sim_emp.step(0).unwrap();
    assert!(sim_emp.is_tech_disabled(blue_emp));
    sim_emp.actors.get_mut(&blue_emp).unwrap().life = 0;
    sim_emp.step_rebirths(&[blue_emp]).unwrap();
    assert!(!sim_emp.is_rebirthing(blue_emp));
}

#[test]
fn follow_ally_rebirth_tracks_living_same_type_ally_and_aborts_when_alone() {
    let mut draft = PackDraft::sandbox();
    draft.tech_json(
        "guardian",
        "pilot_rebirth",
        r#"{"supply":100,"effects":[{"type":"rebirth","unit":"guardian","unit_count":1,"count":1,"cost_time":1.0,"rebirthing_time":0.5,"follow":{"interval_x":5,"interval_z":5,"interval_from_center_z":10,"random_offset_range":[5,5,5],"follow_start_offset_range":[5,5,5],"transfer_distance_min":50,"speed_in_transfer":40,"per_r":0.04,"follow_rate":0.04,"follow_rotate_rate":0.1}}]}"#,
    );
    let catalog = draft.compile();

    let mut sim = LayoutDraft::new()
        .blue_tech("guardian", &["pilot_rebirth"])
        .blue("guardian", -30, -150)
        .blue("guardian", 30, -150)
        .red("guardian", 0, -150)
        .sim(&catalog);
    let dead = unit_by_index(&sim, 0, 0);
    sim.actors.get_mut(&dead).unwrap().life = 0;
    sim.step_rebirths(&[dead]).unwrap();
    assert!(!sim.is_rebirthing(dead) && sim.rebirth_states().len() == 1);
    for _ in 0..25 {
        sim.step_rebirths(&[]).unwrap();
        if sim.actors[&dead].alive() {
            break;
        }
    }
    assert!(sim.actors[&dead].alive() && sim.unit_rebirth_count(dead) == 1);

    let mut solo = LayoutDraft::new()
        .blue_tech("guardian", &["pilot_rebirth"])
        .blue("guardian", 0, -150)
        .red("guardian", 0, -150)
        .sim(&catalog);
    let solo_id = unit_on(&solo, 0);
    solo.actors.get_mut(&solo_id).unwrap().life = 0;
    solo.step_rebirths(&[solo_id]).unwrap();
    assert!(!solo.actors[&solo_id].alive());
    assert_eq!(solo.rebirth_states(), [] as [RebirthState; 0]);
}

#[test]
fn rebirth_sort_follow_point_extension_and_short_cost_time_refusal() {
    let mut equidistant: Vec<(u64, i64)> = (1..=24).map(|id| (id, 100 << 32)).collect();
    list_sort(&mut equidistant, |left, right| {
        if fpoint_greater_than(left.1.saturating_sub(right.1), 0) {
            1
        } else {
            -1
        }
    });
    assert_eq!(equidistant.len(), 24);

    let mut manager = Manager {
        target: 1,
        source: None,
        points: nearest_points(None),
        tasks: (2..=56).collect(),
    };
    assert_eq!(manager.points.len(), 50);
    ensure_follow_points(&mut manager);
    assert_eq!(manager.points.len(), 55);

    let mut draft = PackDraft::sandbox();
    draft.tech_json(
        "guardian",
        "instant_rebirth",
        r#"{"supply":100,"effects":[{"type":"rebirth","unit":"guardian","unit_count":1,"count":1,"cost_time":0.05,"rebirthing_time":0.0}]}"#,
    );
    let catalog = draft.compile();
    let bad_yaml = LayoutDraft::new()
        .blue_tech("guardian", &["instant_rebirth"])
        .blue("guardian", 0, -150)
        .red("guardian", 0, -150)
        .to_yaml();
    let err = prepare(
        catalog
            .document
            .parse_layout_yaml(bad_yaml.as_bytes())
            .unwrap(),
        &catalog,
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("at least 2 logic ticks"), "{err}");
}
