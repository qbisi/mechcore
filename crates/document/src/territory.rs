//! The board a side deploys on: its three regions and the map's bound, as the
//! layout every standard 1v1 map shares lays them out.
//!
//! `PackRules.maps` holds each map's territory layout: one territory per
//! seat, a main region and two flanks. The territory here is blue's, in world
//! metres, which is blue's own frame; red's is the same turned half a turn,
//! which reading the layout checks. The map's bound is the least rectangle
//! holding every territory's regions, and what a battle skill's map rule
//! measures against.

use crate::CompiledCatalog;
use crate::layout::{MAX_TOWER_STRENGTHEN_LEVEL, TOWER_COUNT};
use mechcore_modpack::pack_rules::{
    MapRegionSpec, MapTowerPlacement, PackRules, PlayerTerritorySpec, ResolvedIds,
};

/// A rectangle in metres: its least corner and its greatest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub min_x: i64,
    pub min_y: i64,
    pub max_x: i64,
    pub max_y: i64,
}

impl Rect {
    /// The same rectangle in a frame turned half a turn.
    const fn turned(self) -> Self {
        Self {
            min_x: -self.max_x,
            min_y: -self.max_y,
            max_x: -self.min_x,
            max_y: -self.min_y,
        }
    }

    const fn union(self, other: Self) -> Self {
        Self {
            min_x: if self.min_x < other.min_x {
                self.min_x
            } else {
                other.min_x
            },
            min_y: if self.min_y < other.min_y {
                self.min_y
            } else {
                other.min_y
            },
            max_x: if self.max_x > other.max_x {
                self.max_x
            } else {
                other.max_x
            },
            max_y: if self.max_y > other.max_y {
                self.max_y
            } else {
                other.max_y
            },
        }
    }
}

/// A side's regions in its own frame, and the map's bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Territory {
    /// The main deployment region.
    pub main: Rect,
    /// The flank whose `x` is negative.
    pub left_flank: Rect,
    /// The flank whose `x` is positive.
    pub right_flank: Rect,
    /// The least rectangle holding every territory's regions.
    pub bound: Rect,
}

pub(crate) struct MapDefaults {
    pub(crate) default_map_id: i32,
    pub(crate) territory: Territory,
    /// `tower_order[seat][doc_index] = native_index`, where `doc_index` 0 is the
    /// Energy Tower (`building_type_id: 1`) and 1 is the Research Center (`2`).
    pub(crate) tower_order: [[usize; TOWER_COUNT]; 2],
    /// Own-side fixed tower centres in side-local metres.
    pub(crate) own_towers: [(i64, i64); TOWER_COUNT],
    /// Opposing-side fixed tower centres in side-local metres, sorted by `x`.
    pub(crate) enemy_towers: [(i64, i64); TOWER_COUNT],
    /// All four towers as world-frame centres with diagnostic labels.
    pub(crate) world_towers: [((i64, i64), &'static str); TOWER_COUNT * 2],
    /// Minimum clear distance from an enemy tower centre before adding a
    /// skill's exclusion radius, in metres.
    pub(crate) enemy_tower_protection_range: i64,
}

impl MapDefaults {
    pub(crate) fn from_pack_rules(rules: &PackRules, ids: &ResolvedIds) -> Result<Self, String> {
        read_maps(rules, ids)
            .map_err(|error| format!("catalog maps section lays out no territory: {error}"))
    }
}

/// The territory of every standard 1v1 map.
#[must_use]
pub fn territory() -> Territory {
    CompiledCatalog::with_current(|catalog| catalog.territory.territory)
}

/// Own-side fixed tower centres in side-local metres.
#[must_use]
pub(crate) fn own_towers_local() -> [(i64, i64); TOWER_COUNT] {
    CompiledCatalog::with_current(|catalog| catalog.territory.own_towers)
}

/// Opposing-side fixed tower centres in side-local metres.
#[must_use]
pub(crate) fn enemy_towers_local() -> [(i64, i64); TOWER_COUNT] {
    CompiledCatalog::with_current(|catalog| catalog.territory.enemy_towers)
}

/// All fixed towers in world-frame metres with diagnostic labels.
#[must_use]
pub(crate) fn world_towers() -> [((i64, i64), &'static str); TOWER_COUNT * 2] {
    CompiledCatalog::with_current(|catalog| catalog.territory.world_towers)
}

/// Base enemy tower protection radius in metres for tower-excluded skills.
#[must_use]
pub(crate) fn enemy_tower_protection_range() -> i64 {
    CompiledCatalog::with_current(|catalog| catalog.territory.enemy_tower_protection_range)
}

/// Translates a document tower index (`0 = energy_tower`, `1 = research_center`)
/// into the seat's native building list index.
///
/// # Errors
///
/// Returns an error when `doc_index` is outside `0..TOWER_COUNT`.
pub fn native_tower_index(red: bool, doc_index: i32) -> Result<i32, String> {
    let slot = usize::try_from(doc_index)
        .ok()
        .filter(|slot| *slot < TOWER_COUNT)
        .ok_or_else(|| format!("tower index {doc_index} is out of range 0..{TOWER_COUNT}"))?;
    let native = CompiledCatalog::with_current(|c| c.territory.tower_order[usize::from(red)][slot]);
    i32::try_from(native).map_err(|error| error.to_string())
}

/// Translates a seat's native building list index into the document
/// tower index (`0 = energy_tower`, `1 = research_center`).
///
/// # Errors
///
/// Returns an error when `native_index` is outside `0..TOWER_COUNT`.
pub fn doc_tower_index(red: bool, native_index: i32) -> Result<i32, String> {
    let native = usize::try_from(native_index)
        .ok()
        .filter(|index| *index < TOWER_COUNT)
        .ok_or_else(|| {
            format!("native tower index {native_index} is out of range 0..{TOWER_COUNT}")
        })?;
    let slot = CompiledCatalog::with_current(|c| {
        c.territory.tower_order[usize::from(red)]
            .iter()
            .position(|&entry| entry == native)
    })
    .ok_or_else(|| format!("native tower index {native_index} has no document slot"))?;
    i32::try_from(slot).map_err(|error| error.to_string())
}

/// Translates document `tower_strengthen_levels` (`[energy_tower, research_center]`)
/// into native building order.
///
/// # Errors
///
/// Returns an error when non-empty `doc_levels` does not hold `TOWER_COUNT`
/// entries or any level lies outside `0..=MAX_TOWER_STRENGTHEN_LEVEL`.
pub fn native_tower_levels(red: bool, doc_levels: &[i32]) -> Result<Vec<i32>, String> {
    if doc_levels.is_empty() {
        return Ok(Vec::new());
    }
    if doc_levels.len() != TOWER_COUNT {
        return Err(format!(
            "tower_strengthen_levels holds {} levels, expected {TOWER_COUNT}",
            doc_levels.len()
        ));
    }
    let order = CompiledCatalog::with_current(|c| c.territory.tower_order[usize::from(red)]);
    let mut native = vec![0; TOWER_COUNT];
    for (doc_index, &level) in doc_levels.iter().enumerate() {
        if !(0..=MAX_TOWER_STRENGTHEN_LEVEL).contains(&level) {
            return Err(format!(
                "tower_strengthen_levels[{doc_index}] must be 0..={MAX_TOWER_STRENGTHEN_LEVEL}"
            ));
        }
        native[order[doc_index]] = level;
    }
    Ok(native)
}

/// Translates native building tower strengthening levels into
/// document order (`[energy_tower, research_center]`).
///
/// # Errors
///
/// Returns an error when non-empty `native_levels` does not hold `TOWER_COUNT`
/// entries or any level lies outside `0..=MAX_TOWER_STRENGTHEN_LEVEL`.
pub fn doc_tower_levels(red: bool, native_levels: &[i32]) -> Result<Vec<i32>, String> {
    if native_levels.is_empty() {
        return Ok(vec![0; TOWER_COUNT]);
    }
    if native_levels.len() != TOWER_COUNT {
        return Err(format!(
            "towerStrengthenLevels holds {} levels, expected {TOWER_COUNT}",
            native_levels.len()
        ));
    }
    for (native_index, &level) in native_levels.iter().enumerate() {
        if !(0..=MAX_TOWER_STRENGTHEN_LEVEL).contains(&level) {
            return Err(format!(
                "native tower {native_index} level {level} must be 0..={MAX_TOWER_STRENGTHEN_LEVEL}"
            ));
        }
    }
    let order = CompiledCatalog::with_current(|c| c.territory.tower_order[usize::from(red)]);
    Ok(order.iter().map(|&native| native_levels[native]).collect())
}

const fn region_rect(region: &MapRegionSpec) -> Rect {
    Rect {
        min_x: region.x_min,
        min_y: region.y_min,
        max_x: region.x_min + region.width,
        max_y: region.y_min + region.height,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct TowerLayout {
    order: [[usize; TOWER_COUNT]; 2],
    own_towers: [(i64, i64); TOWER_COUNT],
    enemy_towers: [(i64, i64); TOWER_COUNT],
    world_towers: [((i64, i64), &'static str); TOWER_COUNT * 2],
}

type TowerSlot = Option<(usize, (i64, i64))>;

fn read_tower_layout(
    map_slug: &str,
    towers: &[MapTowerPlacement],
    tower_slots: &[String],
) -> Result<TowerLayout, String> {
    if tower_slots.len() != TOWER_COUNT {
        return Err(format!(
            "world.tower_slots holds {} entries, expected {TOWER_COUNT}",
            tower_slots.len()
        ));
    }
    let mut sides: [[TowerSlot; TOWER_COUNT]; 2] = [[None; TOWER_COUNT]; 2];
    let mut seen = [0usize; 2];
    for tower in towers {
        let seat = usize::try_from(tower.team)
            .ok()
            .filter(|seat| *seat < 2)
            .ok_or_else(|| format!("map {map_slug} tower has invalid team {}", tower.team))?;
        let doc_index = tower_slots
            .iter()
            .position(|slot| slot == &tower.structure)
            .ok_or_else(|| {
                format!(
                    "map {map_slug} tower structure {:?} is not in world.tower_slots",
                    tower.structure
                )
            })?;
        let native_index = seen[seat];
        seen[seat] += 1;
        if sides[seat][doc_index]
            .replace((native_index, (tower.x, tower.z)))
            .is_some()
        {
            return Err(format!(
                "map {map_slug} seat {seat} duplicates fixed tower slot {doc_index}"
            ));
        }
    }
    let mut order = [[0usize; TOWER_COUNT]; 2];
    let mut positions = [[(0i64, 0i64); TOWER_COUNT]; 2];
    for (seat, (slots, count)) in sides.into_iter().zip(seen).enumerate() {
        if count != TOWER_COUNT {
            return Err(format!(
                "map {map_slug} seat {seat} holds {count} towers, expected {TOWER_COUNT}"
            ));
        }
        for (doc_index, slot) in slots.into_iter().enumerate() {
            let (native_index, pos) = slot.ok_or_else(|| {
                format!("map {map_slug} seat {seat} misses fixed tower slot {doc_index}")
            })?;
            order[seat][doc_index] = native_index;
            positions[seat][doc_index] = pos;
        }
    }
    let own_towers = positions[0];
    let mut enemy_towers = positions[1];
    enemy_towers.sort_by_key(|&(x, y)| (x, y));
    let world_towers = [
        (positions[0][0], "blue Energy Tower"),
        (positions[0][1], "blue Research Center"),
        (positions[1][0], "red Energy Tower"),
        (positions[1][1], "red Research Center"),
    ];
    Ok(TowerLayout {
        order,
        own_towers,
        enemy_towers,
        world_towers,
    })
}

fn read_territory_for_map(
    map_slug: &str,
    seats: &[PlayerTerritorySpec],
) -> Result<Territory, String> {
    let [blue, red] = seats else {
        return Err(format!(
            "map {map_slug} holds {} territories, not 2",
            seats.len()
        ));
    };
    let regions = |seat: &PlayerTerritorySpec| -> Result<(Rect, Vec<Rect>), String> {
        let main = seat
            .regions
            .iter()
            .find(|region| region.id == seat.main_region)
            .ok_or_else(|| format!("map {map_slug} has no region {}", seat.main_region))
            .map(region_rect)?;
        let mut flanks = seat
            .regions
            .iter()
            .filter(|region| region.id != seat.main_region)
            .map(region_rect)
            .collect::<Vec<_>>();
        flanks.sort_by_key(|rect| rect.min_x);
        Ok((main, flanks))
    };
    let (main, flanks) = regions(blue)?;
    let [left_flank, right_flank] = flanks[..] else {
        return Err(format!(
            "map {map_slug} gives a side {} flanks, not 2",
            flanks.len()
        ));
    };
    let (red_main, red_flanks) = regions(red)?;
    let mut turned = flanks.iter().map(|rect| rect.turned()).collect::<Vec<_>>();
    turned.sort_by_key(|rect| rect.min_x);
    if red_main != main.turned() || red_flanks != turned {
        return Err(format!(
            "map {map_slug} does not give red blue's territory turned half a turn"
        ));
    }
    let bound = [main, left_flank, right_flank, red_main]
        .into_iter()
        .chain(red_flanks)
        .reduce(Rect::union)
        .expect("a territory has regions");
    Ok(Territory {
        main,
        left_flank,
        right_flank,
        bound,
    })
}

fn read_maps(rules: &PackRules, ids: &ResolvedIds) -> Result<MapDefaults, String> {
    let single_mode = rules.single_mode()?;
    let map_entries: Vec<(i32, &str)> = if let Some((_, mode)) = single_mode {
        mode.opening
            .scenarios
            .iter()
            .map(|(scenario_slug, scenario)| {
                let &id = ids
                    .scenarios
                    .get(scenario_slug)
                    .ok_or_else(|| format!("missing resolved id for scenario {scenario_slug:?}"))?;
                Ok((id, scenario.map.as_str()))
            })
            .collect::<Result<Vec<_>, String>>()?
    } else {
        rules
            .maps
            .keys()
            .map(|map_slug| {
                let &id = ids
                    .scenarios
                    .get(map_slug)
                    .ok_or_else(|| format!("missing resolved id for map {map_slug:?}"))?;
                Ok((id, map_slug.as_str()))
            })
            .collect::<Result<Vec<_>, String>>()?
    };

    let default_map_id = if let Some((_, mode)) = single_mode {
        *ids.scenarios
            .get(&mode.opening.default_scenario)
            .ok_or_else(|| {
                format!(
                    "default_scenario {:?} is not listed in scenarios",
                    mode.opening.default_scenario
                )
            })?
    } else {
        map_entries
            .iter()
            .min_by_key(|&&(id, map_slug)| {
                let crystals = rules
                    .maps
                    .get(map_slug)
                    .map_or(usize::MAX, |m| m.crystals.len());
                (crystals, id)
            })
            .map(|&(id, _)| id)
            .ok_or("no map")?
    };

    let mut iter = map_entries.iter().map(|&(_, slug)| slug);
    let first_slug = iter.next().ok_or("no map")?;
    let first_map = rules
        .maps
        .get(first_slug)
        .ok_or_else(|| format!("map {first_slug:?} is not in rules.maps"))?;
    let towers = read_tower_layout(
        first_slug,
        rules.map_towers(first_map),
        &rules.world.tower_slots,
    )?;
    let territory = read_territory_for_map(first_slug, rules.map_territories(first_map))?;

    for slug in iter {
        let map = rules
            .maps
            .get(slug)
            .ok_or_else(|| format!("map {slug:?} is not in rules.maps"))?;
        if read_tower_layout(slug, rules.map_towers(map), &rules.world.tower_slots)? != towers {
            return Err("the standard maps place fixed towers differently".to_owned());
        }
        if read_territory_for_map(slug, rules.map_territories(map))? != territory {
            return Err("the standard maps lay out different territories".to_owned());
        }
    }

    let enemy_tower_protection_range = towers
        .enemy_towers
        .iter()
        .map(|&(_, y)| (territory.bound.max_y - y).max(0))
        .min()
        .unwrap_or(0);
    Ok(MapDefaults {
        default_map_id,
        territory,
        tower_order: towers.order,
        own_towers: towers.own_towers,
        enemy_towers: towers.enemy_towers,
        world_towers: towers.world_towers,
        enemy_tower_protection_range,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The standard maps' board: a 600 by 300 metre main region and two 60 by
    /// 300 metre flanks beyond the middle, inside a 720 by 620 metre map.
    #[test]
    fn the_standard_board() {
        let _scope = CompiledCatalog::enter_scope(CompiledCatalog::test_reference());
        let territory = territory();
        assert_eq!(
            territory.main,
            Rect {
                min_x: -300,
                min_y: -310,
                max_x: 300,
                max_y: -10
            }
        );
        assert_eq!(
            territory.left_flank,
            Rect {
                min_x: -360,
                min_y: 10,
                max_x: -300,
                max_y: 310
            }
        );
        assert_eq!(territory.right_flank.min_x, 300);
        assert_eq!(
            territory.bound,
            Rect {
                min_x: -360,
                min_y: -310,
                max_x: 360,
                max_y: 310
            }
        );
    }

    #[test]
    fn tower_mapping_keeps_energy_tower_first_in_documents() {
        let _scope = CompiledCatalog::enter_scope(CompiledCatalog::test_reference());
        assert_eq!(native_tower_index(false, 0).unwrap(), 0);
        assert_eq!(native_tower_index(false, 1).unwrap(), 1);
        assert_eq!(native_tower_index(true, 0).unwrap(), 1);
        assert_eq!(native_tower_index(true, 1).unwrap(), 0);
        assert_eq!(doc_tower_index(true, 0).unwrap(), 1);
        assert_eq!(doc_tower_index(true, 1).unwrap(), 0);

        assert_eq!(native_tower_levels(false, &[1, 3]).unwrap(), [1, 3]);
        assert_eq!(native_tower_levels(true, &[1, 3]).unwrap(), [3, 1]);
        assert_eq!(doc_tower_levels(true, &[3, 1]).unwrap(), [1, 3]);
        assert_eq!(doc_tower_levels(true, &[]).unwrap(), [0, 0]);
        assert_eq!(native_tower_levels(false, &[]).unwrap(), [] as [i32; 0]);
    }
}
