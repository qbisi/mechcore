use mechcore_frame::TerrainGridState;

#[cfg(feature = "mechabellum-tests")]
use super::{CompiledCatalog, unit_kind_with};
use super::{centimetres, tenths_of_a_degree, terrain_grid};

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
    assert!(catalog.resolved_unit_locomotion("sandworm").is_some());
    assert!(catalog.resolved_unit_locomotion("larva").is_some());
}
