use std::collections::BTreeMap;
use std::sync::Arc;

use mechcore_document::CompiledRules;
use mechcore_frame::TerrainGridState;
use mechcore_modpack::pack_rules::{
    MapRegionSpec, MapRegionType, MapSlotSpec, MapSpec, MapStructureSpec, SlotFacing,
};

#[cfg(feature = "mechabellum-tests")]
use super::unit_kind_with;
use super::{centimetres, deployment_regions, tenths_of_a_degree, terrain_grid};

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

#[test]
fn deployment_regions_project_each_seat_from_active_asymmetric_map() {
    let mut rules = (*mechcore_modpack::testing::sandbox_pack().rules).clone();
    rules.modes.clear();
    let reg = |x, y, width, height| MapRegionSpec {
        kind: MapRegionType::Main,
        x,
        y,
        width,
        height,
    };
    let tower = |t: &str, s: &str, x, y| MapStructureSpec {
        structure_type: t.to_owned(),
        slot: s.to_owned(),
        x,
        y,
    };
    let asym = MapSpec {
        regions: BTreeMap::from([
            ("south_main".to_owned(), reg(-200, -210, 400, 200)),
            ("north_main".to_owned(), reg(-150, 10, 300, 180)),
        ]),
        slots: BTreeMap::from([
            (
                "south".to_owned(),
                MapSlotSpec {
                    facing: SlotFacing::North,
                    regions: vec!["south_main".to_owned()],
                },
            ),
            (
                "north".to_owned(),
                MapSlotSpec {
                    facing: SlotFacing::South,
                    regions: vec!["north_main".to_owned()],
                },
            ),
        ]),
        structures: BTreeMap::from([
            ("s0".to_owned(), tower("energy_tower", "south", -100, -120)),
            (
                "s1".to_owned(),
                tower("research_center", "south", 100, -120),
            ),
            ("n0".to_owned(), tower("research_center", "north", -80, 100)),
            ("n1".to_owned(), tower("energy_tower", "north", 80, 100)),
        ]),
        structure_order: vec!["s0".into(), "s1".into(), "n0".into(), "n1".into()],
        crystals: Vec::new(),
    };
    rules.maps = BTreeMap::from([("asym_no_flanks".to_owned(), asym)]);
    let catalog = CompiledRules::from_rules(Arc::new(rules), None).unwrap();
    let bound = mechcore_document::territory::resolve_1v1_physical(&catalog, None, None).unwrap();
    let regions = deployment_regions(&bound);
    assert_eq!(regions.len(), 2);
    assert_eq!(
        (
            regions[0].team,
            regions[0].flank,
            regions[0].x0,
            regions[0].z0,
            regions[0].x1,
            regions[0].z1
        ),
        (0, false, -20_000, -21_000, 20_000, -1_000)
    );
    assert_eq!(
        (
            regions[1].team,
            regions[1].flank,
            regions[1].x0,
            regions[1].z0,
            regions[1].x1,
            regions[1].z1
        ),
        (1, false, -15_000, 1_000, 15_000, 19_000)
    );
}

#[cfg(feature = "mechabellum-tests")]
#[test]
fn unit_kind_resolves_standard_and_summoned_units() {
    let catalog = mechcore_document::test_mechabellum_rules();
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
