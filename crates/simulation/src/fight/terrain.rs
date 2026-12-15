//! `RangeItemSystem`: the terrains battle skills leave, and the units
//! standing in them.
//!
//! A terrain skill's sub-effect lands through `RangeItemEffectController`,
//! whose `RangeItemSystem.AddItem` hands a `RangeItem` to the controller of
//! its kind. Each tick, after `MineSystem` and before `FightCoreSystem`, each
//! controller holding items runs `RangeItemController.Update`: its items
//! age and the ones whose time is up go (`UpdateItemStatus`), then it works
//! out who stands in them (`UpdateAffectedActorChange`), then it runs the
//! periodic effects. `docs/rules/terrain.md` states the rule.
//!
//! A recording finds a terrain made or gone by comparing two snapshots'
//! terrains, so the events come last in their tick: the made ones, then the
//! gone ones, each in identity order. It names a terrain the first time a
//! snapshot holds it, controller by controller in the system's order and
//! item by item; a terrain made and gone within one tick is named only when a
//! surviving terrain's origin or a tick event references it as a source.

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

/// `RangeItemController`'s `FightQuadtree<RangeItem>` is made with
/// `MaxDepth` 7 (and 20 elements to a node before it splits, as every fight
/// quadtree).
const TERRAIN_QUADTREE_MAX_DEPTH: u8 = 7;

/// `RangeItemSystem`: every terrain, and a controller per kind in play.
#[derive(Default)]
pub(in crate::fight) struct TerrainSystem {
    /// Every terrain made, by key, the gone ones too: a unit a controller
    /// still holds may name one its controller no longer does.
    terrains: BTreeMap<u64, Terrain>,
    /// In the order `RangeItemSystem.Init` makes them.
    controllers: Vec<TerrainController>,
    next_key: u64,
    /// `GroundFireController.fireMeches`: each unit's provider is made once,
    /// from the numbers its `DataSet` holds when a hit first asks for fire.
    unit_fires: BTreeMap<u64, TerrainSpec>,
    /// The identity a recording gave each terrain it saw, by key.
    pub(super) ids: BTreeMap<u64, u64>,
    next_id: u64,
    /// The terrains the last snapshot held, by key.
    seen: Vec<u64>,
    /// Why a terrain went, when a recording can tell; any other goes
    /// `unknown`.
    reasons: BTreeMap<u64, TerrainRemovedReason>,
}

/// A `RangeItem`.
struct Terrain {
    origin: TerrainOrigin,
    /// The skill that left it, for a refusal, and with `provider_team` and
    /// `provider_area` its `IRangeItemProvider`: a fire an oil turns to keeps
    /// the oil's.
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
    /// `m_isConvertFromOtherType`: turned from another kind, a fire burnt
    /// from oil.
    converted: bool,
}

/// How `RangeItemEffectLayerGrid.OnAddRangeItem` lays a new terrain out.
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

/// A `RangeItemController`: its items in the order they were added, and the
/// units it affects in the order they entered (`affectedUnits` and
/// `affectedUnitTimes`).
struct TerrainController {
    kind: TerrainKind,
    /// `rangeItems`, in the order they were added.
    items: Vec<u64>,
    /// `quadtree`: the same items by their bounds (`RangeItem.GetBounds`),
    /// which `UpdateAffectedActorChange` walks.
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

/// `RangeItem.GetBounds`: a square about where the item stands, as wide as
/// its range (`IRangeItemProvider.GetRangeItemRange`), where a unit's bounds
/// are twice its radius wide.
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

/// A controller's place in `RangeItemSystem.Init`, which `Update` keeps:
/// fire, oil, fog, sand fog, acid, recovery zone.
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
    /// `GroundFireController.GetFireMech` and `FireMech`'s constructor: cache
    /// the unit's current fire range and life on the first request. A summon
    /// whose effects were cleared before its first shot lands supplies zero.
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

    /// `RangeItemSystem.AddItem` from a landing sub-effect: the terrain
    /// joins its kind's controller. The provider's identity is independent
    /// of the side it lands under: an explosion uses shared skill data.
    /// `interactiveInfos` holds one interaction,
    /// a fire with oil: an oil a fire reaches as it lands turns at once to a
    /// fire of the oil's, under the oil's side, which takes every oil it
    /// reaches in turn.
    pub(in crate::fight) fn add_terrain(
        &mut self,
        provider: (u32, &str),
        team: u32,
        spec: TerrainSpec,
        position: (i64, i64, i64),
        origin: TerrainOrigin,
    ) -> Result<()> {
        let layout = match spec.kind {
            // `FogSandController.CreateRangeItemEffectLayer` overrides to
            // `RangeItemEffectLayerNormal`, whose `OnAddRangeItem` generates no
            // grid cells; other controllers use `RangeItemEffectLayerGrid`.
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
        let _ = self.take_terrain_events(&[])?;
        Ok(())
    }

    /// `RangeItemSystem.DoAddItem`. A fire of a provider that already has
    /// one standing where it lands is not made again: the standing one burns
    /// from the start (`FightGroundFire.Reset`). Any other terrain joins its
    /// kind's controller, which is made the first time, and a fire then takes
    /// the oils it reaches (`CheckInteractableItems`).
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
                            // `FVector3.op_Equality`, each axis as tolerant
                            // as `FPoint`'s: a Fire Badger's shots at one
                            // building land a few raw apart and keep one fire.
                            && super::rvo::fpoint_equal(terrain.x_q32, x_q32)
                            && super::rvo::fpoint_equal(terrain.y_q32, y_q32)
                            && super::rvo::fpoint_equal(terrain.z_q32, z_q32)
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
        self.terrain.next_key += 1;
        let key = self.terrain.next_key;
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

    /// `RangeItemSystem.TriggerInteractableItem` for a hit that deals fire
    /// (`DamagePerformer.PerformHitTargetsEffect`, `EDamageType.Fire`): every
    /// oil its splash reaches from where it lands burns, for the hitting
    /// side, as a new fire's do. The oils it reaches are taken together
    /// before any burns, so the first fire's own reach takes the rest of a
    /// line first: a Fire Badger's shot that lands among the first three
    /// oils of a line burns the first, then the line beyond the third, then
    /// the second and the third. An oil that lies wholly within an active
    /// battlefield shield of either side with energy left
    /// (`AdvancedEnergyShieldSystem.GetActiveEnergyShields`,
    /// `FightCalculator.IsInEnergyShield`) is passed over and stays.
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
        // `RangeItemController.GetItems`: the oils' quadtree answers the
        // circle node by node, and each answered oil overlapping the fire's
        // grid or circle is taken.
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
        let controller = &mut self.terrain.controllers[index];
        controller.items.retain(|key| !reached.contains(key));
        for &key in &reached {
            controller.tree.remove(key);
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

    /// `RangeItemController.IsInteractable` of the fire controller: whether
    /// any fire reaches a circle.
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

    /// Whether a terrain reaches a circle, as `GetItems` and `IsInteractable`
    /// ask it: a grid by its cells (`GridBlockInt.Overlaps`), a circle by
    /// `CircleRange.Overlaps`, the centres no further apart than the radii
    /// together by `FPoint`'s tolerant comparison.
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

    /// `RangeItemEffectLayerGrid.OnAddRangeItem` and `GenerateGrid`: a new
    /// terrain's cells, or none for a circle. Every shield of every side
    /// cuts, and the first that reaches the terrain says whether its centre
    /// stands inside one (`FightCalculator.IsInRange3D`).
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

    /// `TeamClearRangeItemManager.RemoveRangeItemGrids` for one kind: the
    /// kind's quadtree answers the circle (`RangeItemController.Query`), and
    /// each answered terrain whose own circle the circle reaches
    /// (`CircleRange.Overlaps`, a grid's too) loses the cells under it.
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

    /// `RangeItemController.RemoveGrids`. A circle becomes a grid of its
    /// circle first (`RangeItemEffectLayerGrid.ConvertToGrid`), which every
    /// active shield of every group cuts unless it was turned from another
    /// kind (`GenerateGrid`, `AdvancedEnergyShieldSystem.
    /// GetActiveEnergyShields`). The cells under the circle go
    /// (`GridBlockInt.TryDisableGrid`), and a grid that loses its last goes.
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

    /// The tick's terrain events, as a recording finds them at its end: the
    /// terrains its snapshot holds are named, the new ones in terrain-tag
    /// order, and set against the last snapshot's, the made and then the
    /// gone. A terrain that left its controller before the snapshot saw it is
    /// also named (with its creation and removal) when a surviving terrain's
    /// origin or one of the tick's events references it as a source.
    pub(in crate::fight) fn take_terrain_events(
        &mut self,
        tick_events: &[Event],
    ) -> Result<Vec<Event>> {
        // The recorder asks GetRangeItemController for each enum tag, not
        // the system's update order: acid precedes sand fog when both appear
        // in one snapshot, although sand fog updates first.
        let mut controllers = self.terrain.controllers.iter().collect::<Vec<_>>();
        controllers.sort_by_key(|controller| terrain_type(controller.kind) as u8);
        let holding = controllers
            .into_iter()
            .flat_map(|controller| controller.items.iter().copied())
            .collect::<Vec<_>>();
        let mut created = Vec::new();
        let mut transient_removed = Vec::new();
        for &key in &holding {
            self.register_terrain(key, &holding, &mut created, &mut transient_removed)?;
        }
        for event in tick_events {
            if let Some(source) = event.source
                && source.kind == ObjectKind::Terrain
            {
                self.register_terrain(source.id, &holding, &mut created, &mut transient_removed)?;
            }
        }
        let mut removed = std::mem::take(&mut self.terrain.seen)
            .into_iter()
            .filter(|key| !holding.contains(key))
            .map(|key| (self.terrain.ids[&key], key))
            .chain(transient_removed)
            .collect::<Vec<_>>();
        removed.sort_unstable();
        let removed = removed.into_iter().map(|(id, key)| {
            let terrain = &self.terrain.terrains[&key];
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
                    reason: self
                        .terrain
                        .reasons
                        .get(&key)
                        .copied()
                        .unwrap_or(TerrainRemovedReason::Unknown),
                },
            )
        });
        let events = created.into_iter().chain(removed).collect();
        self.terrain.seen = holding;
        Ok(events)
    }

    /// Numbers a terrain the first time it is observed, recursively numbering
    /// any terrain igniter first so `ignited_by.id < terrain_id` holds. If the
    /// terrain already left its controller before the snapshot, it is also
    /// queued for `TerrainRemoved` on this tick.
    fn register_terrain(
        &mut self,
        key: u64,
        holding: &[u64],
        created: &mut Vec<Event>,
        transient_removed: &mut Vec<(u64, u64)>,
    ) -> Result<u64> {
        if let Some(&id) = self.terrain.ids.get(&key) {
            return Ok(id);
        }
        let Some(terrain) = self.terrain.terrains.get(&key) else {
            return Err(Error::new("terrain source disappeared before numbering"));
        };
        let origin = terrain.origin;
        if let TerrainOrigin::IgnitedOil { ignited_by, .. } = origin
            && ignited_by.kind == ObjectKind::Terrain
        {
            self.register_terrain(ignited_by.id, holding, created, transient_removed)?;
        }
        self.terrain.next_id += 1;
        let id = self.terrain.next_id;
        self.terrain.ids.insert(key, id);
        let terrain = &self.terrain.terrains[&key];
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
        if !holding.contains(&key) {
            transient_removed.push((id, key));
        }
        Ok(id)
    }

    /// `RangeItemSystem.Update`: each controller holding items, in the
    /// order the system made them.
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

    /// `RangeItemController` registers its virtual `OnActorExit` with
    /// `FightMech.OnMechDead`. A fog takes its range modifier back as well
    /// as removing the unit from its affected list, before any rebirth.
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

    /// `RangeItemController.Remove`: the terrain leaves its controller,
    /// which still holds any unit that stood in it until it next updates.
    fn remove_terrain(&mut self, index: usize, key: u64, reason: TerrainRemovedReason) {
        let controller = &mut self.terrain.controllers[index];
        controller.items.retain(|&item| item != key);
        // `RangeItem.Remove` raises `OnDestroyed`, which takes it out of the
        // quadtree, keeping the order of the rest.
        controller.tree.remove(key);
        self.terrain.reasons.insert(key, reason);
    }

    /// `UpdateAffectedActorChange`. Side by side, the item tree's nodes the
    /// side's units' tree is interactable with
    /// (`FightQuadtree.GetInteractableNodes`), and for each, each of its
    /// items against every unit found by querying the units' tree with the
    /// node's rect: a ground unit valid as a target whose edge the item's
    /// range reaches, in two dimensions. While the item tree holds its items
    /// in its root, that is every item against every unit of the side.
    /// Every affected unit not found leaves, last first; every unit found
    /// that is not affected enters the first item it was found in, and one
    /// already affected keeps its own.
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
            self.perform_terrain_effect(item, unit, events)?;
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
                // A grid's unit must also meet one of its cells with its
                // bounds circle (`RangeItemEffectLayerGrid.IsInRange`).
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
            // `BuffItemController.PerformItemEffect`: the buff, written by no
            // object under the terrain's side, `BuffSystem.AddBuff`.
            TerrainEffect::Buff { buff, .. } => {
                self.write_skill_buff(team, cause, &buff, &[unit], events)
            }
            // `GroundFireController.PerformItemEffect`: a hit of the fire's
            // damage through `PerformHitTargetEffect`, with no owner, under
            // the fire's side.
            TerrainEffect::Fire { damage, .. } => self.hit_with_no_object(
                FightActorRef::Unit(unit),
                (team, cause),
                (damage, true),
                false,
                events,
            ),
            // `FogController.PerformItemEffect`: the rate on every skill
            // that is not a melee attack, the controller its modifier.
            TerrainEffect::Fog { attack_range_rate } => {
                let actor = self
                    .actors
                    .get_mut(&unit)
                    .expect("actor identity is stable");
                write_range_rate(actor, FOG_SOURCE, attack_range_rate);
                actor.stats.refresh(&actor.rules)
            }
            // `FogSandController.PerformItemEffect`: a fog's rate on every
            // skill that is not a melee attack, and the rate on remote hits
            // in the unit's `MechDataChangeFloatRate.ReduceDamageFromRemote`,
            // whatever its attack, the controller the modifier of both.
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
                    source: FOG_SAND_SOURCE,
                    correction: rate(remote_damage_rate),
                });
                actor.stats.refresh(&actor.rules)
            }
            // `FogSandController.PerformItemEffect` (2.1+): inherits
            // `BuffItemController` to write its buff (`4008`) on the unit, and
            // holds `MechDataChangeFloatRate.ReduceDamageFromRemote` under the
            // controller while the unit stands in the sand fog.
            TerrainEffect::FogSandBuff {
                buff,
                remote_damage_rate,
                ..
            } => {
                self.write_skill_buff(team, cause, &buff, &[unit], events)?;
                let actor = self
                    .actors
                    .get_mut(&unit)
                    .expect("actor identity is stable");
                let own = actor.stats.overlays.channel(Channel::Unit);
                own.withdraw(FOG_SAND_SOURCE);
                own.write(Entry {
                    index: Index::RemoteDamage,
                    source: FOG_SAND_SOURCE,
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

    /// `RangeItemController.OnExitFight`: every unit leaves, taking back
    /// what the terrain did to it, and every terrain counts a round and goes,
    /// `round_expired`, once it has stood its rounds, or at once for a fire,
    /// whose controller ignores them (`IsIgnoreRoundDuration`).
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
                    terrain_id: self.terrain.ids.get(&key).copied().unwrap_or_default(),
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

/// `CircleRange.Overlaps`: the centres no further apart than the radii
/// together, by `FPoint`'s tolerant comparison.
/// A rate as an entry carries it: an enhancement above zero, an impairment
/// below.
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
    let entry = Entry {
        index: Index::AttackRange,
        source,
        correction: rate(attack_range_rate),
    };
    // Both controllers walk GetSkills and skip each melee skill. Skills
    // sharing the main DataSet write the same modifier into that one set;
    // independent skills need their own copy.
    let reaches_main = !actor.rules.attack.melee
        || actor
            .skills
            .extras
            .iter()
            .any(|extra| extra.rules.damage_rate > 0.0 && !extra.rules.attack.melee);
    let skill = actor.stats.overlays.channel(Channel::Skill);
    skill.withdraw(source);
    if reaches_main {
        skill.write(entry);
    }
    for extra in &mut actor.skills.extras {
        extra
            .skill_corrections
            .retain(|entry| entry.source != source);
        if extra.rules.damage_rate <= 0.0 && !extra.rules.attack.melee {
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
