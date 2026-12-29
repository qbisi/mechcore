//! Unified spawner, unit production line, surfacing summon, death-summon, and
//! support-power delayed-arrival side-table (`SpawnerSystem`).
//!
//! Keeps all dynamic summon, production, and parasitic-unit tracking strictly
//! in sparse side-tables with zero fields added to [`Actor`] or [`Placement`].

use std::collections::{BTreeMap, BTreeSet};

use mechcore_mcfr::{
    Event, EventPayload, ObjectKind, ObjectRef, ProductionCause, ProductionLineState, QVec3,
    UnitOrigin,
};

use crate::{
    Error, Result,
    data::{Channel, Entry},
    fight::{
        Actor, ActorMap, DamageHit, FightActorRef, NATIVE_LOGIC_DELTA_Q32, Provider, Q32_ONE,
        Simulation, TargetActorQuadtree, event,
        math::{
            fpoint_greater_or_equal, q32_div, q32_mul, q32_pow, q32_sin, q32_to_space_rounded,
            seconds_q32_to_steps, space_to_q32,
        },
        timers, unit_height,
    },
    layout::{
        CompiledLayout, CompiledProduction, CompiledUnitLoadout, Placement, ProductionProfiles,
    },
    modifier::{
        BoundBuffDeathSummon, BoundDeathSummon, EmpTechSource, MAKE_SOURCE, ProductionArrival,
    },
    rules::UnitDomain,
};

/// Degrees-to-radians conversion factor in Q32.32.
const DEG_TO_RAD: i64 = 0x0477_D1A9;

/// Quarter turn in Q32.32 radians (`sin(x + pi/2) = cos(x)`).
const QUARTER_TURN: i64 = 0x1_921F_B544;

/// Radius-ratio exponent (`1.5`) scaling buff-driven on-death summon counts.
const DEAD_FACTOR: i64 = 0x1_8000_0000;

/// Default battle-skill summon appear delay (1 second = 20 logic ticks).
pub(in crate::fight) const APPEAR_TICKS: u64 = 20;

/// Support-skill gate state for a production line gated by a `SkillKind::Support` slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gate {
    /// Not gated by a skill (periodic tech, equipment line, or battle skill).
    None,
    /// Gated by a support skill and currently allowed to advance.
    Open,
    /// Locked by its support skill while a batch is due and main skill is busy.
    Locked,
}

/// Which creator list a creator resides in.
#[derive(Clone, Copy)]
enum CreatorList {
    Lines,
    Temporary,
}

/// Delayed summon anchored to a living owner until its appear timer expires.
#[derive(Debug, Clone, Copy)]
struct ComingOut {
    owner: u64,
    right_q32: i64,
    forward_q32: i64,
}

/// One active production line or temporary summon creator.
#[derive(Debug, Clone)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "creator carries independent catalog and runtime lifecycle flags"
)]
pub(in crate::fight) struct Creator {
    origin: UnitOrigin,
    team: u32,
    x_q32: i64,
    z_q32: i64,
    child: Box<CompiledUnitLoadout>,
    count: u32,
    per_time: u32,
    interval_ticks: u32,
    range_q32: i64,
    drop_damage: bool,
    finish_time_q32: Option<i64>,
    owner: Option<u64>,
    offsets: Vec<(i64, i64)>,
    appear_ticks: u64,
    parent_level: bool,
    body_frame: bool,
    comes_out: bool,
    gate: Gate,
    max_batch: u32,
    batches: u32,
    max_alive: u32,
    made: Vec<u64>,
    counter: u32,
    created: u32,
    updates: u64,
    enabled: bool,
    technology: Option<i32>,
    emp_immune: bool,
    source_id: Option<i32>,
    declaration_index: u16,
}

impl Creator {
    fn create_count(&self) -> u32 {
        let count = self.per_time.min(self.count.saturating_sub(self.created));
        if self.max_alive == 0 {
            count
        } else {
            count.min(
                self.max_alive
                    .saturating_sub(u32::try_from(self.made.len()).unwrap_or(u32::MAX)),
            )
        }
    }

    /// Creates a temporary battlefield-skill (`PowerEffectSpec::Support`) creator.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::fight) fn battle_skill(
        team: u32,
        skill_id: u64,
        x_q32: i64,
        z_q32: i64,
        range_q32: i64,
        count: u32,
        per_time: u32,
        interval_q32: i64,
        drop_damage: bool,
        finish_time_q32: i64,
        child: CompiledUnitLoadout,
    ) -> Self {
        let interval_ticks = u32::try_from(seconds_q32_to_steps(interval_q32)).unwrap_or(u32::MAX);
        Self {
            origin: UnitOrigin::Summon { skill_id },
            team,
            x_q32,
            z_q32,
            child: Box::new(child),
            count,
            per_time,
            interval_ticks,
            range_q32,
            drop_damage,
            finish_time_q32: Some(finish_time_q32),
            owner: None,
            offsets: Vec::new(),
            appear_ticks: APPEAR_TICKS,
            parent_level: false,
            body_frame: false,
            comes_out: false,
            gate: Gate::None,
            max_batch: 0,
            batches: 0,
            max_alive: 0,
            made: Vec::new(),
            counter: interval_ticks,
            created: 0,
            updates: 0,
            enabled: true,
            technology: None,
            emp_immune: true,
            source_id: None,
            declaration_index: 0,
        }
    }

    /// Creates a persistent unit-owned production line creator.
    pub(in crate::fight) fn production(
        owner: &Actor,
        travelling: bool,
        production: &CompiledProduction,
    ) -> Self {
        let line = &production.line;
        let interval_ticks =
            u32::try_from(seconds_q32_to_steps(line.interval_q32)).unwrap_or(u32::MAX);
        Self {
            origin: UnitOrigin::Produced {
                cause: ProductionCause::Production,
                parent_unit_id: owner.placement.unit_id,
            },
            team: owner.placement.team,
            x_q32: owner.x_q32,
            z_q32: owner.z_q32,
            child: production.child.clone(),
            count: u32::MAX,
            per_time: line.per_time,
            interval_ticks,
            range_q32: if line.offsets.is_empty() {
                space_to_q32(owner.rules.collision_radius())
            } else {
                0
            },
            drop_damage: false,
            finish_time_q32: None,
            owner: Some(owner.placement.unit_id),
            offsets: line.offsets.clone(),
            appear_ticks: seconds_q32_to_steps(line.appear_q32),
            parent_level: line.parent_level,
            body_frame: line.body_frame,
            comes_out: line.arrival == ProductionArrival::ComesOut,
            gate: if line.gated { Gate::Open } else { Gate::None },
            max_batch: line.max_batch,
            batches: 0,
            max_alive: line.max_alive,
            made: Vec::new(),
            counter: interval_ticks,
            created: 0,
            updates: 0,
            enabled: !travelling,
            technology: line.technology,
            emp_immune: line.emp_immune,
            source_id: Some(line.source_id),
            declaration_index: line.declaration_index,
        }
    }

    /// Creates a single-update temporary creator for a movement-event spawn.
    pub(in crate::fight) fn event_spawn(owner: &Actor, production: &CompiledProduction) -> Self {
        let mut creator = Self::production(owner, false, production);
        creator.finish_time_q32 = Some(-Q32_ONE);
        creator
    }
}

/// Delayed summon awaiting expiration of its appear timer.
#[derive(Debug, Clone)]
pub(in crate::fight) struct Appearing {
    timer: u64,
    pub(in crate::fight) actor: Actor,
    loadout: Box<CompiledUnitLoadout>,
    joins_on: u64,
    drop_damage: bool,
    coming_out: Option<ComingOut>,
    delayed_rvo_agent: bool,
}

/// Saved modifier overlays stripped from a dying summoned unit so a later
/// rebirth restores its full team overlays before re-activating effects.
#[derive(Debug, Clone)]
pub(in crate::fight) struct SavedSummonEffects {
    pub(in crate::fight) corrections: Vec<(Channel, Entry)>,
    pub(in crate::fight) emp_tech_sources: Vec<EmpTechSource>,
}

/// Movement-event-triggered production attachment stored per unit in side-table.
#[derive(Debug, Clone)]
struct MovementEventProductionEntry {
    event_id: crate::rules::MovementEventId,
    production: CompiledProduction,
    held: bool,
    emp_immune: bool,
}

/// Sparse side-table owning all production lines, support-power creators,
/// pending delayed summons, surfacing lines, death-summon rules, and
/// summon-identity flags.
#[derive(Default)]
pub(in crate::fight) struct SpawnerSystem {
    /// Persistent unit-owned production lines (do not hold battle end open).
    pub(in crate::fight) lines: Vec<Creator>,
    /// Temporary battle-skill and surfacing creators (hold battle end open).
    pub(in crate::fight) creators: Vec<Creator>,
    /// Delayed summons still in their appear delay, in creation order.
    pub(in crate::fight) appearing: Vec<Appearing>,
    /// Units spawned dynamically mid-battle (no formation, individual statistics).
    pub(in crate::fight) summoned_units: BTreeSet<u64>,
    /// Units spawned by a parasitic on-death buff (cannot chain-summon on death).
    pub(in crate::fight) parasitic_units: BTreeSet<u64>,
    /// Units that joined mid-battle via `join_summon_actor` (for support core score).
    pub(in crate::fight) created_units: BTreeSet<u64>,
    /// Units whose technology on-death effects are active (non-travelling or arrived).
    pub(in crate::fight) dead_effects_active: BTreeSet<u64>,
    /// Saved overlays stripped from dead summoned units (restored if reborn).
    pub(in crate::fight) cleared_summon_effects: BTreeMap<u64, SavedSummonEffects>,
    /// Per-unit movement-event-triggered production lines (bound to provider
    /// `MovementEventId` handles at layout compile time).
    event_productions: BTreeMap<u64, Vec<MovementEventProductionEntry>>,
    /// Per-unit technology-driven on-death split/summon descriptors.
    dead_summons_on_death: BTreeMap<u64, BoundDeathSummon>,
    /// Precompiled level-1 loadouts for support powers keyed by `(team, unit_type_id)`.
    pub(in crate::fight) support_power_loadouts: BTreeMap<(u32, u32), CompiledUnitLoadout>,
    /// Precompiled death-summon loadouts keyed by `(team, unit_type_id, level)`.
    death_summon_templates: BTreeMap<(u32, u32, i64), CompiledUnitLoadout>,
    /// Deferred refusal messages for opposing-side loadouts reachable only via conversion.
    taken_summon_refusals: BTreeMap<u32, String>,
    /// Per-side production profiles for team-converted producers.
    production_profiles: ProductionProfiles,
    /// Shared per-source spawn offset cursors keyed by `(source_id, declaration_index)`.
    position_indices: BTreeMap<(i32, u16), usize>,
    /// Pending `UnitCreated` events attached around each dying unit:
    /// `(before_unit_died, after_unit_died)`.
    pub(in crate::fight) summoned_events: BTreeMap<u64, (Vec<Event>, Vec<Event>)>,
}

impl SpawnerSystem {
    /// Initializes unit-owned production lines, surfacing lines, death-summon
    /// bindings, and precompiled templates at battle start.
    pub(in crate::fight) fn enter(actors: &ActorMap, layout: &CompiledLayout) -> Self {
        let mut raw_lines = Vec::new();
        let mut dead_effects_active = BTreeSet::new();
        let mut event_productions: BTreeMap<u64, Vec<MovementEventProductionEntry>> =
            BTreeMap::new();
        let mut dead_summons_on_death = BTreeMap::new();

        for (&unit_id, actor) in actors {
            let key = (actor.placement.team, actor.placement.formation_index);
            if !actor.placement.travelling {
                dead_effects_active.insert(unit_id);
            }
            if let Some(prods) = layout.productions.get(&key) {
                for prod in prods {
                    raw_lines.push(Creator::production(actor, actor.placement.travelling, prod));
                }
            }
            if let Some(ev_prods) = layout.event_productions.get(&key) {
                let entries = event_productions.entry(unit_id).or_default();
                for (event_id, prod) in ev_prods {
                    entries.push(MovementEventProductionEntry {
                        event_id: *event_id,
                        production: prod.clone(),
                        held: true,
                        emp_immune: prod.line.emp_immune,
                    });
                }
            }
            if let Some(&ds) = layout.death_summons_on_death.get(&key) {
                dead_summons_on_death.insert(unit_id, ds);
            }
        }

        let order = crate::fight::deploy::sort_by_actor_comparer(0..raw_lines.len(), |index| {
            let creator = &raw_lines[index];
            (
                (creator.child.rules.unit_type_id, creator.source_id),
                creator.z_q32,
                creator.x_q32,
            )
        });
        let mut slots: Vec<Option<Creator>> = raw_lines.into_iter().map(Some).collect();
        let lines = order
            .into_iter()
            .filter_map(|index| slots[index].take())
            .collect();

        Self {
            lines,
            creators: Vec::new(),
            appearing: Vec::new(),
            summoned_units: BTreeSet::new(),
            parasitic_units: BTreeSet::new(),
            created_units: BTreeSet::new(),
            dead_effects_active,
            cleared_summon_effects: BTreeMap::new(),
            event_productions,
            dead_summons_on_death,
            support_power_loadouts: layout.support_power_loadouts.clone(),
            death_summon_templates: layout.death_summon_templates.clone(),
            taken_summon_refusals: layout.taken_summon_refusals.clone(),
            production_profiles: layout.production_profiles.clone(),
            position_indices: BTreeMap::new(),
            summoned_events: BTreeMap::new(),
        }
    }

    fn list(&self, list: CreatorList) -> &Vec<Creator> {
        match list {
            CreatorList::Lines => &self.lines,
            CreatorList::Temporary => &self.creators,
        }
    }

    fn list_mut(&mut self, list: CreatorList) -> &mut Vec<Creator> {
        match list {
            CreatorList::Lines => &mut self.lines,
            CreatorList::Temporary => &mut self.creators,
        }
    }

    #[inline]
    pub(in crate::fight) fn is_summoned(&self, unit_id: u64) -> bool {
        !self.summoned_units.is_empty() && self.summoned_units.contains(&unit_id)
    }

    #[inline]
    pub(in crate::fight) fn is_created(&self, unit_id: u64) -> bool {
        !self.created_units.is_empty() && self.created_units.contains(&unit_id)
    }

    #[inline]
    pub(in crate::fight) fn is_parasitic(&self, unit_id: u64) -> bool {
        !self.parasitic_units.is_empty() && self.parasitic_units.contains(&unit_id)
    }

    #[inline]
    pub(in crate::fight) fn has_active_summons(&self) -> bool {
        !self.creators.is_empty() || !self.appearing.is_empty()
    }
}

impl Simulation {
    #[inline]
    pub(in crate::fight) fn is_summoned(&self, unit_id: u64) -> bool {
        self.spawner.is_summoned(unit_id)
    }

    #[inline]
    pub(in crate::fight) fn is_created(&self, unit_id: u64) -> bool {
        self.spawner.is_created(unit_id)
    }

    /// Returns whether `unit_id`'s technology on-death effect (death split or
    /// rebirth) is active: unit has activated fight effects, is not travelling,
    /// and technologies are not EMP-disabled.
    pub(in crate::fight) fn technology_dead_effect_held(
        &self,
        unit_id: u64,
        emp_immune: bool,
    ) -> bool {
        self.spawner.dead_effects_active.contains(&unit_id)
            && !self.is_travelling(unit_id)
            && (emp_immune || !self.is_tech_disabled(unit_id))
    }

    /// Iterates appearing delayed summons in creation order (for RVO agents).
    pub(in crate::fight) fn appearing_actors(&self) -> impl Iterator<Item = &Actor> {
        self.spawner
            .appearing
            .iter()
            .map(|appearing| &appearing.actor)
    }

    /// Returns whether any delayed summon of `team` is still appearing.
    pub(in crate::fight) fn appearing_on(&self, team: u32) -> bool {
        self.spawner
            .appearing
            .iter()
            .any(|appearing| appearing.actor.placement.team == team)
    }

    /// Queues temporary creators for all active movement-event production lines
    /// on `actor_id` bound to `event_id` in deterministic declaration order.
    pub(in crate::fight) fn trigger_movement_event_productions(
        &mut self,
        actor_id: u64,
        event_id: crate::rules::MovementEventId,
    ) {
        let Some(entries) = self.spawner.event_productions.get(&actor_id) else {
            return;
        };
        let owner = &self.actors[&actor_id];
        for entry in entries {
            if entry.held && entry.event_id == event_id {
                self.spawner
                    .creators
                    .push(Creator::event_spawn(owner, &entry.production));
            }
        }
    }

    /// Registers a movement-event-triggered production line on `actor_id`
    /// directly in unit tests exercising non-burrow movement providers.
    #[cfg(test)]
    pub(in crate::fight) fn register_movement_event_production(
        &mut self,
        actor_id: u64,
        event_id: crate::rules::MovementEventId,
        production: CompiledProduction,
    ) {
        let emp_immune = production.line.emp_immune;
        self.spawner
            .event_productions
            .entry(actor_id)
            .or_default()
            .push(MovementEventProductionEntry {
                event_id,
                production,
                held: true,
                emp_immune,
            });
    }

    /// Toggles all EMP-affected movement-event production lines on `actor_id`.
    pub(in crate::fight) fn switch_movement_event_productions(
        &mut self,
        actor_id: u64,
        disabled: bool,
    ) {
        if let Some(entries) = self.spawner.event_productions.get_mut(&actor_id) {
            for entry in entries {
                if !entry.emp_immune {
                    entry.held = !disabled;
                }
            }
        }
    }

    /// Toggles all EMP-affected unit production lines (ungated and support-skill
    /// gated) owned by `owner`. Timers keep advancing while disabled.
    pub(in crate::fight) fn switch_unit_productions(&mut self, owner: u64, disabled: bool) {
        for creator in &mut self.spawner.lines {
            if creator.owner == Some(owner) && !creator.emp_immune && creator.technology.is_some() {
                creator.enabled = !disabled;
            }
        }
    }

    /// Activates production lines and dead-effect eligibility when a travelling
    /// unit arrives on the battlefield.
    pub(in crate::fight) fn on_spawner_unit_arrived(&mut self, owner: u64) {
        self.spawner.dead_effects_active.insert(owner);
        let tech_disabled = self.is_tech_disabled(owner);
        for creator in &mut self.spawner.lines {
            if creator.owner == Some(owner) {
                creator.enabled =
                    creator.emp_immune || creator.technology.is_none() || !tech_disabled;
            }
        }
    }

    /// Advances all support creators side by side: persistent production lines
    /// first, then temporary battle-skill/surfacing creators, each in reverse order.
    pub(in crate::fight) fn step_support_units(
        &mut self,
        step: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if self.spawner.lines.is_empty() && self.spawner.creators.is_empty() {
            return Ok(());
        }
        let tick = step + 1;
        for team in [0_u32, 1] {
            self.step_creators(CreatorList::Lines, team, tick, events)?;
            self.step_creators(CreatorList::Temporary, team, tick, events)?;
        }
        Ok(())
    }

    fn step_creators(
        &mut self,
        list: CreatorList,
        team: u32,
        tick: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let mut index = self.spawner.list(list).len();
        while index > 0 {
            index -= 1;
            if self.spawner.list(list)[index].team != team {
                continue;
            }
            if self.spawner.list(list)[index].gate == Gate::Locked {
                continue;
            }
            if self.spawner.list(list)[index]
                .owner
                .is_some_and(|owner| !self.actors.get(&owner).is_some_and(Actor::alive))
            {
                if matches!(list, CreatorList::Temporary) {
                    self.spawner.list_mut(list).remove(index);
                }
                continue;
            }
            let alive = self.spawner.list(list)[index].made.len();
            let batch = {
                let creator = &mut self.spawner.list_mut(list)[index];
                if creator.max_batch > 0 && creator.batches >= creator.max_batch {
                    continue;
                }
                creator.updates += 1;
                let mut batch = 0;
                let full = creator.max_alive > 0
                    && alive >= usize::try_from(creator.max_alive).unwrap_or(usize::MAX);
                if !full && creator.created < creator.count {
                    creator.counter += 1;
                    if creator.enabled && creator.counter >= creator.interval_ticks {
                        creator.counter = 0;
                        batch = creator.create_count();
                        creator.created += batch;
                        creator.batches += 1;
                    }
                }
                batch
            };
            if batch > 0 {
                let creator = self.spawner.list(list)[index].clone();
                for _ in 0..batch {
                    let unit_id = self.create_summon(&creator, tick, events)?;
                    self.spawner.list_mut(list)[index].made.push(unit_id);
                }
            }
            let expired = {
                let creator = &self.spawner.list(list)[index];
                creator.finish_time_q32.is_some_and(|finish| {
                    fpoint_greater_or_equal(
                        i64::try_from(creator.updates)
                            .unwrap_or(i64::MAX)
                            .saturating_mul(NATIVE_LOGIC_DELTA_Q32),
                        finish,
                    )
                })
            };
            if expired {
                self.spawner.list_mut(list).remove(index);
            }
        }
        Ok(())
    }

    /// Returns MCFR `ProductionLineState` snapshots for `unit_id`'s permanent lines.
    pub(in crate::fight) fn production_line_states(
        &self,
        unit_id: u64,
    ) -> Vec<ProductionLineState> {
        if self.spawner.lines.is_empty() {
            return Vec::new();
        }
        let mut lines: Vec<ProductionLineState> = self
            .spawner
            .lines
            .iter()
            .filter(|creator| creator.owner == Some(unit_id))
            .map(|creator| ProductionLineState {
                source_id: creator.source_id.expect("a permanent line has a source"),
                interval_time_counter: i32::try_from(creator.counter)
                    .expect("production counter fits i32"),
            })
            .collect();
        lines.sort_by_key(|line| line.source_id);
        lines
    }

    /// Releases a dead child's live-capacity slot on its producing creator.
    pub(in crate::fight) fn remove_produced_mech(&mut self, unit_id: u64) {
        for creator in self
            .spawner
            .lines
            .iter_mut()
            .chain(&mut self.spawner.creators)
        {
            creator.made.retain(|&made| made != unit_id);
        }
    }

    /// Checks whether `actor_id`'s `SkillKind::Support` (`gate_production`) slot
    /// may start: requires no active preemptor, a batch due on the next tick on
    /// this slot's own production line, and `main` at rest (locking the line if
    /// due while `main` is busy).
    pub(in crate::fight) fn support_gate(
        &mut self,
        actor_id: u64,
        slot: crate::fight::SkillSlot,
    ) -> bool {
        if !self.actors[&actor_id].skills.can_preempt() {
            return false;
        }
        let crate::fight::SkillSlot::Extra(extra_index) = slot else {
            return false;
        };
        let Some(source_id) = self
            .extra_skills
            .get(&actor_id)
            .and_then(|list| list.get(extra_index))
            .and_then(|extra| match &extra.attack.path {
                crate::rules::AttackPath::GateProduction(gp) => Some(gp.source_id),
                _ => None,
            })
        else {
            return false;
        };
        let at_rest = self.main_skill_at_rest(actor_id);
        let Some(index) = self.spawner.lines.iter().position(|creator| {
            creator.owner == Some(actor_id)
                && creator.gate != Gate::None
                && creator.source_id == Some(source_id)
        }) else {
            return false;
        };
        let creator = &self.spawner.lines[index];
        let full = creator.max_alive > 0
            && creator.made.len() >= usize::try_from(creator.max_alive).unwrap_or(usize::MAX);
        let due = (creator.max_batch == 0 || creator.batches < creator.max_batch)
            && !full
            && creator.created < creator.count
            && creator.enabled
            && creator.counter + 1 >= creator.interval_ticks;
        if !due {
            return false;
        }
        self.spawner.lines[index].gate = if at_rest { Gate::Open } else { Gate::Locked };
        at_rest
    }

    /// Spawns one summoned/produced unit, either joining it immediately or
    /// enqueueing its delayed appear timer.
    #[allow(clippy::too_many_lines)]
    fn create_summon(
        &mut self,
        creator: &Creator,
        tick: u64,
        events: &mut Vec<Event>,
    ) -> Result<u64> {
        let team = creator
            .owner
            .map_or(creator.team, |owner| self.actors[&owner].placement.team);
        let level = match creator.owner {
            Some(owner) if creator.parent_level => self.actors[&owner].placement.level,
            _ => 1,
        };
        let mut current = creator.clone();
        if team != creator.team {
            let source = creator
                .source_id
                .ok_or_else(|| Error::new("a captured production has no source"))?;
            let profile = self
                .spawner
                .production_profiles
                .get(&(team, source, creator.declaration_index, level))
                .ok_or_else(|| {
                    Error::new(format!(
                        "production source {source} has no profile for team {team} level {level}"
                    ))
                })?
                .as_ref()
                .map_err(|why| Error::new(why.clone()))?;
            current.team = team;
            current.child = profile.child.clone();
        }
        let creator = &current;
        let (x_q32, z_q32, facing, coming_out) = self.made_at(creator)?;
        let unit_id = self.ids.next_unit;
        self.ids.next_unit += 1;
        let loadout = (*creator.child).clone();
        let placement = summon_placement(&loadout, team, unit_id, level, (x_q32, z_q32));
        let mut actor =
            Actor::at_generated_position(placement, loadout.rules.clone(), x_q32, z_q32);
        if let Some(facing) = facing {
            actor.face(facing);
        }
        actor.motion.next_max_speed_q32 = 0;
        actor.target_query_alive = false;
        self.spawner.summoned_units.insert(unit_id);

        let position = QVec3 {
            x: x_q32,
            y: space_to_q32(unit_height(actor.domain)),
            z: z_q32,
        };
        let source = self.record_joiner(&actor, creator.origin);
        events.push(event(
            Some(ObjectRef::new(ObjectKind::Unit, unit_id)),
            Some(source),
            Some(actor.placement.team),
            None,
            EventPayload::UnitCreated {
                team_id: team,
                unit_type_id: actor.rules.unit_type_id,
                position,
            },
        ));

        let delayed_rvo_agent = creator.appear_ticks > 0 && coming_out.is_none();
        if coming_out.is_none() {
            self.rvo.new_agents.insert(unit_id);
            self.rvo.added_units.push(unit_id);
        }

        if creator.appear_ticks == 0 {
            self.let_in(actor, loadout, creator.drop_damage, false, events)?;
            self.actors
                .get_mut(&unit_id)
                .expect("the summon has just joined")
                .skills
                .hold_attack_clocks();
        } else {
            for trees in [&mut self.target_quadtrees, &mut self.mech_quadtrees] {
                let tree = trees.entry(team).or_insert_with(TargetActorQuadtree::new);
                let candidate = FightActorRef::Unit(unit_id);
                tree.insert(candidate, x_q32, z_q32, actor.rules.collision_radius());
                tree.remove(candidate);
            }
            let timer = self.timers.start(timers::Callback::Summon);
            self.spawner.appearing.push(Appearing {
                timer,
                actor,
                loadout: Box::new(loadout),
                joins_on: tick + creator.appear_ticks,
                drop_damage: creator.drop_damage,
                coming_out,
                delayed_rvo_agent,
            });
        }
        Ok(unit_id)
    }

    fn made_at(&mut self, creator: &Creator) -> Result<(i64, i64, Option<i64>, Option<ComingOut>)> {
        match creator.owner {
            Some(owner) if creator.comes_out => {
                let owner_actor = &self.actors[&owner];
                let (x, z, facing) = (
                    owner_actor.x_q32,
                    owner_actor.z_q32,
                    owner_actor.body_rotation_q32,
                );
                let coming_out = self.come_out(creator, owner)?;
                Ok((x, z, Some(facing), Some(coming_out)))
            }
            Some(owner) => {
                let (mut x, mut z, facing) = self.production_position(creator, owner)?;
                self.scatter(creator, &mut x, &mut z)?;
                Ok((x, z, Some(facing), None))
            }
            None => {
                let (mut x, mut z) = (creator.x_q32, creator.z_q32);
                self.scatter(creator, &mut x, &mut z)?;
                Ok((x, z, None, None))
            }
        }
    }

    fn next_production_position(&mut self, creator: &Creator) -> Result<(i64, i64)> {
        if creator.offsets.is_empty() {
            return Ok((0, 0));
        }
        let source = creator
            .source_id
            .ok_or_else(|| Error::new("position data has no source identity"))?;
        let index = self
            .spawner
            .position_indices
            .entry((source, creator.declaration_index))
            .or_default();
        if *index >= creator.offsets.len() {
            *index = 0;
        }
        let position = creator.offsets[*index];
        *index += 1;
        Ok(position)
    }

    fn come_out(&mut self, creator: &Creator, owner: u64) -> Result<ComingOut> {
        let (right, forward) = self.next_production_position(creator)?;
        let mut drawn = [0_i64; 2];
        for axis in &mut drawn {
            *axis = hundredths(self.side_random(creator.team)?.next_in_range(100));
        }
        Ok(ComingOut {
            owner,
            right_q32: ((right >> 32) << 32).saturating_add(drawn[0]),
            forward_q32: ((forward >> 32) << 32).saturating_add(drawn[1]),
        })
    }

    fn scatter(&mut self, creator: &Creator, x_q32: &mut i64, z_q32: &mut i64) -> Result<()> {
        let team = creator.team;
        if creator.owner.is_some() && creator.offsets.len() == 1 && creator.max_alive >= 2 {
            for axis in [&mut *x_q32, &mut *z_q32] {
                let draw = self.side_random(team)?.next_in_range(100);
                *axis = axis.saturating_add(hundredths(draw));
            }
        }
        if creator.count >= 2 && creator.range_q32 > 0 {
            let span = i32::try_from((creator.range_q32 >> 32) * 100)
                .map_err(|_| Error::new("a summon's scatter exceeds i32"))?;
            for axis in [&mut *x_q32, &mut *z_q32] {
                let draw = self.side_random(team)?.next_in_range(span);
                *axis = axis.saturating_add(hundredths(draw));
            }
        }
        Ok(())
    }

    fn production_position(&mut self, creator: &Creator, owner: u64) -> Result<(i64, i64, i64)> {
        let (right, forward) = self.next_production_position(creator)?;
        let Some(owner_actor) = self.actors.get(&owner) else {
            return Err(Error::new(format!(
                "unit {owner}'s production line has no owner in the fight"
            )));
        };
        let facing = if creator.body_frame {
            owner_actor
                .turret_rotation()
                .unwrap_or(owner_actor.body_rotation_q32)
        } else {
            owner_actor.body_rotation_q32
        };
        let (x, z) = turn_about_vertical(facing, Q32_ONE, right, forward);
        Ok((
            owner_actor.x_q32.saturating_add(x),
            owner_actor.z_q32.saturating_add(z),
            facing,
        ))
    }

    /// Removes persistent production lines and owner-bound temporary creators
    /// (such as pending surfacing spawns) whose owner died.
    pub(in crate::fight) fn drop_dead_owners_lines(&mut self) {
        let actors = &self.actors;
        let owner_alive = |creator: &Creator| {
            creator
                .owner
                .is_none_or(|owner| actors.get(&owner).is_some_and(Actor::alive))
        };
        self.spawner.lines.retain(owner_alive);
        self.spawner.creators.retain(owner_alive);
    }

    /// Strips team-sourced stat overlays from a dying summoned unit so
    /// in-flight projectiles and death listeners read post-clear stats, saving
    /// them in case the summon later revives.
    pub(in crate::fight) fn clear_dead_summon(&mut self, unit_id: u64) -> Result<()> {
        if !self.is_summoned(unit_id) {
            return Ok(());
        }
        let actor = self
            .actors
            .get_mut(&unit_id)
            .expect("actor identity is stable");
        if actor.alive() {
            return Ok(());
        }
        let saved_corrections = actor.placement.corrections.clone();
        let mut kept = Vec::new();
        for (channel, entry) in std::mem::take(&mut actor.placement.corrections) {
            if entry.source == MAKE_SOURCE {
                kept.push((channel, entry));
                continue;
            }
            actor.stats.overlays.channel(channel).withdraw(entry.source);
        }
        actor.placement.corrections = kept;
        actor.stats.refresh(&actor.rules)?;
        let saved_emp = self
            .buffs
            .emp_tech_sources
            .remove(&unit_id)
            .unwrap_or_default();
        self.spawner.cleared_summon_effects.insert(
            unit_id,
            SavedSummonEffects {
                corrections: saved_corrections,
                emp_tech_sources: saved_emp,
            },
        );
        Ok(())
    }

    /// Timer callback (`Callback::Summon`) releasing delayed summons once their
    /// appear tick arrives. Returns `true` when the timer should be removed.
    pub(in crate::fight) fn join_summon(
        &mut self,
        timer: u64,
        step: u64,
        events: &mut Vec<Event>,
    ) -> Result<bool> {
        let Some(index) = self
            .spawner
            .appearing
            .iter()
            .position(|value| value.timer == timer)
        else {
            return Ok(true);
        };
        if self.spawner.appearing[index].joins_on > step + 1 {
            return Ok(false);
        }
        let Appearing {
            mut actor,
            loadout,
            drop_damage,
            coming_out,
            delayed_rvo_agent,
            ..
        } = self.spawner.appearing.remove(index);
        if let Some(coming_out) = coming_out {
            self.take_place(&mut actor, coming_out)?;
        }
        let unit_id = actor.placement.unit_id;
        self.let_in(actor, *loadout, drop_damage, delayed_rvo_agent, events)?;
        if self.ending.stop_step.is_some() {
            self.actors
                .get_mut(&unit_id)
                .expect("the summon has just joined")
                .skills
                .hold_attack_clocks();
        }
        Ok(true)
    }

    fn take_place(&mut self, actor: &mut Actor, coming_out: ComingOut) -> Result<()> {
        let owner = self
            .actors
            .get(&coming_out.owner)
            .ok_or_else(|| Error::new("a make comes out of a unit that has left the fight"))?;
        let facing = owner.body_rotation_q32;
        let (x, z) = turn_about_vertical(
            facing,
            Q32_ONE,
            coming_out.right_q32,
            coming_out.forward_q32,
        );
        actor.set_position(owner.x_q32.saturating_add(x), owner.z_q32.saturating_add(z));
        actor.face(facing);
        self.rvo.new_agents.insert(actor.placement.unit_id);
        self.rvo.added_units.push(actor.placement.unit_id);
        Ok(())
    }

    fn let_in(
        &mut self,
        actor: Actor,
        loadout: CompiledUnitLoadout,
        drop_damage: bool,
        delayed_rvo_agent: bool,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let unit_id = actor.placement.unit_id;
        self.join_summon_actor(actor, loadout, delayed_rvo_agent)?;
        if drop_damage && self.actors[&unit_id].domain == UnitDomain::Ground {
            self.drop_damage(unit_id, events)?;
        }
        self.plant(unit_id);
        Ok(())
    }

    /// Inserts a newly joined unit into `actors`, `active_actors`, and every
    /// applicable sparse combat side-table, then samples its initial attack intervals.
    fn join_summon_actor(
        &mut self,
        mut actor: Actor,
        loadout: CompiledUnitLoadout,
        delayed_rvo_agent: bool,
    ) -> Result<()> {
        let unit_id = actor.placement.unit_id;
        self.spawner.created_units.insert(unit_id);
        self.spawner.dead_effects_active.insert(unit_id);

        // Attach extra and joined skill slots before inserting `actor`.
        let extra_runtimes = crate::fight::build_actor_extra_skills(
            &mut actor,
            &loadout.extra_skills,
            loadout.traits.extra_air_toggles,
        );
        if !extra_runtimes.is_empty() {
            self.extra_skills.insert(unit_id, extra_runtimes);
        }

        // Register child production lines, death summon, and rebirth config.
        for prod in &loadout.productions {
            self.spawner
                .lines
                .push(Creator::production(&actor, false, prod));
        }
        if let Some(ds) = loadout.death_summon {
            self.spawner.dead_summons_on_death.insert(unit_id, ds);
        }
        if let Some(reb) = loadout.rebirth {
            self.rebirth.register_unit(unit_id, reb);
        }

        // Register traits (priority, sweep override, RVO team group).
        if let Some(priority) = loadout.traits.target_priority {
            self.target_priorities.insert(
                unit_id,
                (priority, loadout.traits.target_priority_emp_affected),
            );
        }
        if let Some(sweep) = loadout.traits.sweep_override {
            self.sweep_overrides
                .insert(unit_id, (sweep, loadout.traits.non_emp_sweep_override));
        }
        if loadout.traits.rvo_team_group && !delayed_rvo_agent {
            let group_id = i32::try_from(actor.rules.unit_type_id).unwrap_or(i32::MAX);
            self.rvo.team_groups.insert(unit_id, group_id);
        }

        let team = actor.placement.team;
        self.actors.insert(unit_id, actor);
        self.active_actors.push(FightActorRef::Unit(unit_id));
        self.add_opponent_actor(FightActorRef::Unit(unit_id), team);

        // Register and activate sparse side-tables for the joining unit.
        self.join_damage_rules_unit(unit_id, loadout.damage_rules);
        self.join_buff_unit(
            unit_id,
            loadout.buff_triggers,
            loadout.buff_immunities,
            loadout.emp_tech_sources,
        );
        self.join_shields_unit(unit_id, &loadout.personal_shields, &loadout.carried_shields)?;
        self.join_interceptors_unit(unit_id, loadout.unit_interceptors);
        self.join_squad_links_unit(unit_id, loadout.squad_links)?;
        self.join_behaviors_unit(unit_id, &loadout.behaviors, &loadout.domain_corrections)?;

        self.draw_owner_first_intervals(FightActorRef::Unit(unit_id))
    }

    /// Inserts `unit_id` into both spatial quadtrees on its current team.
    pub(in crate::fight) fn plant(&mut self, unit_id: u64) {
        let actor = &self.actors[&unit_id];
        let team = actor.placement.team;
        let (x_q32, z_q32, radius) = (actor.x_q32, actor.z_q32, actor.rules.collision_radius());
        for trees in [&mut self.target_quadtrees, &mut self.mech_quadtrees] {
            trees
                .entry(team)
                .or_insert_with(TargetActorQuadtree::new)
                .insert(FightActorRef::Unit(unit_id), x_q32, z_q32, radius);
        }
    }

    /// Runs technology-driven on-death splits for all units in `dead_units`.
    pub(in crate::fight) fn step_technology_dead_summons(
        &mut self,
        dead_units: &[u64],
    ) -> Result<()> {
        if self.spawner.dead_summons_on_death.is_empty() {
            return Ok(());
        }
        for &unit_id in dead_units {
            let Some(&summon) = self.spawner.dead_summons_on_death.get(&unit_id) else {
                continue;
            };
            if !self.technology_dead_effect_held(unit_id, summon.emp_immune) {
                continue;
            }
            let mut before = Vec::new();
            self.summon_by_technology(unit_id, summon, &mut before)?;
            self.spawner
                .summoned_events
                .entry(unit_id)
                .or_default()
                .0
                .extend(before);
        }
        Ok(())
    }

    /// Triggers buff-driven on-death summons (`BuffSpec::on_death_summon`) for `dead_id`.
    pub(in crate::fight) fn summon_from_the_dead(&mut self, dead_id: u64) -> Result<()> {
        if self.spawner.is_parasitic(dead_id) {
            return Ok(());
        }
        let summons: Vec<(BoundBuffDeathSummon, Option<ObjectRef>)> = self.actors[&dead_id]
            .buffs
            .iter()
            .filter_map(|buff| buff.on_death_summon.map(|s| (s, buff.source_ref)))
            .collect();
        if summons.is_empty() {
            return Ok(());
        }
        let mut after = Vec::new();
        for (summon, source) in summons {
            self.summon_where_dead(dead_id, summon, source, &mut after)?;
        }
        self.spawner
            .summoned_events
            .entry(dead_id)
            .or_default()
            .1
            .extend(after);
        Ok(())
    }

    fn unprepared(&self, team: u32, summoned: &str) -> Error {
        match self.spawner.taken_summon_refusals.get(&team) {
            Some(why) => Error::new(format!("{summoned}, which a control handed it: {why}")),
            None => Error::new(format!(
                "{summoned}, which that side's layout did not prepare"
            )),
        }
    }

    fn summon_where_dead(
        &mut self,
        dead_id: u64,
        summon: BoundBuffDeathSummon,
        source: Option<ObjectRef>,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let Some(parent) = source
            .filter(|source| source.kind == ObjectKind::Unit)
            .and_then(|source| self.actors.get(&source.id))
        else {
            return Err(Error::new(format!(
                "unit {dead_id} dies under a buff that summons and that no unit added"
            )));
        };
        let parent_id = parent.placement.unit_id;
        let type_id = match summon {
            BoundBuffDeathSummon::SourceType => parent.rules.unit_type_id,
            BoundBuffDeathSummon::Unit(id) => id,
        };
        let team = parent.placement.team;
        let Some(made) = self
            .spawner
            .death_summon_templates
            .get(&(team, type_id, 1))
            .cloned()
        else {
            return Err(self.unprepared(
                team,
                &format!(
                    "unit {dead_id} dies under a buff that has team {team} summon unit {type_id}"
                ),
            ));
        };
        let dead = &self.actors[&dead_id];
        if made.rules.domain != dead.rules.domain {
            return Ok(());
        }
        let radius_q32 = space_to_q32(dead.rules.collision_radius());
        let ratio = q32_div(radius_q32, space_to_q32(made.rules.collision_radius()));
        let count = (q32_pow(ratio, DEAD_FACTOR) >> 32).max(1);
        self.summon_around(
            dead_id,
            (team, &made),
            count,
            None,
            UnitOrigin::Produced {
                cause: ProductionCause::BuffSummon,
                parent_unit_id: parent_id,
            },
            events,
        )
    }

    fn summon_by_technology(
        &mut self,
        dead_id: u64,
        summon: BoundDeathSummon,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let dead = &self.actors[&dead_id];
        let team = dead.placement.team;
        let facing = dead.body_rotation_q32;
        let key = (team, summon.unit_type_id, summon.level);
        let Some(made) = self.spawner.death_summon_templates.get(&key).cloned() else {
            return Err(self.unprepared(
                team,
                &format!(
                    "unit {dead_id} dies with a technology that has team {team} summon unit {}",
                    summon.unit_type_id
                ),
            ));
        };
        self.summon_around(
            dead_id,
            (team, &made),
            i64::from(summon.count),
            Some(facing),
            UnitOrigin::Produced {
                cause: ProductionCause::DeathSplit,
                parent_unit_id: dead_id,
            },
            events,
        )
    }

    fn summon_around(
        &mut self,
        dead_id: u64,
        (team, made): (u32, &CompiledUnitLoadout),
        count: i64,
        facing: Option<i64>,
        origin: UnitOrigin,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let dead = &self.actors[&dead_id];
        let radius_q32 = space_to_q32(dead.rules.collision_radius());
        let (centre_x_q32, centre_z_q32) = (dead.x_q32, dead.z_q32);
        let span = i32::try_from((radius_q32 >> 32) * 100)
            .map_err(|_| Error::new("a dead unit's radius exceeds i32"))?;
        for _ in 0..count {
            let mut position = (centre_x_q32, centre_z_q32);
            for axis in [&mut position.0, &mut position.1] {
                let draw = self.side_random(team)?.next_in_range(span);
                *axis = axis.saturating_add(hundredths(draw));
            }
            let parasitic = facing.is_none();
            let mut actor = self.make_death_summon_actor(team, made, position, origin, events);
            if let Some(facing) = facing {
                actor.face(facing);
            }
            let unit_id = actor.placement.unit_id;
            if parasitic {
                self.spawner.parasitic_units.insert(unit_id);
            }
            self.join_summon_actor(actor, made.clone(), false)?;
            self.plant(unit_id);
            self.actors
                .get_mut(&unit_id)
                .expect("the summon has just joined")
                .skills
                .hold_attack_clocks();
        }
        Ok(())
    }

    fn make_death_summon_actor(
        &mut self,
        team: u32,
        made: &CompiledUnitLoadout,
        (x_q32, z_q32): (i64, i64),
        origin: UnitOrigin,
        events: &mut Vec<Event>,
    ) -> Actor {
        let unit_id = self.ids.next_unit;
        self.ids.next_unit += 1;
        let mut placement = summon_placement(made, team, unit_id, made.level, (x_q32, z_q32));
        placement.rotation = 0;
        let mut actor = Actor::at_generated_position(placement, made.rules.clone(), x_q32, z_q32);
        self.spawner.summoned_units.insert(unit_id);
        self.rvo.new_agents.insert(unit_id);
        self.rvo.added_units.push(unit_id);
        actor.motion.next_max_speed_q32 = 0;
        actor.target_query_alive = false;
        let source = self.record_joiner(&actor, origin);
        events.push(event(
            Some(ObjectRef::new(ObjectKind::Unit, unit_id)),
            Some(source),
            Some(actor.placement.team),
            None,
            EventPayload::UnitCreated {
                team_id: actor.placement.team,
                unit_type_id: actor.rules.unit_type_id,
                position: QVec3 {
                    x: x_q32,
                    y: space_to_q32(unit_height(actor.domain)),
                    z: z_q32,
                },
            },
        ));
        actor
    }

    /// Deals air-drop landing impact damage equal to the summon's current life
    /// to every overlapping unit of either side, then deducts the total damage
    /// dealt directly from the summon.
    fn drop_damage(&mut self, unit_id: u64, events: &mut Vec<Event>) -> Result<()> {
        let actor = &self.actors[&unit_id];
        let team = actor.placement.team;
        let UnitOrigin::Summon { skill_id } = self
            .manifest
            .units
            .iter()
            .find(|u| u.unit_id == unit_id)
            .ok_or_else(|| Error::new("airdrop unit missing identity manifest entry"))?
            .origin
        else {
            return Err(Error::new(
                "airdrop unit must originate from a battle skill",
            ));
        };
        let cause = Some(ObjectRef::new(ObjectKind::BattleSkill, skill_id));
        let hit = DamageHit {
            cause,
            source: None,
            source_team: team,
            team,
            effect: crate::fight::EffectTarget::Both,
            amount: actor.life,
            provider: Provider::SupportUnit,
            projectile: None,
            skill_slot: None,
            aimed: None,
            center_q32: (actor.x_q32, actor.z_q32),
            center_y_q32: None,
            strikes_buildings: true,
            splash_radius: actor.rules.collision_radius(),
            reach: crate::fight::Reach::Targets(crate::rules::AttackTargets {
                ground: true,
                air: true,
            }),
            skill_damage: None,
            kind: crate::fight::HitKind::Primary,
            shield: None,
            crosses_shields: true,
            shield_damage: None,
        };
        let struck = self.perform_damage(hit, events)?;
        let total = struck.lost;
        self.record_ends(struck.ends, events);
        if total <= 0 {
            return Ok(());
        }
        let (lost, death) = {
            let actor = self
                .actors
                .get_mut(&unit_id)
                .expect("the summon was just let in");
            let lost = total.min(actor.life);
            actor.life -= lost;
            if lost > 0 {
                actor.last_damage_source = Some((cause, team));
            }
            let death = (actor.life == 0).then(|| actor.recorded_position());
            (lost, death)
        };
        if lost > 0 {
            self.on_unit_life_lost(unit_id, events)?;
            self.on_behaviors_unit_damaged(unit_id)?;
        }
        let unit = FightActorRef::Unit(unit_id);
        if death.is_some() {
            self.on_actor_dead(unit_id);
        }
        self.count_experience(None, team, unit, death.is_some())?;
        self.count_self_hit(unit_id, total)?;
        events.push(event(
            None,
            cause,
            Some(team),
            Some(ObjectRef::new(ObjectKind::Unit, unit_id)),
            EventPayload::Damage {
                amount: i32::try_from(lost).map_err(|_| Error::new("damage exceeds i32"))?,
                skill_slot: None,
            },
        ));
        if let Some(position) = death {
            self.record_ends(vec![(unit, position)], events);
        }
        Ok(())
    }
}

/// Rotates `(x, 0, z)` by `angle` around `+Y` (`axis_y = 1`) or `-Y` (`-1`)
/// in Q32.32 fixed-point via half-angle quaternion expansion.
pub(in crate::fight) fn turn_about_vertical(
    angle_q32: i64,
    axis_y: i64,
    x: i64,
    z: i64,
) -> (i64, i64) {
    let half = q32_div(q32_mul(angle_q32, DEG_TO_RAD), 2 << 32);
    let qy = q32_mul(axis_y, q32_sin(half));
    let w = q32_sin(half.saturating_add(QUARTER_TURN));
    let y2 = qy.saturating_mul(2);
    let yy = q32_mul(qy, y2);
    let wy = q32_mul(w, y2);
    let one = 1_i64 << 32;
    (
        q32_mul(x, one - yy) + q32_mul(z, wy),
        q32_mul(x, -wy) + q32_mul(z, one - yy),
    )
}

/// Converts an integer draw in hundredths of a metre to Q32.32 metres via
/// nearest-rounding division (`draw / 100`).
fn hundredths(draw: i32) -> i64 {
    let scaled = i64::from(draw) << 32;
    let half = if scaled < 0 { -50 } else { 50 };
    (scaled + half) / 100
}

fn summon_placement(
    loadout: &CompiledUnitLoadout,
    team: u32,
    unit_id: u64,
    level: i64,
    (x_q32, z_q32): (i64, i64),
) -> Placement {
    Placement {
        team,
        unit_id,
        formation_id: 0,
        formation_index: -1,
        type_name: loadout.rules.type_name.clone(),
        record_origin: None,
        world_x: q32_to_space_rounded(x_q32),
        world_z: q32_to_space_rounded(z_q32),
        rotation: if team == 0 { 0 } else { 180_000 },
        rotated: false,
        travelling: false,
        level,
        exp: 0,
        experience_rate: crate::data::ExperienceRate::default(),
        unit_experience_rate: crate::data::ExperienceRate::default(),
        corrections: loadout.corrections.clone(),
    }
}

#[cfg(test)]
mod tests {
    use std::{
        path::Path,
        sync::{Arc, OnceLock},
    };

    use mechcore_mcfr::{EventPayload, ObjectKind, ProductionCause, Recording, UnitOrigin};
    use mechcore_modpack::ModPack;

    use crate::{Record, SimulationCatalog, SimulationOptions, fight::Simulation, layout::prepare};

    fn reference_pack() -> &'static ModPack {
        static PACK: OnceLock<ModPack> = OnceLock::new();
        PACK.get_or_init(|| {
            let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
            ModPack::load(dir).expect("load reference pack")
        })
    }

    fn build_sim(catalog: &SimulationCatalog, yaml: &[u8]) -> Simulation {
        let parsed = catalog
            .document
            .parse_layout_yaml(yaml)
            .expect("parse layout");
        let (seed, compiled, _) = prepare(parsed, catalog).expect("compile layout");
        let mut sim =
            Simulation::new_unprepared_with_catalog(&compiled, catalog, seed.unwrap_or(42))
                .expect("init sim");
        sim.prepare_and_enter_fight().expect("enter fight");
        sim
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn periodic_gated_and_recursive_production_respect_limits_and_fail_closed() {
        let mut pack = reference_pack().clone();
        let rules = Arc::make_mut(&mut pack.rules);
        let guardian = rules.units.get_mut("guardian").unwrap();
        guardian.technologies.insert(
            "periodic_troopers".to_owned(),
            serde_json::from_str(
                r#"{
                    "supply": 100,
                    "effects": [{
                        "type": "production",
                        "trigger": "periodic",
                        "spec": {
                            "unit": "trooper",
                            "level": "parent",
                            "max_batch": 2,
                            "max_alive": 1,
                            "per_time": 1,
                            "appear": "immediate",
                            "start_time": 0,
                            "interval": 0.5,
                            "produce_time": 0.5,
                            "offsets": [{"x": 0, "z": 10}]
                        }
                    }]
                }"#,
            )
            .unwrap(),
        );
        guardian.skill_slots.insert(
            "mine_drop".to_owned(),
            serde_json::from_str(
                r#"{
                    "order": 1,
                    "unlock": {"tech": "gated_troopers"},
                    "scheduling": {"kind": "transient_preemptive", "preempts": "main"},
                    "topology": {"layout": "single", "indices": []},
                    "skill": {
                        "targeting": {"targets": {"ground": false, "air": false}, "range": 50, "attack_half_angle": 360, "lock_target": false, "quick_switch_target": false},
                        "cadence": {"timing": {"prepare": 0.2}},
                        "delivery": {
                            "type": "gate_production",
                            "line": {
                                "unit": "trooper",
                                "level": 1,
                                "max_batch": 1,
                                "max_alive": 1,
                                "per_time": 1,
                                "interval": 0.5,
                                "appear": 0.2,
                                "frame": "parent_body",
                                "offsets": [{"x": 0, "y": 15}]
                            }
                        }
                    }
                }"#,
            )
            .unwrap(),
        );
        guardian.technologies.insert(
            "gated_troopers".to_owned(),
            serde_json::from_str(r#"{"supply": 100, "effects": []}"#).unwrap(),
        );
        guardian.technologies.insert(
            "self_loop".to_owned(),
            serde_json::from_str(
                r#"{
                    "supply": 100,
                    "effects": [{
                        "type": "production",
                        "trigger": "periodic",
                        "spec": {
                            "unit": "guardian",
                            "level": 1,
                            "max_batch": 1,
                            "max_alive": 1,
                            "per_time": 1,
                            "appear": "immediate",
                            "start_time": 0,
                            "interval": 1,
                            "produce_time": 1
                        }
                    }]
                }"#,
            )
            .unwrap(),
        );
        rules.units.get_mut("trooper").unwrap().technologies.insert(
            "make_guardians".to_owned(),
            serde_json::from_str(
                r#"{
                        "supply": 100,
                        "effects": [{
                            "type": "production",
                            "trigger": "periodic",
                            "spec": {
                                "unit": "guardian",
                                "level": 1,
                                "max_batch": 1,
                                "max_alive": 1,
                                "per_time": 1,
                                "appear": "immediate",
                                "start_time": 0,
                                "interval": 1,
                                "produce_time": 1
                            }
                        }]
                    }"#,
            )
            .unwrap(),
        );
        let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");

        // 1. Periodic production spawns on tick 1 with parent level, pauses under max_alive=1.
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [periodic_troopers]}
  units: [{name: guardian, index: 0, level: 3, position: {x: 0, y: -200}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -200}}]
";
        let mut sim = build_sim(&catalog, yaml);
        let mut created = Vec::new();
        for step in 0..30 {
            for ev in sim.step(step).unwrap().events {
                if let EventPayload::UnitCreated { .. } = ev.payload {
                    created.push((step + 1, ev.subject.unwrap().id));
                }
            }
        }
        assert_eq!(created.len(), 1, "max_alive=1 caps concurrent spawns at 1");
        let child_id = created[0].1;
        assert_eq!(sim.actors[&child_id].placement.level, 3);
        assert!(sim.is_summoned(child_id));

        // 2. GateProduction spawns via its extra support slot and respects max_batch=1.
        let gated_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [gated_troopers]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -200}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -200}}]
";
        let mut sim_gated = build_sim(&catalog, gated_yaml);
        let mut gated_created = 0;
        for step in 0..30 {
            for ev in sim_gated.step(step).unwrap().events {
                if matches!(ev.payload, EventPayload::UnitCreated { .. }) {
                    gated_created += 1;
                }
            }
        }
        assert_eq!(gated_created, 1);

        // 3a. Direct self-production drops child's self-producing line without infinite recursion.
        let self_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [self_loop]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -200}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -200}}]
";
        let (_, compiled_self, _) = prepare(
            catalog.document.parse_layout_yaml(self_yaml).unwrap(),
            &catalog,
        )
        .unwrap();
        let child_prods = &compiled_self.productions[&(0, 0)][0].child.productions;
        assert_eq!(
            child_prods.len(),
            0,
            "joining child must drop self-producing lines"
        );

        // 3b. Mutual recursive production cycle (guardian <-> trooper) exceeds depth limit and fails closed.
        let loop_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [periodic_troopers], trooper: [make_guardians]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -200}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -200}}]
";
        let parsed = catalog.document.parse_layout_yaml(loop_yaml).unwrap();
        let err = prepare(parsed, &catalog)
            .expect_err("mutual production cycle must fail closed")
            .to_string();
        assert!(err.contains("recursive"), "{err}");
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn surfacing_death_split_and_parasitic_buff_summons_work_without_chaining() {
        let mut pack = reference_pack().clone();
        let rules = Arc::make_mut(&mut pack.rules);
        let brawler = rules.units.get_mut("brawler").unwrap();
        brawler.locomotion = Some(
            serde_json::from_str(
                r#"{
                    "initial": "surface",
                    "states": {
                        "surface": {},
                        "burrowing": {
                            "phase": "transitioning",
                            "overlays": [{"type": "lock_agent"}, {"type": "suspend_skills"}],
                            "on_enter": [
                                {"kind": "start_timer", "duration": 0.5},
                                {"kind": "emit_event", "event": "burrow_start"}
                            ]
                        },
                        "underground": {
                            "phase": "active",
                            "export_states": ["underground"],
                            "overlays": [
                                {"type": "rvo_channel", "channel": {"kind": "subterranean"}},
                                {"type": "visibility", "visibility": "hide"},
                                {"type": "suppress_main_attack"}
                            ]
                        },
                        "emerging_hidden": {
                            "phase": "transitioning",
                            "overlays": [
                                {"type": "lock_agent"},
                                {"type": "suspend_skills"},
                                {"type": "rvo_channel", "channel": {"kind": "subterranean"}},
                                {"type": "visibility", "visibility": "hide"}
                            ],
                            "on_enter": [
                                {"kind": "start_timer", "duration": 0.5, "milestone": 0.2},
                                {"kind": "emit_event", "event": "emerge_start"}
                            ]
                        },
                        "emerging_visible": {
                            "phase": "transitioning",
                            "overlays": [
                                {"type": "lock_agent"},
                                {"type": "suspend_skills"},
                                {"type": "rvo_channel", "channel": {"kind": "subterranean"}}
                            ]
                        }
                    },
                    "transitions": [
                        {"from": "surface", "on": "enter_moving", "to": "burrowing"},
                        {"from": "burrowing", "on": "timer_complete", "actions": [{"kind": "emit_event", "event": "burrow_finish"}], "to": "underground"},
                        {"from": "underground", "on": "leave_moving", "to": "emerging_hidden"},
                        {"from": "emerging_hidden", "on": "timer_milestone", "to": "emerging_visible"},
                        {"from": ["emerging_hidden", "emerging_visible"], "on": "timer_complete", "actions": [{"kind": "emit_event", "event": "emerge_finish"}], "to": "surface"},
                        {"from": ["emerging_hidden", "emerging_visible"], "on": "death", "actions": [{"kind": "emit_event", "event": "emerge_finish"}], "to": "surface"},
                        {"from": "burrowing", "on": "death", "to": "surface"},
                        {"from": "underground", "on": "fight_exit", "actions": [{"kind": "keep_agent_locked"}], "to": "surface"},
                        {"from": "surface", "on": "idle_to_attack", "mode": "pass_through", "to": "surface"}
                    ],
                    "exposed_actions": {
                        "scale_transition_time": {"op": "scale_active_timer", "allowed_on_event": "emerge_start"}
                    },
                    "arrival": {"exit_range": 30.0, "check_lock_under_waypoint": true},
                    "combat": {
                        "idle_touch_radius_multiplier": 10,
                        "reaches_hidden_non_stealth": true,
                        "waypoint_immediate_research": true,
                        "defer_fight_end_drain": true
                    }
                }"#,
            )
            .unwrap(),
        );
        brawler.technologies.insert(
            "surface_spawn".to_owned(),
            serde_json::from_str(
                r#"{
                    "supply": 100,
                    "effects": [{
                        "type": "production",
                        "trigger": {"machine": "movement", "event": "emerge_start"},
                        "spec": {
                            "unit": "trooper",
                            "level": "parent",
                            "max_batch": 1,
                            "max_alive": 10,
                            "per_time": 1,
                            "appear": "underground_emerge",
                            "produce_time": 0.5,
                            "offsets": [{"x": 0, "z": 15}],
                            "summon_time": 0.5
                        }
                    }]
                }"#,
            )
            .unwrap(),
        );
        brawler.technologies.insert(
            "death_split".to_owned(),
            serde_json::from_str(
                r#"{
                    "supply": 100,
                    "effects": [{
                        "type": "production",
                        "trigger": "on_death",
                        "unit": "trooper",
                        "count": 2,
                        "level": "parent"
                    }]
                }"#,
            )
            .unwrap(),
        );
        rules.units.get_mut("trooper").unwrap().technologies.insert(
            "parasite_bite".to_owned(),
            serde_json::from_str(
                r#"{
                        "supply": 100,
                        "effects": [{
                            "type": "buff_trigger",
                            "trigger": "on_hit",
                            "target": "enemies",
                            "buff": {
                                "slug": "parasite_mark",
                                "duration": 5,
                                "debuff": true,
                                "on_death_summon": {"unit": "self"}
                            }
                        }]
                    }"#,
            )
            .unwrap(),
        );
        let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");

        // 1. Surfacing + on-death split spawn troopers with parent level and proper UnitOrigin.
        let split_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {brawler: [surface_spawn, death_split]}
  units: [{name: brawler, index: 0, level: 2, position: {x: 5, y: -125}}]
red:
  units:
    - {name: guardian, index: 0, level: 5, position: {x: 0, y: -80}}
    - {name: guardian, index: 1, level: 5, position: {x: 50, y: -80}}
";
        let parsed = catalog.document.parse_layout_yaml(split_yaml).unwrap();
        let rec = crate::simulate(
            &catalog,
            &parsed,
            Record::Memory,
            &SimulationOptions::default().with_seed(Some(42)),
        )
        .unwrap()
        .recording
        .unwrap();
        let death_splits: Vec<_> = rec
            .identities()
            .units
            .iter()
            .filter(|u| {
                matches!(
                    u.origin,
                    UnitOrigin::Produced {
                        cause: ProductionCause::DeathSplit,
                        ..
                    }
                )
            })
            .collect();
        assert_eq!(death_splits.len(), 2);
        assert!(death_splits.iter().all(|u| u.level == 2));

        // 2. Parasitic on-death buff summons at rotation 0 and marks child parasitic (no chaining).
        let para_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {trooper: [parasite_bite]}
  units: [{name: trooper, index: 0, level: 3, position: {x: 5, y: -30}}]
red:
  techs: {trooper: [parasite_bite]}
  units: [{name: trooper, index: 0, level: 1, position: {x: 5, y: -30}}]
";
        let mut sim = build_sim(&catalog, para_yaml);
        let mut buff_summons = Vec::new();
        for step in 0..200 {
            let batch = sim.step(step).unwrap();
            for ev in batch.events {
                if let EventPayload::UnitCreated { .. } = ev.payload
                    && let Some(subj) = ev.subject
                    && subj.kind == ObjectKind::Unit
                {
                    buff_summons.push(subj.id);
                }
            }
            if sim.naturally_finished() {
                break;
            }
        }
        assert!(
            !buff_summons.is_empty(),
            "parasitic buff must summon units on victim death"
        );
        for id in buff_summons {
            assert!(
                sim.spawner.parasitic_units.contains(&id),
                "buff-summoned child must be marked parasitic so it cannot chain-summon"
            );
            assert_eq!(
                sim.actors[&id].placement.rotation, 0,
                "buff-driven death summon spawns with placement.rotation = 0"
            );
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn review_7b_spawner_regressions_surfacing_cleanup_gate_level_and_multi_slot_matching() {
        let mut pack = reference_pack().clone();

        // P2 #4: GateProduction fixed level > 1 must fail closed during catalog compilation.
        let mut bad_level_pack = pack.clone();
        Arc::make_mut(&mut bad_level_pack.rules)
            .units
            .get_mut("guardian")
            .unwrap()
            .skill_slots
            .insert(
                "bad_gate".to_owned(),
                serde_json::from_str(
                    r#"{
                        "order": 1,
                        "unlock": {"tech": "bad_gate_tech"},
                        "scheduling": {"kind": "transient_preemptive", "preempts": "main"},
                        "topology": {"layout": "single", "indices": []},
                        "skill": {
                            "targeting": {"targets": {"ground": false, "air": false}, "range": 50, "attack_half_angle": 360, "lock_target": false, "quick_switch_target": false},
                            "cadence": {"timing": {"prepare": 0.2}},
                            "delivery": {
                                "type": "gate_production",
                                "line": {
                                    "unit": "trooper",
                                    "level": 3,
                                    "max_batch": 1,
                                    "max_alive": 1,
                                    "per_time": 1,
                                    "interval": 1,
                                    "appear": 0.2,
                                    "frame": "parent_body",
                                    "offsets": [{"x": 0, "y": 10}]
                                }
                            }
                        }
                    }"#,
                )
                .unwrap(),
            );
        Arc::make_mut(&mut bad_level_pack.rules)
            .units
            .get_mut("guardian")
            .unwrap()
            .technologies
            .insert(
                "bad_gate_tech".to_owned(),
                serde_json::from_str(r#"{"supply": 100, "effects": []}"#).unwrap(),
            );
        let bad_catalog =
            SimulationCatalog::from_pack(&bad_level_pack).expect("catalog builds with refusal");
        let bad_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [bad_gate_tech]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -200}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -200}}]
";
        let err = prepare(
            bad_catalog.document.parse_layout_yaml(bad_yaml).unwrap(),
            &bad_catalog,
        )
        .expect_err("gate_production fixed level > 1 must fail closed")
        .to_string();
        assert!(err.contains("fixed level 3"), "{err}");

        // P2 #5: Two gate_production extra slots on one unit match their own production lines.
        let rules = Arc::make_mut(&mut pack.rules);
        let guardian = rules.units.get_mut("guardian").unwrap();
        for (slot_name, tech_name, order, interval) in [
            ("slow_gate", "slow_gate_tech", 1_i32, 10.0_f64),
            ("fast_gate", "fast_gate_tech", 2_i32, 0.5_f64),
        ] {
            guardian.skill_slots.insert(
                slot_name.to_owned(),
                serde_json::from_str(&format!(
                    r#"{{
                        "order": {order},
                        "unlock": {{"tech": "{tech_name}"}},
                        "scheduling": {{"kind": "transient_preemptive", "preempts": "main"}},
                        "topology": {{"layout": "single", "indices": []}},
                        "skill": {{
                            "targeting": {{"targets": {{"ground": false, "air": false}}, "range": 50, "attack_half_angle": 360, "lock_target": false, "quick_switch_target": false}},
                            "cadence": {{"timing": {{"prepare": 0.2}}}},
                            "delivery": {{
                                "type": "gate_production",
                                "line": {{
                                    "unit": "trooper",
                                    "level": 1,
                                    "max_batch": 1,
                                    "max_alive": 1,
                                    "per_time": 1,
                                    "interval": {interval},
                                    "appear": 0.2,
                                    "frame": "parent_body",
                                    "offsets": [{{"x": 0, "y": 10}}]
                                }}
                            }}
                        }}
                    }}"#
                ))
                .unwrap(),
            );
            guardian.technologies.insert(
                tech_name.to_owned(),
                serde_json::from_str(r#"{"supply": 100, "effects": []}"#).unwrap(),
            );
        }

        // P1 #1: Owner dying with pending surfacing creator removes the temporary creator.
        let brawler = rules.units.get_mut("brawler").unwrap();
        brawler.locomotion = Some(
            serde_json::from_str(
                r#"{
                    "initial": "surface",
                    "states": {
                        "surface": {},
                        "burrowing": {
                            "phase": "transitioning",
                            "overlays": [{"type": "lock_agent"}, {"type": "suspend_skills"}],
                            "on_enter": [
                                {"kind": "start_timer", "duration": 0.5},
                                {"kind": "emit_event", "event": "burrow_start"}
                            ]
                        },
                        "underground": {
                            "phase": "active",
                            "export_states": ["underground"],
                            "overlays": [
                                {"type": "rvo_channel", "channel": {"kind": "subterranean"}},
                                {"type": "visibility", "visibility": "hide"},
                                {"type": "suppress_main_attack"}
                            ]
                        },
                        "emerging_hidden": {
                            "phase": "transitioning",
                            "overlays": [
                                {"type": "lock_agent"},
                                {"type": "suspend_skills"},
                                {"type": "rvo_channel", "channel": {"kind": "subterranean"}},
                                {"type": "visibility", "visibility": "hide"}
                            ],
                            "on_enter": [
                                {"kind": "start_timer", "duration": 0.5, "milestone": 0.2},
                                {"kind": "emit_event", "event": "emerge_start"}
                            ]
                        },
                        "emerging_visible": {
                            "phase": "transitioning",
                            "overlays": [
                                {"type": "lock_agent"},
                                {"type": "suspend_skills"},
                                {"type": "rvo_channel", "channel": {"kind": "subterranean"}}
                            ]
                        }
                    },
                    "transitions": [
                        {"from": "surface", "on": "enter_moving", "to": "burrowing"},
                        {"from": "burrowing", "on": "timer_complete", "actions": [{"kind": "emit_event", "event": "burrow_finish"}], "to": "underground"},
                        {"from": "underground", "on": "leave_moving", "to": "emerging_hidden"},
                        {"from": "emerging_hidden", "on": "timer_milestone", "to": "emerging_visible"},
                        {"from": ["emerging_hidden", "emerging_visible"], "on": "timer_complete", "actions": [{"kind": "emit_event", "event": "emerge_finish"}], "to": "surface"},
                        {"from": ["emerging_hidden", "emerging_visible"], "on": "death", "actions": [{"kind": "emit_event", "event": "emerge_finish"}], "to": "surface"},
                        {"from": "burrowing", "on": "death", "to": "surface"},
                        {"from": "underground", "on": "fight_exit", "actions": [{"kind": "keep_agent_locked"}], "to": "surface"},
                        {"from": "surface", "on": "idle_to_attack", "mode": "pass_through", "to": "surface"}
                    ],
                    "exposed_actions": {
                        "scale_transition_time": {"op": "scale_active_timer", "allowed_on_event": "emerge_start"}
                    },
                    "arrival": {"exit_range": 30.0, "check_lock_under_waypoint": true},
                    "combat": {
                        "idle_touch_radius_multiplier": 10,
                        "reaches_hidden_non_stealth": true,
                        "waypoint_immediate_research": true,
                        "defer_fight_end_drain": true
                    }
                }"#,
            )
            .unwrap(),
        );
        brawler.technologies.insert(
            "surface_spawn".to_owned(),
            serde_json::from_str(
                r#"{
                    "supply": 100,
                    "effects": [{
                        "type": "production",
                        "trigger": {"machine": "movement", "event": "emerge_start"},
                        "spec": {
                            "unit": "trooper",
                            "level": 1,
                            "max_batch": 1,
                            "max_alive": 10,
                            "per_time": 1,
                            "appear": "underground_emerge",
                            "produce_time": 0.5,
                            "offsets": [{"x": 0, "z": 15}],
                            "summon_time": 0.5
                        }
                    }]
                }"#,
            )
            .unwrap(),
        );

        let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
        let multi_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [slow_gate_tech, fast_gate_tech]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -200}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -200}}]
";
        let mut sim_multi = build_sim(&catalog, multi_yaml);
        let blue_id = sim_multi
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        // Advance only the fast_gate (interval 0.5s = 10 ticks) line's counter
        // while keeping slow_gate (10.0s = 200 ticks) at 0.
        for creator in &mut sim_multi.spawner.lines {
            if creator.owner == Some(blue_id) {
                creator.counter = if creator.interval_ticks == 10 {
                    creator.interval_ticks - 1
                } else {
                    0
                };
            }
        }
        assert!(
            !sim_multi.support_gate(blue_id, crate::fight::SkillSlot::Extra(0)),
            "slow_gate (Extra(0)) must inspect its own production line, not fast_gate"
        );
        assert!(
            sim_multi.support_gate(blue_id, crate::fight::SkillSlot::Extra(1)),
            "fast_gate (Extra(1)) must inspect its own production line and open when due"
        );

        // Verify P1 #1: surfacing creator is dropped when owner dies so has_active_summons() clears.
        let surf_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {brawler: [surface_spawn]}
  units: [{name: brawler, index: 0, position: {x: 5, y: -125}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -120}}]
";
        let mut sim_surf = build_sim(&catalog, surf_yaml);
        let brawler_id = sim_surf
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        let emerge_start = sim_surf.actors[&brawler_id]
            .rules
            .movement_ability
            .as_deref()
            .unwrap()
            .exports
            .resolve_event("emerge_start")
            .unwrap();
        sim_surf.trigger_movement_event_productions(brawler_id, emerge_start);
        assert!(sim_surf.spawner.has_active_summons());
        sim_surf.actors.get_mut(&brawler_id).unwrap().life = 0;
        sim_surf.drop_dead_owners_lines();
        assert!(
            !sim_surf.spawner.has_active_summons(),
            "dead owner's temporary surfacing creator must be removed so battle can terminate"
        );
    }
}
