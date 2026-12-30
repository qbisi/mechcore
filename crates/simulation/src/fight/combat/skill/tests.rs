use super::*;
use crate::test_support::{LayoutDraft, PackDraft, unit_on};
use mechcore_modpack::skills::{SkillSlotSpec, WeaponLayout};

fn configure_grouped_projectile_unit(
    draft: &mut PackDraft,
    attack_point: f64,
    backswing: f64,
    burst_count: u32,
    release_interval: f64,
) {
    draft.rules_mut(|rules| {
        let g = rules.units.get_mut("guardian").unwrap();
        let main = g.skill_slots.get_mut("main").unwrap();
        main.topology.layout = WeaponLayout::Group;
        main.topology.indices = vec![0];
        main.topology.per_skill = Some(1);
        main.topology.fusillade = Some(false);
        main.topology.allow_same_target = Some(true);
        let skill = main.skill.as_mut().unwrap();
        skill.targeting.range = 120.0;
        skill.targeting.attack_half_angle = 360.0;
        skill.cadence.timing.interval = 2.0;
        skill.cadence.timing.interval_offset = 0.0;
        skill.cadence.timing.prepare = 0.0;
        skill.cadence.timing.attack_point = attack_point;
        skill.cadence.timing.backswing = backswing;
        skill.cadence.timing.cooling = 0.0;
        skill.delivery = serde_json::from_str(&format!(
            r#"{{"type":"projectile","speed":300,"count":{burst_count},"release_interval":{release_interval}}}"#
        ))
        .unwrap();
        g.technologies.insert(
            "wing_pod".into(),
            serde_json::from_str(r#"{"supply":200}"#).unwrap(),
        );
        let joined: SkillSlotSpec = serde_json::from_str(
            r#"{
                "order": 10,
                "unlock": {"tech": "wing_pod"},
                "scheduling": {"kind": "join_group", "target_slot": "main"},
                "topology": {
                    "layout": "group",
                    "indices": [1],
                    "per_skill": 1,
                    "fusillade": false,
                    "allow_same_target": true
                },
                "overrides": {"range_offset": 0, "attack_half_angle": 360}
            }"#,
        )
        .unwrap();
        g.skill_slots.insert("wing_pod".into(), joined);
        rules.units.get_mut("sniper").unwrap().max_life = 100_000;
    });
}

#[test]
fn grouped_sibling_supports_attack_point_backswing_and_event_granularity() {
    let mut draft = PackDraft::sandbox();
    configure_grouped_projectile_unit(&mut draft, 0.15, 0.2, 1, 0.0);
    // Track joined sibling attack start, blow commit, and cycle completion distinctly from main.
    draft.behavior_tech(
        "guardian",
        "stage_tracker",
        r#"{
            "initial": "idle",
            "states": {
                "idle": {},
                "started": {},
                "committed": {"overlays": [{"type": "visibility", "visibility": "stealth"}]},
                "completed": {"overlays": [{"type": "visibility", "visibility": "disappear"}]}
            },
            "transitions": [
                {"from": "idle", "on": "on_slot_attack_started", "guard": {"kind": "slot_is", "slot": "wing_pod"}, "to": "started"},
                {"from": "started", "on": "on_slot_blow_committed", "guard": {"kind": "slot_is", "slot": "wing_pod"}, "to": "committed"},
                {"from": "committed", "on": "on_slot_cycle_completed", "guard": {"kind": "slot_is", "slot": "wing_pod"}, "to": "completed"}
            ]
        }"#,
    );
    let catalog = draft.compile();
    let mut sim = LayoutDraft::new()
        .blue_tech("guardian", &["wing_pod", "stage_tracker"])
        .blue("guardian", 0, -50)
        .red("sniper", 0, -50)
        .sim(&catalog);
    let blue = unit_on(&sim, 0);
    let red = unit_on(&sim, 1);
    let main_ref = SkillRef::main(FightActorRef::Unit(blue));
    let order = BTreeMap::from([(1, vec![FightActorRef::Unit(red)])]);

    // Put core & sibling into Attack; sibling starts blow with 3-tick windup + 4-tick backswing.
    sim.skill_mut(main_ref)
        .enter(SkillState::Attack(Blow::Waiting));
    sim.skill_mut(main_ref).sibling_mut(1).lock_target = Some(FightActorRef::Unit(red));
    sim.skill_mut(main_ref)
        .sibling_mut(1)
        .enter(SkillState::Attack(Blow::Waiting));
    sim.skill_mut(main_ref).sibling_mut(1).next_attack_step = 1;

    let mut events = Vec::new();
    // Tick 1: starts windup (pending step = 4, backswing = 4).
    sim.update_group_slots(main_ref, 1, false, 0, &order, &mut events)
        .unwrap();
    assert!(matches!(
        sim.skill(main_ref).sibling(1).state,
        SkillState::Attack(Blow::Before(PendingRelease {
            step: 4,
            backswing_steps: 4,
            ..
        }))
    ));
    assert_eq!(
        sim.skill(main_ref).sibling(1).attack_count,
        ATTACK_COUNT_RESET
    );
    assert_eq!(sim.actors[&blue].visibility, Visibility::Normal);

    // Tick 4: lands projectile, enters Blow::After { finish_step: 8 }, fires blow_committed, NOT cycle_completed.
    sim.update_group_slots(main_ref, 4, false, 0, &order, &mut events)
        .unwrap();
    assert_eq!(sim.skill(main_ref).sibling(1).attack_count, 0);
    assert_eq!(sim.skill(main_ref).sibling(1).perform_count, 0);
    assert!(matches!(
        sim.skill(main_ref).sibling(1).state,
        SkillState::Attack(Blow::After { finish_step: 8 })
    ));
    assert_eq!(sim.actors[&blue].visibility, Visibility::Stealth);
    assert_eq!(sim.projectiles.len(), 1);

    // Tick 8: backswing still finishing; Tick 9: transitions to Waiting, perform_count -> 1, cycle_completed fires.
    sim.update_group_slots(main_ref, 8, false, 0, &order, &mut events)
        .unwrap();
    assert_eq!(sim.skill(main_ref).sibling(1).perform_count, 0);
    assert_eq!(sim.actors[&blue].visibility, Visibility::Stealth);

    sim.update_group_slots(main_ref, 9, false, 0, &order, &mut events)
        .unwrap();
    assert_eq!(sim.skill(main_ref).sibling(1).perform_count, 1);
    assert_eq!(sim.actors[&blue].visibility, Visibility::Disappear);
}

#[test]
fn grouped_sibling_target_death_during_windup_and_emp_pending_completion() {
    let mut draft = PackDraft::sandbox();
    configure_grouped_projectile_unit(&mut draft, 0.15, 0.0, 1, 0.0);
    let catalog = draft.compile();

    // 1. Target dies mid-windup -> blow is rejected before release, attack_count stays reset.
    let mut sim_dead = LayoutDraft::new()
        .blue_tech("guardian", &["wing_pod"])
        .blue("guardian", 0, -50)
        .red("sniper", 0, -50)
        .sim(&catalog);
    let b1 = unit_on(&sim_dead, 0);
    let r1 = unit_on(&sim_dead, 1);
    let main_ref = SkillRef::main(FightActorRef::Unit(b1));
    sim_dead
        .skill_mut(main_ref)
        .sibling_mut(1)
        .enter(SkillState::Attack(Blow::Waiting));
    sim_dead.skill_mut(main_ref).sibling_mut(1).schedule_blow(
        1,
        40,
        (3, 0),
        FightActorRef::Unit(r1),
    );
    sim_dead.actors.get_mut(&r1).unwrap().life = 0;
    let rejected = sim_dead
        .release_member(main_ref, 1, &mut Vec::new())
        .unwrap();
    assert!(rejected);
    assert_eq!(
        sim_dead.skill(main_ref).sibling(1).attack_count,
        ATTACK_COUNT_RESET
    );
    assert_eq!(sim_dead.skill(main_ref).sibling(1).perform_count, 0);
    assert_eq!(sim_dead.projectiles.len(), 0);

    // 2. Tech disabled by EMP mid-windup -> pending blow still lands, then exits attack cleanly.
    let mut sim_emp = LayoutDraft::new()
        .blue_tech("guardian", &["wing_pod"])
        .blue("guardian", 0, -50)
        .red("sniper", 0, -50)
        .sim(&catalog);
    let b2 = unit_on(&sim_emp, 0);
    let r2 = unit_on(&sim_emp, 1);
    let main_ref2 = SkillRef::main(FightActorRef::Unit(b2));
    let order2 = BTreeMap::from([(1, vec![FightActorRef::Unit(r2)])]);
    sim_emp
        .skill_mut(main_ref2)
        .enter(SkillState::Attack(Blow::Waiting));
    sim_emp.skill_mut(main_ref2).sibling_mut(1).lock_target = Some(FightActorRef::Unit(r2));
    sim_emp
        .skill_mut(main_ref2)
        .sibling_mut(1)
        .enter(SkillState::Attack(Blow::Waiting));
    sim_emp.skill_mut(main_ref2).sibling_mut(1).next_attack_step = 1;

    let mut events = Vec::new();
    sim_emp
        .update_group_slots(main_ref2, 1, false, 0, &order2, &mut events)
        .unwrap();
    sim_emp.set_tech_disabled(b2, true).unwrap();
    sim_emp.sync_extra_and_joined_skills_for_emp(b2, true);
    assert!(sim_emp.skill(main_ref2).sibling(1).disabled);

    // Tick 4: pending blow finishes windup and fires projectile despite EMP.
    sim_emp
        .update_group_slots(main_ref2, 4, false, 0, &order2, &mut events)
        .unwrap();
    assert_eq!(sim_emp.projectiles.len(), 1);
    assert_eq!(sim_emp.skill(main_ref2).sibling(1).attack_count, 0);

    // Tick 5: between blows while disabled -> leaves Attack for Idle without starting another blow.
    sim_emp
        .update_group_slots(main_ref2, 5, false, 0, &order2, &mut events)
        .unwrap();
    assert!(matches!(
        sim_emp.skill(main_ref2).sibling(1).state,
        SkillState::Idle { .. }
    ));
}

#[test]
fn grouped_four_shot_burst_increments_attack_count_once_and_staggers_members() {
    let mut draft = PackDraft::sandbox();
    configure_grouped_projectile_unit(&mut draft, 0.1, 0.0, 4, 0.15);
    let catalog = draft.compile();
    let mut sim = LayoutDraft::new()
        .blue_tech("guardian", &["wing_pod"])
        .blue("guardian", 0, -50)
        .red("sniper", 0, -50)
        .sim(&catalog);
    let blue = unit_on(&sim, 0);
    let red = unit_on(&sim, 1);
    let main_ref = SkillRef::main(FightActorRef::Unit(blue));
    let order = BTreeMap::from([(1, vec![FightActorRef::Unit(red)])]);

    // Core starts at tick 1 (attack_point = 2t -> burst at t=3,6,9,12); sibling staggered at tick 4 (burst at t=6,9,12,15).
    sim.skill_mut(main_ref).lock_target = Some(FightActorRef::Unit(red));
    sim.skill_mut(main_ref)
        .enter(SkillState::Attack(Blow::Waiting));
    sim.skill_mut(main_ref)
        .schedule_blow(1, 40, (2, 0), FightActorRef::Unit(red));
    sim.skill_mut(main_ref).sibling_mut(1).lock_target = Some(FightActorRef::Unit(red));
    sim.skill_mut(main_ref)
        .sibling_mut(1)
        .enter(SkillState::Attack(Blow::Waiting));
    sim.skill_mut(main_ref).sibling_mut(1).next_attack_step = 4;

    let mut events = Vec::new();
    for step in 1..=15 {
        if sim
            .skill(main_ref)
            .pending()
            .is_some_and(|p| p.step <= step)
        {
            sim.release_member(main_ref, 0, &mut events).unwrap();
        }
        sim.perform_projectile_burst(main_ref, 0, step, &mut events)
            .unwrap();
        sim.finish_member_attacking(main_ref, 0);
        sim.update_group_slots(main_ref, step, false, 0, &order, &mut events)
            .unwrap();
    }
    assert_eq!(sim.projectiles.len(), 8);
    // Each member fired 4 projectiles in one cycle -> attack_count == 0 (first cycle), perform_count == 1.
    assert_eq!(sim.skill(main_ref).attack_count, 0);
    assert_eq!(sim.skill(main_ref).perform_count, 1);
    assert_eq!(sim.skill(main_ref).sibling(1).attack_count, 0);
    assert_eq!(sim.skill(main_ref).sibling(1).perform_count, 1);
}
