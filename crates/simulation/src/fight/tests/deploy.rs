use super::*;

#[test]
fn historical_rotation_changes_preparation_members_without_moving_combat_members() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let config = SimulationConfig::load().unwrap();
    for team in [0, 1] {
        let mut current = placement(team, "typhoon", 0, 0, -100);
        current.rotated = true;
        let baseline = initialize_actors(
            &CompiledLayout::of_units(7, vec![current.clone()]),
            &config.units,
            &crate::SimulationCatalog::test_mechabellum().document,
            4242,
        )
        .unwrap();
        let mut opening = current.clone();
        opening.rotated = false;
        let historical = initialize_actors(
            &CompiledLayout::of_units(7, vec![opening]),
            &config.units,
            &crate::SimulationCatalog::test_mechabellum().document,
            4242,
        )
        .unwrap();
        current.record_origin = Some((current.world_x, current.world_z, current.rotation, false));
        let restored = initialize_actors(
            &CompiledLayout::of_units(7, vec![current]),
            &config.units,
            &crate::SimulationCatalog::test_mechabellum().document,
            4242,
        )
        .unwrap();
        let members = |actors: &ActorMap| {
            let mut positions = actors
                .values()
                .map(|actor| (actor.x_q32, actor.z_q32))
                .collect::<Vec<_>>();
            positions.sort_unstable();
            positions
        };
        let mut recorded = restored
            .values()
            .map(|actor| actor.record_position)
            .collect::<Vec<_>>();
        recorded.sort_unstable();
        assert_eq!(members(&restored), members(&baseline));
        assert_eq!(recorded, members(&historical));
        assert_ne!(recorded, members(&baseline));
    }
}

#[test]
fn initial_identity_uses_seeded_snapshot_coordinates_not_layout_centers() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let layout = CompiledLayout::of_units(
        1,
        vec![
            test_placement(0, 0, -20, -100),
            test_placement(0, 1, 20, -100),
            test_placement(1, 0, 0, 100),
        ],
    );
    let config = SimulationConfig::load().unwrap();
    let actors = initialize_actors(
        &layout,
        &config.units,
        &crate::SimulationCatalog::test_mechabellum().document,
        1_787_591_883,
    )
    .unwrap();
    let first = &actors[&1];
    let second = &actors[&2];
    assert_eq!(first.placement.team, 0);
    assert_eq!(second.placement.team, 0);
    assert_eq!(first.placement.formation_index, 1);
    assert_eq!(second.placement.formation_index, 0);
    assert!((first.z, first.x) < (second.z, second.x));
    assert_eq!(actors[&3].placement.team, 1);
    assert_eq!(first.placement.formation_id, 1);
    assert_eq!(second.placement.formation_id, 2);
    assert_eq!(actors[&3].placement.formation_id, 3);
}

#[test]
#[allow(clippy::too_many_lines)]
fn multi_formation_initial_state_and_target_search_entry_match_the_build() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let layout = CompiledLayout::of_units(
        1,
        vec![
            placement(0, "rhino", 0, -285, -105),
            placement(1, "arclight", 0, -290, 100),
            placement(1, "arclight", 1, -190, 100),
        ],
    );
    let config = SimulationConfig::load().unwrap();
    let actors = initialize_actors(
        &layout,
        &config.units,
        &crate::SimulationCatalog::test_mechabellum().document,
        1_787_601_811,
    )
    .unwrap();
    let actual = actors
        .iter()
        .map(|(&unit_id, actor)| {
            (
                unit_id,
                actor.placement.team,
                actor.placement.formation_id,
                actor.placement.type_name.as_str(),
                actor.x,
                actor.z,
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        actual,
        [
            (1, 0, 1, "rhino", -284_400, -104_900),
            (2, 1, 2, "arclight", -189_500, 99_300),
            (3, 1, 3, "arclight", -290_600, 99_900),
        ]
    );
    let make_simulation = || raw_test_simulation(&layout, &config, 1_787_601_811);
    let mut simulation = make_simulation();
    assert_eq!(simulation.select_normal_unit_target(1).unwrap(), Some(3));
    simulation.initialize_presearch_targets().unwrap();
    assert_eq!(
        simulation.actors[&1].skills.main.lock_target,
        Some(unit_target(3))
    );
    assert_eq!(simulation.actors[&1].body_rotation, 358_219);
    assert_eq!(simulation.actors[&1].skills.main.search_target_time, 0);
    assert_eq!(simulation.actors[&2].skills.main.search_target_time, 1);
    assert_eq!(simulation.actors[&3].skills.main.search_target_time, 2);

    let mut fight_skill = make_simulation();
    fight_skill.initialize_presearch_targets().unwrap();
    let current = fight_skill.actors.get_mut(&3).unwrap();
    current.x = -100_000;
    current.z = 300_000;
    current.x_q32 = space_to_q32(current.x);
    current.z_q32 = space_to_q32(current.z);
    let source = fight_skill.actors.get_mut(&1).unwrap();
    source.skills.main.search_target_time = 1;
    fight_skill.refresh_target_query_snapshot();
    let target_search_order = fight_skill.target_search_order();
    fight_skill
        .update_fight_skill_target_search(
            SkillRef::main(FightActorRef::Unit(1)),
            0,
            &target_search_order,
        )
        .unwrap();
    assert_eq!(
        fight_skill.actors[&1].skills.main.lock_target,
        Some(unit_target(3))
    );
    assert_eq!(fight_skill.actors[&1].skills.main.search_target_time, 0);
    fight_skill
        .update_fight_skill_target_search(
            SkillRef::main(FightActorRef::Unit(1)),
            1,
            &target_search_order,
        )
        .unwrap();
    assert_eq!(
        fight_skill.actors[&1].skills.main.lock_target,
        Some(unit_target(2))
    );
    assert_eq!(
        fight_skill.actors[&1].skills.main.search_target_time,
        SEARCH_TARGET_RESET_TICKS
    );

    let mut hold_fire = make_simulation();
    hold_fire.initialize_presearch_targets().unwrap();
    let current = hold_fire.actors.get_mut(&3).unwrap();
    current.x = -100_000;
    current.z = 300_000;
    current.x_q32 = space_to_q32(current.x);
    current.z_q32 = space_to_q32(current.z);
    let source = hold_fire.actors.get_mut(&1).unwrap();
    source.skills.main.search_target_time = 0;
    source.motion.attack_hold_fire = true;
    hold_fire.refresh_target_query_snapshot();
    let target_search_order = hold_fire.target_search_order();
    hold_fire
        .update_fight_skill_target_search(
            SkillRef::main(FightActorRef::Unit(1)),
            0,
            &target_search_order,
        )
        .unwrap();
    assert_eq!(
        hold_fire.actors[&1].skills.main.lock_target,
        Some(unit_target(2))
    );
    assert_eq!(
        hold_fire.actors[&1].skills.main.search_target_time,
        SEARCH_TARGET_RESET_TICKS
    );

    let mut attack_state = make_simulation();
    attack_state.initialize_presearch_targets().unwrap();
    let current = attack_state.actors.get_mut(&3).unwrap();
    current.x = -100_000;
    current.z = 300_000;
    current.x_q32 = space_to_q32(current.x);
    current.z_q32 = space_to_q32(current.z);
    let source = attack_state.actors.get_mut(&1).unwrap();
    source.skills.main.search_target_time = 0;
    source.skills.main.set_phase(FightSkillPhase::Attack);
    attack_state.refresh_target_query_snapshot();
    let target_search_order = attack_state.target_search_order();
    attack_state
        .update_fight_skill_target_search(
            SkillRef::main(FightActorRef::Unit(1)),
            0,
            &target_search_order,
        )
        .unwrap();
    assert_eq!(
        attack_state.actors[&1].skills.main.lock_target,
        Some(unit_target(3))
    );
    assert_eq!(
        attack_state.actors[&1].skills.main.search_target_time,
        SEARCH_TARGET_RESET_TICKS
    );

    let mut prepare_state = make_simulation();
    prepare_state.initialize_presearch_targets().unwrap();
    let current = prepare_state.actors.get_mut(&3).unwrap();
    current.x = -100_000;
    current.z = 300_000;
    current.x_q32 = space_to_q32(current.x);
    current.z_q32 = space_to_q32(current.z);
    let source = prepare_state.actors.get_mut(&1).unwrap();
    source.skills.main.search_target_time = 0;
    source
        .skills
        .main
        .set_phase(FightSkillPhase::Prepare { finish_step: 20 });
    prepare_state.refresh_target_query_snapshot();
    let target_search_order = prepare_state.target_search_order();
    prepare_state
        .update_fight_skill_target_search(
            SkillRef::main(FightActorRef::Unit(1)),
            0,
            &target_search_order,
        )
        .unwrap();
    assert_eq!(
        prepare_state.actors[&1].skills.main.lock_target,
        Some(unit_target(3))
    );
    assert_eq!(
        prepare_state.actors[&1].skills.main.search_target_time,
        SEARCH_TARGET_RESET_TICKS
    );

    let mut dead_target = make_simulation();
    dead_target.initialize_presearch_targets().unwrap();
    dead_target
        .actors
        .get_mut(&1)
        .unwrap()
        .skills
        .main
        .search_target_time = 10;
    dead_target.actors.get_mut(&3).unwrap().life = 0;
    dead_target.step_actor(1, 0, &mut Vec::new()).unwrap();
    assert_eq!(
        dead_target.actors[&1].skills.main.lock_target,
        Some(unit_target(2))
    );
}

#[test]
fn crawler_member_grid_and_jitter_follow_native_creation_order() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let config = SimulationConfig::load().unwrap();
    let rules = config.units.get("crawler").unwrap();
    let placement = placement(0, "crawler", 0, 0, 0);
    let seed = 1_787_601_811;
    let positions = generate_formation_positions(&placement, rules, seed).unwrap();
    assert_eq!(positions.len(), 24);

    let mut random = GrRandom::new(i64::from(seed).cast_unsigned());
    let mut base_positions = Vec::new();
    for (x_q32, z_q32) in &positions {
        let jitter_x =
            i64::from(random.next_in_range(FORMATION_JITTER_RANGE_TENTHS)).saturating_mul(C0_1_RAW);
        let jitter_z =
            i64::from(random.next_in_range(FORMATION_JITTER_RANGE_TENTHS)).saturating_mul(C0_1_RAW);
        base_positions.push(((x_q32 - jitter_x) >> 32, (z_q32 - jitter_z) >> 32));
    }
    let row = [
        (-21, 7),
        (-15, 7),
        (-9, 7),
        (-3, 7),
        (3, 7),
        (9, 7),
        (15, 7),
        (21, 7),
    ];
    let expected = row
        .into_iter()
        .chain(row.map(|(x, _)| (x, 1)))
        .chain(row.map(|(x, _)| (x, -5)))
        .collect::<Vec<_>>();
    assert_eq!(base_positions, expected);

    let mut red = placement;
    red.team = 1;
    red.rotation = 180_000;
    let red_positions = generate_formation_positions(&red, rules, seed).unwrap();
    assert!(
        positions
            .iter()
            .zip(red_positions)
            .all(|(&(blue_x, blue_z), (red_x, red_z))| { (red_x, red_z) == (-blue_x, -blue_z) })
    );

    red.rotated = true;
    red.world_z = 105;
    let seed = 1_787_832_792;
    let rotated_positions = generate_formation_positions(&red, rules, seed).unwrap();
    let mut random = GrRandom::new(i64::from(seed).cast_unsigned());
    let base_offsets = rotated_positions
        .into_iter()
        .map(|(x_q32, z_q32)| {
            let jitter_x = i64::from(random.next_in_range(FORMATION_JITTER_RANGE_TENTHS))
                .saturating_mul(C0_1_RAW);
            let jitter_z = i64::from(random.next_in_range(FORMATION_JITTER_RANGE_TENTHS))
                .saturating_mul(C0_1_RAW);
            (
                (x_q32 + jitter_x) >> 32,
                (z_q32 - 105 * Q32_ONE + jitter_z) >> 32,
            )
        })
        .collect::<Vec<_>>();
    let expected = [-22, -16, -10, -4, 2, 8, 14, 20]
        .into_iter()
        .flat_map(|z| [(6, z), (0, z), (-6, z)])
        .collect::<Vec<_>>();
    assert_eq!(base_offsets, expected);
}

#[test]
fn hound_partial_last_row_preserves_native_q32_centering() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let config = SimulationConfig::load().unwrap();
    let rules = config.units.get("hound").unwrap();
    let placement = placement(0, "hound", 0, 0, 0);
    let seed = 1_787_601_811;
    let positions = generate_formation_positions(&placement, rules, seed).unwrap();
    let mut random = GrRandom::new(i64::from(seed).cast_unsigned());
    let base_positions_q32 = positions
        .into_iter()
        .map(|(x_q32, z_q32)| {
            let jitter_x = i64::from(random.next_in_range(FORMATION_JITTER_RANGE_TENTHS))
                .saturating_mul(C0_1_RAW);
            let jitter_z = i64::from(random.next_in_range(FORMATION_JITTER_RANGE_TENTHS))
                .saturating_mul(C0_1_RAW);
            (x_q32 - jitter_x, z_q32 - jitter_z)
        })
        .collect::<Vec<_>>();
    assert_eq!(
        base_positions_q32,
        [
            (-13_i64 << 32, 5_i64 << 32),
            (0, 5_i64 << 32),
            (13_i64 << 32, 5_i64 << 32),
            (-(13_i64 << 31), -5_i64 << 32),
            (13_i64 << 31, -5_i64 << 32),
        ]
    );
}

#[test]
fn multi_member_identity_is_assigned_after_generation_and_shared_by_formation() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let config = SimulationConfig::load().unwrap();
    let layout = CompiledLayout::of_units(1, vec![placement(0, "crawler", 0, 5, -50)]);
    let actors = initialize_actors(
        &layout,
        &config.units,
        &crate::SimulationCatalog::test_mechabellum().document,
        1_787_601_811,
    )
    .unwrap();
    assert_eq!(actors.len(), 24);
    assert!(
        actors
            .iter()
            .all(|(&unit_id, actor)| unit_id == actor.placement.unit_id
                && actor.placement.formation_id == 1
                && actor.placement.formation_index == 0)
    );
    assert!(actors.values().map(|actor| (actor.z, actor.x)).is_sorted());
}

#[test]
fn negative_formation_seed_is_sign_extended_like_the_native_constructor() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let config = SimulationConfig::load().unwrap();
    let rules = config.units.get("arclight").unwrap().clone();
    let actor = Actor::new(test_placement(0, 0, 0, 0), rules, -1);

    let mut native_random = GrRandom::new(i64::from(-1_i32).cast_unsigned());
    let expected_x = i64::from(native_random.next_in_range(FORMATION_JITTER_RANGE_TENTHS))
        .saturating_mul(C0_1_RAW);
    let expected_z = i64::from(native_random.next_in_range(FORMATION_JITTER_RANGE_TENTHS))
        .saturating_mul(C0_1_RAW);
    let mut zero_extended = GrRandom::new(u64::from((-1_i32).cast_unsigned()));
    let wrong_x = i64::from(zero_extended.next_in_range(FORMATION_JITTER_RANGE_TENTHS))
        .saturating_mul(C0_1_RAW);
    let wrong_z = i64::from(zero_extended.next_in_range(FORMATION_JITTER_RANGE_TENTHS))
        .saturating_mul(C0_1_RAW);

    assert_eq!((actor.x_q32, actor.z_q32), (expected_x, expected_z));
    assert_ne!((expected_x, expected_z), (wrong_x, wrong_z));
}

#[test]
fn formation_seed_addition_wraps_at_the_native_i32_boundary() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let config = SimulationConfig::load().unwrap();
    let rules = config.units.get("arclight").unwrap().clone();
    let actor = Actor::new(test_placement(0, 1, 0, 0), rules, i32::MAX);

    let mut native_random = GrRandom::new(i64::from(i32::MIN).cast_unsigned());
    let expected_x = i64::from(native_random.next_in_range(FORMATION_JITTER_RANGE_TENTHS))
        .saturating_mul(C0_1_RAW);
    let expected_z = i64::from(native_random.next_in_range(FORMATION_JITTER_RANGE_TENTHS))
        .saturating_mul(C0_1_RAW);
    assert_eq!((actor.x_q32, actor.z_q32), (expected_x, expected_z));
}

#[test]
fn deployment_raw_alone_still_rounds_tick_twenty_two_up() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let initial_z_q32 = 100 * Q32_ONE + 7 * C0_1_RAW;
    let fixed_delta_z_q32 = q32_mul(-30_061_443_202, NATIVE_LOGIC_DELTA_Q32);
    let deploy_only_z_q32 = initial_z_q32 + 14 * fixed_delta_z_q32;

    assert_eq!(initial_z_q32, 432_503_206_703);
    assert_eq!(deploy_only_z_q32, 411_460_196_533);
    assert_eq!(q32_to_space_rounded(deploy_only_z_q32), 95_801);
}

#[test]
fn deployment_raw_and_per_tick_target_direction_round_tick_twenty_two_down() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let layout = CompiledLayout::of_units(
        1,
        vec![
            Placement {
                unit_id: 1,
                formation_id: 1,
                ..placement(0, "marksman", 0, 0, -50)
            },
            Placement {
                unit_id: 2,
                formation_id: 2,
                ..placement(1, "arclight", 0, 0, 100)
            },
        ],
    );
    let config = SimulationConfig::load().unwrap();
    let mut simulation = Simulation::new(
        &layout,
        &config.units,
        &config.towers,
        &config.maps,
        1_787_555_163,
    )
    .unwrap();

    assert_eq!(
        (
            simulation.actors[&1].x_q32,
            simulation.actors[&1].z_q32,
            simulation.actors[&2].x_q32,
            simulation.actors[&2].z_q32,
        ),
        (
            -2_147_483_645,
            -217_754_841_903,
            2_147_483_645,
            432_503_206_703,
        )
    );

    for step in 0..22 {
        simulation.step(step).unwrap();
    }

    let arclight = &simulation.actors[&2];
    assert_eq!(arclight.z_q32, 411_459_840_709);
    assert_eq!(arclight.z, 95_800);
}

#[test]
fn tick_fifteen_aim_uses_raw_q32_positions() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let layout = CompiledLayout::of_units(
        1,
        vec![
            Placement {
                unit_id: 1,
                formation_id: 1,
                ..placement(0, "marksman", 0, 0, -50)
            },
            Placement {
                unit_id: 2,
                formation_id: 2,
                ..placement(1, "arclight", 0, 0, 100)
            },
        ],
    );
    let config = SimulationConfig::load().unwrap();
    let mut simulation = Simulation::new(
        &layout,
        &config.units,
        &config.towers,
        &config.maps,
        1_787_555_163,
    )
    .unwrap();

    for step in 0..14 {
        simulation.step(step).unwrap();
    }

    let marksman = &simulation.actors[&1];
    let arclight = &simulation.actors[&2];
    let raw_dx = arclight.x_q32.saturating_sub(marksman.x_q32);
    let raw_dz = arclight.z_q32.saturating_sub(marksman.z_q32);
    assert_eq!((raw_dx, raw_dz), (4_235_400_048, 641_239_568_913));
    assert_eq!(direction_mdeg_q32_raw(raw_dx, raw_dz), 798);
    assert_eq!(direction_mdeg_q32_raw(-raw_dx, -raw_dz), 180_798);

    let mm_dx = arclight.x - marksman.x;
    let mm_dz = arclight.z - marksman.z;
    assert_eq!((mm_dx, mm_dz), (986, 149_300));
    assert_eq!(direction_mdeg(mm_dx, mm_dz), 797);
    assert_eq!(direction_mdeg(-mm_dx, -mm_dz), 180_797);

    simulation.step(14).unwrap();
    assert_eq!(simulation.actors[&1].aim_rotation, 798);
    assert_eq!(simulation.actors[&2].aim_rotation, 180_798);
}
