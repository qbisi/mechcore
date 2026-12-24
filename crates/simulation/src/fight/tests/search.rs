use super::*;

#[test]
fn target_quadtree_twentieth_insert_reverses_old_child_ordinals() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let positions = [
        (-100 * Q32_ONE, -100 * Q32_ONE),
        (100 * Q32_ONE, -100 * Q32_ONE),
        (-100 * Q32_ONE, 100 * Q32_ONE),
        (100 * Q32_ONE, 100 * Q32_ONE),
    ];
    let mut tree = TargetActorQuadtree::new();
    for id in 1..=19 {
        let (x, z) = positions[(usize::try_from(id).unwrap() - 1) % 4];
        tree.insert(unit_target(id), x, z, 0);
    }
    assert!(tree.root.children.is_none());
    tree.insert(unit_target(20), positions[3].0, positions[3].1, 0);

    let children = tree.root.children.as_ref().unwrap();
    assert_eq!(
        children[0].elements,
        [17, 13, 9, 5, 1].map(unit_target).to_vec()
    );
    assert_eq!(
        children[1].elements,
        [18, 14, 10, 6, 2].map(unit_target).to_vec()
    );
    assert_eq!(
        children[2].elements,
        [19, 15, 11, 7, 3].map(unit_target).to_vec()
    );
    assert_eq!(
        children[3].elements,
        [16, 12, 8, 4, 20].map(unit_target).to_vec()
    );
}

#[test]
fn target_quadtree_queries_parent_straddlers_before_children() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let mut tree = TargetActorQuadtree::new();
    tree.insert(unit_target(1), 0, 0, 1_000);
    for id in 2..=20 {
        tree.insert(unit_target(id), -100 * Q32_ONE, -100 * Q32_ONE, 0);
    }

    assert_eq!(tree.query_order().first(), Some(&unit_target(1)));
}

#[test]
fn target_quadtree_reinserts_a_moved_child_element_in_native_order() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let mut tree = TargetActorQuadtree::new();
    for id in 1..=20 {
        tree.insert(unit_target(id), -100 * Q32_ONE, -100 * Q32_ONE, 0);
    }
    tree.position_changed(unit_target(7), 100 * Q32_ONE, -100 * Q32_ONE, 0);

    let children = tree.root.children.as_ref().unwrap();
    assert!(!children[0].elements.contains(&unit_target(7)));
    assert_eq!(children[1].elements.last(), Some(&unit_target(7)));
}

#[test]
fn normal_target_score_uses_strict_minimum_and_maximum_range_edges() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let distance_q32 = 20_i64 << 32;
    let score = |min_range_q32, max_range_q32| {
        full_rotation_score_from_distance_and_angle_q32(
            distance_q32,
            0,
            0,
            min_range_q32,
            max_range_q32,
            false,
        )
    };
    let at_both_edges = score(distance_q32, distance_q32).unwrap();
    assert!(score(distance_q32 + 1, distance_q32).is_none());
    assert_eq!(
        score(0, distance_q32 - 1).unwrap(),
        at_both_edges.saturating_add(TARGET_SCORE_OUT_OF_RANGE_PENALTY_Q32)
    );
}

#[test]
fn normal_target_score_adds_raw_distance_after_weighted_term() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let distance_q32 = 20_i64 << 32;
    let angle_q32 = 50_i64 << 32;
    let angle_score_q32 = q32_mul(angle_q32, TARGET_SCORE_ANGLE_FACTOR_Q32);
    let expected_q32 = q32_mul(
        distance_q32,
        TARGET_SCORE_BASE_Q32.saturating_add(angle_score_q32),
    )
    .saturating_add(distance_q32);

    assert_eq!(
        full_rotation_score_from_distance_and_angle_q32(
            distance_q32,
            0,
            angle_q32,
            0,
            100_i64 << 32,
            false,
        ),
        Some(expected_q32)
    );
}

/// A `DistanceIntensify` selector counts its offset off the distance score
/// alone: the raw distance added after it and the range the penalty compares
/// are the candidate's own.
#[test]
fn a_distance_score_offset_moves_only_the_distance_score() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let distance_q32 = 174_i64 << 32;
    let score = |offset_q32| {
        full_rotation_score_from_distance_and_angle_q32(
            distance_q32,
            offset_q32,
            0,
            0,
            170_i64 << 32,
            false,
        )
        .unwrap()
    };
    assert_eq!(
        score(30_i64 << 32),
        q32_mul(144_i64 << 32, TARGET_SCORE_BASE_Q32)
            .saturating_add(TARGET_SCORE_OUT_OF_RANGE_PENALTY_Q32)
            .saturating_add(distance_q32)
    );
}

#[test]
fn rotation_window_wraps_through_zero_and_tolerates_43_raw() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let degrees = |value: i64| value << 32;
    assert!(is_in_range_rotation(
        degrees(305),
        degrees(297),
        degrees(337)
    ));
    assert!(!is_in_range_rotation(
        degrees(289),
        degrees(297),
        degrees(337)
    ));
    assert!(is_in_range_rotation(degrees(5), degrees(330), degrees(10)));
    assert!(is_in_range_rotation(
        degrees(340),
        degrees(330),
        degrees(10)
    ));
    assert!(!is_in_range_rotation(
        degrees(20),
        degrees(330),
        degrees(10)
    ));
    assert!(is_in_range_rotation(
        degrees(297) - 43,
        degrees(297),
        degrees(337)
    ));
    assert!(!is_in_range_rotation(
        degrees(297) - 44,
        degrees(297),
        degrees(337)
    ));
}

#[test]
fn a_candidate_in_range_outside_the_rotation_window_takes_the_range_penalty() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    // A turret pointing north-west at 315 degrees, with a window of 20 either
    // side: one candidate at about 309 degrees, one at 270.
    let score = |x: i64, z: i64, window| {
        TargetScorer::new(0, 0, 0, 315_i64 << 32, 0, 115_000, window)
            .score(x << 32, z << 32, 0, 0, None)
            .1
            .unwrap()
    };
    let window = Some((20_i64 << 32, 20_i64 << 32));
    assert_eq!(score(-50, 40, window), score(-50, 40, None));
    assert_eq!(
        score(-50, 0, window),
        score(-50, 0, None).saturating_add(TARGET_SCORE_OUT_OF_RANGE_PENALTY_Q32)
    );
}

#[test]
fn a_window_is_checked_only_between_angle0_and_angle360() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let score = |rotation: i64, window| {
        TargetScorer::new(0, 0, 0, rotation << 32, 0, 115_000, window)
            .score(-50 << 32, 0, 0, 0, None)
            .1
            .unwrap()
    };
    let window = Some((20_i64 << 32, 20_i64 << 32));
    // Pointing at 0 the window is 340 to 20, and a candidate at 270 is out.
    assert_eq!(
        score(0, window),
        score(0, None).saturating_add(TARGET_SCORE_OUT_OF_RANGE_PENALTY_Q32)
    );
    // Pointing at 20 it starts at `Angle0`, which `CalculateScore` does not
    // check.
    assert_eq!(score(20, window), score(20, None));
}

#[test]
fn normal_selector_split_query_remains_order_independent_for_a_unique_best() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let config = SimulationConfig::load().unwrap();
    let mut placements = vec![placement(0, "rhino", 0, 0, -100)];
    placements.extend(
        (0_i32..18).map(|index| placement(1, "arclight", index, i64::from(index) * 20 - 170, 100)),
    );
    let layout = CompiledLayout::of_units(1, placements);
    let mut simulation = raw_test_simulation(&layout, &config, 7);
    assert_eq!(simulation.select_normal_unit_target(1).unwrap(), Some(10));
}

#[test]
fn normal_selector_refuses_a_building_best_candidate() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let config = SimulationConfig::load().unwrap();
    let layout = CompiledLayout::of_units(
        1,
        vec![test_placement(0, 0, 0, 0), test_placement(1, 0, 0, 100)],
    );
    let mut simulation = raw_test_simulation(&layout, &config, 7);
    let source = simulation.actors.get_mut(&1).unwrap();
    set_actor_position(source, 0, 0);
    source.set_body_rotation(0);
    set_actor_position(simulation.actors.get_mut(&2).unwrap(), 0, 100_000);
    let building = simulation
        .buildings
        .iter_mut()
        .find(|building| building.team_id == 1)
        .unwrap();
    building.position = point(0, 20_000);
    let error = simulation
        .select_normal_unit_target(1)
        .unwrap_err()
        .to_string();
    assert!(error.contains("selector chose building"));
}

#[test]
fn fight_skill_adopts_a_selected_building_and_enters_moving() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let config = SimulationConfig::load().unwrap();
    let layout = CompiledLayout::of_units(
        1,
        vec![
            placement(0, "steel_ball", 0, 0, 0),
            test_placement(1, 0, 0, 200),
        ],
    );
    let mut simulation = raw_test_simulation(&layout, &config, 7);
    set_actor_position(simulation.actors.get_mut(&1).unwrap(), 0, 0);
    set_actor_position(simulation.actors.get_mut(&2).unwrap(), 0, 200_000);
    let source = simulation.actors.get_mut(&1).unwrap();
    source.skills.main.lock_target = None;
    source.skills.main.search_target_time = 0;
    source.motion.state = MotionState::Idle;
    let building = simulation
        .buildings
        .iter_mut()
        .find(|building| building.team_id == 1)
        .unwrap();
    building.position = point(0, 100_000);
    let building_id = building.building_id;

    simulation.step_actor(1, 0, &mut Vec::new()).unwrap();

    let source = &simulation.actors[&1];
    assert_eq!(source.motion.state, MotionState::Moving);
    assert_eq!(
        source.skills.main.lock_target,
        Some(FightActorRef::Building(building_id))
    );
    assert_eq!(
        simulation.unit_snapshot(1).mech_lock_target,
        Some(ObjectRef::new(ObjectKind::Building, building_id))
    );

    let other_building_id = simulation
        .buildings
        .iter()
        .find(|building| building.team_id == 1 && building.building_id != building_id)
        .unwrap()
        .building_id;
    for building in simulation
        .buildings
        .iter_mut()
        .filter(|building| building.team_id == 1)
    {
        building.position = if building.building_id == building_id {
            point(0, 300_000)
        } else {
            point(0, 100_000)
        };
    }

    for step in 1..=10 {
        simulation.step_actor(1, step, &mut Vec::new()).unwrap();
        assert_eq!(
            simulation.actors[&1].skills.main.lock_target,
            Some(FightActorRef::Building(building_id))
        );
    }
    simulation.step_actor(1, 11, &mut Vec::new()).unwrap();

    assert_eq!(
        simulation.actors[&1].skills.main.lock_target,
        Some(FightActorRef::Building(other_building_id))
    );
}

#[test]
fn normal_selector_keeps_the_first_native_quadtree_candidate_on_equal_score() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let config = SimulationConfig::load().unwrap();
    let layout = CompiledLayout::of_units(
        1,
        vec![
            test_placement(0, 0, 0, 0),
            test_placement(1, 0, -20, 100),
            test_placement(1, 1, 20, 100),
        ],
    );
    let mut simulation = raw_test_simulation(&layout, &config, 7);
    let source = simulation.actors.get_mut(&1).unwrap();
    set_actor_position(source, 0, 0);
    source.set_body_rotation(0);
    set_actor_position(simulation.actors.get_mut(&2).unwrap(), -20_000, 100_000);
    set_actor_position(simulation.actors.get_mut(&3).unwrap(), 20_000, 100_000);
    assert_eq!(simulation.select_normal_unit_target(1).unwrap(), Some(2));
}

#[test]
fn normal_selector_scores_the_start_of_tick_snapshot() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let config = SimulationConfig::load().unwrap();
    let layout = CompiledLayout::of_units(
        1,
        vec![
            test_placement(0, 0, 0, 0),
            test_placement(1, 0, 0, 100),
            test_placement(1, 1, 20, 100),
        ],
    );
    let mut simulation = raw_test_simulation(&layout, &config, 7);
    set_actor_position(simulation.actors.get_mut(&1).unwrap(), 0, 0);
    set_actor_position(simulation.actors.get_mut(&2).unwrap(), 0, 20_000);
    set_actor_position(simulation.actors.get_mut(&3).unwrap(), 0, 40_000);
    simulation.initialize_presearch_targets().unwrap();
    assert_eq!(
        simulation.actors[&1].skills.main.lock_target,
        Some(unit_target(2))
    );
    assert_eq!(simulation.select_normal_unit_target(1).unwrap(), Some(2));

    let current = simulation.actors.get_mut(&2).unwrap();
    current.x_q32 = 0;
    current.z_q32 = space_to_q32(100_000);
    let current = simulation.actors.get_mut(&3).unwrap();
    current.x_q32 = 0;
    current.z_q32 = space_to_q32(10_000);

    assert_eq!(simulation.select_normal_unit_target(1).unwrap(), Some(2));
    simulation.refresh_target_query_snapshot();
    assert_eq!(simulation.select_normal_unit_target(1).unwrap(), Some(3));
}

#[test]
fn fight_skill_selector_scores_the_weapon_rotation_instead_of_the_root_body() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let config = SimulationConfig::load().unwrap();
    let layout = CompiledLayout::of_units(
        1,
        vec![
            test_placement(0, 0, 0, 0),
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

    assert_eq!(simulation.select_normal_unit_target(1).unwrap(), Some(2));

    simulation
        .actors
        .get_mut(&1)
        .unwrap()
        .target_query_source_rotation_q32 = mdeg_to_degrees_q32(2_680);
    assert_eq!(simulation.select_normal_unit_target(1).unwrap(), Some(3));

    simulation.actors.get_mut(&1).unwrap().rules.has_body = false;
    simulation.refresh_target_query_snapshot();
    assert_eq!(simulation.select_normal_unit_target(1).unwrap(), Some(3));
}

#[test]
fn same_tick_target_death_scores_live_candidate_positions() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let config = SimulationConfig::load().unwrap();
    let layout = CompiledLayout::of_units(
        1,
        vec![
            test_placement(0, 0, 0, 0),
            test_placement(1, 0, 0, 20),
            test_placement(1, 1, 0, 40),
            test_placement(1, 2, 0, 60),
        ],
    );
    let mut simulation = raw_test_simulation(&layout, &config, 7);
    set_actor_position(simulation.actors.get_mut(&1).unwrap(), 0, 0);
    set_actor_position(simulation.actors.get_mut(&2).unwrap(), 0, 20_000);
    set_actor_position(simulation.actors.get_mut(&3).unwrap(), 0, 40_000);
    set_actor_position(simulation.actors.get_mut(&4).unwrap(), 0, 60_000);
    let source = simulation.actors.get_mut(&1).unwrap();
    source.skills.main.lock_target = Some(unit_target(2));
    source.skills.main.search_target_time = 10;
    simulation.refresh_target_query_snapshot();
    let target_search_order = simulation.target_search_order();

    simulation.actors.get_mut(&2).unwrap().life = 0;
    simulation.actors.get_mut(&3).unwrap().z_q32 = space_to_q32(100_000);
    simulation.actors.get_mut(&4).unwrap().z_q32 = space_to_q32(10_000);
    simulation
        .update_fight_skill_target_search(
            SkillRef::main(FightActorRef::Unit(1)),
            1,
            &target_search_order,
        )
        .unwrap();

    assert_eq!(
        simulation.actors[&1].skills.main.lock_target,
        Some(unit_target(4))
    );

    let mut simulation = raw_test_simulation(&layout, &config, 7);
    set_actor_position(simulation.actors.get_mut(&1).unwrap(), 0, 0);
    set_actor_position(simulation.actors.get_mut(&2).unwrap(), 0, 20_000);
    set_actor_position(simulation.actors.get_mut(&3).unwrap(), 0, 40_000);
    set_actor_position(simulation.actors.get_mut(&4).unwrap(), 0, 60_000);
    simulation.refresh_target_query_snapshot();
    let target_search_order = simulation.target_search_order();
    simulation.actors.get_mut(&2).unwrap().life = 0;
    simulation.actors.get_mut(&3).unwrap().z_q32 = space_to_q32(100_000);
    simulation.actors.get_mut(&4).unwrap().z_q32 = space_to_q32(10_000);
    simulation
        .update_fight_skill_target_search(
            SkillRef::main(FightActorRef::Unit(1)),
            1,
            &target_search_order,
        )
        .unwrap();

    assert_eq!(
        simulation.actors[&1].skills.main.lock_target,
        Some(unit_target(4))
    );
}

#[test]
fn the_selector_answers_a_tower_once_no_enemy_unit_is_left() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    // `SkillAttackableChecker.Check` on the tick the last enemy unit falls
    // searches again and is answered with one of that team's towers.
    let config = SimulationConfig::load().unwrap();
    let layout = CompiledLayout::of_units(
        1,
        vec![test_placement(0, 0, 0, 0), test_placement(1, 0, 0, 60)],
    );
    let mut simulation = raw_test_simulation(&layout, &config, 7);
    simulation.actors.get_mut(&2).unwrap().life = 0;
    simulation.refresh_target_query_snapshot();
    let target_search_order = simulation.target_search_order();
    let selected = simulation
        .select_normal_target_with_order(
            SkillRef::main(FightActorRef::Unit(1)),
            &target_search_order,
            true,
        )
        .unwrap();
    let Some(FightActorRef::Building(building_id)) = selected else {
        panic!("expected a tower, got {selected:?}");
    };
    let building = simulation
        .buildings
        .iter()
        .find(|building| building.building_id == building_id)
        .unwrap();
    assert_eq!(building.team_id, 1);
    assert!(
        matches!(building.building_type_id, 1 | 2),
        "EnergyTower or ResearchCenter"
    );
}

#[test]
fn score_cutoffs_preserve_distance_and_every_strict_improvement() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let turn = 360 * Q32_ONE;
    for rotation in [-turn, -43, 0, 43, turn / 2, turn - 43, turn, turn + 44] {
        let scorer = TargetScorer::new(
            0,
            0,
            500,
            rotation,
            1000,
            115_000,
            Some((20 * Q32_ONE, 15 * Q32_ONE)),
        );
        for (x, z) in [(0, 0), (0, 50), (-45, 30), (1, -180), (300, 20)] {
            for offset in [-40_000, 0, 10_000, -20_000_000_000, i64::MAX] {
                let evaluate = |limit| scorer.score(x * Q32_ONE, z * Q32_ONE, 500, offset, limit);
                let (distance, score) = evaluate(None);
                let value = score.unwrap_or_default();
                for limit in [i64::MIN, value, value.saturating_add(1), i64::MAX] {
                    assert_eq!(
                        evaluate(Some(limit)),
                        (distance, score.filter(|&score| score < limit)),
                        "rotation {rotation}, target ({x}, {z}), offset {offset}, limit {limit}",
                    );
                }
            }
        }
    }
}

#[test]
fn visible_candidates_may_beat_only_the_fallback() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let mut scoring = Scoring::default();
    scoring.consider(unit_target(1), 100, false);
    assert_eq!(scoring.cutoff(true), None);
    scoring.consider(unit_target(2), 150, true);
    assert_eq!(scoring.cutoff(true), Some(150));
    assert_eq!(scoring.cutoff(false), Some(100));
    scoring.consider(unit_target(3), 120, true);
    assert_eq!(scoring.chosen(|_| true), Some(unit_target(3)));
    assert_eq!(scoring.chosen(|_| false), Some(unit_target(1)));
}
