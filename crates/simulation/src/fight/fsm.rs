//! Generic declarative FSM runtime executing `ModPack`
//! `behaviors_v1` machines inside a battle [`Simulation`].
//!
//! Each unit or source binding owns an inline [`FsmInstance`] with at most
//! [`MAX_FSM_VARS`] Q32.32/integer registers. Machines run strictly in
//! deterministic phase and registration order and drive only neutral engine
//! primitives (stat overlays, visibility, motion state, and `GRTimer`).

mod area;
mod buffs;
mod death;
mod hits;
mod slots;

use std::collections::BTreeMap;
use std::sync::Arc;

use mechcore_document::behaviors::{
    FsmDistance, FsmInitialOrder, FsmTarget, TerrainPosition, TerrainSource,
};
use mechcore_document::{
    BehaviorBind, CompiledAction, CompiledBehaviorSet, CompiledGuard, CompiledValue, FsmCmpOp,
    FsmEvent, FsmOverlayChannel, FsmOverlayMode, FsmOverlayStat, FsmPhase, FsmVisibility,
    MAX_FSM_VARS,
};

use super::*;
use crate::data::{Channel, Correction, Entry, Index, OverlaySource};
use crate::modifier::BehaviorSource;
pub(in crate::fight) use buffs::BuffSlot;

/// Timer callbacks may register more timers during the same queue pass.
/// Always leave at least one tick before the new callback can fire.
fn timer_due(now: u64, delay: i64, updating: bool) -> u64 {
    let steps = math::seconds_q32_to_steps(delay.max(0));
    now.saturating_add(steps.saturating_sub(u64::from(updating)).max(1))
}

/// Immutable source facts shared by subscribers, even if an action moves the owner.
#[derive(Clone, Copy)]
struct EventOrigin {
    team: u32,
    position: QVec3,
    owner: ObjectRef,
}

/// Originating skill slot carried by slot-scoped FSM events.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) enum EventSlot {
    Skill(SkillSlot),
    JoinedExtra(usize),
}

struct EventContext<'a> {
    event: FsmEvent,
    damage_actual: i64,
    source_slot: Option<EventSlot>,
    origin: Option<EventOrigin>,
    action: Option<ActionContext<'a>>,
}

enum ActionContext<'a> {
    Buff(buffs::BuffContext<'a>),
    Events(&'a mut Vec<Event>),
    SlotStartCheck(&'a mut bool),
    SlotLeaveIdle(&'a BTreeMap<u32, Vec<FightActorRef>>),
    Hit(area::HitContext<'a>),
}

type TickOrder = ((u32, i64, i64), u64, usize);

/// One live FSM instance attached to a unit.
#[derive(Debug, Clone)]
struct FsmInstance {
    machine_idx: usize,
    unit: u64,
    /// Selected catalog row, if this instance has one.
    binding: FsmMatch,
    state: u8,
    vars: [i64; MAX_FSM_VARS],
    overlays_applied: bool,
    active_timer: Option<(u64, u64)>,
}

/// Runtime registry of all `ModPack` FSM instances in a battle.
#[derive(Debug, Clone)]
pub(in crate::fight) struct FsmRuntime {
    behaviors: Arc<CompiledBehaviorSet>,
    terrains: Arc<crate::compiled_catalog::FsmTerrains>,
    instances: Vec<FsmInstance>,
    by_unit: BTreeMap<u64, Arc<Vec<usize>>>,
    buff_order: Vec<(u32, u64, usize)>,
    pending_deaths: Vec<death::DeferredDeath>,
    lethal_listeners: BTreeMap<u64, Arc<Vec<usize>>>,
    slot_cycle_listeners: BTreeMap<u64, Arc<Vec<usize>>>,
    hits: hits::HitSubscriptions,
    tick_order: Vec<TickOrder>,
    deployment_order: Vec<(u32, usize)>,
    late_order: Vec<(u32, usize)>,
}

impl FsmRuntime {
    pub(in crate::fight) fn new(catalog: &crate::SimulationCatalog) -> Self {
        Self {
            behaviors: Arc::clone(&catalog.document.behaviors),
            terrains: Arc::clone(&catalog.fsm_terrains),
            instances: Vec::new(),
            by_unit: BTreeMap::new(),
            buff_order: Vec::new(),
            pending_deaths: Vec::new(),
            lethal_listeners: BTreeMap::new(),
            slot_cycle_listeners: BTreeMap::new(),
            hits: hits::HitSubscriptions::default(),
            tick_order: Vec::new(),
            deployment_order: Vec::new(),
            late_order: Vec::new(),
        }
    }

    pub(in crate::fight) fn is_empty(&self) -> bool {
        self.behaviors.is_empty()
    }

    pub(in crate::fight) fn has_slot_cycle_listeners(&self) -> bool {
        !self.slot_cycle_listeners.is_empty()
    }

    /// Exports `export_elapsed_var` when an active FSM instance resides in a
    /// state with `export_elapsed: true`.
    pub(in crate::fight) fn exported_elapsed(&self, unit: u64) -> Option<i64> {
        let indices = self.by_unit.get(&unit)?;
        for &idx in indices.iter() {
            let inst = &self.instances[idx];
            let machine = &self.behaviors.machines[inst.machine_idx];
            if let Some(var_slot) = machine.export_elapsed_var
                && machine.states[usize::from(inst.state)].export_elapsed
            {
                return Some(inst.vars[usize::from(var_slot)]);
            }
        }
        None
    }
}

fn compare(cmp: FsmCmpOp, lhs: i64, rhs: i64) -> bool {
    match cmp {
        FsmCmpOp::Eq => lhs == rhs,
        FsmCmpOp::Ne => lhs != rhs,
        FsmCmpOp::Gt => lhs > rhs,
        FsmCmpOp::Ge => lhs >= rhs,
        FsmCmpOp::Lt => lhs < rhs,
        FsmCmpOp::Le => lhs <= rhs,
        FsmCmpOp::FpointLt => fpoint_less_than(lhs, rhs),
        FsmCmpOp::FpointGt => fpoint_greater_than(lhs, rhs),
        FsmCmpOp::FpointGe => fpoint_greater_or_equal(lhs, rhs),
    }
}

const fn map_visibility(vis: FsmVisibility) -> Visibility {
    match vis {
        FsmVisibility::Normal => Visibility::Normal,
        FsmVisibility::Disappear => Visibility::Disappear,
        FsmVisibility::Stealth => Visibility::Stealth,
    }
}

const fn map_channel(ch: FsmOverlayChannel) -> Channel {
    match ch {
        FsmOverlayChannel::Unit => Channel::Unit,
        FsmOverlayChannel::Skill => Channel::Skill,
    }
}

const fn map_stat(stat: FsmOverlayStat) -> Index {
    match stat {
        FsmOverlayStat::AmplifyDamage => Index::AmplifyDamage,
        FsmOverlayStat::Damage => Index::AttackDamage,
        FsmOverlayStat::AttackRange => Index::AttackRange,
        FsmOverlayStat::MaxLife => Index::MaxLife,
        FsmOverlayStat::MoveSpeed => Index::MoveSpeed,
        FsmOverlayStat::AttackInterval => Index::AttackInterval,
        FsmOverlayStat::SplashRange => Index::SplashRange,
        FsmOverlayStat::ProjectileSpeed => Index::ProjectileSpeed,
    }
}

#[derive(Debug, Clone, Copy)]
enum FsmMatch {
    Buff(usize),
    Skill(SkillSlot),
    Slot,
    Unit,
    Tech(i32),
    Equipment(i32),
}

impl FsmMatch {
    const fn tech_id(self) -> Option<i32> {
        match self {
            Self::Buff(_) | Self::Unit | Self::Skill(_) | Self::Slot | Self::Equipment(_) => None,
            Self::Tech(id) => Some(id),
        }
    }
}

impl Simulation {
    /// Returns `Some(FsmMatch)` when `actor` binds to compiled machine
    /// `machine_idx`.
    fn fsm_unit_matches(&self, unit: u64, machine_idx: usize) -> Option<FsmMatch> {
        let actor = self.actors.get(&unit)?;
        let machine = &self.fsm.behaviors.machines[machine_idx];
        match &machine.bind {
            BehaviorBind::TechKind { .. } | BehaviorBind::Tech { .. } => {
                let allowed = machine.bound_unit_techs.get(&actor.placement.type_name)?;
                actor
                    .placement
                    .effects
                    .researched_tech_ids
                    .iter()
                    .find(|tid| allowed.contains(tid))
                    .copied()
                    .map(FsmMatch::Tech)
            }
            BehaviorBind::Sources { .. } => Some(
                match *actor.placement.effects.behavior_sources.get(&machine_idx)? {
                    BehaviorSource::Technology(id) => FsmMatch::Tech(id),
                    BehaviorSource::Equipment(id) => FsmMatch::Equipment(id),
                },
            ),
            BehaviorBind::BuffSource => None, // registered per source at the provider boundary
            BehaviorBind::SkillEffect { effect } => actor.effect_slot(*effect).map(FsmMatch::Skill),
            BehaviorBind::Slot {
                unit: unit_filter,
                slot,
            } => {
                if let Some(slug) = unit_filter
                    && actor.placement.type_name != *slug
                {
                    return None;
                }
                let has_slot = actor.rules.main_slot_id == *slot
                    || actor
                        .skills
                        .extras
                        .iter()
                        .any(|extra| extra.rules.slot_id == *slot);
                has_slot.then_some(FsmMatch::Slot)
            }
            BehaviorBind::Unit { unit: slug } => {
                (actor.placement.type_name == *slug).then_some(FsmMatch::Unit)
            }
        }
    }

    fn ensure_fsm_instance(&mut self, unit: u64, machine_idx: usize, binding: FsmMatch) -> usize {
        if let Some(existing) = self.fsm.by_unit.get(&unit) {
            for &idx in existing.iter() {
                if self.fsm.instances[idx].machine_idx == machine_idx {
                    return idx;
                }
            }
        }
        let idx = self.push_instance(unit, machine_idx, binding);
        let machine = &self.fsm.behaviors.machines[machine_idx];
        if machine
            .transitions
            .iter()
            .any(|tr| tr.on == FsmEvent::LethalHit)
        {
            Arc::make_mut(self.fsm.lethal_listeners.entry(unit).or_default()).push(idx);
        }
        if machine
            .transitions
            .iter()
            .any(|tr| tr.on == FsmEvent::SlotCycleCompleted)
        {
            Arc::make_mut(self.fsm.slot_cycle_listeners.entry(unit).or_default()).push(idx);
        }
        Arc::make_mut(self.fsm.by_unit.entry(unit).or_default()).push(idx);
        idx
    }

    fn push_instance(&mut self, unit: u64, machine_idx: usize, binding: FsmMatch) -> usize {
        let machine = &self.fsm.behaviors.machines[machine_idx];
        let idx = self.fsm.instances.len();
        self.fsm.instances.push(FsmInstance {
            machine_idx,
            unit,
            binding,
            state: machine.initial,
            vars: machine.initial_vars,
            overlays_applied: false,
            active_timer: None,
        });
        idx
    }

    /// Initializes early-phase FSM machines (all machines whose phase is not
    /// `PostTerrain`) during `enter_effects_fight`.
    pub(in crate::fight) fn enter_fsm_fight_early(&mut self) -> Result<()> {
        self.enter_fsm_fight(false)
    }

    /// Late machines need the initial attack intervals and presearch results.
    pub(in crate::fight) fn enter_fsm_fight_post_presearch(&mut self) -> Result<()> {
        self.enter_fsm_fight(true)
    }

    fn enter_fsm_fight(&mut self, after_presearch: bool) -> Result<()> {
        for machine_idx in 0..self.fsm.behaviors.machines.len() {
            let machine = &self.fsm.behaviors.machines[machine_idx];
            if (machine.phase == FsmPhase::PostTerrain) != after_presearch {
                continue;
            }
            let mut matches: Vec<_> = self
                .actors
                .keys()
                .filter_map(|&unit| self.fsm_unit_matches(unit, machine_idx).map(|m| (unit, m)))
                .collect();
            if machine.initial_order == FsmInitialOrder::TeamPosition {
                matches.sort_unstable_by_key(|&(unit, _)| {
                    let actor = &self.actors[&unit];
                    (actor.placement.team, actor.z_q32, actor.x_q32, unit)
                });
            }
            if machine.initial_order == FsmInitialOrder::PositionId {
                matches.sort_unstable_by_key(|&(unit, _)| {
                    let actor = &self.actors[&unit];
                    (actor.z_q32, actor.x_q32, unit)
                });
            }
            if machine.initial_order == FsmInitialOrder::Position {
                matches.sort_by_key(|&(unit, _)| {
                    let actor = &self.actors[&unit];
                    (actor.z_q32, actor.x_q32, actor.preparation_order)
                });
            }
            for (unit, tech) in matches {
                let inst = self.ensure_fsm_instance(unit, machine_idx, tech);
                self.dispatch_fsm_event(inst, FsmEvent::FightStart)?;
            }
        }
        Ok(())
    }

    /// Activates matching FSM machines when a unit lands, spawns, or revives
    /// mid-fight.
    pub(in crate::fight) fn fsm_mid_join(&mut self, unit: u64) -> Result<()> {
        if self.fsm.is_empty() {
            return Ok(());
        }
        let machine_count = self.fsm.behaviors.machines.len();
        for machine_idx in 0..machine_count {
            if let Some(matched) = self.fsm_unit_matches(unit, machine_idx) {
                let inst = self.ensure_fsm_instance(unit, machine_idx, matched);
                self.dispatch_fsm_event(inst, FsmEvent::MidJoin)?;
            }
        }
        Ok(())
    }

    /// Steps all FSM instances belonging to `phase` in deterministic order.
    pub(in crate::fight) fn step_fsm_phase(&mut self, phase: FsmPhase) -> Result<()> {
        if self.fsm.is_empty() || self.fsm.instances.is_empty() {
            return Ok(());
        }
        match phase {
            FsmPhase::None => Ok(()),
            FsmPhase::TickStart => {
                let mut order = std::mem::take(&mut self.fsm.tick_order);
                order.extend(
                    self.fsm
                        .instances
                        .iter()
                        .enumerate()
                        .filter(|(_, inst)| {
                            self.fsm.behaviors.machines[inst.machine_idx].phase
                                == FsmPhase::TickStart
                        })
                        .filter_map(|(idx, inst)| {
                            let actor = self.actors.get(&inst.unit)?;
                            Some((
                                (actor.placement.team, actor.z_q32, actor.x_q32),
                                inst.unit,
                                idx,
                            ))
                        }),
                );
                order.sort_unstable();
                for (_, _, idx) in order.drain(..) {
                    self.dispatch_fsm_event(idx, FsmEvent::Tick)?;
                }
                self.fsm.tick_order = order;
                Ok(())
            }
            FsmPhase::AfterHitExpiry | FsmPhase::AfterCollisions | FsmPhase::BeforeRepair => {
                for idx in 0..self.fsm.instances.len() {
                    let machine = self.fsm.instances[idx].machine_idx;
                    if self.fsm.behaviors.machines[machine].phase == phase {
                        self.dispatch_fsm_event(idx, FsmEvent::Tick)?;
                    }
                }
                Ok(())
            }
            FsmPhase::AfterDeployment => {
                for pos in 0..self.fsm.deployment_order.len() {
                    self.dispatch_fsm_event(self.fsm.deployment_order[pos].1, FsmEvent::Tick)?;
                }
                Ok(())
            }
            FsmPhase::LateHealing => {
                for pos in 0..self.fsm.late_order.len() {
                    self.dispatch_fsm_event(self.fsm.late_order[pos].1, FsmEvent::Tick)?;
                }
                Ok(())
            }
            FsmPhase::PostTerrain => {
                for idx in (0..self.fsm.instances.len()).rev() {
                    let machine = self.fsm.instances[idx].machine_idx;
                    if self.fsm.behaviors.machines[machine].phase == FsmPhase::PostTerrain {
                        self.dispatch_fsm_event(idx, FsmEvent::Tick)?;
                    }
                }
                Ok(())
            }
        }
    }

    /// Delivers `FsmEvent::Damaged` to all FSM instances attached to `unit`.
    pub(in crate::fight) fn fsm_on_damaged(&mut self, unit: u64, actual: i64) -> Result<()> {
        self.dispatch_unit_event(unit, FsmEvent::Damaged, actual)
    }

    pub(in crate::fight) fn fsm_on_life_changed(&mut self, unit: u64) -> Result<()> {
        self.dispatch_unit_event(unit, FsmEvent::LifeChanged, 0)
    }

    pub(in crate::fight) fn fsm_notify(&mut self, unit: u64, event: FsmEvent) -> Result<()> {
        self.dispatch_unit_event(unit, event, 0)
    }

    fn dispatch_unit_event(&mut self, unit: u64, event: FsmEvent, actual: i64) -> Result<()> {
        let Some(indices) = self.fsm.by_unit.get(&unit).cloned() else {
            return Ok(());
        };
        let mut context = self.event_context(unit, event, None);
        context.damage_actual = actual;
        let disabled = event == FsmEvent::MainHit && self.actors[&unit].technology_disabled();
        for &idx in indices.iter() {
            if disabled && self.fsm_tech_switchable(unit, idx) {
                continue;
            }
            self.dispatch_with_context(idx, &mut context)?;
        }
        Ok(())
    }

    /// Delivers `AttackPerformed` (and `MainAttackPerformed` when `source_slot`
    /// is the unjoined main slot) to all FSM instances attached to `unit`.
    pub(in crate::fight) fn fsm_on_attack(
        &mut self,
        unit: u64,
        source_slot: EventSlot,
    ) -> Result<()> {
        let Some(indices) = self.fsm.by_unit.get(&unit).cloned() else {
            return Ok(());
        };
        let is_main = source_slot == EventSlot::Skill(SkillSlot::Main);
        for &idx in indices.iter() {
            let mut context = self.event_context(unit, FsmEvent::AttackPerformed, None);
            context.source_slot = Some(source_slot);
            self.dispatch_with_context(idx, &mut context)?;
            if is_main {
                let mut main_context =
                    self.event_context(unit, FsmEvent::MainAttackPerformed, None);
                main_context.source_slot = Some(source_slot);
                self.dispatch_with_context(idx, &mut main_context)?;
            }
        }
        Ok(())
    }

    fn fsm_tech_switchable(&self, unit: u64, idx: usize) -> bool {
        self.fsm.instances[idx]
            .binding
            .tech_id()
            .is_some_and(|tid| {
                self.actors[&unit]
                    .placement
                    .effects
                    .technology_disable
                    .sources
                    .iter()
                    .any(|source| source.technology == tid)
            })
    }

    /// Delivers `TechDisable` or `TechEnable` to technology-bound FSM instances
    /// on `unit` whose owning technology is in `technology_disable.sources`.
    pub(in crate::fight) fn fsm_on_tech_switch(&mut self, unit: u64, on: bool) -> Result<()> {
        let event = if on {
            FsmEvent::TechEnable
        } else {
            FsmEvent::TechDisable
        };
        let Some(indices) = self.fsm.by_unit.get(&unit).cloned() else {
            return Ok(());
        };
        for &idx in indices.iter() {
            if self.fsm_tech_switchable(unit, idx) {
                self.dispatch_fsm_event(idx, event)?;
            }
        }
        Ok(())
    }

    /// Deliver the correction boundary only to machines bound to this particular source.
    pub(in crate::fight) fn fsm_technology_corrections(
        &mut self,
        unit: u64,
        tech: i32,
        on: bool,
    ) -> Result<()> {
        let Some(indices) = self.fsm.by_unit.get(&unit).cloned() else {
            return Ok(());
        };
        let event = if on {
            FsmEvent::BeforeTechApply
        } else {
            FsmEvent::AfterTechRemove
        };
        for &idx in indices.iter() {
            if self.fsm.instances[idx].binding.tech_id() == Some(tech) {
                self.dispatch_fsm_event(idx, event)?;
            }
        }
        Ok(())
    }

    /// Delivers `FsmEvent::Death` to all FSM instances attached to `unit`.
    pub(in crate::fight) fn fsm_on_death(&mut self, unit: u64) -> Result<()> {
        self.dispatch_unit_event(unit, FsmEvent::Death, 0)
    }

    pub(in crate::fight) fn fsm_on_fight_ending(&mut self) -> Result<()> {
        self.dispatch_all_instances(FsmEvent::FightEnding)
    }

    pub(in crate::fight) fn fsm_on_fight_end(&mut self) -> Result<()> {
        self.dispatch_all_instances(FsmEvent::FightEnd)
    }

    fn dispatch_all_instances(&mut self, event: FsmEvent) -> Result<()> {
        for idx in 0..self.fsm.instances.len() {
            self.dispatch_fsm_event(idx, event)?;
        }
        Ok(())
    }

    /// Timer callback driving `FsmEvent::TimerFired`.
    pub(in crate::fight) fn fsm_timer_tick(
        &mut self,
        inst_idx: usize,
        timer: u64,
        step: u64,
    ) -> Result<bool> {
        let Some(inst) = self.fsm.instances.get(inst_idx) else {
            return Ok(false);
        };
        let Some((active_id, due)) = inst.active_timer else {
            return Ok(false);
        };
        if active_id != timer {
            return Ok(false);
        }
        if due > step {
            return Ok(true);
        }
        self.fsm.instances[inst_idx].active_timer = None;
        self.dispatch_fsm_event(inst_idx, FsmEvent::TimerFired)?;
        Ok(false)
    }

    /// Capture team at registration so conversion does not reorder an active owner.
    fn update_activation_order(&mut self, phase: FsmPhase, idx: usize, event: FsmEvent) {
        let order = match phase {
            FsmPhase::AfterDeployment => &mut self.fsm.deployment_order,
            FsmPhase::LateHealing => &mut self.fsm.late_order,
            _ => return,
        };
        if event == FsmEvent::Death {
            order.retain(|&(_, registered)| registered != idx);
            return;
        }
        let actor = &self.actors[&self.fsm.instances[idx].unit];
        if (event == FsmEvent::FightStart && actor.travelling)
            || (event == FsmEvent::MidJoin
                && order.iter().any(|&(_, registered)| registered == idx))
        {
            return;
        }
        let team = actor.placement.team;
        let pos = if phase == FsmPhase::AfterDeployment {
            order.partition_point(|&(registered, _)| registered <= team)
        } else {
            order.len()
        };
        order.insert(pos, (team, idx));
    }

    fn dispatch_fsm_event(&mut self, inst_idx: usize, event: FsmEvent) -> Result<()> {
        let unit = self.fsm.instances[inst_idx].unit;
        let mut context = self.event_context(unit, event, None);
        self.dispatch_with_context(inst_idx, &mut context)
    }

    fn event_context<'a>(
        &self,
        unit: u64,
        event: FsmEvent,
        action: Option<ActionContext<'a>>,
    ) -> EventContext<'a> {
        let origin = event.captures_origin().then(|| {
            let actor = &self.actors[&unit];
            EventOrigin {
                team: actor.placement.team,
                owner: actor.object_ref(),
                position: QVec3 {
                    x: actor.x_q32,
                    y: space_to_q32(unit_height(actor.domain)),
                    z: actor.z_q32,
                },
            }
        });
        EventContext {
            event,
            origin,
            action,
            damage_actual: 0,
            source_slot: None,
        }
    }

    fn dispatch_with_context(
        &mut self,
        inst_idx: usize,
        context: &mut EventContext<'_>,
    ) -> Result<()> {
        let event = context.event;
        let machine_idx = self.fsm.instances[inst_idx].machine_idx;
        let behaviors = Arc::clone(&self.fsm.behaviors);
        let machine = &behaviors.machines[machine_idx];
        if matches!(event, FsmEvent::FightStart | FsmEvent::MidJoin)
            && machine.requires_single_searcher
        {
            let unit = self.fsm.instances[inst_idx].unit;
            if self.actors[&unit].skills.main.is_grouped() {
                return Err(Error::new(format!(
                    "FSM {:?}: target query on unit {unit} with grouped main skill is unsupported",
                    machine.id
                )));
            }
        }
        if matches!(
            event,
            FsmEvent::FightStart | FsmEvent::MidJoin | FsmEvent::Death
        ) {
            self.update_activation_order(machine.phase, inst_idx, event);
        }
        for tr in &machine.transitions {
            let state = self.fsm.instances[inst_idx].state;
            if tr.on != event || (tr.from_mask & (1u32 << state)) == 0 {
                continue;
            }
            if let Some(g) = &tr.guard
                && !self.eval_fsm_guard(inst_idx, g, context)
            {
                continue;
            }
            let changing_state = tr.to.is_some_and(|next| next != state);
            if changing_state {
                self.exit_fsm_state(inst_idx, state)?;
            }
            for action in &tr.actions {
                self.exec_fsm_action(inst_idx, *action, context)?;
            }
            if let Some(next) = tr.to
                && next != state
            {
                self.fsm.instances[inst_idx].state = next;
                self.enter_fsm_state(inst_idx, next)?;
            }
            if tr.stop {
                break;
            }
        }
        Ok(())
    }

    fn resolve_fsm_value(&self, inst_idx: usize, val: CompiledValue) -> i64 {
        let inst = &self.fsm.instances[inst_idx];
        match val {
            CompiledValue::BuffDelaySteps | CompiledValue::BuffIntervalSteps => {
                self.buff_steps(inst_idx, val)
            }
            CompiledValue::SkillDamageBasis
            | CompiledValue::SkillMultiplier
            | CompiledValue::SkillSplash
            | CompiledValue::SkillFriendlyFire => self.skill_value(inst_idx, val),
            CompiledValue::Literal(v) => v,
            CompiledValue::Var(slot) => inst.vars[usize::from(slot)],
            CompiledValue::MainRangeQ32 => space_to_q32(self.main_attack_range(inst.unit)),
            CompiledValue::LogicDeltaQ32 => NATIVE_LOGIC_DELTA_Q32,
            CompiledValue::TechParam(slot) => {
                let m = &self.fsm.behaviors.machines[inst.machine_idx];
                let values = match inst.binding {
                    FsmMatch::Tech(id) => &m.tech_params[&id],
                    FsmMatch::Equipment(id) => &m.equipment_params[&id],
                    FsmMatch::Buff(_) | FsmMatch::Unit | FsmMatch::Skill(_) | FsmMatch::Slot => {
                        unreachable!("scalar fields require a source")
                    }
                };
                values[usize::from(slot)]
            }
            CompiledValue::TechLevel(slot) => {
                let tech = inst
                    .binding
                    .tech_id()
                    .expect("level parameters require a bound technology");
                let levels = &self.fsm.behaviors.machines[inst.machine_idx].tech_levels[&tech]
                    [usize::from(slot)];
                super::math::level_value(levels, self.actors[&inst.unit].placement.level)
            }
            CompiledValue::TechParamSteps(slot) => {
                let raw = self.resolve_fsm_value(inst_idx, CompiledValue::TechParam(slot));
                i64::try_from(seconds_q32_to_steps(raw)).unwrap_or(i64::MAX)
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    fn eval_fsm_guard(
        &self,
        inst_idx: usize,
        guard: &CompiledGuard,
        context: &EventContext<'_>,
    ) -> bool {
        let unit = self.fsm.instances[inst_idx].unit;
        match guard {
            CompiledGuard::All(guards) => guards
                .iter()
                .all(|g| self.eval_fsm_guard(inst_idx, g, context)),
            CompiledGuard::Any(guards) => guards
                .iter()
                .any(|g| self.eval_fsm_guard(inst_idx, g, context)),
            CompiledGuard::Not(inner) => !self.eval_fsm_guard(inst_idx, inner, context),
            CompiledGuard::OriginalTeam => {
                self.actors[&unit].original_team == self.actors[&unit].placement.team
            }
            CompiledGuard::BuffTriggerIs { .. }
            | CompiledGuard::BuffDisablesTechnology
            | CompiledGuard::BuffEnabled
            | CompiledGuard::BuffRepeats
            | CompiledGuard::BuffSwitchable
            | CompiledGuard::BuffUnitOwned => self.buff_guard(inst_idx, guard),
            CompiledGuard::BelowMaxLife => {
                let actor = &self.actors[&unit];
                actor.life < actor.stats.max_life()
            }
            CompiledGuard::Underground => self.actors[&unit]
                .underground
                .as_ref()
                .is_some_and(|u| u.state == underground::AbilityState::Moving),
            CompiledGuard::NotTravelling => self.actors.get(&unit).is_some_and(|a| !a.travelling),
            CompiledGuard::IsTravelling => self.actors.get(&unit).is_some_and(|a| a.travelling),
            CompiledGuard::Invincible => self.actors[&unit].invincible(),
            CompiledGuard::HasSkillEffect { effect } => {
                self.actors[&unit].effect_slot(*effect).is_some()
            }
            CompiledGuard::BoundMainSkill => matches!(
                self.fsm.instances[inst_idx].binding,
                FsmMatch::Skill(SkillSlot::Main)
            ),
            CompiledGuard::SkillRegistered => {
                self.actors[&unit]
                    .skills
                    .get(self.fsm.instances[inst_idx].binding.slot())
                    .death_effect_enabled
            }
            CompiledGuard::Alive => self.actors.get(&unit).is_some_and(Actor::alive),
            CompiledGuard::TickMod { period, offset } => self.step_now % period == *offset,
            CompiledGuard::TechEnabled => self
                .actors
                .get(&unit)
                .is_some_and(|a| !a.technology_disabled()),
            CompiledGuard::PhysicalDomainIs { domain } => self
                .actors
                .get(&unit)
                .is_some_and(|a| a.domain == a.resolve_domain(*domain)),
            CompiledGuard::DeathEffectsActive => self.technology_dead_effect_held(unit),
            CompiledGuard::DamageGtZero => context.damage_actual > 0,
            CompiledGuard::MainSearcherActive => {
                !self.skill(SkillRef::main(FightActorRef::Unit(unit))).idle
            }
            CompiledGuard::HasTarget { target } => self.fsm_target(unit, *target).is_some(),
            CompiledGuard::DistanceCmp {
                target,
                metric,
                cmp,
                rhs,
            } => self
                .fsm_distance(unit, *target, *metric)
                .is_some_and(|distance| {
                    compare(*cmp, distance, self.resolve_fsm_value(inst_idx, *rhs))
                }),
            CompiledGuard::HasEnemyInMainRange => self.fsm_has_enemy_in_main_range(unit),
            CompiledGuard::LifeRatioLe(ratio_q32) => {
                let Some(actor) = self.actors.get(&unit) else {
                    return false;
                };
                if !actor.alive() {
                    return false;
                }
                let max_life = actor.stats.max_life();
                max_life > 0
                    && i128::from(actor.life) * (1i128 << 32)
                        <= i128::from(max_life) * i128::from(*ratio_q32)
            }
            CompiledGuard::FpointLifeRatioLe(ratio) => {
                self.actors.get(&unit).is_some_and(|actor| {
                    actor.alive()
                        && math::fpoint_less_or_equal(
                            math::q32_div(actor.life, actor.stats.max_life()),
                            self.resolve_fsm_value(inst_idx, *ratio),
                        )
                })
            }
            CompiledGuard::TruncLifeRatioLe(_)
            | CompiledGuard::CanPreempt
            | CompiledGuard::HasPermanentPreemption
            | CompiledGuard::MainAtRest
            | CompiledGuard::SlotTargetInRange
            | CompiledGuard::HasSlot(_)
            | CompiledGuard::EventSlotIs(_)
            | CompiledGuard::FlagIsTrue(_) => self.slot_guard(inst_idx, guard, context.source_slot),
            CompiledGuard::VarCmp { var, cmp, rhs } => {
                let lhs = self.fsm.instances[inst_idx].vars[usize::from(*var)];
                let rhs = self.resolve_fsm_value(inst_idx, *rhs);
                compare(*cmp, lhs, rhs)
            }
        }
    }

    fn fsm_target(&self, unit: u64, target: FsmTarget) -> Option<FightActorRef> {
        let actor = self.actors.get(&unit)?;
        match target {
            FsmTarget::Nearest => actor.skills.main.nearest_actor,
            FsmTarget::Attack => actor.slot_attack_target(0),
        }
    }

    fn fsm_distance(&self, unit: u64, target: FsmTarget, metric: FsmDistance) -> Option<i64> {
        let view = self.fight_actor(self.fsm_target(unit, target)?)?;
        let actor = &self.actors[&unit];
        let radius = actor.rules.collision_radius();
        Some(match metric {
            FsmDistance::Edge2d => target_edge_distance_q32(
                actor.x_q32,
                actor.z_q32,
                radius,
                view.x_q32,
                view.z_q32,
                view.radius,
            ),
            FsmDistance::SignedEdge2d => math::native_q32_magnitude_3d(
                view.x_q32.saturating_sub(actor.x_q32),
                0,
                view.z_q32.saturating_sub(actor.z_q32),
            )
            .saturating_sub(space_to_q32(radius))
            .saturating_sub(space_to_q32(view.radius)),
        })
    }

    fn fsm_has_enemy_in_main_range(&self, unit: u64) -> bool {
        let Some(attacker) = self.skill_attacker(SkillRef::main(FightActorRef::Unit(unit))) else {
            return false;
        };
        let enemies = self.range_targets(
            attacker.team,
            (attacker.x_q32, attacker.z_q32),
            space_to_q32(attacker.radius),
            space_to_q32(attacker.attack_range),
            attacker.targets,
        );
        enemies.into_iter().any(|candidate| match candidate {
            FightActorRef::Building(id) => !self.construction_blocks.contains(&id),
            FightActorRef::Unit(_) => true,
        })
    }

    fn clear_fsm_terrain(
        &mut self,
        inst_idx: usize,
        slot: u16,
        radius_m: CompiledValue,
        add_collision_floor: bool,
    ) -> Result<()> {
        let inst = &self.fsm.instances[inst_idx];
        let actor = &self.actors[&inst.unit];
        let mut radius = self.resolve_fsm_value(inst_idx, radius_m);
        if add_collision_floor {
            radius = radius.saturating_add(space_to_q32(actor.rules.collision_radius()) >> 32);
        }
        if !(0..=i64::from(i32::MAX)).contains(&radius) {
            return Err(Error::new(format!("invalid terrain clear radius {radius}")));
        }
        let circle = (actor.x_q32, actor.z_q32, radius << 32);
        let behaviors = Arc::clone(&self.fsm.behaviors);
        let tech = inst
            .binding
            .tech_id()
            .expect("terrain kinds require a technology binding");
        for &kind in
            &behaviors.machines[inst.machine_idx].tech_terrain_kinds[&tech][usize::from(slot)]
        {
            self.clear_terrain(kind, circle)?;
        }
        Ok(())
    }

    fn create_fsm_terrain(
        &mut self,
        idx: usize,
        source: TerrainSource,
        position: TerrainPosition,
        origin: EventOrigin,
    ) -> Result<()> {
        let inst = &self.fsm.instances[idx];
        let unit = inst.unit;
        let (provider_team, key, spec) = match source {
            TerrainSource::Technology(slot) => {
                let tech = inst
                    .binding
                    .tech_id()
                    .expect("validated terrain technology");
                (
                    origin.team,
                    format!("unit {unit}"),
                    self.fsm.terrains[&(inst.machine_idx, tech)][usize::from(slot)],
                )
            }
            TerrainSource::Skill => {
                let Some(SkillSlot::Extra(i)) = self.resolve_bound_slot(idx) else {
                    return Ok(());
                };
                let extra = &self.actors[&unit].skills.extras[i];
                let Some(spec) = extra.dead_fire else {
                    return Ok(());
                };
                // Skill terrain shares a provider across owners and teams.
                (
                    0,
                    format!("explosion skill {}", extra.rules.skill_slug),
                    spec,
                )
            }
        };
        let QVec3 { x, y, z } = origin.position;
        let height = match position {
            TerrainPosition::Owner => y,
            TerrainPosition::OwnerGround => 0,
        };
        self.add_terrain(
            (provider_team, &key),
            origin.team,
            spec,
            (x, height, z),
            mechcore_mcfr::TerrainOrigin::Unit {
                owner: origin.owner,
            },
        )
    }

    fn create_fsm_shield(
        &mut self,
        inst_idx: usize,
        radius_q32: CompiledValue,
        energy: CompiledValue,
    ) {
        let unit = self.fsm.instances[inst_idx].unit;
        let actor = &self.actors[&unit];
        self.create_shield(
            (
                actor.placement.team,
                mechcore_mcfr::ShieldSourceKind::SpawnedTemporary,
                actor.object_ref(),
            ),
            actor.x_q32,
            actor.z_q32,
            self.resolve_fsm_value(inst_idx, radius_q32),
            self.resolve_fsm_value(inst_idx, energy),
        );
    }

    fn schedule_fsm_timer(&mut self, inst_idx: usize, delay_q32: CompiledValue) {
        let delay = self.resolve_fsm_value(inst_idx, delay_q32);
        let due = timer_due(self.step_now, delay, self.updating_timers);
        let callback = timers::Callback::Fsm(inst_idx);
        if self.fsm.instances[inst_idx].active_timer.is_some() {
            self.timers.stop(callback);
        }
        let timer = self.timers.start(callback);
        self.fsm.instances[inst_idx].active_timer = Some((timer, due));
    }

    fn conceal_unit(&mut self, unit: u64, vis: FsmVisibility) {
        if let Some(actor) = self.actors.get_mut(&unit)
            && matches!(
                (actor.visibility, vis),
                (
                    Visibility::Normal,
                    FsmVisibility::Disappear | FsmVisibility::Stealth
                ) | (Visibility::Disappear, FsmVisibility::Stealth)
            )
        {
            actor.visibility = map_visibility(vis);
        }
    }

    fn reduce_fsm_move_exit(&mut self, unit: u64, rate: i64) -> Result<()> {
        let movement = self
            .actors
            .get_mut(&unit)
            .and_then(|actor| actor.underground.as_mut())
            .ok_or_else(|| Error::new("movement exit requires a movement ability"))?;
        movement.reduce_exit_time(rate);
        Ok(())
    }

    fn write_register(
        &mut self,
        inst_idx: usize,
        action: CompiledAction,
        var: u8,
        value: CompiledValue,
    ) {
        let resolved = self.resolve_fsm_value(inst_idx, value);
        let slot = &mut self.fsm.instances[inst_idx].vars[usize::from(var)];
        *slot = match action {
            CompiledAction::AddVar { .. } => slot.saturating_add(resolved),
            CompiledAction::SubVar { .. } => slot.saturating_sub(resolved),
            _ => resolved,
        };
    }

    fn exec_context_action(
        &mut self,
        idx: usize,
        action: CompiledAction,
        context: &mut EventContext<'_>,
    ) -> Result<()> {
        match (action, context.action.as_mut()) {
            (CompiledAction::CreateTerrain { source, position }, _) => self.create_fsm_terrain(
                idx,
                source,
                position,
                context.origin.expect("validated terrain event"),
            ),
            (CompiledAction::ApplyBuff { target }, Some(ActionContext::Buff(ctx))) => {
                self.apply_source_buff(idx, target, ctx)
            }
            (CompiledAction::SelfDestruct, Some(ActionContext::Events(events))) => {
                self.self_destruct(idx, events);
                Ok(())
            }
            (CompiledAction::AuthorizeSlotStart, Some(ActionContext::SlotStartCheck(allowed))) => {
                **allowed = true;
                Ok(())
            }
            (
                CompiledAction::RestoreLife {
                    max_life_rate_q32,
                    ignore_disable,
                },
                Some(ActionContext::Events(events)),
            ) => {
                let unit = self.fsm.instances[idx].unit;
                let rate = self.resolve_fsm_value(idx, max_life_rate_q32);
                let ignore = self.resolve_fsm_value(idx, ignore_disable) != 0;
                self.exec_restore_life(unit, rate, ignore, events)
            }
            (CompiledAction::ApplySelfBuff(buff), Some(ActionContext::Events(events))) => {
                self.exec_apply_self_buff(idx, buff, events)
            }
            (CompiledAction::AreaDamage(spec), Some(ActionContext::Hit(hit))) => {
                self.fsm_area_damage(idx, spec, hit)
            }
            _ => unreachable!("validated event and action"),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn exec_fsm_action(
        &mut self,
        inst_idx: usize,
        action: CompiledAction,
        context: &mut EventContext<'_>,
    ) -> Result<()> {
        let unit = self.fsm.instances[inst_idx].unit;
        let value_of = |v| self.resolve_fsm_value(inst_idx, v);
        match action {
            CompiledAction::SetVar { var, value }
            | CompiledAction::AddVar { var, value }
            | CompiledAction::SubVar { var, value } => {
                self.write_register(inst_idx, action, var, value);
            }
            CompiledAction::SetVisibility(vis) => {
                if let Some(actor) = self.actors.get_mut(&unit) {
                    actor.visibility = map_visibility(vis);
                }
            }
            CompiledAction::Conceal(vis) => self.conceal_unit(unit, vis),
            CompiledAction::EnterMotionIdle => {
                if self.actors.get(&unit).is_some_and(Actor::alive) {
                    self.enter_motion_idle(unit);
                }
            }
            CompiledAction::SetBuffEnabled { enabled } => self.set_buff_enabled(inst_idx, enabled),
            CompiledAction::ApplyBuff { .. }
            | CompiledAction::SelfDestruct
            | CompiledAction::AreaDamage(_)
            | CompiledAction::CreateTerrain { .. }
            | CompiledAction::AuthorizeSlotStart
            | CompiledAction::RestoreLife { .. }
            | CompiledAction::ApplySelfBuff { .. } => {
                self.exec_context_action(inst_idx, action, context)?;
            }
            CompiledAction::QueueDeathEffect => self.queue_death_effect(inst_idx, None),
            CompiledAction::ShareTargetMaxLife {
                radius_slot,
                minimum,
            } => {
                self.fsm.hits.request_share(radius_slot, minimum)?;
            }
            CompiledAction::HealSelf {
                flat,
                max_life_rate_q32,
            } => self.heal_unit(unit, value_of(flat), value_of(max_life_rate_q32))?,
            CompiledAction::HealArea {
                radius_q32,
                flat,
                max_life_rate_q32,
                include_air,
                include_enemies,
            } => self.heal_area(
                unit,
                value_of(radius_q32),
                value_of(flat),
                value_of(max_life_rate_q32),
                value_of(include_air) != 0,
                value_of(include_enemies) != 0,
            )?,
            CompiledAction::ClearTerrain {
                slot,
                radius_m,
                add_collision_floor,
            } => {
                self.clear_fsm_terrain(inst_idx, slot, radius_m, add_collision_floor)?;
            }
            CompiledAction::CreateShield { radius_q32, energy } => {
                self.create_fsm_shield(inst_idx, radius_q32, energy);
            }
            CompiledAction::ReduceMoveExitTime { rate_q32 } => {
                self.reduce_fsm_move_exit(unit, value_of(rate_q32))?;
            }
            CompiledAction::SetPhysicalDomain { domain } => {
                self.actors
                    .get_mut(&unit)
                    .expect("FSM owner exists")
                    .set_physical_domain(domain);
            }
            CompiledAction::SetModifierDomain { domain } => {
                self.actors
                    .get_mut(&unit)
                    .expect("FSM owner exists")
                    .set_modifier_domain(domain, self.step_now)?;
            }
            CompiledAction::ScheduleTimer {
                delay_q32,
                allow_dead,
            } => {
                if allow_dead || self.actors.get(&unit).is_some_and(Actor::alive) {
                    self.schedule_fsm_timer(inst_idx, delay_q32);
                }
            }
            CompiledAction::CancelTimers => {
                self.fsm.instances[inst_idx].active_timer = None;
                self.timers.stop(timers::Callback::Fsm(inst_idx));
            }
            CompiledAction::RefreshLife => {
                if let Some(actor) = self.actors.get_mut(&unit) {
                    actor.refresh_life_data()?;
                }
            }
            CompiledAction::TryPreempt { kind } => {
                self.exec_try_preempt(inst_idx, kind, context)?;
            }
            CompiledAction::ReleasePreemption => self.exec_release_preemption(inst_idx),
            CompiledAction::LockSlot { slot } => self.exec_lock_slot(inst_idx, slot),
            CompiledAction::UnlockSlot { slot } => self.exec_unlock_slot(inst_idx, slot),
            CompiledAction::ResetSlot { slot } => self.exec_reset_slot(inst_idx, slot),
            CompiledAction::SetMotionDriver { slot } => {
                self.exec_set_motion_driver(inst_idx, slot);
            }
            CompiledAction::ClearCommand => {
                if let Some(actor) = self.actors.get_mut(&unit) {
                    actor.command = None;
                }
            }
            CompiledAction::SetBodyEnabled { enabled } => {
                self.exec_set_body_enabled(unit, enabled);
            }
        }
        Ok(())
    }

    fn enter_fsm_state(&mut self, inst_idx: usize, state_id: u8) -> Result<()> {
        let (machine_idx, unit) = {
            let inst = &self.fsm.instances[inst_idx];
            (inst.machine_idx, inst.unit)
        };
        let state = &self.fsm.behaviors.machines[machine_idx].states[usize::from(state_id)];
        let tag = OverlaySource::Machine(machine_idx);

        if let Some(history) = state.hit_history {
            self.fsm.hits.subscribe(
                inst_idx,
                self.resolve_fsm_value(inst_idx, history.window_q32),
                self.resolve_fsm_value(inst_idx, history.main) != 0,
                self.resolve_fsm_value(inst_idx, history.extra) != 0,
            )?;
        }
        if state.has_any_overlay {
            for ov in &state.overlays {
                let raw = self.resolve_fsm_value(inst_idx, ov.value);
                if raw == 0 {
                    continue;
                }
                let correction = match ov.mode {
                    FsmOverlayMode::Rate => super::tower::rate(raw),
                    FsmOverlayMode::Value => Correction::Value(raw),
                    FsmOverlayMode::MetersQ32 => {
                        Correction::Value(crate::modifier::fixed_to_space(raw))
                    }
                    FsmOverlayMode::Meters => {
                        Correction::Value(raw * crate::rules::SPACE_UNITS_PER_METER_SCALE)
                    }
                };
                if let Some(actor) = self.actors.get_mut(&unit) {
                    actor
                        .stats
                        .overlays
                        .channel(map_channel(ov.channel))
                        .write(Entry {
                            index: map_stat(ov.stat),
                            source: tag,
                            correction,
                        });
                }
            }
            if let Some(actor) = self.actors.get_mut(&unit) {
                if state.refresh_life_on_enter {
                    actor.refresh_life_data()?;
                } else {
                    actor.stats.refresh(&actor.rules)?;
                }
            }
            self.fsm.instances[inst_idx].overlays_applied = true;
        } else if state.refresh_life_on_enter
            && let Some(actor) = self.actors.get_mut(&unit)
        {
            actor.refresh_life_data()?;
        }

        if let Some(vis) = state.visibility
            && let Some(actor) = self.actors.get_mut(&unit)
        {
            actor.visibility = map_visibility(vis);
        }
        if state.motion_stop
            && let Some(actor) = self.actors.get_mut(&unit)
        {
            actor.motion.state = MotionState::Stopped;
        }
        Ok(())
    }

    fn exit_fsm_state(&mut self, inst_idx: usize, state_id: u8) -> Result<()> {
        let (machine_idx, unit, had_overlays) = {
            let inst = &self.fsm.instances[inst_idx];
            (inst.machine_idx, inst.unit, inst.overlays_applied)
        };
        let state = &self.fsm.behaviors.machines[machine_idx].states[usize::from(state_id)];
        if state.hit_history.is_some() {
            self.fsm.hits.unsubscribe(inst_idx);
        }
        let refresh_life = state.refresh_life_on_exit;
        let tag = OverlaySource::Machine(machine_idx);

        if had_overlays {
            if let Some(actor) = self.actors.get_mut(&unit) {
                for channel in [Channel::Unit, Channel::Skill] {
                    actor.stats.overlays.channel(channel).withdraw(tag);
                }
                if refresh_life {
                    actor.refresh_life_data()?;
                } else {
                    actor.stats.refresh(&actor.rules)?;
                }
            }
            self.fsm.instances[inst_idx].overlays_applied = false;
        } else if refresh_life && let Some(actor) = self.actors.get_mut(&unit) {
            actor.refresh_life_data()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod runtime_tests {
    use super::*;

    #[test]
    fn timers_never_reenter_the_current_queue_pass() {
        for updating in [false, true] {
            for delay in [-1, 0, 1, NATIVE_LOGIC_DELTA_Q32] {
                assert_eq!(timer_due(7, delay, updating), 8);
            }
        }
        let delay = 4 * NATIVE_LOGIC_DELTA_Q32;
        assert_eq!(timer_due(7, delay, false), 11);
        assert_eq!(timer_due(7, delay, true), 10);
    }

    #[test]
    fn overlay_owners_remain_distinct_beyond_sixteen_machines() {
        let mut overlay = crate::data::Overlay::default();
        for source in [
            OverlaySource::Machine(16),
            OverlaySource::Machine(17),
            "ModFsmN".into(),
        ] {
            overlay.write(Entry {
                index: Index::AttackRange,
                source,
                correction: Correction::Value(10),
            });
        }
        overlay.withdraw(OverlaySource::Machine(16));
        assert_eq!(overlay.value(Index::AttackRange), 20);
        overlay.withdraw(OverlaySource::Machine(17));
        assert_eq!(overlay.value(Index::AttackRange), 10);
    }

    #[cfg(feature = "mechabellum-tests")]
    #[test]
    fn attack_listener_propagates_invalid_stats_and_zero_timer_preserves_motion() {
        use crate::fight::tests::{raw_test_simulation, test_placement};
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let config = SimulationConfig::load().unwrap();
        let layout = CompiledLayout::of_units(
            1,
            vec![test_placement(0, 0, 0, 0), test_placement(1, 0, 0, 100)],
        );
        let mut sim = raw_test_simulation(&layout, &config, 7);
        let set = mechcore_document::BehaviorSet::from_json(r#"{
            "schema_version": 1,
            "machines": [{
                "id": "probe",
                "bind": {"kind": "unit", "unit": "probe"},
                "initial": "waiting",
                "states": [
                    {"name": "waiting"},
                    {"name": "ready"},
                    {"name": "invalid", "overlays": [
                        {"channel":"skill","stat":"attack_interval","mode":"value","value":-429496729600}
                    ]}
                ],
                "transitions": [
                    {"on":"fight_start","from":["waiting"],"actions":[
                        {"op":"schedule_timer","delay_q32":0}
                    ]},
                    {"on":"timer_fired","from":["waiting"],"to":"ready"},
                    {"on":"main_attack_performed","from":["ready"],"to":"invalid"}
                ]
            }]
        }"#).unwrap();
        sim.fsm.behaviors = Arc::new(set.compile().unwrap());
        let idx = sim.ensure_fsm_instance(1, 0, super::FsmMatch::Unit);
        sim.actors.get_mut(&1).unwrap().motion.state = MotionState::Stopped;
        sim.dispatch_fsm_event(idx, FsmEvent::FightStart).unwrap();
        assert_eq!(sim.actors[&1].motion.state, MotionState::Stopped);
        sim.update_timers(1, &mut Vec::new()).unwrap();
        assert_eq!(sim.fsm.instances[idx].state, 1);
        let err = sim
            .perform_skill_attack(SkillRef::main(FightActorRef::Unit(1)), 0)
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("attack interval resolved below zero"),
            "{err}"
        );
    }
}
