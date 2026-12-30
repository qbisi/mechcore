//! Per-map spatial compilation, coordinate transforms, and 1v1 slot binding.
//!
//! Every physical map in `PackRules.maps` is compiled independently from its
//! own `regions`, `slots`, `structures`, `structure_order`, and `crystals`,
//! with zero dependence on a "first map represents all maps" assumption or on
//! `primary_mode`.
//!
//! Maps declare player- and team-agnostic named `slots` (including 4+ slots
//! with shared regions). The current 1v1 executor binds two opposing
//! north/south slots via [`CompiledMap::bind_1v1`] and fails closed on
//! unsupported slot counts or orientations without blocking other maps in the
//! same pack.

use std::collections::BTreeMap;

use crate::CompiledCatalog;
use crate::layout::{Position, Region, TOWER_COUNT};
use mechcore_modpack::pack_rules::{
    MapRegionSpec, MapRegionType, MapSpec, PackRules, ResolvedIds, SlotFacing, StructureSpec,
};

/// An axis-aligned rectangle in metres: least corner to greatest corner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub min_x: i64,
    pub min_y: i64,
    pub max_x: i64,
    pub max_y: i64,
}

impl Rect {
    /// Converts a world-space rectangle into `facing`'s local frame using exact
    /// integer arithmetic.
    #[must_use]
    pub const fn world_to_local(self, facing: SlotFacing) -> Self {
        let (ax, ay) = facing.world_to_local(self.min_x, self.min_y);
        let (bx, by) = facing.world_to_local(self.max_x, self.max_y);
        Self {
            min_x: if ax < bx { ax } else { bx },
            min_y: if ay < by { ay } else { by },
            max_x: if ax > bx { ax } else { bx },
            max_y: if ay > by { ay } else { by },
        }
    }

    /// Converts a slot-local rectangle back into world space using exact
    /// integer arithmetic.
    #[must_use]
    pub const fn local_to_world(self, facing: SlotFacing) -> Self {
        let (ax, ay) = facing.local_to_world(self.min_x, self.min_y);
        let (bx, by) = facing.local_to_world(self.max_x, self.max_y);
        Self {
            min_x: if ax < bx { ax } else { bx },
            min_y: if ay < by { ay } else { by },
            max_x: if ax > bx { ax } else { bx },
            max_y: if ay > by { ay } else { by },
        }
    }

    #[must_use]
    pub const fn contains(self, x: i64, y: i64) -> bool {
        x >= self.min_x && x <= self.max_x && y >= self.min_y && y <= self.max_y
    }

    #[must_use]
    pub const fn overlaps_interior(self, other: Self) -> bool {
        self.min_x < other.max_x
            && other.min_x < self.max_x
            && self.min_y < other.max_y
            && other.min_y < self.max_y
    }

    #[must_use]
    pub const fn union(self, other: Self) -> Self {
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

const fn region_rect(region: &MapRegionSpec) -> Rect {
    Rect {
        min_x: region.x,
        min_y: region.y,
        max_x: region.x + region.width,
        max_y: region.y + region.height,
    }
}

/// A side's regions in its own frame, and the map's bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Territory {
    /// The main deployment region.
    pub main: Rect,
    /// The flank whose local `x` is negative (or an empty rect if the map has no flanks).
    pub left_flank: Rect,
    /// The flank whose local `x` is positive (or an empty rect if the map has no flanks).
    pub right_flank: Rect,
    /// The least rectangle holding every region on the map, in the side's frame.
    pub bound: Rect,
}

impl Territory {
    /// Whether this territory includes flank deployment regions.
    #[must_use]
    pub const fn has_flanks(self) -> bool {
        self.left_flank.max_x > self.left_flank.min_x
            && self.right_flank.max_x > self.right_flank.min_x
    }

    /// Classifies a side-local `position` into its deployment [`Region`] using
    /// actual region rectangle membership first, falling back to spatial zones
    /// only for out-of-bounds positions.
    #[must_use]
    pub const fn region_of(self, position: Position) -> Region {
        if !self.has_flanks() {
            return Region::Main;
        }
        let x = position.x as i64;
        let y = position.y as i64;
        if self.main.contains(x, y) {
            return Region::Main;
        }
        if self.left_flank.contains(x, y) {
            return Region::LeftFlank;
        }
        if self.right_flank.contains(x, y) {
            return Region::RightFlank;
        }
        let flank_min_y = if self.left_flank.min_y < self.right_flank.min_y {
            self.left_flank.min_y
        } else {
            self.right_flank.min_y
        };
        if y < flank_min_y {
            return Region::Main;
        }
        let split_x = i64::midpoint(self.left_flank.max_x, self.right_flank.min_x);
        if x < split_x {
            Region::LeftFlank
        } else {
            Region::RightFlank
        }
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
    /// Map-wide registration ordinal (`0..structures.len()`), independent of JSON key sorting.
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
    pub(crate) fn from_spec(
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

    /// Binds this physical map to the standard 2-side 1v1 executor.
    ///
    /// When `seats` is `Some([blue_slot, red_slot])`, those explicit slot slugs
    /// are used (e.g. from a mode scenario). Otherwise, standalone 1v1 binding
    /// requires exactly two slots with unambiguous opposing `north`/`south`
    /// facings. Any unsupported slot count (such as a 4-slot map with shared
    /// regions) or unsupported facing fails closed here.
    ///
    /// # Errors
    ///
    /// Returns a descriptive error if the map cannot be executed by the current
    /// standard 1v1 executor.
    pub fn bind_1v1(&self, seats: Option<&[String; 2]>) -> Result<Standard1v1Map, String> {
        let (blue_slot_slug, red_slot_slug) = self.resolve_1v1_slot_slugs(seats)?;
        let blue_slot = &self.slots[blue_slot_slug];
        let red_slot = &self.slots[red_slot_slug];
        if blue_slot.facing != SlotFacing::North || red_slot.facing != SlotFacing::South {
            return Err(format!(
                "map {:?} binds slots ({:?} facing {:?}, {:?} facing {:?}); the standard 1v1 executor requires blue facing `north` and red facing `south`",
                self.slug, blue_slot_slug, blue_slot.facing, red_slot_slug, red_slot.facing
            ));
        }
        if blue_slot.structures.len() != TOWER_COUNT || red_slot.structures.len() != TOWER_COUNT {
            return Err(format!(
                "map {:?} binds slots with ({}, {}) structures; the standard 1v1 executor requires {TOWER_COUNT} towers per side",
                self.slug,
                blue_slot.structures.len(),
                red_slot.structures.len(),
            ));
        }

        let blue_territory = self.build_slot_territory(blue_slot)?;
        let red_territory = self.build_slot_territory(red_slot)?;
        let (blue_native, blue_doc, blue_order) = order_side_structures(blue_slot);
        let (red_native, red_doc, red_order) = order_side_structures(red_slot);

        let blue_own: Vec<((i64, i64), (i64, i64))> =
            blue_doc.iter().map(|s| (s.local, s.footprint)).collect();
        let red_own: Vec<((i64, i64), (i64, i64))> =
            red_doc.iter().map(|s| (s.local, s.footprint)).collect();

        let blue_enemy = enemy_towers_in_local(blue_slot.facing, &red_doc);
        let red_enemy = enemy_towers_in_local(red_slot.facing, &blue_doc);

        let blue_protection = protection_range(blue_territory.bound, &blue_enemy);
        let red_protection = protection_range(red_territory.bound, &red_enemy);

        let mut world_towers = Vec::with_capacity(self.structures.len());
        for s in &self.structures {
            let seat = if s.slot == blue_slot_slug {
                0
            } else if s.slot == red_slot_slug {
                1
            } else {
                continue;
            };
            world_towers.push(CompiledWorldTower {
                id: s.id.clone(),
                structure_type: s.structure_type.clone(),
                slot: s.slot.clone(),
                seat,
                world: s.world,
                footprint: s.footprint,
            });
        }

        Ok(Standard1v1Map {
            map_slug: self.slug.clone(),
            slots: [blue_slot_slug.to_owned(), red_slot_slug.to_owned()],
            world_bound: self.bound,
            side_territories: [blue_territory, red_territory],
            native_structures: [blue_native, red_native],
            doc_structures: [blue_doc, red_doc],
            tower_order: [blue_order, red_order],
            own_towers: [blue_own, red_own],
            enemy_towers: [blue_enemy, red_enemy],
            world_towers,
            enemy_tower_protection_range: [blue_protection, red_protection],
        })
    }

    fn resolve_1v1_slot_slugs<'a>(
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

    fn build_slot_territory(&self, slot: &CompiledSlot) -> Result<Territory, String> {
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

fn order_side_structures(
    slot: &CompiledSlot,
) -> (
    Vec<CompiledMapStructure>,
    Vec<CompiledMapStructure>,
    Vec<usize>,
) {
    let native = slot.structures.clone();
    let mut indexed: Vec<(usize, CompiledMapStructure)> =
        native.iter().cloned().enumerate().collect();
    // Side-local document ordering sorts by slot-local `(x, y)` — never by
    // structure type name or JSON key — so same-type towers and red reversal
    // remain unambiguous and key-order-independent.
    indexed.sort_by_key(|(_, s)| (s.local.0, s.local.1));
    let tower_order: Vec<usize> = indexed.iter().map(|(native_idx, _)| *native_idx).collect();
    let doc: Vec<CompiledMapStructure> = indexed.into_iter().map(|(_, s)| s).collect();
    (native, doc, tower_order)
}

fn enemy_towers_in_local(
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

fn protection_range(bound: Rect, enemy_towers: &[(i64, i64)]) -> i64 {
    enemy_towers
        .iter()
        .map(|&(_, y)| (bound.max_y - y).max(0))
        .min()
        .unwrap_or(0)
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

/// A physical map bound to the standard 2-side 1v1 executor (`seat 0 = blue`, `seat 1 = red`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Standard1v1Map {
    pub map_slug: String,
    pub slots: [String; 2],
    pub world_bound: Rect,
    pub side_territories: [Territory; 2],
    /// Per-seat structures in the map's explicit native/loader order.
    pub native_structures: [Vec<CompiledMapStructure>; 2],
    /// Per-seat structures in side-local document order `(local_x, local_y)`.
    pub doc_structures: [Vec<CompiledMapStructure>; 2],
    /// `tower_order[seat][doc_index] = native_index`.
    pub tower_order: [Vec<usize>; 2],
    /// Per-seat own towers as `(local_center, footprint)` in document order.
    pub own_towers: [Vec<LocalTowerFootprint>; 2],
    /// Per-seat opposing towers in the seat's local frame, sorted by `(x, y)`.
    pub enemy_towers: [Vec<(i64, i64)>; 2],
    /// All map towers in map registration order, in world coordinates.
    pub world_towers: Vec<CompiledWorldTower>,
    /// Minimum clear distance from an enemy tower centre before adding a skill's
    /// exclusion radius, in metres, per seat.
    pub enemy_tower_protection_range: [i64; 2],
}

impl Standard1v1Map {
    #[must_use]
    pub const fn side_territory(&self, red: bool) -> Territory {
        self.side_territories[if red { 1 } else { 0 }]
    }

    /// Returns a side's deployment region in world coordinates (metres), or
    /// `None` for flank regions on a map without flanks.
    #[must_use]
    pub const fn side_region_world_rect(&self, red: bool, region: Region) -> Option<Rect> {
        let territory = self.side_territory(red);
        let local = match region {
            Region::Main => territory.main,
            Region::LeftFlank => {
                if !territory.has_flanks() {
                    return None;
                }
                territory.left_flank
            }
            Region::RightFlank => {
                if !territory.has_flanks() {
                    return None;
                }
                territory.right_flank
            }
        };
        let facing = if red {
            SlotFacing::South
        } else {
            SlotFacing::North
        };
        Some(local.local_to_world(facing))
    }

    #[must_use]
    pub fn region_of(&self, red: bool, position: Position) -> Region {
        self.side_territories[usize::from(red)].region_of(position)
    }

    #[must_use]
    pub fn slot_teams(&self) -> BTreeMap<String, u32> {
        BTreeMap::from([(self.slots[0].clone(), 0), (self.slots[1].clone(), 1)])
    }

    #[must_use]
    pub fn own_towers_local(&self, red: bool) -> &[LocalTowerFootprint] {
        &self.own_towers[usize::from(red)]
    }

    #[must_use]
    pub fn enemy_towers_local(&self, red: bool) -> &[(i64, i64)] {
        &self.enemy_towers[usize::from(red)]
    }

    #[must_use]
    pub const fn enemy_tower_protection_range(&self, red: bool) -> i64 {
        self.enemy_tower_protection_range[if red { 1 } else { 0 }]
    }

    #[must_use]
    pub fn doc_structures(&self, red: bool) -> &[CompiledMapStructure] {
        &self.doc_structures[usize::from(red)]
    }

    #[must_use]
    pub fn native_structures(&self, red: bool) -> &[CompiledMapStructure] {
        &self.native_structures[usize::from(red)]
    }

    /// Finds the document-order index (`0..`) of the tower on `red`'s side
    /// standing at world coordinates `(world_x, world_y)`.
    #[must_use]
    pub fn doc_tower_index_at_world(&self, red: bool, world_x: i64, world_y: i64) -> Option<usize> {
        self.doc_structures[usize::from(red)]
            .iter()
            .position(|s| s.world == (world_x, world_y))
    }

    /// Translates a document tower index into the seat's native building list index.
    ///
    /// # Errors
    ///
    /// Returns an error if `doc_index` is outside the seat's tower count.
    pub fn native_tower_index(&self, red: bool, doc_index: i32) -> Result<i32, String> {
        let order = &self.tower_order[usize::from(red)];
        let slot = usize::try_from(doc_index)
            .ok()
            .filter(|slot| *slot < order.len())
            .ok_or_else(|| format!("tower index {doc_index} is out of range 0..{}", order.len()))?;
        i32::try_from(order[slot]).map_err(|error| error.to_string())
    }

    /// Translates a seat's native building list index into the document tower index.
    ///
    /// # Errors
    ///
    /// Returns an error if `native_index` is outside the seat's tower count.
    pub fn doc_tower_index(&self, red: bool, native_index: i32) -> Result<i32, String> {
        let order = &self.tower_order[usize::from(red)];
        let native = usize::try_from(native_index)
            .ok()
            .filter(|index| *index < order.len())
            .ok_or_else(|| {
                format!(
                    "native tower index {native_index} is out of range 0..{}",
                    order.len()
                )
            })?;
        let slot = order
            .iter()
            .position(|&entry| entry == native)
            .ok_or_else(|| format!("native tower index {native_index} has no document slot"))?;
        i32::try_from(slot).map_err(|error| error.to_string())
    }

    /// Translates document `tower_strengthen_levels` into native building order.
    ///
    /// # Errors
    ///
    /// Returns an error when non-empty `doc_levels` does not match the seat's
    /// tower count or any level lies outside its tower's `0..=max_level`.
    pub fn native_tower_levels(&self, red: bool, doc_levels: &[i32]) -> Result<Vec<i32>, String> {
        if doc_levels.is_empty() {
            return Ok(Vec::new());
        }
        let seat = usize::from(red);
        let order = &self.tower_order[seat];
        let docs = &self.doc_structures[seat];
        if doc_levels.len() != order.len() {
            return Err(format!(
                "tower_strengthen_levels holds {} levels, expected {}",
                doc_levels.len(),
                order.len()
            ));
        }
        let mut native = vec![0; order.len()];
        for (doc_index, &level) in doc_levels.iter().enumerate() {
            let max_level = docs[doc_index].max_level;
            if !(0..=max_level).contains(&level) {
                return Err(format!(
                    "tower_strengthen_levels[{doc_index}] must be 0..={max_level}"
                ));
            }
            native[order[doc_index]] = level;
        }
        Ok(native)
    }

    /// Translates native building tower strengthening levels into document order.
    ///
    /// # Errors
    ///
    /// Returns an error when non-empty `native_levels` does not match the seat's
    /// tower count or any level lies outside its tower's `0..=max_level`.
    pub fn doc_tower_levels(&self, red: bool, native_levels: &[i32]) -> Result<Vec<i32>, String> {
        let seat = usize::from(red);
        let order = &self.tower_order[seat];
        let natives = &self.native_structures[seat];
        if native_levels.is_empty() {
            return Ok(vec![0; order.len()]);
        }
        if native_levels.len() != order.len() {
            return Err(format!(
                "towerStrengthenLevels holds {} levels, expected {}",
                native_levels.len(),
                order.len()
            ));
        }
        for (native_index, &level) in native_levels.iter().enumerate() {
            let max_level = natives[native_index].max_level;
            if !(0..=max_level).contains(&level) {
                return Err(format!(
                    "native tower {native_index} level {level} must be 0..={max_level}"
                ));
            }
        }
        Ok(order.iter().map(|&native| native_levels[native]).collect())
    }

    /// Associates per-side document-order tower strengthen levels with the
    /// map's unique structure instance IDs (omitting zero levels).
    ///
    /// # Errors
    ///
    /// Returns an error if a non-empty level slice does not match the side's
    /// tower count or contains a level outside its tower's `0..=max_level`.
    pub fn structure_levels_from_sides(
        &self,
        blue_doc_levels: &[i32],
        red_doc_levels: &[i32],
    ) -> Result<BTreeMap<String, i32>, String> {
        let mut out = BTreeMap::new();
        for (red, levels) in [(false, blue_doc_levels), (true, red_doc_levels)] {
            if levels.is_empty() {
                continue;
            }
            let docs = &self.doc_structures[usize::from(red)];
            if levels.len() != docs.len() {
                return Err(format!(
                    "side {} tower_strengthen_levels holds {} levels, expected {}",
                    if red { "red" } else { "blue" },
                    levels.len(),
                    docs.len()
                ));
            }
            for (idx, (&level, structure)) in levels.iter().zip(docs.iter()).enumerate() {
                let max_level = structure.max_level;
                if !(0..=max_level).contains(&level) {
                    return Err(format!(
                        "side {} tower_strengthen_levels[{idx}] must be 0..={max_level}",
                        if red { "red" } else { "blue" }
                    ));
                }
                if level > 0 {
                    out.insert(structure.id.clone(), level);
                }
            }
        }
        Ok(out)
    }

    /// Validates root-level `structure_levels` against this bound 1v1 map's
    /// active structures, rejecting unknown instance IDs and out-of-range
    /// levels, and returns only non-zero entries.
    ///
    /// # Errors
    ///
    /// Returns an error if any structure instance ID does not exist on this
    /// map's bound slots or its level lies outside `0..=structure.max_level`.
    pub fn validate_structure_levels(
        &self,
        structure_levels: &BTreeMap<String, i32>,
    ) -> Result<BTreeMap<String, i32>, String> {
        let mut by_id: BTreeMap<&str, &CompiledMapStructure> = BTreeMap::new();
        for seat in 0..2 {
            for structure in &self.doc_structures[seat] {
                by_id.insert(structure.id.as_str(), structure);
            }
        }
        let mut out = BTreeMap::new();
        for (id, &level) in structure_levels {
            let Some(structure) = by_id.get(id.as_str()) else {
                return Err(format!(
                    "structure_levels references unknown structure {id:?} on map {:?}",
                    self.map_slug
                ));
            };
            if !(0..=structure.max_level).contains(&level) {
                return Err(format!(
                    "structure_levels[{id:?}] must be 0..={} (got {level})",
                    structure.max_level
                ));
            }
            if level > 0 {
                out.insert(id.clone(), level);
            }
        }
        Ok(out)
    }

    /// Extracts native-ordered per-tower strengthen levels for one side from
    /// validated root-level `structure_levels` (returning empty when all 0).
    #[must_use]
    pub fn native_tower_levels_from_structure_levels(
        &self,
        red: bool,
        structure_levels: &BTreeMap<String, i32>,
    ) -> Vec<i32> {
        let natives = &self.native_structures[usize::from(red)];
        let levels: Vec<i32> = natives
            .iter()
            .map(|s| structure_levels.get(&s.id).copied().unwrap_or(0))
            .collect();
        if levels.iter().all(|&level| level == 0) {
            Vec::new()
        } else {
            levels
        }
    }
}

/// Registry of independently compiled physical maps and optional mode scenario
/// bindings.
pub(crate) struct MapRegistry {
    pub(crate) maps: BTreeMap<String, CompiledMap>,
    /// Physical map slug selected independently of `primary_mode` (fewest
    /// crystals, tie-broken by map slug).
    pub(crate) default_physical_map: String,
    /// Legacy `map_id` default: scenario ID when a single mode is configured,
    /// or physical map ID in mode-less packs.
    pub(crate) default_map_id: i32,
    /// Physical map ID (`ids.maps_by_id`) -> physical map slug.
    pub(crate) physical_map_ids: BTreeMap<i32, String>,
    /// Scenario ID -> `(physical_map_slug, optional_scenario_slots)` populated
    /// strictly from mode opening scenarios.
    pub(crate) scenario_bindings: BTreeMap<i32, (String, Option<[String; 2]>)>,
    /// Cached 1v1 binding for the default map when it is 1v1-executable.
    pub(crate) default_1v1: Option<Standard1v1Map>,
}

impl MapRegistry {
    pub(crate) fn from_pack_rules(rules: &PackRules, ids: &ResolvedIds) -> Result<Self, String> {
        let mut maps = BTreeMap::new();
        for (map_slug, spec) in &rules.maps {
            let compiled = CompiledMap::from_spec(map_slug, spec, &rules.structures)?;
            maps.insert(map_slug.clone(), compiled);
        }
        if maps.is_empty() {
            return Err("catalog maps section defines no map".to_owned());
        }

        // Physical default map is chosen purely from physical maps (fewest
        // crystals, tie-broken by map slug) — never from `primary_mode`.
        let default_physical_map = maps
            .values()
            .min_by_key(|m| (m.crystal_count, m.slug.as_str()))
            .map(|m| m.slug.clone())
            .ok_or_else(|| "no physical map".to_owned())?;

        let physical_map_ids = ids.maps_by_id.clone();

        let mut scenario_bindings = BTreeMap::new();
        let default_map_id = if let Some((_, mode)) = rules.single_mode()? {
            for (sc_slug, sc) in &mode.opening.scenarios {
                let &id = ids
                    .scenarios
                    .get(sc_slug)
                    .ok_or_else(|| format!("missing resolved id for scenario {sc_slug:?}"))?;
                let slots = sc
                    .slots
                    .clone()
                    .or_else(|| mode.opening.scenario_defaults.slots.clone());
                scenario_bindings.insert(id, (sc.map.clone(), slots));
            }
            *ids.scenarios
                .get(&mode.opening.default_scenario)
                .ok_or_else(|| {
                    format!(
                        "default_scenario {:?} is not listed in scenarios",
                        mode.opening.default_scenario
                    )
                })?
        } else {
            *ids.maps.get(&default_physical_map).ok_or_else(|| {
                format!("missing resolved id for physical map {default_physical_map:?}")
            })?
        };

        let mut registry = Self {
            maps,
            default_physical_map,
            default_map_id,
            physical_map_ids,
            scenario_bindings,
            default_1v1: None,
        };
        // Eagerly cache the default 1v1 binding if the default map is
        // 1v1-executable; non-1v1 packs (e.g. 4-slot maps only) still compile
        // cleanly and fail closed at 1v1 execution time.
        registry.default_1v1 = registry.resolve_1v1(None).ok();
        Ok(registry)
    }

    pub(crate) fn resolve_map_for_id(
        &self,
        map_id: Option<i32>,
    ) -> Result<(&CompiledMap, Option<&[String; 2]>), String> {
        if let Some(id) = map_id {
            if !self.scenario_bindings.is_empty() {
                if let Some((slug, slots)) = self.scenario_bindings.get(&id) {
                    let map = self
                        .maps
                        .get(slug)
                        .ok_or_else(|| format!("scenario {id} references unknown map {slug:?}"))?;
                    return Ok((map, slots.as_ref()));
                }
                return Err(format!(
                    "map_id {id} is not a configured scenario; known ids are {}",
                    self.scenario_bindings
                        .keys()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            if let Some(slug) = self.physical_map_ids.get(&id) {
                let map = self
                    .maps
                    .get(slug)
                    .ok_or_else(|| format!("map_id {id} references unknown map {slug:?}"))?;
                return Ok((map, None));
            }
            return Err(format!(
                "map_id {id} is not a configured physical map; known ids are {}",
                self.physical_map_ids
                    .keys()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }

        if self.scenario_bindings.is_empty() {
            let map = self
                .maps
                .get(&self.default_physical_map)
                .ok_or_else(|| format!("default map {:?} missing", self.default_physical_map))?;
            Ok((map, None))
        } else {
            let (slug, slots) = self
                .scenario_bindings
                .get(&self.default_map_id)
                .ok_or_else(|| {
                    format!(
                        "default scenario map_id {} is not configured",
                        self.default_map_id
                    )
                })?;
            let map = self
                .maps
                .get(slug)
                .ok_or_else(|| format!("default scenario references unknown map {slug:?}"))?;
            Ok((map, slots.as_ref()))
        }
    }

    pub(crate) fn resolve_1v1(&self, map_id: Option<i32>) -> Result<Standard1v1Map, String> {
        let (map, slots) = self.resolve_map_for_id(map_id)?;
        map.bind_1v1(slots)
    }

    pub(crate) fn resolve_1v1_by_slug(
        &self,
        map_slug: &str,
        slots: Option<&[String; 2]>,
    ) -> Result<Standard1v1Map, String> {
        let map = self
            .maps
            .get(map_slug)
            .ok_or_else(|| format!("unknown physical map {map_slug:?}"))?;
        map.bind_1v1(slots)
    }

    pub(crate) fn resolve_1v1_physical(
        &self,
        map_slug: Option<&str>,
        slots: Option<&[String; 2]>,
    ) -> Result<Standard1v1Map, String> {
        let slug = map_slug.unwrap_or(&self.default_physical_map);
        self.resolve_1v1_by_slug(slug, slots)
    }

    pub(crate) fn scenario_ids_for_physical_map(&self, map_slug: &str) -> Vec<i32> {
        self.scenario_bindings
            .iter()
            .filter_map(|(&id, (slug, _))| (slug == map_slug).then_some(id))
            .collect()
    }

    pub(crate) fn physical_map_id_for_slug(&self, map_slug: &str) -> Option<i32> {
        self.physical_map_ids
            .iter()
            .find_map(|(&id, slug)| (slug == map_slug).then_some(id))
    }

    pub(crate) fn require_default_1v1(&self) -> Result<&Standard1v1Map, String> {
        if let Some(ref map) = self.default_1v1 {
            Ok(map)
        } else {
            // Re-run binding to return the exact reason the default map is not 1v1.
            self.resolve_1v1(None).map(|_| unreachable!())
        }
    }
}

/// The default 1v1 map's territory.
///
/// # Panics
///
/// Panics if the active catalog's default map is not a standard 1v1 map.
#[must_use]
pub fn territory() -> Territory {
    CompiledCatalog::with_current(|catalog| *catalog.territory())
}

/// Resolves the active catalog's default 1v1 map binding, if available.
#[must_use]
pub(crate) fn default_1v1_map() -> Option<Standard1v1Map> {
    CompiledCatalog::with_current(|catalog| catalog.maps.default_1v1.clone())
}

/// Translates a document tower index (`0 = energy_tower`, `1 = research_center`)
/// into the seat's native building list index on the default 1v1 map.
///
/// # Errors
///
/// Returns an error when `doc_index` is out of range or the default map is not 1v1.
pub fn native_tower_index(red: bool, doc_index: i32) -> Result<i32, String> {
    CompiledCatalog::try_with_current(|c| {
        c.maps
            .require_default_1v1()?
            .native_tower_index(red, doc_index)
    })
}

/// Translates a seat's native building list index into the document tower index
/// on the default 1v1 map.
///
/// # Errors
///
/// Returns an error when `native_index` is out of range or the default map is not 1v1.
pub fn doc_tower_index(red: bool, native_index: i32) -> Result<i32, String> {
    CompiledCatalog::try_with_current(|c| {
        c.maps
            .require_default_1v1()?
            .doc_tower_index(red, native_index)
    })
}

/// Translates document `tower_strengthen_levels` into native building order on
/// the default 1v1 map.
///
/// # Errors
///
/// Returns an error when non-empty `doc_levels` does not hold `TOWER_COUNT`
/// entries or any level lies outside `0..=MAX_TOWER_STRENGTHEN_LEVEL`.
pub fn native_tower_levels(red: bool, doc_levels: &[i32]) -> Result<Vec<i32>, String> {
    CompiledCatalog::try_with_current(|c| {
        c.maps
            .require_default_1v1()?
            .native_tower_levels(red, doc_levels)
    })
}

/// Translates native building tower strengthening levels into document order on
/// the default 1v1 map.
///
/// # Errors
///
/// Returns an error when non-empty `native_levels` does not hold `TOWER_COUNT`
/// entries or any level lies outside `0..=MAX_TOWER_STRENGTHEN_LEVEL`.
pub fn doc_tower_levels(red: bool, native_levels: &[i32]) -> Result<Vec<i32>, String> {
    CompiledCatalog::try_with_current(|c| {
        c.maps
            .require_default_1v1()?
            .doc_tower_levels(red, native_levels)
    })
}

/// Helper keeping `TOWER_COUNT` compatibility for 2-tower standard 1v1 callers.
pub(crate) fn fixed_two_tower_centers(towers: &[LocalTowerFootprint]) -> [(i64, i64); TOWER_COUNT] {
    let first = towers.first().map_or((0, 0), |&(pos, _)| pos);
    let second = towers.get(1).map_or((0, 0), |&(pos, _)| pos);
    [first, second]
}

pub(crate) fn fixed_two_positions(towers: &[(i64, i64)]) -> [(i64, i64); TOWER_COUNT] {
    let first = towers.first().copied().unwrap_or((0, 0));
    let second = towers.get(1).copied().unwrap_or((0, 0));
    [first, second]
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
