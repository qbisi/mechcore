//! Independently compiled physical maps, slots, structures, and coordinate transforms.
//!
//! Every physical map in `PackRules.maps` compiles purely from its own
//! `regions`, `slots`, `structures`, `structure_order`, and `crystals`, with
//! zero dependence on game modes or scenario tables.

use std::collections::BTreeMap;

use crate::pack_rules::{
    MapRegionSpec, MapRegionType, MapSpec, PackRules, ResolvedIds, SlotFacing, StructureSpec,
};
use crate::types::{Rect, Territory};

const fn region_rect(region: &MapRegionSpec) -> Rect {
    Rect {
        min_x: region.x,
        min_y: region.y,
        max_x: region.x + region.width,
        max_y: region.y + region.height,
    }
}

/// A compiled deployment region bound to one slot, in both world and slot-local frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledSlotRegion {
    pub slug: String,
    pub kind: MapRegionType,
    pub world: Rect,
    pub local: Rect,
}

/// A compiled map-owned structure instance in both world and slot-local frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledMapStructure {
    /// Unique structure instance ID on this map (e.g. `"south_energy"`).
    pub id: String,
    /// Structure type slug in `rules.structures` (e.g. `"energy_tower"`).
    pub structure_type: String,
    /// Owning slot slug (e.g. `"south"`).
    pub slot: String,
    /// World horizontal `(x, y)` coordinates in whole metres.
    pub world: (i64, i64),
    /// Slot-local `(x, y)` coordinates in whole metres.
    pub local: (i64, i64),
    /// Deployment footprint `(width, depth)` in whole metres from `rules.structures`.
    pub footprint: (i64, i64),
    /// Maximum strengthen level supported by this tower structure (`levels.len() - 1`).
    pub max_level: i32,
    /// Map-wide registration ordinal (`0..structures.len()`), independent of key sorting.
    pub order: usize,
}

/// A compiled map slot holding its facing, referenced regions, and owned structures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledSlot {
    pub slug: String,
    pub facing: SlotFacing,
    pub regions: Vec<CompiledSlotRegion>,
    /// Structures belonging to this slot in the map's explicit registration order.
    pub structures: Vec<CompiledMapStructure>,
}

/// One fixed map tower in world coordinates for collision and diagnostic reporting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledWorldTower {
    pub id: String,
    pub structure_type: String,
    pub slot: String,
    pub seat: usize,
    pub world: (i64, i64),
    pub footprint: (i64, i64),
}

/// Local-frame `(center, footprint)` pair for one fixed map tower.
pub type LocalTowerFootprint = ((i64, i64), (i64, i64));

/// Independently compiled physical map geometry, slots, and structures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledMap {
    pub slug: String,
    pub regions: BTreeMap<String, (MapRegionType, Rect)>,
    pub bound: Rect,
    pub slots: BTreeMap<String, CompiledSlot>,
    /// All map structures in explicit map registration order.
    pub structures: Vec<CompiledMapStructure>,
    pub crystal_count: usize,
}

impl CompiledMap {
    /// Compiles one physical map spec against `structure_defs`.
    ///
    /// # Errors
    ///
    /// Returns an error if the map defines no regions or references unknown
    /// slots, regions, or non-tower structures.
    pub fn from_spec(
        slug: &str,
        map: &MapSpec,
        structure_defs: &BTreeMap<String, StructureSpec>,
    ) -> Result<Self, String> {
        let mut regions = BTreeMap::new();
        let mut bound: Option<Rect> = None;
        for (region_slug, spec) in &map.regions {
            let rect = region_rect(spec);
            bound = Some(match bound {
                Some(acc) => acc.union(rect),
                None => rect,
            });
            regions.insert(region_slug.clone(), (spec.kind, rect));
        }
        let bound = bound.ok_or_else(|| format!("map {slug:?} defines no regions"))?;

        let mut structures = Vec::with_capacity(map.structures.len());
        let mut slot_structures: BTreeMap<&str, Vec<CompiledMapStructure>> = BTreeMap::new();
        for (order, (id, placed)) in map.ordered_structures().into_iter().enumerate() {
            let slot_spec = map.slots.get(&placed.slot).ok_or_else(|| {
                format!(
                    "map {slug:?} structure {id:?} references unknown slot {:?}",
                    placed.slot
                )
            })?;
            let Some(StructureSpec::Tower {
                footprint, levels, ..
            }) = structure_defs.get(&placed.structure_type)
            else {
                return Err(format!(
                    "map {slug:?} structure {id:?} references non-tower structure {:?}",
                    placed.structure_type
                ));
            };
            let max_level = i32::try_from(levels.len().saturating_sub(1)).map_err(|_| {
                format!(
                    "map {slug:?} structure {id:?} levels count {} overflows i32",
                    levels.len()
                )
            })?;
            let local = slot_spec.facing.world_to_local(placed.x, placed.y);
            let compiled = CompiledMapStructure {
                id: id.to_owned(),
                structure_type: placed.structure_type.clone(),
                slot: placed.slot.clone(),
                world: (placed.x, placed.y),
                local,
                footprint: (footprint.width, footprint.depth),
                max_level,
                order,
            };
            slot_structures
                .entry(placed.slot.as_str())
                .or_default()
                .push(compiled.clone());
            structures.push(compiled);
        }

        let mut slots = BTreeMap::new();
        for (slot_slug, slot_spec) in &map.slots {
            let mut slot_regions = Vec::with_capacity(slot_spec.regions.len());
            for region_slug in &slot_spec.regions {
                let &(kind, world) = regions.get(region_slug).ok_or_else(|| {
                    format!(
                        "map {slug:?} slot {slot_slug:?} references unknown region {region_slug:?}"
                    )
                })?;
                let local = world.world_to_local(slot_spec.facing);
                slot_regions.push(CompiledSlotRegion {
                    slug: region_slug.clone(),
                    kind,
                    world,
                    local,
                });
            }
            slots.insert(
                slot_slug.clone(),
                CompiledSlot {
                    slug: slot_slug.clone(),
                    facing: slot_spec.facing,
                    regions: slot_regions,
                    structures: slot_structures
                        .remove(slot_slug.as_str())
                        .unwrap_or_default(),
                },
            );
        }

        Ok(Self {
            slug: slug.to_owned(),
            regions,
            bound,
            slots,
            structures,
            crystal_count: map.crystals.len(),
        })
    }

    /// Resolves `[blue_slot, red_slot]` slugs for a standard 2-slot map.
    ///
    /// # Errors
    ///
    /// Returns an error if the map does not have exactly 2 slots, if explicit
    /// `seats` reference duplicate or unknown slots, or if standalone binding
    /// cannot find one `north`-facing and one `south`-facing slot.
    pub fn resolve_1v1_slot_slugs<'a>(
        &'a self,
        seats: Option<&'a [String; 2]>,
    ) -> Result<(&'a str, &'a str), String> {
        if self.slots.len() != 2 {
            let names: Vec<&str> = self.slots.keys().map(String::as_str).collect();
            return Err(format!(
                "map {:?} defines {} slots ({}); the standard 1v1 executor requires exactly 2 slots",
                self.slug,
                self.slots.len(),
                names.join(", ")
            ));
        }
        if let Some([s0, s1]) = seats {
            if s0 == s1 {
                return Err(format!(
                    "map {:?} 1v1 binding assigns duplicate slot {s0:?}",
                    self.slug
                ));
            }
            if !self.slots.contains_key(s0) {
                return Err(format!(
                    "map {:?} 1v1 binding references unknown blue slot {s0:?}",
                    self.slug
                ));
            }
            if !self.slots.contains_key(s1) {
                return Err(format!(
                    "map {:?} 1v1 binding references unknown red slot {s1:?}",
                    self.slug
                ));
            }
            return Ok((s0.as_str(), s1.as_str()));
        }
        let north_facing: Vec<&str> = self
            .slots
            .values()
            .filter(|s| s.facing == SlotFacing::North)
            .map(|s| s.slug.as_str())
            .collect();
        let south_facing: Vec<&str> = self
            .slots
            .values()
            .filter(|s| s.facing == SlotFacing::South)
            .map(|s| s.slug.as_str())
            .collect();
        match (north_facing.as_slice(), south_facing.as_slice()) {
            ([blue], [red]) => Ok((*blue, *red)),
            _ => Err(format!(
                "map {:?} cannot bind standalone 1v1 slots: expected one `north`-facing and one `south`-facing slot",
                self.slug
            )),
        }
    }

    /// Computes a slot's local [`Territory`] (1 main region + 0 or 2 non-overlapping flanks).
    ///
    /// # Errors
    ///
    /// Returns an error if the slot does not have exactly 1 main region, has
    /// overlapping region interiors, or has a flank count other than 0 or 2.
    pub fn build_slot_territory(&self, slot: &CompiledSlot) -> Result<Territory, String> {
        let mains: Vec<Rect> = slot
            .regions
            .iter()
            .filter(|r| r.kind == MapRegionType::Main)
            .map(|r| r.local)
            .collect();
        let [main] = mains[..] else {
            return Err(format!(
                "map {:?} slot {:?} defines {} main regions, expected 1",
                self.slug,
                slot.slug,
                mains.len()
            ));
        };
        let mut flanks: Vec<Rect> = slot
            .regions
            .iter()
            .filter(|r| r.kind == MapRegionType::Flank)
            .map(|r| r.local)
            .collect();
        flanks.sort_by_key(|rect| (rect.min_x, rect.min_y));
        let (left_flank, right_flank) = match flanks.as_slice() {
            [] => {
                let empty = Rect {
                    min_x: 0,
                    min_y: 0,
                    max_x: 0,
                    max_y: 0,
                };
                (empty, empty)
            }
            [left, right] => {
                if main.overlaps_interior(*left)
                    || main.overlaps_interior(*right)
                    || left.overlaps_interior(*right)
                {
                    return Err(format!(
                        "map {:?} slot {:?} has overlapping main/flank region interiors",
                        self.slug, slot.slug
                    ));
                }
                (*left, *right)
            }
            _ => {
                return Err(format!(
                    "map {:?} slot {:?} defines {} flank regions; standard 1v1 supports 0 or 2 flanks",
                    self.slug,
                    slot.slug,
                    flanks.len()
                ));
            }
        };
        let bound = self.bound.world_to_local(slot.facing);
        Ok(Territory {
            main,
            left_flank,
            right_flank,
            bound,
        })
    }
}

/// Orders a slot's structures into `(native_order, doc_order, tower_order)`
/// where `tower_order[doc_idx] = native_idx`.
#[must_use]
pub fn order_side_structures(
    slot: &CompiledSlot,
) -> (
    Vec<CompiledMapStructure>,
    Vec<CompiledMapStructure>,
    Vec<usize>,
) {
    let native = slot.structures.clone();
    let mut indexed: Vec<(usize, CompiledMapStructure)> =
        native.iter().cloned().enumerate().collect();
    indexed.sort_by_key(|(_, s)| (s.local.0, s.local.1));
    let tower_order: Vec<usize> = indexed.iter().map(|(native_idx, _)| *native_idx).collect();
    let doc: Vec<CompiledMapStructure> = indexed.into_iter().map(|(_, s)| s).collect();
    (native, doc, tower_order)
}

/// Transforms opposing structures into `seat_facing`'s local frame, sorted by `(x, y)`.
#[must_use]
pub fn enemy_towers_in_local(
    seat_facing: SlotFacing,
    enemy: &[CompiledMapStructure],
) -> Vec<(i64, i64)> {
    let mut positions: Vec<(i64, i64)> = enemy
        .iter()
        .map(|s| seat_facing.world_to_local(s.world.0, s.world.1))
        .collect();
    positions.sort_unstable();
    positions
}

/// Computes base enemy tower protection range in metres from battlefield `bound`.
#[must_use]
pub fn protection_range(bound: Rect, enemy_towers: &[(i64, i64)]) -> i64 {
    enemy_towers
        .iter()
        .map(|&(_, y)| (bound.max_y - y).max(0))
        .min()
        .unwrap_or(0)
}

/// Pure static registry of independently compiled physical maps (zero mode dependency).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhysicalMapRegistry {
    pub maps: BTreeMap<String, CompiledMap>,
    /// Default physical map slug chosen purely from physical maps (fewest
    /// crystals, tie-broken by map slug).
    pub default_physical_map: String,
    /// Physical map ID (`ids.maps_by_id`) -> physical map slug.
    pub physical_map_ids: BTreeMap<i32, String>,
}

impl PhysicalMapRegistry {
    /// Compiles every physical map declared in `rules.maps`.
    ///
    /// # Errors
    ///
    /// Returns an error if no maps are defined or any map fails spatial compilation.
    pub fn from_pack_rules(rules: &PackRules, ids: &ResolvedIds) -> Result<Self, String> {
        let mut maps = BTreeMap::new();
        for (map_slug, spec) in &rules.maps {
            let compiled = CompiledMap::from_spec(map_slug, spec, &rules.structures)?;
            maps.insert(map_slug.clone(), compiled);
        }
        if maps.is_empty() {
            return Err("catalog maps section defines no map".to_owned());
        }
        let default_physical_map = maps
            .values()
            .min_by_key(|m| (m.crystal_count, m.slug.as_str()))
            .map(|m| m.slug.clone())
            .ok_or_else(|| "no physical map".to_owned())?;
        Ok(Self {
            maps,
            default_physical_map,
            physical_map_ids: ids.maps_by_id.clone(),
        })
    }

    /// Looks up a compiled physical map by slug.
    #[must_use]
    pub fn get(&self, slug: &str) -> Option<&CompiledMap> {
        self.maps.get(slug)
    }

    /// Looks up a compiled physical map by its static physical map ID.
    #[must_use]
    pub fn by_physical_id(&self, id: i32) -> Option<&CompiledMap> {
        let slug = self.physical_map_ids.get(&id)?;
        self.maps.get(slug)
    }

    /// Returns the static numeric physical map ID for `map_slug`.
    #[must_use]
    pub fn physical_map_id_for_slug(&self, map_slug: &str) -> Option<i32> {
        self.physical_map_ids
            .iter()
            .find_map(|(&id, slug)| (slug == map_slug).then_some(id))
    }

    /// Returns the default physical map.
    #[must_use]
    pub fn default_map(&self) -> Option<&CompiledMap> {
        self.maps.get(&self.default_physical_map)
    }
}
