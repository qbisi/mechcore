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
        skill.range = 120.0;
        skill.attack_half_angle = 360.0;
        skill.timing.interval = 2.0;
        skill.timing.interval_offset = 0.0;
        skill.timing.prepare = 0.0;
        skill.timing.attack_point = attack_point;
        skill.timing.backswing = backswing;
        skill.timing.cooling = 0.0;
        skill.delivery = mechcore_modpack::testing::decode_rule(&format!(
            r#"{{"type":"projectile","speed":300,"count":{burst_count},"release_interval":{release_interval}}}"#
        ))
        .unwrap();
        g.technologies.insert(
            "wing_pod".into(),
            mechcore_modpack::testing::decode_rule(r#"{"supply":200}"#).unwrap(),
        );
        let joined: SkillSlotSpec = mechcore_modpack::testing::decode_rule(
            r#"{
                "order": 10,
                "unlock": {"tech": "wing_pod"},
                "scheduling": "join_group",
                "mounts": {
                    "layout": "group",
                    "indices": [1],
                    "per_skill": 1,
                    "fusillade": false,
                    "allow_same_target": true
                },
                "range": {"main_plus": 0},
                "attack_half_angle": 360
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

#[test]
fn alternating_group_handoff_around_main_target_and_mcfr_slot_order() {
    let mut draft = PackDraft::sandbox();
    draft.rules_mut(|rules| {
        let g = rules.units.get_mut("guardian").unwrap();
        let main = g.skill_slots.get_mut("main").unwrap();
        main.topology.layout = WeaponLayout::Single;
        main.topology.indices = vec![0];
        main.skill.as_mut().unwrap().range = 140.0;
        g.technologies.insert(
            "offhand".into(),
            mechcore_modpack::testing::decode_rule(r#"{"supply":200}"#).unwrap(),
        );
        g.technologies.insert(
            "early_aux".into(),
            mechcore_modpack::testing::decode_rule(r#"{"supply":100}"#).unwrap(),
        );
        let early: SkillSlotSpec = mechcore_modpack::testing::decode_rule(
            r#"{
                "order": 10,
                "unlock": {"tech": "early_aux"},
                "scheduling": "independent",
                "mounts": [1],
                "targets": "ground",
                "range": 50,
                "attack_half_angle": 360,
                "timing": {"interval": 2.0},
                "delivery": "instant",
                "damage": 50
            }"#,
        )
        .unwrap();
        let offhand: SkillSlotSpec = mechcore_modpack::testing::decode_rule(
            r#"{
                "order": 20,
                "unlock": {"tech": "offhand"},
                "scheduling": "join_group",
                "mounts": [2],
                "group": {
                    "firing": {"kind": "alternating", "fire_delay": 0.2},
                    "targeting": {"kind": "around_main_target", "search_range": 40}
                },
                "attack_half_angle": 360
            }"#,
        )
        .unwrap();
        g.skill_slots.insert("early_aux".into(), early);
        g.skill_slots.insert("offhand".into(), offhand);
        rules.units.get_mut("sniper").unwrap().max_life = 50_000;
    });
    let catalog = draft.compile();
    let mut sim = LayoutDraft::new()
        .blue_tech("guardian", &["early_aux", "offhand"])
        .blue("guardian", 0, -60)
        .red("sniper", 0, -20)
        .red("sniper", 30, -20)
        .sim(&catalog);
    let blue = unit_on(&sim, 0);
    let red_ids: Vec<u64> = sim
        .actors
        .iter()
        .filter(|(_, a)| a.placement.team == 1)
        .map(|(&id, _)| id)
        .collect();
    let (red_a, red_b) = (red_ids[0], red_ids[1]);
    let main_ref = SkillRef::main(FightActorRef::Unit(blue));

    // MCFR flat slot ordering follows ascending declaration order: main(0), early_aux(10), offhand(20).
    let skills = &sim.actors[&blue].skills;
    assert_eq!(skills.flat_slot_of(SkillSlot::Main, 0), 0);
    assert_eq!(skills.flat_slot_of(SkillSlot::Extra(0), 0), 1);
    assert_eq!(skills.flat_slot_of(SkillSlot::Main, 1), 2);
    assert_eq!(
        sim.flat_slot_identity(blue, 2),
        Some(("offhand", SkillSlot::Main, 1))
    );

    // Turn handoff: initially core's turn; after handoff, secondary waits 4 ticks (0.2s) then may fire.
    assert!(sim.can_fire_by_take_turns(main_ref, 0));
    assert!(!sim.can_fire_by_take_turns(main_ref, 1));
    sim.handoff_alternating_turn(main_ref, 0);
    assert!(!sim.can_fire_by_take_turns(main_ref, 0));
    assert!(!sim.can_fire_by_take_turns(main_ref, 1));
    for _ in 0..4 {
        sim.tick_alternating_fire_delay(main_ref);
    }
    assert!(sim.can_fire_by_take_turns(main_ref, 1));

    // AroundMainTarget selects distinct red_b within 40m of red_a; when red_a dies, core inherits red_b.
    let order = BTreeMap::from([(
        1,
        vec![FightActorRef::Unit(red_a), FightActorRef::Unit(red_b)],
    )]);
    sim.skill_mut(main_ref)
        .write_lock(Some(FightActorRef::Unit(red_a)));
    assert!(sim.search_alternating_lock(main_ref, &order).unwrap());
    assert_eq!(
        sim.skill(main_ref).sibling(1).lock_target,
        Some(FightActorRef::Unit(red_b))
    );
    sim.actors.get_mut(&red_a).unwrap().life = 0;
    assert_eq!(
        sim.alternating_lock_for_main(main_ref),
        Some(FightActorRef::Unit(red_b))
    );
}

#[test]
fn alternating_main_group_prepares_tick_start_search_unlike_multi_target_group() {
    let mut draft = PackDraft::sandbox();
    draft.rules_mut(|rules| {
        let g = rules.units.get_mut("guardian").unwrap();
        let main = g.skill_slots.get_mut("main").unwrap();
        main.topology.layout = WeaponLayout::Single;
        main.topology.indices = vec![0];
        main.skill.as_mut().unwrap().range = 140.0;
        g.technologies.insert(
            "offhand".into(),
            mechcore_modpack::testing::decode_rule(r#"{"supply":200}"#).unwrap(),
        );
        let offhand: SkillSlotSpec = mechcore_modpack::testing::decode_rule(
            r#"{
                "order": 20,
                "unlock": {"tech": "offhand"},
                "scheduling": "join_group",
                "mounts": [1],
                "group": {
                    "firing": {"kind": "alternating", "fire_delay": 0.2},
                    "targeting": {"kind": "around_main_target", "search_range": 40}
                },
                "attack_half_angle": 360
            }"#,
        )
        .unwrap();
        g.skill_slots.insert("offhand".into(), offhand);

        let r = rules.units.get_mut("sniper").unwrap();
        let r_main = r.skill_slots.get_mut("main").unwrap();
        r_main.topology.layout = WeaponLayout::Group;
        r_main.topology.indices = vec![0, 1];
        r_main.topology.per_skill = Some(1);
        r_main.topology.fusillade = Some(false);
        r_main.topology.allow_same_target = Some(true);
    });
    let catalog = draft.compile();
    let mut sim = LayoutDraft::new()
        .blue_tech("guardian", &["offhand"])
        .blue("guardian", 0, -60)
        .blue("sniper", -40, -60)
        .red("brawler", 5, -25)
        .sim(&catalog);
    let alt_id = sim
        .actors
        .values()
        .find(|a| a.rules.type_name == "guardian")
        .unwrap()
        .placement
        .unit_id;
    let multi_id = sim
        .actors
        .values()
        .find(|a| a.rules.type_name == "sniper")
        .unwrap()
        .placement
        .unit_id;

    assert!(sim.actors[&alt_id].skills.main.is_alternating());
    assert_eq!(sim.actors[&alt_id].skills.main.group_size(), 2);
    assert!(sim.actors[&multi_id].skills.main.is_multi_target_group());
    assert_eq!(sim.actors[&multi_id].skills.main.group_size(), 2);

    sim.step_now = 1;
    sim.actors.get_mut(&alt_id).unwrap().skills.main.lock_target = None;
    sim.actors
        .get_mut(&multi_id)
        .unwrap()
        .skills
        .main
        .lock_target = None;
    sim.refresh_target_query_snapshot();

    assert!(sim.prepared_at_tick_start(SkillRef::main(FightActorRef::Unit(alt_id))));
    assert!(!sim.actors[&alt_id].skills.main.sibling(1).search_prepared);
    assert!(!sim.prepared_at_tick_start(SkillRef::main(FightActorRef::Unit(multi_id))));
}

#[test]
fn transient_preemptive_composes_base_checks_with_fsm_and_respects_permanent_takeover() {
    let mut draft = PackDraft::sandbox();
    draft.rules_mut(|rules| {
        let g = rules.units.get_mut("guardian").unwrap();
        for (name, json) in [
            (
                "tp_a",
                r#"{"order":10,"unlock":{"tech":"tp_a"},"scheduling":"transient_preemptive","mounts":[0],"targets":"ground","range":120,"attack_half_angle":360,"timing":{"interval":1.0,"attack_point":0.1},"delivery":"instant","damage":50}"#,
            ),
            (
                "tp_b",
                r#"{"order":20,"unlock":{"tech":"tp_b"},"scheduling":"transient_preemptive","mounts":[0],"targets":"ground","range":120,"attack_half_angle":360,"timing":{"interval":1.0,"attack_point":0.1},"delivery":"instant","damage":50}"#,
            ),
        ] {
            g.skill_slots
                .insert(name.into(), mechcore_modpack::testing::decode_rule(json).unwrap());
        }
        g.technologies.insert(
            "tp_b".into(),
            mechcore_modpack::testing::decode_rule(r#"{"supply":100}"#).unwrap(),
        );
    });
    // FSM unconditionally authorizes tp_a whenever asked, so base preemption checks must still gate it.
    draft.behavior_tech(
        "guardian",
        "tp_a",
        r#"{"initial":"r","states":{"r":{}},"transitions":[{"from":"r","on":"on_slot_start_check","guard":{"kind":"slot_is","slot":"tp_a"},"actions":[{"kind":"authorize_slot_start"}],"to":"r"}]}"#,
    );
    let catalog = draft.compile();
    let mut sim = LayoutDraft::new()
        .blue_tech("guardian", &["tp_a", "tp_b"])
        .blue("guardian", 0, -60)
        .red("sniper", 0, -20)
        .sim(&catalog);
    let blue = unit_on(&sim, 0);
    let red = unit_on(&sim, 1);
    let owner = FightActorRef::Unit(blue);
    let main_ref = SkillRef::main(owner);
    let tp_a = SkillRef::extra(owner, 0);
    let tp_b = SkillRef::extra(owner, 1);
    sim.skill_mut(tp_a).lock_target = Some(FightActorRef::Unit(red));
    sim.skill_mut(tp_b).lock_target = Some(FightActorRef::Unit(red));

    // 1. Main busy in Prepare -> even though FSM approves tp_a, may_start_attack returns false.
    sim.skill_mut(main_ref)
        .enter(SkillState::Prepare { finish_step: 10 });
    assert!(!sim.may_start_attack(tp_a).unwrap());

    // 2. Main idle -> tp_a passes both base preemption and FSM approval.
    sim.skill_mut(main_ref)
        .enter(SkillState::Idle { ready_step: None });
    assert!(sim.may_start_attack(tp_a).unwrap());

    // 3. Another transient holder (tp_b) holds main -> tp_a is blocked.
    assert!(
        sim.actors
            .get_mut(&blue)
            .unwrap()
            .skills
            .try_preempt(PreemptionHolder::Extra(1), PreemptionKind::Transient)
    );
    assert!(!sim.may_start_attack(tp_a).unwrap());

    // 4. Permanent takeover by tp_a supersedes tp_b; old holder releasing cannot unlock main.
    assert!(
        sim.actors
            .get_mut(&blue)
            .unwrap()
            .skills
            .try_preempt(PreemptionHolder::Extra(0), PreemptionKind::Permanent)
    );
    sim.preemptive_enters_idle(blue, 1);
    assert_eq!(sim.skill(main_ref).state, SkillState::Lock);
    assert!(sim.actors[&blue].skills.has_permanent_preemption());
}

fn build_multiplier_projectile_catalog(
    burst_count: u32,
    release_interval: f64,
    speed: f64,
) -> crate::SimulationCatalog {
    let mut draft = PackDraft::sandbox();
    draft.rules_mut(|rules| {
        let g = rules.units.get_mut("guardian").unwrap();
        let skill = g.skill_slots.get_mut("main").unwrap().skill.as_mut().unwrap();
        skill.range = 150.0;
        skill.attack_half_angle = 360.0;
        skill.timing.interval = 0.5;
        skill.timing.prepare = 0.0;
        skill.timing.attack_point = 0.0;
        skill.timing.backswing = 0.0;
        skill.timing.cooling = 0.0;
        skill.damage_multipliers = vec![0.5, 2.0];
        skill.splash_radius = 0.0;
        skill.delivery = mechcore_modpack::testing::decode_rule(&format!(
            r#"{{"type":"projectile","speed":{speed},"count":{burst_count},"release_interval":{release_interval}}}"#
        ))
        .unwrap();
        skill.on_hit =
            mechcore_modpack::testing::decode_rule(r#"[{"type":"damage","amount":{"kind":"flat","value":1000}}]"#)
                .unwrap();
        rules.units.get_mut("sniper").unwrap().max_life = 50_000;
    });
    draft.compile()
}

fn release_two_shots(sim: &mut Simulation, blue: u64, red: u64, events: &mut Vec<Event>) {
    let main_ref = SkillRef::main(FightActorRef::Unit(blue));
    sim.skill_mut(main_ref).lock_target = Some(FightActorRef::Unit(red));
    for step in [1u64, 2u64] {
        sim.skill_mut(main_ref)
            .enter(SkillState::Attack(Blow::Waiting));
        sim.skill_mut(main_ref)
            .schedule_blow(step, 10, (0, 0), FightActorRef::Unit(red));
        sim.release_member(main_ref, 0, events).unwrap();
    }
}

#[test]
fn damage_multipliers_capture_attack_index_across_flight_reset_buff_and_shield() {
    use crate::data::{Correction, Entry, Index};

    let catalog = build_multiplier_projectile_catalog(1, 0.0, 20.0);
    let mut sim = LayoutDraft::new()
        .blue("guardian", 0, -60)
        .red("sniper", 0, -60)
        .sim(&catalog);
    let (blue, red) = (unit_on(&sim, 0), unit_on(&sim, 1));
    let main_ref = SkillRef::main(FightActorRef::Unit(blue));
    let mut events = Vec::new();

    release_two_shots(&mut sim, blue, red, &mut events);
    assert_eq!(sim.projectiles.len(), 2);

    // Reset lock & apply +100% damage buff while both projectiles are in flight.
    sim.skill_mut(main_ref).write_lock(None);
    sim.skill_mut(main_ref).attack_count = ATTACK_COUNT_RESET;
    let buff_entry = Entry {
        index: Index::AttackDamage,
        source: "test_buff".into(),
        correction: Correction::Rate {
            add: 1_i64 << 32,
            reduce: 0,
        },
    };
    {
        let actor = sim.actors.get_mut(&blue).unwrap();
        actor
            .stats
            .overlays
            .channel(crate::data::Channel::Buff)
            .write(buff_entry);
        actor.stats.refresh(&actor.rules).unwrap();
    }

    // Shot 0 hits with captured attack_index 0 (0.5x) and current buffed base 2000 -> 1000 damage.
    let p0 = sim.projectiles.remove(0);
    let hp_before = sim.actors[&red].life;
    sim.impact(&p0, &mut events).unwrap();
    assert_eq!(hp_before - sim.actors[&red].life, 1000);

    // Expire blue's buff, then let shot 1 hit with captured attack_index 1 (2.0x) on unbuffed 1000 -> 2000 damage.
    {
        let actor = sim.actors.get_mut(&blue).unwrap();
        actor
            .stats
            .overlays
            .channel(crate::data::Channel::Buff)
            .remove(buff_entry);
        actor.stats.refresh(&actor.rules).unwrap();
    }
    let p1 = sim.projectiles.remove(0);
    let hp_before_p1 = sim.actors[&red].life;
    sim.impact(&p1, &mut events).unwrap();
    assert_eq!(hp_before_p1 - sim.actors[&red].life, 2000);

    // Shield absorption uses captured attack_index (shot 0 -> 500, shot 1 -> 2000) even after lock reset.
    let mut ssim = LayoutDraft::new()
        .blue("guardian", 0, -60)
        .red("sniper", 0, -80)
        .red_contraption("{name: shield, index: 0, position: {x: 0, y: -80}}")
        .sim(&catalog);
    let (s_blue, s_red) = (unit_on(&ssim, 0), unit_on(&ssim, 1));
    release_two_shots(&mut ssim, s_blue, s_red, &mut events);
    ssim.skill_mut(SkillRef::main(FightActorRef::Unit(s_blue)))
        .attack_count = ATTACK_COUNT_RESET;
    let mut sp0 = ssim.projectiles.remove(0);
    let mut sp1 = ssim.projectiles.remove(0);
    for sp in [&mut sp0, &mut sp1] {
        sp.x_q32 = sp.cached_target_x_q32;
        sp.y_q32 = sp.cached_target_y_q32;
        sp.z_q32 = sp.cached_target_z_q32;
    }
    let before = ssim.shields.snapshots()[0].energy.current;
    assert!(
        ssim.try_absorb_projectile_on_arrival(&sp0, 0, &mut events)
            .unwrap()
    );
    let after0 = ssim.shields.snapshots()[0].energy.current;
    assert_eq!(before - after0, 500);
    assert!(
        ssim.try_absorb_projectile_on_arrival(&sp1, 0, &mut events)
            .unwrap()
    );
    assert_eq!(after0 - ssim.shields.snapshots()[0].energy.current, 2000);
}

#[test]
fn damage_multipliers_burst_projectiles_share_attack_index_per_cycle() {
    let burst_catalog = build_multiplier_projectile_catalog(4, 0.1, 300.0);
    let mut bsim = LayoutDraft::new()
        .blue("guardian", 0, -60)
        .red("sniper", 0, -60)
        .sim(&burst_catalog);
    let (b_blue, b_red) = (unit_on(&bsim, 0), unit_on(&bsim, 1));
    let b_main = SkillRef::main(FightActorRef::Unit(b_blue));
    let mut events = Vec::new();
    bsim.skill_mut(b_main).lock_target = Some(FightActorRef::Unit(b_red));
    for (cycle_idx, start_step) in [(0usize, 1u64), (1usize, 10u64)] {
        bsim.skill_mut(b_main)
            .enter(SkillState::Attack(Blow::Waiting));
        bsim.skill_mut(b_main)
            .schedule_blow(start_step, 10, (0, 0), FightActorRef::Unit(b_red));
        bsim.release_member(b_main, 0, &mut events).unwrap();
        for s in start_step..=(start_step + 6) {
            bsim.perform_projectile_burst(b_main, 0, s, &mut events)
                .unwrap();
        }
        assert_eq!(bsim.projectiles.len(), 4);
        let expected_dmg = if cycle_idx == 0 { 500 } else { 2000 };
        for p in std::mem::take(&mut bsim.projectiles) {
            let hp = bsim.actors[&b_red].life;
            bsim.impact(&p, &mut events).unwrap();
            assert_eq!(hp - bsim.actors[&b_red].life, expected_dmg);
        }
    }
}

fn magazine_turret_catalog() -> crate::SimulationCatalog {
    let mut draft = PackDraft::sandbox();
    draft.rules_mut(|rules| {
        rules.behaviors.insert(
            "magazine_reload".into(),
            mechcore_modpack::testing::decode_rule(
                r#"{"kind":"skill","params":{"capacity":"integer","reload":"seconds"},"initial":"ready","states":{"ready":{"on_enter":[{"kind":"set_counter","value":{"param":"capacity"}}]},"reloading":{}},"transitions":[{"from":"ready","on":"on_slot_blow_committed","guard":{"kind":"slot_is","slot":"main"},"actions":[{"kind":"add_counter","by":-1}],"to":"ready"},{"from":"ready","on":"on_slot_pre_update","guard":{"kind":"all","guards":[{"kind":"slot_is","slot":"main"},{"kind":"counter","op":"le","value":0}]},"actions":[{"kind":"set_counter_steps","duration":{"param":"reload"}},{"kind":"begin_slot_reload","slot":"main"}],"to":"reloading"},{"from":"reloading","on":"on_slot_pre_update","guard":{"kind":"all","guards":[{"kind":"slot_is","slot":"main"},{"kind":"not","guard":{"kind":"slot_reloading"}}]},"actions":[{"kind":"set_counter_steps","duration":{"param":"reload"}},{"kind":"begin_slot_reload","slot":"main"}],"to":"reloading"},{"from":"reloading","on":"on_slot_pre_update","guard":{"kind":"all","guards":[{"kind":"slot_is","slot":"main"},{"kind":"counter","op":"le","value":1}]},"actions":[{"kind":"finish_slot_reload","slot":"main"}],"to":"ready"},{"from":"reloading","on":"on_slot_pre_update","guard":{"kind":"slot_is","slot":"main"},"actions":[{"kind":"add_counter","by":-1}],"to":"reloading"}]}"#,
            )
            .unwrap(),
        );
        rules.structures.insert(
            "sentry_turret".into(),
            mechcore_modpack::testing::decode_rule(
                r#"{"kind":"fortification","footprint":{"width":20,"depth":20},"segment_offsets":[0],"recovers":100,"max_life":3650,"rotate_speed":120,"exp":0,"collider_priority":10,"radius":12,"enable_search_target":true,"main_weapon":{"mounts":{"layout":"standalone","indices":[0],"per_skill":1},"targets":"ground","range":115,"attack_half_angle":20,"timing":{"interval":0.3},"delivery":{"type":"projectile","speed":400},"damage":80},"behaviors":[{"template":"magazine_reload","params":{"capacity":2,"reload":0.5}}]}"#,
            )
            .unwrap(),
        );
    });
    draft.compile()
}

#[test]
fn interrupted_magazine_reload_restarts_countdown_on_target_team_change() {
    let catalog = magazine_turret_catalog();
    let mut sim = LayoutDraft::new()
        .blue("sniper", -140, -250)
        .blue_construction("{name: sentry_turret, index: 0, position: {x: 0, y: -60}}")
        .red("sniper", 0, -20)
        .red("sniper", 20, -20)
        .sim(&catalog);
    let turret_id = *sim.constructions.active.keys().next().unwrap();
    let skill_ref = SkillRef::main(FightActorRef::Building(turret_id));
    let mut red_ids: Vec<u64> = sim
        .actors
        .iter()
        .filter(|(_, a)| a.placement.team == 1)
        .map(|(&id, _)| id)
        .collect();
    red_ids.sort_unstable();
    let (turned_id, other_id) = (red_ids[0], red_ids[1]);

    // Exhaust 2-round magazine while locked on `turned_id`, then enter 10-tick (0.5s) reload at tick 10.
    sim.skill_mut(skill_ref)
        .write_lock(Some(FightActorRef::Unit(turned_id)));
    sim.on_construction_slot_blow_committed(turret_id);
    sim.on_construction_slot_blow_committed(turret_id);
    let order = sim.target_search_order();
    for step in 10..15 {
        assert!(
            sim.update_skill(skill_ref, step, &order, &mut Vec::new())
                .unwrap()
                .is_none()
        );
        assert_eq!(sim.skill(skill_ref).state, SkillState::Reloading);
    }

    // Target turns blue at tick 15: `lock_changed_team` drops the lock and exits `Reloading` to `Idle`.
    sim.change_team(turned_id, (0, &[]), 15, &mut Vec::new())
        .unwrap();
    assert_eq!(sim.skill(skill_ref).lock_target, None);
    assert_eq!(
        sim.skill(skill_ref).state,
        SkillState::Idle { ready_step: None }
    );

    // Tick 15 pre-update detects `!slot_reloading` and restarts the full 10-tick reload (15..=25)
    // without locking `other_id` prematurely.
    let order = sim.target_search_order();
    for step in 15..25 {
        assert!(
            sim.update_skill(skill_ref, step, &order, &mut Vec::new())
                .unwrap()
                .is_none()
        );
        assert_eq!(sim.skill(skill_ref).state, SkillState::Reloading);
        assert_eq!(sim.skill(skill_ref).lock_target, None);
    }
    assert_eq!(sim.constructions.active[&turret_id].behaviors[0].counter, 1);

    // Interrupting on the final reload tick (counter == 1) also restarts rather than finishing early.
    sim.skill_mut(skill_ref)
        .enter(SkillState::Idle { ready_step: None });
    for step in 25..=35 {
        assert!(
            sim.update_skill(skill_ref, step, &order, &mut Vec::new())
                .unwrap()
                .is_none()
        );
    }
    assert_eq!(sim.constructions.active[&turret_id].behaviors[0].counter, 2);
    assert_eq!(
        sim.skill(skill_ref).state,
        SkillState::Idle { ready_step: None }
    );
    assert_eq!(sim.skill(skill_ref).lock_target, None);

    assert!(
        sim.update_skill(skill_ref, 36, &order, &mut Vec::new())
            .unwrap()
            .is_some()
    );
    assert_eq!(
        sim.skill(skill_ref).lock_target,
        Some(FightActorRef::Unit(other_id))
    );
}
