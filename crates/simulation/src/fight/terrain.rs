//! Battlefield terrain patches and the units standing in them.
//!
//! Landing terrain effects register a terrain item with the controller for its
//! kind. Each tick, after mines and before core combat updates, each active
//! controller ages and expires its items, recomputes which units overlap them,
//! and applies periodic effects.
//!
//! Opening standing oils are numbered in `(terrain_type, item_index)` order
//! before combat, and combat-created terrains are numbered in creation order,
//! including terrains removed within the same tick. `terrain_created` and
//! `terrain_removed` are emitted last in their tick, each in identity order.

use super::*;
use crate::{
    data::{Channel, Correction, Entry, Index},
    fight::{
        commander_skill::line_point,
        grid::{Circle, GridBlock},
    },
    layout::{StandingOil, TerrainEffect, TerrainKind, TerrainSpec},
};
use mechcore_mcfr::{OilOrigin, TerrainIdentity, TerrainOrigin};
use mechcore_mcfr::{
    TerrainApplicationState, TerrainLogicLifetime, TerrainRemovedReason, TerrainState, TerrainType,
};

/// What tags the entries a fog writes: the controller is the
/// `IDataModifier`, so a unit carries one fog's rate however many it stands in.
const FOG_SOURCE: &str = "FogController";

/// What tags the entries a sand fog writes, as [`FOG_SOURCE`] a fog's.
const FOG_SAND_SOURCE: &str = "FogSandController";

/// Terrain quadtree maximum depth (with 20 elements per node before splitting,
/// matching all fight quadtrees).
const TERRAIN_QUADTREE_MAX_DEPTH: u8 = 7;

/// Holds all active terrains and one controller per terrain kind in play.
#[derive(Default)]
pub(in crate::fight) struct TerrainSystem {
    /// Every terrain made, by `terrain_id`, the gone ones too: a unit a
    /// controller still holds may name one its controller no longer does.
    terrains: BTreeMap<u64, Terrain>,
    /// Controllers in deterministic initialization rank order.
    controllers: Vec<TerrainController>,
    /// `1..=M` for opening standing oils, then each combat-created terrain in
    /// native creation order.
    next_id: u64,
    /// Cached per-unit ground-fire provider specs, initialized once from the
    /// unit's current stats when a hit first requests ground fire.
    unit_fires: BTreeMap<u64, TerrainSpec>,
    /// Terrains created during the current tick, in creation (`terrain_id`)
    /// order.
    created: Vec<u64>,
    /// Terrains removed during the current tick, with their removal reason.
    removed: Vec<(u64, TerrainRemovedReason)>,
}

/// A `RangeItem`.
struct Terrain {
    origin: TerrainOrigin,
    /// Originating skill name (for refusal reporting), paired with
    /// `provider_team` and `provider_area` to form the provider identity;
    /// a fire converted from oil retains the oil's provider identity.
    name: String,
    provider_team: u32,
    /// The standing area it was restored from: each is restored with a
    /// provider of its own.
    provider_area: Option<usize>,
    team: u32,
    x_q32: i64,
    /// Its height: where a projectile left it, the ground otherwise.
    y_q32: i64,
    z_q32: i64,
    spec: TerrainSpec,
    /// `time`, counted by each update when the terrain has a life.
    elapsed: i32,
    /// `Round`: the rounds it has stood, counted as each fight ends.
    round: i32,
    /// Its cells, when it is laid out as a grid (`IsGridMode`).
    grid: Option<GridBlock>,
    /// Whether this terrain was converted from another kind (e.g. fire
    /// ignited from oil).
    converted: bool,
}

/// How a newly created terrain lays out its grid or circle footprint.
#[derive(Debug, Clone, Copy)]
enum Layout {
    /// `useGrid` with no cells given: a grid when a shield reaches it, its
    /// cells under every shield gone unless it was turned from another kind
    /// (`isConvertFromOtherType`) or its centre stands inside the first such
    /// shield; a circle when none does.
    Cut { converted: bool },
    /// `detailMasks`: the cells another terrain or a recording holds.
    Held(GridBlock),
    /// Neither: a circle, whatever shields stand.
    Circle,
}

/// Per-kind terrain controller: active items in insertion order, spatial
/// quadtree, and affected units in entry order.
struct TerrainController {
    kind: TerrainKind,
    /// Item keys in insertion order.
    items: Vec<u64>,
    /// Spatial quadtree of items by their bounding squares, queried during
    /// affected-unit updates.
    tree: FightQuadtree<u64>,
    affected: Vec<Affected>,
    /// `effectTimeDuration` in ticks: how often a periodic effect repeats,
    /// none for a fog's.
    period: Option<i32>,
}

struct Affected {
    unit: u64,
    terrain: u64,
    time: i32,
}

/// Bounding square for a terrain item, as wide as its range (whereas a unit's
/// bounds are twice its radius wide).
fn item_bounds(x_q32: i64, z_q32: i64, range_q32: i64) -> TargetActorRect {
    let low = range_q32 / 2;
    let high = range_q32 - low;
    TargetActorRect {
        min_x: x_q32.saturating_sub(low),
        min_z: z_q32.saturating_sub(low),
        max_x: x_q32.saturating_add(high),
        max_z: z_q32.saturating_add(high),
    }
}

/// Deterministic controller update rank: fire, oil, fog, sand fog, acid,
/// recovery zone.
const fn controller_rank(kind: TerrainKind) -> u8 {
    match kind {
        TerrainKind::Fire => 0,
        TerrainKind::Oil => 1,
        TerrainKind::Fog => 2,
        TerrainKind::FogSand => 3,
        TerrainKind::Acid => 4,
    }
}

const fn terrain_type(kind: TerrainKind) -> TerrainType {
    match kind {
        TerrainKind::Fire => TerrainType::Fire,
        TerrainKind::Oil => TerrainType::Oil,
        TerrainKind::Fog => TerrainType::Fog,
        TerrainKind::FogSand => TerrainType::FogSand,
        TerrainKind::Acid => TerrainType::Acid,
    }
}

impl Simulation {
    /// Caches a unit's current ground-fire range and lifetime on first
    /// request. A summon whose effects were cleared before its first shot
    /// lands supplies zero.
    pub(in crate::fight) fn unit_fire(
        &mut self,
        owner: u64,
        mut fire: TerrainSpec,
    ) -> Result<TerrainSpec> {
        if let Some(&provider) = self.terrain.unit_fires.get(&owner) {
            return Ok(provider);
        }
        let data = &self.actors[&owner].stats.overlays;
        fire.radius_q32 = data.resolve(Index::GroundFireRange, 0)?;
        let life = data.resolve(Index::GroundFireLifeTime, 0)?;
        fire.life_ticks = Some(
            i32::try_from(crate::layout::terrain_ticks(life)?)
                .map_err(|_| Error::new("a unit's fire outlasts a fight"))?,
        );
        self.terrain.unit_fires.insert(owner, fire);
        Ok(fire)
    }

    fn ignition(oil: &Terrain, ignited_by: ObjectRef) -> TerrainOrigin {
        let oil_origin = match oil.origin {
            TerrainOrigin::StandingOil {
                layout_ordinal,
                sub_index,
            } => OilOrigin::StandingOil {
                layout_ordinal,
                sub_index,
                team_id: oil.team,
            },
            TerrainOrigin::BattleSkill {
                skill_id,
                sub_index,
            } => OilOrigin::BattleSkill {
                skill_id,
                sub_index,
            },
            TerrainOrigin::Unit { owner } => OilOrigin::Unit { owner },
            TerrainOrigin::IgnitedOil { .. } => unreachable!("only unburnt oil can ignite"),
        };
        TerrainOrigin::IgnitedOil {
            ignited_by,
            oil_origin,
        }
    }

    /// Adds a terrain item from a landing sub-effect to its kind's controller.
    /// Provider identity is independent of the side it lands under (explosions
    /// use shared skill data). A landing fire immediately converts any oil it
    /// reaches into a fire under the oil's side, chaining to adjacent oils.
    pub(in crate::fight) fn add_terrain(
        &mut self,
        provider: (u32, &str),
        team: u32,
        spec: TerrainSpec,
        position: (i64, i64, i64),
        origin: TerrainOrigin,
    ) -> Result<()> {
        let layout = match spec.kind {
            // Sand fog uses a plain circular footprint without grid cells;
            // other terrain kinds use a shield-cut grid footprint.
            TerrainKind::FogSand => Layout::Circle,
            _ => Layout::Cut { converted: false },
        };
        let key = self.add_item(
            (provider.0, provider.1, None),
            team,
            spec,
            position,
            layout,
            origin,
        )?;
        if let Some(fire) = spec.burning()
            && let Some(igniter) = self.fire_reaches((position.0, position.2, spec.radius_q32))?
        {
            let layout = self.terrain.terrains[&key]
                .grid
                .map_or(Layout::Cut { converted: true }, Layout::Held);
            self.add_item(
                (provider.0, provider.1, None),
                team,
                fire,
                position,
                layout,
                Self::ignition(
                    &self.terrain.terrains[&key],
                    ObjectRef::new(ObjectKind::Terrain, igniter),
                ),
            )?;
        }
        Ok(())
    }

    /// The oil earlier rounds left, restored before the fight as a replay
    /// restores it: each area's line expanded as its release was, and each
    /// point that still stands added in order, through `AddItem`, one round
    /// old. A recording names them in its first snapshot and records none
    /// made.
    pub(in crate::fight) fn restore_standing_oil(
        &mut self,
        standing: &[StandingOil],
    ) -> Result<()> {
        if standing.is_empty() {
            return Ok(());
        }
        for (area, oil) in standing.iter().enumerate() {
            let count = i64::try_from(oil.count).unwrap_or(i64::MAX);
            for (point, rows) in &oil.points {
                let position = line_point(oil.from_q32, oil.to_q32, count, i64::from(*point));
                // A replay restores a point with no cells of its own with
                // `useGrid` off: a circle, whatever shields stand.
                let layout = match rows {
                    Some(rows) => Layout::Held(GridBlock::of_circle_holding(
                        (position.0, position.1, oil.spec.radius_q32),
                        rows,
                    )?),
                    None => Layout::Circle,
                };
                let key = self.add_item(
                    (oil.team, &oil.name, Some(area)),
                    oil.team,
                    oil.spec,
                    (position.0, 0, position.1),
                    layout,
                    TerrainOrigin::StandingOil {
                        layout_ordinal: oil.layout_ordinal,
                        sub_index: *point,
                    },
                )?;
                self.terrain
                    .terrains
                    .get_mut(&key)
                    .expect("a restored oil exists")
                    .round = 1;
            }
        }
        let _ = self.take_terrain_events();
        Ok(())
    }

    /// Inserts a terrain item. If the same provider already has a fire
    /// standing at the same position, resets its lifetime instead of creating
    /// a duplicate. Otherwise registers the item in its kind's controller and,
    /// for fire, ignites any overlapping oils.
    fn add_item(
        &mut self,
        (provider_team, name, provider_area): (u32, &str, Option<usize>),
        team: u32,
        spec: TerrainSpec,
        (x_q32, y_q32, z_q32): (i64, i64, i64),
        layout: Layout,
        origin: TerrainOrigin,
    ) -> Result<u64> {
        if spec.kind == TerrainKind::Fire
            && let Some(repeat) = self.controller_of(TerrainKind::Fire).and_then(|index| {
                self.terrain.controllers[index]
                    .items
                    .iter()
                    .copied()
                    .find(|key| {
                        let terrain = &self.terrain.terrains[key];
                        terrain.provider_team == provider_team
                            && terrain.provider_area == provider_area
                            && terrain.name == name
                            // Tolerant per-axis Q32.32 equality merges shots
                            // landing a few raw units apart into one fire.
                            && fpoint_equal(terrain.x_q32, x_q32)
                            && fpoint_equal(terrain.y_q32, y_q32)
                            && fpoint_equal(terrain.z_q32, z_q32)
                    })
            })
        {
            self.terrain
                .terrains
                .get_mut(&repeat)
                .expect("an item's terrain exists")
                .elapsed = 0;
            return Ok(repeat);
        }
        let index = self.controller_for(spec);
        let grid = self.lay_out((x_q32, z_q32, spec.radius_q32), y_q32, layout)?;
        self.terrain.next_id += 1;
        let key = self.terrain.next_id;
        self.terrain.terrains.insert(
            key,
            Terrain {
                origin,
                name: name.to_owned(),
                provider_team,
                provider_area,
                team,
                x_q32,
                y_q32,
                z_q32,
                spec,
                elapsed: 0,
                round: 0,
                grid,
                converted: matches!(layout, Layout::Cut { converted: true }),
            },
        );
        self.terrain.created.push(key);
        let controller = &mut self.terrain.controllers[index];
        controller.items.push(key);
        controller
            .tree
            .insert_range(key, item_bounds(x_q32, z_q32, spec.radius_q32));
        if spec.kind == TerrainKind::Fire {
            self.ignite_oils(key)?;
        }
        Ok(key)
    }

    /// `CheckInteractableItems` for a new fire: every oil it reaches, in the
    /// order the oils' quadtree answers it, goes, and each turns to a fire of its own
    /// provider where it stood, under the new fire's side.
    fn ignite_oils(&mut self, fire: u64) -> Result<()> {
        let (x_q32, z_q32, radius_q32, grid, team) = {
            let fire = &self.terrain.terrains[&fire];
            (
                fire.x_q32,
                fire.z_q32,
                fire.spec.radius_q32,
                fire.grid,
                fire.team,
            )
        };
        self.ignite_oils_in(
            (x_q32, z_q32, radius_q32),
            grid,
            team,
            false,
            ObjectRef::new(ObjectKind::Terrain, fire),
        )
    }

    /// Ignites every oil patch reached by a fire-damage splash for the hitting
    /// side. Reached oils are collected together before any ignites, so the
    /// first ignited fire chains outward before the remaining oils in the
    /// initial batch ignite. Oils lying wholly within an active energy shield
    /// with remaining energy are skipped.
    pub(in crate::fight) fn ignite_oils_hit(
        &mut self,
        circle: Circle,
        team: u32,
        ignited_by: ObjectRef,
    ) -> Result<()> {
        let Some(index) = self.controller_of(TerrainKind::Oil) else {
            return Ok(());
        };
        if self.terrain.controllers[index].items.is_empty() {
            return Ok(());
        }
        self.ignite_oils_in(circle, None, team, true, ignited_by)
    }

    fn ignite_oils_in(
        &mut self,
        (x_q32, z_q32, radius_q32): Circle,
        fire_grid: Option<GridBlock>,
        team: u32,
        shields_spare: bool,
        ignited_by: ObjectRef,
    ) -> Result<()> {
        let Some(index) = self.controller_of(TerrainKind::Oil) else {
            return Ok(());
        };
        // Query the oil quadtree by circle and keep each oil whose grid or
        // circle overlaps the fire's footprint.
        let mut reached = Vec::new();
        let answered = self.terrain.controllers[index]
            .tree
            .query_circle(x_q32, z_q32, radius_q32);
        for key in answered {
            let overlaps = match (self.terrain.terrains[&key].grid, fire_grid) {
                (Some(oil_grid), Some(fire_grid)) => oil_grid.overlaps_grid(&fire_grid),
                (None, Some(fire_grid)) => {
                    let oil = &self.terrain.terrains[&key];
                    fire_grid.overlaps((oil.x_q32, oil.z_q32, oil.spec.radius_q32))?
                }
                (_, None) => self.terrain_reaches(key, (x_q32, z_q32, radius_q32))?,
            };
            if overlaps {
                reached.push(key);
            }
        }
        if shields_spare {
            reached.retain(|key| {
                let oil = &self.terrain.terrains[key];
                let position = (oil.x_q32, oil.y_q32, oil.z_q32);
                !self
                    .shield
                    .standing
                    .iter()
                    .any(|shield| shield.holds_circle(position, oil.spec.radius_q32))
            });
        }
        for &key in &reached {
            self.remove_terrain(index, key, TerrainRemovedReason::Unknown);
        }
        for oil in reached {
            let oil = &self.terrain.terrains[&oil];
            let (provider, spec, position) = (
                (oil.provider_team, oil.name.clone(), oil.provider_area),
                oil.spec.burning().expect("an oil burns"),
                (oil.x_q32, oil.y_q32, oil.z_q32),
            );
            let layout = oil
                .grid
                .map_or(Layout::Cut { converted: true }, Layout::Held);
            self.add_item(
                (provider.0, &provider.1, provider.2),
                team,
                spec,
                position,
                layout,
                Self::ignition(oil, ignited_by),
            )?;
        }
        Ok(())
    }

    /// Whether any active fire terrain reaches `circle`.
    fn fire_reaches(&self, circle: Circle) -> Result<Option<u64>> {
        let Some(index) = self.controller_of(TerrainKind::Fire) else {
            return Ok(None);
        };
        // IsInteractable first queries the controller's quadtree. Its
        // stored bounds can exclude a circle that the final overlap test
        // alone would accept.
        for key in self.terrain.controllers[index]
            .tree
            .query_circle(circle.0, circle.1, circle.2)
        {
            if self.terrain_reaches(key, circle)? {
                return Ok(Some(key));
            }
        }
        Ok(None)
    }

    /// Whether a terrain overlaps a circle: by grid cells when gridded, or by
    /// circle overlap with tolerant Q32.32 distance comparison otherwise.
    fn terrain_reaches(&self, key: u64, circle: Circle) -> Result<bool> {
        let terrain = &self.terrain.terrains[&key];
        if let Some(grid) = &terrain.grid {
            return grid.overlaps(circle);
        }
        Ok(circles_overlap(
            circle,
            (terrain.x_q32, terrain.z_q32, terrain.spec.radius_q32),
        ))
    }

    /// Computes grid cells for a new terrain (or `None` for circular
    /// terrains), cutting out active energy shields and checking whether the
    /// centre falls inside a shield in 3D.
    fn lay_out(&self, circle: Circle, y_q32: i64, layout: Layout) -> Result<Option<GridBlock>> {
        let converted = match layout {
            Layout::Held(grid) => return Ok(Some(grid)),
            Layout::Circle => return Ok(None),
            Layout::Cut { converted } => converted,
        };
        let shields = self
            .shield
            .standing
            .iter()
            .filter(|shield| shield.active)
            .map(|shield| (shield.x_q32, shield.z_q32, shield.radius_q32))
            .collect::<Vec<_>>();
        let Some(&first) = shields
            .iter()
            .find(|&&shield| circles_overlap(shield, circle))
        else {
            return Ok(None);
        };
        let inside = fpoint_less_or_equal(
            native_q32_magnitude_3d(first.0 - circle.0, y_q32, first.1 - circle.1)
                .saturating_sub(first.2),
            0,
        );
        let mut grid = GridBlock::of_circle(circle)?;
        if !converted && !inside {
            for shield in shields {
                grid.disable(shield)?;
            }
        }
        Ok(Some(grid))
    }

    /// The controller of a terrain's kind, made in its place the first time.
    fn controller_for(&mut self, spec: TerrainSpec) -> usize {
        if let Some(index) = self.controller_of(spec.kind) {
            return index;
        }
        let index = self
            .terrain
            .controllers
            .iter()
            .position(|controller| controller_rank(controller.kind) > controller_rank(spec.kind))
            .unwrap_or(self.terrain.controllers.len());
        self.terrain.controllers.insert(
            index,
            TerrainController {
                kind: spec.kind,
                items: Vec::new(),
                tree: FightQuadtree::with_max_depth(TERRAIN_QUADTREE_MAX_DEPTH),
                affected: Vec::new(),
                period: match spec.effect {
                    TerrainEffect::Fog { .. } | TerrainEffect::FogSand { .. } => None,
                    TerrainEffect::Fire { period_ticks, .. }
                    | TerrainEffect::Buff { period_ticks, .. }
                    | TerrainEffect::FogSandBuff { period_ticks, .. } => Some(period_ticks),
                },
            },
        );
        index
    }

    /// Clears cells of a terrain kind overlapping `circle`: queries the kind's
    /// quadtree and clears every terrain whose circle overlaps `circle`.
    pub(in crate::fight) fn clear_terrain(
        &mut self,
        kind: TerrainKind,
        circle: Circle,
    ) -> Result<()> {
        let Some(index) = self.controller_of(kind) else {
            return Ok(());
        };
        let answered = self.terrain.controllers[index]
            .tree
            .query_circle(circle.0, circle.1, circle.2);
        for key in answered {
            let terrain = &self.terrain.terrains[&key];
            if circles_overlap(
                circle,
                (terrain.x_q32, terrain.z_q32, terrain.spec.radius_q32),
            ) {
                self.remove_grids(index, key, circle)?;
            }
        }
        Ok(())
    }

    /// Disables grid cells under `circle` for a terrain item, lazily
    /// converting an ungridded circle into a shield-cut grid (unless converted
    /// from another kind) and removing the terrain if no cells remain.
    fn remove_grids(&mut self, index: usize, key: u64, circle: Circle) -> Result<()> {
        if self.terrain.terrains[&key].grid.is_none() {
            let shields = self
                .shield
                .standing
                .iter()
                .filter(|shield| shield.active)
                .map(|shield| (shield.x_q32, shield.z_q32, shield.radius_q32))
                .collect::<Vec<_>>();
            let terrain = self
                .terrain
                .terrains
                .get_mut(&key)
                .expect("an item's terrain exists");
            let mut grid =
                GridBlock::of_circle((terrain.x_q32, terrain.z_q32, terrain.spec.radius_q32))?;
            if !terrain.converted {
                for shield in shields {
                    grid.disable(shield)?;
                }
            }
            terrain.grid = Some(grid);
        }
        let grid = self
            .terrain
            .terrains
            .get_mut(&key)
            .and_then(|terrain| terrain.grid.as_mut())
            .expect("a cleared terrain is a grid");
        if grid.disable(circle)? && grid.is_empty() {
            self.remove_terrain(index, key, TerrainRemovedReason::GridDepleted);
        }
        Ok(())
    }

    fn controller_of(&self, kind: TerrainKind) -> Option<usize> {
        self.terrain
            .controllers
            .iter()
            .position(|controller| controller.kind == kind)
    }

    /// The tick's terrain events, in native creation order for `terrain_created`
    /// and identity order for `terrain_removed`, including terrains born and
    /// removed within the same tick.
    pub(in crate::fight) fn take_terrain_events(&mut self) -> Vec<Event> {
        let mut created_ids = std::mem::take(&mut self.terrain.created);
        created_ids.sort_unstable();
        let mut created = Vec::with_capacity(created_ids.len());
        for id in created_ids {
            let terrain = &self.terrain.terrains[&id];
            self.manifest.terrains.push(TerrainIdentity {
                terrain_id: id,
                team_id: Some(terrain.team),
                terrain_type: terrain_type(terrain.spec.kind),
                origin: terrain.origin,
            });
            let source = match terrain.origin {
                TerrainOrigin::Unit { owner } => Some(owner),
                TerrainOrigin::BattleSkill { skill_id, .. } => {
                    Some(ObjectRef::new(ObjectKind::BattleSkill, skill_id))
                }
                TerrainOrigin::StandingOil { .. } => None,
                TerrainOrigin::IgnitedOil { ignited_by, .. } => Some(ignited_by),
            };
            created.push(event(
                Some(ObjectRef::new(ObjectKind::Terrain, id)),
                source,
                Some(terrain.team),
                None,
                EventPayload::TerrainCreated {
                    team_id: Some(terrain.team),
                    terrain_type: terrain_type(terrain.spec.kind),
                    position: QVec3 {
                        x: terrain.x_q32,
                        y: terrain.y_q32,
                        z: terrain.z_q32,
                    },
                    radius: terrain.spec.radius_q32,
                },
            ));
        }
        let mut removed = std::mem::take(&mut self.terrain.removed);
        removed.sort_unstable_by_key(|&(id, _)| id);
        let removed = removed.into_iter().map(|(id, reason)| {
            let terrain = &self.terrain.terrains[&id];
            event(
                Some(ObjectRef::new(ObjectKind::Terrain, id)),
                None,
                None,
                None,
                EventPayload::TerrainRemoved {
                    position: QVec3 {
                        x: terrain.x_q32,
                        y: terrain.y_q32,
                        z: terrain.z_q32,
                    },
                    reason,
                },
            )
        });
        created.into_iter().chain(removed).collect()
    }

    /// Advances every terrain controller holding items in initialization rank
    /// order.
    pub(in crate::fight) fn step_terrains(&mut self, events: &mut Vec<Event>) -> Result<()> {
        for index in 0..self.terrain.controllers.len() {
            if self.terrain.controllers[index].items.is_empty() {
                continue;
            }
            self.update_item_status(index);
            self.update_affected(index, events)?;
            self.update_periodic(index, events)?;
        }
        Ok(())
    }

    /// The periodic effects, `effectTimeDuration` apart: every affected unit,
    /// last first, counts one, and one whose count reaches the period counts
    /// it back off and takes the effect again. A unit the effect kills leaves.
    fn update_periodic(&mut self, index: usize, events: &mut Vec<Event>) -> Result<()> {
        let Some(period) = self.terrain.controllers[index]
            .period
            .filter(|&period| period > 0)
        else {
            return Ok(());
        };
        let mut position = self.terrain.controllers[index].affected.len();
        while position > 0 {
            position -= 1;
            let Some(affected) = self.terrain.controllers[index].affected.get_mut(position) else {
                continue;
            };
            affected.time += 1;
            if affected.time < period {
                continue;
            }
            affected.time -= period;
            let (unit, item) = (affected.unit, affected.terrain);
            self.perform_terrain_effect(item, unit, events)?;
        }
        Ok(())
    }

    /// Removes a dying unit from every terrain controller's affected list and
    /// reverts entry modifiers (such as fog range modifiers) before rebirth.
    pub(in crate::fight) fn exit_terrains_on_dead(&mut self, unit: u64) -> Result<()> {
        for index in 0..self.terrain.controllers.len() {
            if self.terrain.controllers[index]
                .affected
                .iter()
                .any(|affected| affected.unit == unit)
            {
                self.exit_terrain(index, unit)?;
            }
        }
        Ok(())
    }

    /// `UpdateItemStatus`: each item, last first, ages, and goes once its
    /// time is up.
    fn update_item_status(&mut self, index: usize) {
        let items = self.terrain.controllers[index].items.clone();
        for &id in items.iter().rev() {
            let terrain = self
                .terrain
                .terrains
                .get_mut(&id)
                .expect("an item's terrain exists");
            let Some(limit) = terrain.spec.life_ticks else {
                continue;
            };
            terrain.elapsed += 1;
            if terrain.elapsed >= limit {
                self.remove_terrain(index, id, TerrainRemovedReason::TimeExpired);
            }
        }
    }

    /// Removes a terrain from its controller; units currently affected stay
    /// recorded until the controller's next update.
    fn remove_terrain(&mut self, index: usize, key: u64, reason: TerrainRemovedReason) {
        let controller = &mut self.terrain.controllers[index];
        let before = controller.items.len();
        controller.items.retain(|&item| item != key);
        if controller.items.len() == before {
            return;
        }
        // Remove from the quadtree while preserving the order of remaining items.
        controller.tree.remove(key);
        self.terrain.removed.push((key, reason));
    }

    /// Recomputes which ground units overlap each controller's items by
    /// intersecting the item quadtree with each side's unit quadtree in 2D.
    /// Previously affected units no longer overlapping exit in reverse order;
    /// newly overlapping units enter the first matching item, while already
    /// affected units keep their existing item.
    fn update_affected(&mut self, index: usize, events: &mut Vec<Event>) -> Result<()> {
        let mut found = Vec::<(u64, u64)>::new();
        for team in [0_u32, 1] {
            let Some(tree) = self.mech_quadtrees.get(&team) else {
                continue;
            };
            let walked = self.terrain.controllers[index]
                .tree
                .interactable_nodes(tree)
                .into_iter()
                .map(|node| (tree.query_rect(node.rect), node.elements.clone()))
                .collect::<Vec<_>>();
            for (units, items) in walked {
                self.found_in_items(&units, &items, &mut found)?;
            }
        }
        let affected = self.terrain.controllers[index]
            .affected
            .iter()
            .map(|affected| affected.unit)
            .collect::<Vec<_>>();
        for &unit in affected.iter().rev() {
            if !found.iter().any(|&(candidate, _)| candidate == unit) {
                self.exit_terrain(index, unit)?;
            }
        }
        for (unit, item) in found {
            if self.terrain.controllers[index]
                .affected
                .iter()
                .any(|affected| affected.unit == unit)
            {
                continue;
            }
            self.terrain.controllers[index].affected.push(Affected {
                unit,
                terrain: item,
                time: 0,
            });
            self.enter_terrain(item, unit, events)?;
        }
        Ok(())
    }

    /// One node's part of `UpdateAffectedActorChange`: each of its items
    /// against every unit the query found, in order.
    fn found_in_items(
        &self,
        units: &[FightActorRef],
        items: &[u64],
        found: &mut Vec<(u64, u64)>,
    ) -> Result<()> {
        for &item in items {
            let terrain = &self.terrain.terrains[&item];
            for &unit in units {
                let FightActorRef::Unit(unit_id) = unit else {
                    continue;
                };
                let actor = &self.actors[&unit_id];
                if !actor.alive()
                    || actor.visibility == Visibility::Hide
                    || actor.domain == UnitDomain::Air
                {
                    continue;
                }
                let radius = space_to_q32(actor.rules.collision_radius());
                let edge = native_q32_magnitude(
                    actor.x_q32.saturating_sub(terrain.x_q32),
                    actor.z_q32.saturating_sub(terrain.z_q32),
                )
                .saturating_sub(radius);
                // A gridded terrain also requires the unit's bounds circle to
                // overlap at least one active cell.
                if fpoint_less_or_equal(edge, terrain.spec.radius_q32)
                    && terrain.grid.map_or(Ok(true), |grid| {
                        grid.overlaps((actor.x_q32, actor.z_q32, radius))
                    })?
                {
                    found.push((unit_id, item));
                }
            }
        }
        Ok(())
    }

    /// Applies a terrain's entry effect and, for sand fog, registers the
    /// remote-damage reduction modifier once on entry.
    fn enter_terrain(&mut self, item: u64, unit: u64, events: &mut Vec<Event>) -> Result<()> {
        self.perform_terrain_effect(item, unit, events)?;
        if let TerrainEffect::FogSandBuff {
            remote_damage_rate, ..
        } = self.terrain.terrains[&item].spec.effect
        {
            let actor = self
                .actors
                .get_mut(&unit)
                .expect("actor identity is stable");
            let own = actor.stats.overlays.channel(Channel::Unit);
            own.withdraw(FOG_SAND_SOURCE);
            own.write(Entry {
                index: Index::RemoteDamage,
                source: FOG_SAND_SOURCE.into(),
                correction: rate(remote_damage_rate),
            });
            actor.stats.refresh(&actor.rules)?;
        }
        Ok(())
    }

    /// The controller's `PerformItemEffect` on a unit standing in the item.
    fn perform_terrain_effect(
        &mut self,
        item: u64,
        unit: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let team = self.terrain.terrains[&item].team;
        let cause = Some(ObjectRef::new(ObjectKind::Terrain, item));
        match self.terrain.terrains[&item].spec.effect {
            // Apply the terrain's buff under the terrain's side without a
            // source actor.
            TerrainEffect::Buff { buff, .. } | TerrainEffect::FogSandBuff { buff, .. } => {
                self.write_skill_buff(team, cause, &buff, &[unit], events)
            }
            // Apply ground-fire damage under the fire's side without a source
            // actor.
            TerrainEffect::Fire { damage, .. } => self.hit_with_no_object(
                FightActorRef::Unit(unit),
                (team, cause),
                (damage, true),
                false,
                events,
            ),
            // Fog: apply the range rate to every non-melee skill.
            TerrainEffect::Fog { attack_range_rate } => {
                let actor = self
                    .actors
                    .get_mut(&unit)
                    .expect("actor identity is stable");
                write_range_rate(actor, FOG_SOURCE, attack_range_rate);
                actor.stats.refresh(&actor.rules)
            }
            // Sand fog: apply the range rate to every non-melee skill and the
            // remote-damage reduction rate on the unit regardless of attack.
            TerrainEffect::FogSand {
                attack_range_rate,
                remote_damage_rate,
            } => {
                let actor = self
                    .actors
                    .get_mut(&unit)
                    .expect("actor identity is stable");
                write_range_rate(actor, FOG_SAND_SOURCE, attack_range_rate);
                let own = actor.stats.overlays.channel(Channel::Unit);
                own.withdraw(FOG_SAND_SOURCE);
                own.write(Entry {
                    index: Index::RemoteDamage,
                    source: FOG_SAND_SOURCE.into(),
                    correction: rate(remote_damage_rate),
                });
                actor.stats.refresh(&actor.rules)
            }
        }
    }

    /// `OnActorExit`: the unit leaves the controller, and a fog takes its
    /// rate back.
    fn exit_terrain(&mut self, index: usize, unit: u64) -> Result<()> {
        let controller = &mut self.terrain.controllers[index];
        controller.affected.retain(|affected| affected.unit != unit);
        let source = match controller.kind {
            TerrainKind::Fog => FOG_SOURCE,
            TerrainKind::FogSand => FOG_SAND_SOURCE,
            TerrainKind::Fire | TerrainKind::Oil | TerrainKind::Acid => return Ok(()),
        };
        let actor = self
            .actors
            .get_mut(&unit)
            .expect("actor identity is stable");
        actor
            .stats
            .overlays
            .channel(Channel::Skill)
            .withdraw(source);
        actor.stats.overlays.channel(Channel::Unit).withdraw(source);
        for extra in &mut actor.skills.extras {
            extra
                .skill_corrections
                .retain(|entry| entry.source != source);
        }
        actor.stats.refresh(&actor.rules)?;
        Ok(())
    }

    /// Exits all affected units at fight end and ages terrains by one round,
    /// expiring those that reach their round limit (and immediately expiring
    /// fires, which ignore round duration).
    pub(in crate::fight) fn clear_terrains_as_the_fight_ends(&mut self) -> Result<()> {
        for index in 0..self.terrain.controllers.len() {
            let affected = self.terrain.controllers[index]
                .affected
                .iter()
                .map(|affected| affected.unit)
                .collect::<Vec<_>>();
            for unit in affected {
                self.exit_terrain(index, unit)?;
            }
            for id in self.terrain.controllers[index].items.clone() {
                let terrain = self
                    .terrain
                    .terrains
                    .get_mut(&id)
                    .expect("an item's terrain exists");
                terrain.round += 1;
                if terrain.spec.kind == TerrainKind::Fire || terrain.round >= terrain.spec.rounds {
                    self.remove_terrain(index, id, TerrainRemovedReason::RoundExpired);
                }
            }
        }
        Ok(())
    }

    /// Every terrain as a snapshot holds it, with the living units it
    /// affects.
    pub(in crate::fight) fn terrain_states(&self) -> Vec<TerrainState> {
        let mut states = Vec::new();
        for controller in &self.terrain.controllers {
            for &key in &controller.items {
                let terrain = &self.terrain.terrains[&key];
                let mut applications = controller
                    .affected
                    .iter()
                    .filter(|affected| {
                        affected.terrain == key && self.actors[&affected.unit].alive()
                    })
                    .map(|affected| TerrainApplicationState {
                        unit_id: affected.unit,
                        periodic_clock: controller.period.map(|duration| {
                            mechcore_mcfr::TerrainEffectClock {
                                elapsed: affected.time,
                                duration,
                            }
                        }),
                    })
                    .collect::<Vec<_>>();
                applications.sort_by_key(|application| application.unit_id);
                states.push(TerrainState {
                    terrain_id: key,
                    team_id: Some(terrain.team),
                    terrain_type: terrain_type(terrain.spec.kind),
                    position: QVec3 {
                        x: terrain.x_q32,
                        y: terrain.y_q32,
                        z: terrain.z_q32,
                    },
                    radius: terrain.spec.radius_q32,
                    grid: terrain.grid.map(|grid| grid.recorded()),
                    // `GetDuration` less `Round`, read only of a terrain that
                    // stands more than one round.
                    remaining_rounds: (terrain.spec.rounds > 1)
                        .then(|| u32::try_from(terrain.spec.rounds - terrain.round).unwrap_or(0)),
                    logic_lifetime: terrain.spec.life_ticks.filter(|&limit| limit > 0).map(
                        |limit| TerrainLogicLifetime {
                            elapsed: terrain.elapsed,
                            limit,
                        },
                    ),
                    applications,
                });
            }
        }
        states
    }
}

/// Converts a signed Q32.32 rate into an enhancement or impairment correction.
const fn rate(raw: i64) -> Correction {
    if raw < 0 {
        Correction::Rate {
            add: 0,
            reduce: -raw,
        }
    } else {
        Correction::Rate {
            add: raw,
            reduce: 0,
        }
    }
}

/// A fog's rate on a unit's skill range, in place of any it wrote before.
fn write_range_rate(actor: &mut Actor, source: &'static str, attack_range_rate: i64) {
    use mechcore_document::skills::RangeChannelScope;
    let entry = Entry {
        index: Index::AttackRange,
        source: source.into(),
        correction: rate(attack_range_rate),
    };
    // Both fog controllers visit all skills and skip melee skills. Skills
    // routed to the main range channel write one modifier there; slots routed
    // to the extra channel require their own copy.
    let reaches_main = !actor.rules.attack.melee
        || actor.skills.extras.iter().any(|extra| {
            extra.rules.policy.modifiers.range_channel == RangeChannelScope::Main
                && !extra.rules.attack.melee
        });
    let skill = actor.stats.overlays.channel(Channel::Skill);
    skill.withdraw(source);
    if reaches_main {
        skill.write(entry);
    }
    for extra in &mut actor.skills.extras {
        extra
            .skill_corrections
            .retain(|entry| entry.source != source);
        if extra.rules.policy.modifiers.range_channel == RangeChannelScope::Extra
            && !extra.rules.attack.melee
        {
            extra.skill_corrections.push(entry);
        }
    }
}

fn circles_overlap((x, z, radius): Circle, (other_x, other_z, other_radius): Circle) -> bool {
    fpoint_less_or_equal(
        native_q32_magnitude(other_x.saturating_sub(x), other_z.saturating_sub(z)),
        radius.saturating_add(other_radius),
    )
}
