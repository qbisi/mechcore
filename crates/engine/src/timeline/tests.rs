use mechcore_mcfr::TerrainGridState;

#[cfg(feature = "mechabellum-tests")]
use super::{CompiledCatalog, ticks_from_seconds, unit_kind_with};
use super::{
    CustomStateSpan, FlyTransition, FlyTransitionKind, TickSpan, centimetres,
    classify_fly_transitions, classify_siege_mode_states, tenths_of_a_degree, terrain_grid,
};

const METRE: i64 = 1 << 32;

#[test]
fn terrain_masks_return_to_world_axes() {
    let grid = terrain_grid(&TerrainGridState {
        origin_x: -10 * METRE,
        origin_y: 20 * METRE,
        size_x: 2,
        size_y: 3,
        rows: vec![1, 2, 1],
    });
    assert_eq!((grid.x, grid.z), (-1000, 2000));
    assert_eq!((grid.width, grid.height), (3, 2));
    assert_eq!(grid.rows, [0b101, 0b010]);
}

#[test]
fn right_hand_oil_is_cut_toward_the_shield() {
    let grid = terrain_grid(&TerrainGridState {
        origin_x: 65 * METRE / 2,
        origin_y: -135 * METRE / 2,
        size_x: 12,
        size_y: 12,
        rows: vec![0, 0, 6, 14, 31, 63, 255, 1023, 2046, 2046, 1020, 240],
    });
    assert_eq!(grid.rows[10] & (1 << 4), 0);
    assert_ne!(grid.rows[4] & (1 << 10), 0);
}

#[test]
fn lengths_round_to_the_nearest_centimetre() {
    assert_eq!(centimetres(140 * METRE), 14_000);
    assert_eq!(centimetres(-170 * METRE), -17_000);
    assert_eq!(centimetres(METRE / 3), 33);
    assert_eq!(centimetres(-METRE / 3), -33);
}

#[test]
fn angles_wrap_into_one_turn() {
    assert_eq!(tenths_of_a_degree(90 * METRE), 900);
    assert_eq!(tenths_of_a_degree(-90 * METRE), 2700);
    assert_eq!(tenths_of_a_degree(360 * METRE), 0);
}

#[cfg(feature = "mechabellum-tests")]
#[test]
fn unit_kind_resolves_standard_and_summoned_units() {
    let catalog = CompiledCatalog::test_mechabellum();
    assert_eq!(unit_kind_with(catalog, 23), "sandworm");
    assert_eq!(unit_kind_with(catalog, 1001), "larva");
    assert_eq!(unit_kind_with(catalog, 1002), "spider_mine");
    for id in (1..=32).chain([2002]) {
        let (expected, _) = catalog.unit_type_from_id(id).unwrap();
        assert_eq!(
            unit_kind_with(catalog, u32::try_from(id).unwrap()),
            expected
        );
    }
    assert_eq!(
        ticks_from_seconds(catalog.unit_locomotion("sandworm").unwrap().enter),
        20
    );
    assert_eq!(
        ticks_from_seconds(catalog.unit_locomotion("larva").unwrap().exit),
        30
    );
}

#[test]
fn classify_siege_mode_states_emits_entrenched_unpacking_and_mobile() {
    let mut siege_elapsed = vec![-1_i64; 20];
    let mut motion = vec![1_i64; 20];
    for i in 0..8 {
        siege_elapsed[i] = i64::try_from(i).unwrap() * 50;
        motion[i] = 3;
    }
    // 6-tick unpack window where siege_elapsed drops to -1 while motion stays Stopped (3).
    for cell in &mut motion[8..14] {
        *cell = 3;
    }
    assert_eq!(
        classify_siege_mode_states(Some(&siege_elapsed), &motion, 0, 6),
        vec![
            CustomStateSpan {
                machine: "siege_mode_fsm".to_owned(),
                state: "entrenched".to_owned(),
                from: 0,
                to: 7,
            },
            CustomStateSpan {
                machine: "siege_mode_fsm".to_owned(),
                state: "unpacking".to_owned(),
                from: 8,
                to: 13,
            },
            CustomStateSpan {
                machine: "siege_mode_fsm".to_owned(),
                state: "mobile".to_owned(),
                from: 14,
                to: 19,
            },
        ]
    );
}

#[test]
fn classify_fly_transitions_handles_full_and_short_emp() {
    // Base Air unit with ground-cruiser tech: starts Ground (0), EMP at 10..=50
    // delays physical flip to Air (1) until tick 30, EMP ends at 51 and snaps back to Ground.
    let mut domain = vec![0_i64; 80];
    for cell in &mut domain[30..51] {
        *cell = 1;
    }
    let full_emp = classify_fly_transitions(
        Some(&domain),
        false,
        true,
        0,
        79,
        &[TickSpan { from: 10, to: 50 }],
        20,
    );
    assert_eq!(
        full_emp,
        vec![
            FlyTransition {
                kind: FlyTransitionKind::Ascend,
                from: 10,
                to: 30,
                duration: 20,
            },
            FlyTransition {
                kind: FlyTransitionKind::Descend,
                from: 51,
                to: 71,
                duration: 20,
            },
        ]
    );

    // Short <1s EMP (ticks 10..=18): domain still flips to Air at tick 30,
    // and no spurious Descend is emitted at tick 19.
    let mut short_domain = vec![0_i64; 50];
    for cell in &mut short_domain[30..50] {
        *cell = 1;
    }
    let short_emp = classify_fly_transitions(
        Some(&short_domain),
        false,
        true,
        0,
        49,
        &[TickSpan { from: 10, to: 18 }],
        20,
    );
    assert_eq!(
        short_emp,
        vec![FlyTransition {
            kind: FlyTransitionKind::Ascend,
            from: 10,
            to: 30,
            duration: 20,
        }]
    );
}
