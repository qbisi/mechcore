use super::*;

#[test]
fn grouped_bodyless_selector_scores_the_root_rotation() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    // A Wraith's weapons turn on their own but carry no transform, so its
    // search scores from the root: facing 2.68°, the unit at 3 m to the
    // right is nearer the line than the one 8 m to the left, which its
    // first weapon, turned to 358.9°, would have chosen.
    let config = SimulationConfig::load().unwrap();
    let layout = CompiledLayout::of_units(
        1,
        vec![
            placement(0, "wraith", 0, 0, 0),
            test_placement(1, 0, -8, 94),
            test_placement(1, 1, 3, 96),
        ],
    );
    let mut simulation = raw_test_simulation(&layout, &config, 7);
    set_actor_position(simulation.actors.get_mut(&1).unwrap(), 298, -64_312);
    set_actor_position(simulation.actors.get_mut(&2).unwrap(), -8_193, 29_690);
    set_actor_position(simulation.actors.get_mut(&3).unwrap(), 3_679, 31_889);
    let source = simulation.actors.get_mut(&1).unwrap();
    source.set_body_rotation(mdeg_to_degrees_q32(2_680));
    source.set_weapon_rotation(mdeg_to_degrees_q32(358_902));

    simulation.refresh_target_query_snapshot();

    assert_eq!(simulation.select_normal_unit_target(1).unwrap(), Some(3));
}

#[test]
fn grouped_skills_prime_one_attack_interval_sample_per_child() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let config = SimulationConfig::load().unwrap();
    let layout = CompiledLayout::of_units(
        1,
        vec![
            placement(0, "wraith", 0, 0, 0),
            placement(1, "wraith", 0, 0, 100),
        ],
    );
    let mut simulation =
        Simulation::new(&layout, &config.units, &config.towers, &config.maps, 7).unwrap();

    let blue = simulation.team_random.get_mut(&0).unwrap();
    assert_eq!([blue.next_in_range(4), blue.next_in_range(4)], [-1, -2]);
    let red = simulation.team_random.get_mut(&1).unwrap();
    assert_eq!([red.next_in_range(4), red.next_in_range(4)], [-2, -3]);
}

#[test]
fn grouped_child_range_is_parent_range_plus_ten_metres() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let config = SimulationConfig::load().unwrap();
    let layout = CompiledLayout::of_units(
        1,
        vec![placement(0, "wraith", 0, 0, 0), test_placement(1, 0, 0, 80)],
    );
    let mut sim = raw_test_simulation(&layout, &config, 7);
    set_actor_position(sim.actors.get_mut(&1).unwrap(), 0, 0);
    let radii = sim.actors[&1].rules.collision_radius() + sim.actors[&2].rules.collision_radius();
    set_actor_position(sim.actors.get_mut(&2).unwrap(), 0, radii + 70_000);
    assert!(!sim.slot_target_in_attack_range(
        SkillRef::main(FightActorRef::Unit(1)),
        Some(0),
        unit_target(2)
    ));
    assert!(sim.slot_target_in_attack_range(
        SkillRef::main(FightActorRef::Unit(1)),
        Some(1),
        unit_target(2)
    ));
    set_actor_position(sim.actors.get_mut(&2).unwrap(), 0, radii + 70_100);
    assert!(!sim.slot_target_in_attack_range(
        SkillRef::main(FightActorRef::Unit(1)),
        Some(1),
        unit_target(2)
    ));
}

/// A Wraith's sibling slot, to set up and read in place.
fn slot(sim: &mut Simulation, slot: usize) -> &mut Skill {
    sim.actors
        .get_mut(&1)
        .unwrap()
        .skills
        .main
        .sibling_mut(slot)
}

/// An attacking sibling gives up a unit it shares when every other sharer but
/// the core has struck more blows, its search timer is up, and a search
/// finds a unit no slot holds; a unit it holds alone, a group with a slot
/// holding nothing, a sharer with as few blows, and a search that finds
/// only held units all keep it.
#[test]
fn an_attacking_sibling_gives_up_a_shared_unit_by_its_blows() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let config = SimulationConfig::load().unwrap();
    let layout = CompiledLayout::of_units(
        1,
        vec![
            placement(0, "wraith", 0, 0, 0),
            test_placement(1, 0, 0, 30),
            test_placement(1, 1, 0, 40),
            test_placement(1, 2, 0, 50),
            test_placement(1, 3, 10, 45),
        ],
    );
    let mut sim = raw_test_simulation(&layout, &config, 7);
    let skill = &mut sim.actors.get_mut(&1).unwrap().skills.main;
    skill.lock_target = Some(unit_target(2));
    for (slot, unit) in [(1, 2), (2, 3), (3, 4)] {
        skill.sibling_mut(slot).lock_target = Some(unit_target(unit));
    }
    skill.sibling_mut(1).search_target_time = 1;
    sim.refresh_target_query_snapshot();
    let order = sim.target_search_order();

    assert!(
        !sim.sibling_yields(SkillRef::main(FightActorRef::Unit(1)), 1, &order)
            .unwrap(),
        "timer not up"
    );
    slot(&mut sim, 1).search_target_time = 0;
    assert!(
        sim.sibling_yields(SkillRef::main(FightActorRef::Unit(1)), 1, &order)
            .unwrap(),
        "shared with the core"
    );
    assert_eq!(slot(&mut sim, 1).search_target_time, 10);

    slot(&mut sim, 1).search_target_time = 0;
    assert!(
        !sim.sibling_yields(SkillRef::main(FightActorRef::Unit(1)), 2, &order)
            .unwrap(),
        "held alone"
    );

    slot(&mut sim, 1).attack_count = 0;
    slot(&mut sim, 2).lock_target = Some(unit_target(2));
    assert!(
        !sim.sibling_yields(SkillRef::main(FightActorRef::Unit(1)), 1, &order)
            .unwrap(),
        "a sharer with fewer blows"
    );
    slot(&mut sim, 2).attack_count = 0;
    assert!(
        !sim.sibling_yields(SkillRef::main(FightActorRef::Unit(1)), 1, &order)
            .unwrap(),
        "a sharer with as many"
    );
    slot(&mut sim, 2).attack_count = 1;
    assert!(
        sim.sibling_yields(SkillRef::main(FightActorRef::Unit(1)), 1, &order)
            .unwrap(),
        "every sharer has more"
    );

    slot(&mut sim, 1).search_target_time = 0;
    for unit in [3, 5] {
        sim.actors.get_mut(&unit).unwrap().life = 0;
    }
    assert!(
        !sim.sibling_yields(SkillRef::main(FightActorRef::Unit(1)), 1, &order)
            .unwrap(),
        "nothing unheld to find"
    );
    slot(&mut sim, 3).lock_target = None;
    assert!(
        !sim.sibling_yields(SkillRef::main(FightActorRef::Unit(1)), 1, &order)
            .unwrap(),
        "a slot holds nothing"
    );
}
