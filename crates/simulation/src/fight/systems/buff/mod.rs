//! Runtime buff, periodic aura, stacking, immunity, and global EMP sweep
//! subsystem (`BuffState`).
//!
//! Manages:
//! - Timed and permanent stat-overlay buffs (`Channel::Buff`), including
//!   `buff_divide` additive/restart refresh, periodic DoT/HoT (`step_time` and
//!   `life_change_rate`), distance-moved and periodic stacking, `invincible`
//!   debuff immunity, `disable_recover`, and `clear_on_emp`.
//! - Declarative `BuffTrigger` dispatch (`on_hit`, `on_be_hit` with optional
//!   pending-queue delivery, `on_battle_start` with optional delay, and
//!   `periodic` / continuous tracking auras).
//! - Declarative `BuffImmunity` rules (explicit buff/EMP/tower-loss/debuff
//!   rejection before RNG, `ignore_buff_slow` overlay gating, and control-beam
//!   conversion immunity).
//! - Global ref-counted EMP (`disable_technology`) sweep across unit
//!   technology overlays, buff slow overlays, shields, interceptors, squad
//!   links, damage rules, L3 behaviors, periodic buff sources, siege stances,
//!   and skill attack-interval clocks.

mod auras;
mod emp;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use mechcore_frame::{BuffRemovedReason, Event, EventPayload, ObjectKind, ObjectRef};
use mechcore_modpack::{fixed::Q32_ONE, pack_rules::BuffTriggerKind};

use crate::{
    Error, Result,
    data::{Channel, Correction, Entry, Index, Overlays},
    modifier::{
        BoundBuffDeathSummon, BoundBuffImmunity, BoundBuffTrigger, CompiledBuff,
        CompiledBuffStackCondition, CompiledBuffStacking,
    },
    rules::BuffSpec,
};

use self::auras::initial_periodic_phase;
use super::{
    Actor, ActorMap, FightActorRef, Simulation, event,
    math::{q32_div, seconds_q32_to_steps},
};

/// Overlay source tag for active runtime buffs.
pub(in crate::fight) const SOURCE: &str = "BuffSystem";

/// Per-stack numeric rates/values stored on a [`RunningBuff`] so stacking buffs
/// can recompute overlays cleanly whenever `stacks` changes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::fight) struct BuffStatTemplate {
    pub(in crate::fight) damage_rate_q32: i64,
    pub(in crate::fight) amplify_damage_rate_q32: i64,
    pub(in crate::fight) max_life_rate_q32: i64,
    pub(in crate::fight) move_speed_rate_q32: i64,
    pub(in crate::fight) move_speed_value_mm: i64,
    pub(in crate::fight) attack_range_value_mm: i64,
    pub(in crate::fight) attack_range_rate_q32: i64,
    pub(in crate::fight) extra_attack_range_rate_q32: i64,
}

impl BuffStatTemplate {
    const fn from_compiled(c: &CompiledBuff) -> Self {
        Self {
            damage_rate_q32: c.damage_rate_q32,
            amplify_damage_rate_q32: c.amplify_damage_rate_q32,
            max_life_rate_q32: c.max_life_rate_q32,
            move_speed_rate_q32: c.move_speed_rate_q32,
            move_speed_value_mm: c.move_speed_value_mm,
            attack_range_value_mm: c.attack_range_value_mm,
            attack_range_rate_q32: c.attack_range_rate_q32,
            extra_attack_range_rate_q32: c.extra_attack_range_rate_q32,
        }
    }

    /// Materializes `(regular_entries, slow_entries)` scaled by `multiplier`.
    fn build_entries(self, multiplier: i64) -> (Vec<Entry>, Vec<Entry>) {
        if multiplier <= 0 {
            return (Vec::new(), Vec::new());
        }
        let mut entries = Vec::new();
        let mut slow_entries = Vec::new();
        let push_rate = |out: &mut Vec<Entry>, index: Index, raw: i64| {
            let scaled = raw.saturating_mul(multiplier);
            if scaled != 0 {
                out.push(Entry {
                    index,
                    source: SOURCE.into(),
                    correction: rate(scaled),
                });
            }
        };
        push_rate(&mut entries, Index::AttackDamage, self.damage_rate_q32);
        push_rate(
            &mut entries,
            Index::AmplifyDamage,
            self.amplify_damage_rate_q32,
        );
        push_rate(&mut entries, Index::AttackRange, self.attack_range_rate_q32);
        push_rate(
            &mut entries,
            Index::ExtraAttackRange,
            self.extra_attack_range_rate_q32,
        );
        let range_val = self.attack_range_value_mm.saturating_mul(multiplier);
        if range_val != 0 {
            entries.push(Entry {
                index: Index::AttackRange,
                source: SOURCE.into(),
                correction: Correction::Value(range_val),
            });
        }
        let speed_rate = self.move_speed_rate_q32.saturating_mul(multiplier);
        if speed_rate > 0 {
            entries.push(Entry {
                index: Index::MoveSpeed,
                source: SOURCE.into(),
                correction: rate(speed_rate),
            });
        } else if speed_rate < 0 {
            slow_entries.push(Entry {
                index: Index::MoveSpeed,
                source: SOURCE.into(),
                correction: rate(speed_rate),
            });
        }
        let speed_val = self.move_speed_value_mm.saturating_mul(multiplier);
        if speed_val > 0 {
            entries.push(Entry {
                index: Index::MoveSpeed,
                source: SOURCE.into(),
                correction: Correction::Value(speed_val),
            });
        } else if speed_val < 0 {
            slow_entries.push(Entry {
                index: Index::MoveSpeed,
                source: SOURCE.into(),
                correction: Correction::Value(speed_val),
            });
        }
        (entries, slow_entries)
    }
}

/// An active timed or permanent buff on a unit.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "buff instance tracks orthogonal catalog behavior flags"
)]
pub(in crate::fight) struct RunningBuff {
    pub(in crate::fight) buff_id: u32,
    pub(in crate::fight) divide: i32,
    pub(in crate::fight) additive: bool,
    pub(in crate::fight) permanent: bool,
    pub(in crate::fight) elapsed: u32,
    pub(in crate::fight) duration: u32,
    pub(in crate::fight) step_ticks: u32,
    pub(in crate::fight) step_elapsed: u32,
    pub(in crate::fight) stacks: u32,
    /// Number of stacks currently written into `Channel::Buff` overlays (`0`
    /// while EMP-suppressed or before a stacking buff's first step).
    pub(in crate::fight) written_stacks: u32,
    /// Number of stacks currently written into `Channel::Unit` `Index::MaxLife`
    /// (`1` on entry for any buff with `max_life_rate != 0`, updated on step).
    pub(in crate::fight) life_stacks: u32,
    /// Whether `Channel::Unit` `Index::MaxLife` is currently suppressed by EMP.
    pub(in crate::fight) life_held: bool,
    pub(in crate::fight) stacking: Option<CompiledBuffStacking>,
    pub(in crate::fight) debuff: bool,
    pub(in crate::fight) invincible: bool,
    pub(in crate::fight) disable_technology: bool,
    pub(in crate::fight) disable_recover: bool,
    pub(in crate::fight) clear_on_emp: bool,
    pub(in crate::fight) is_tower_loss: bool,
    pub(in crate::fight) life_change_rate_q32: i64,
    pub(in crate::fight) team: u32,
    /// Full causal source reference used for periodic `DoT` attribution.
    pub(in crate::fight) source_ref: Option<ObjectRef>,
    /// Filtered source recorded in MCFR `units__buffs` (`Unit | Building` only).
    pub(in crate::fight) source_actor: Option<ObjectRef>,
    pub(in crate::fight) template: BuffStatTemplate,
    pub(in crate::fight) entries: Vec<Entry>,
    pub(in crate::fight) slow_entries: Vec<Entry>,
    pub(in crate::fight) slow_applied: bool,
    pub(in crate::fight) on_death_summon: Option<BoundBuffDeathSummon>,
}

impl RunningBuff {
    /// Projects this active buff to its MCFR state snapshot.
    pub(in crate::fight) fn state(&self) -> mechcore_frame::BuffState {
        let ticks = |value: u32| i32::try_from(value).unwrap_or(i32::MAX);
        mechcore_frame::BuffState {
            data: mechcore_frame::BuffDataRef {
                kind: mechcore_frame::BuffDataKind::Buff,
                id: self.buff_id,
            },
            source: self.source_actor,
            source_team: self.team,
            elapsed: ticks(self.elapsed),
            duration: ticks(self.duration),
            step: ticks(self.step_elapsed),
            stacks: i32::try_from(self.stacks).unwrap_or(i32::MAX),
        }
    }

    /// Computes the `Channel::Unit` `Index::MaxLife` entry at `stacks`, if any.
    pub(super) fn life_entry_at(&self, stacks: u32) -> Option<Entry> {
        (self.template.max_life_rate_q32 != 0 && stacks > 0).then(|| Entry {
            index: Index::MaxLife,
            source: SOURCE.into(),
            correction: rate(
                self.template
                    .max_life_rate_q32
                    .saturating_mul(i64::from(stacks)),
            ),
        })
    }

    /// Computes the `Channel::Unit` `Index::MaxLife` entry currently written by
    /// this buff, if any.
    pub(super) fn life_entry(&self) -> Option<Entry> {
        let stacks = if self.stacking.is_some() {
            if self.life_held { 0 } else { self.life_stacks }
        } else {
            1
        };
        self.life_entry_at(stacks)
    }

    /// Removes every overlay entry currently written by this buff from `overlays`.
    fn withdraw_from(&self, overlays: &mut Overlays) {
        let channel = overlays.channel(Channel::Buff);
        for entry in &self.entries {
            channel.remove(*entry);
        }
        if self.slow_applied {
            for entry in &self.slow_entries {
                channel.remove(*entry);
            }
        }
        if let Some(life_entry) = self.life_entry() {
            overlays.channel(Channel::Unit).remove(life_entry);
        }
    }
}

/// Runtime buff application descriptor carrying resolved tick duration, flags,
/// and overlay entries.
#[derive(Debug, Clone)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "application row carries orthogonal catalog flags"
)]
pub(in crate::fight) struct BuffRow {
    pub(in crate::fight) spec: BuffSpec,
    pub(in crate::fight) permanent: bool,
    pub(in crate::fight) ticks: u32,
    pub(in crate::fight) step_ticks: u32,
    pub(in crate::fight) debuff: bool,
    pub(in crate::fight) invincible: bool,
    pub(in crate::fight) disable_technology: bool,
    pub(in crate::fight) disable_recover: bool,
    pub(in crate::fight) clear_on_emp: bool,
    pub(in crate::fight) is_tower_loss: bool,
    pub(in crate::fight) life_change_rate_q32: i64,
    pub(in crate::fight) current_life_rate_q32: i64,
    pub(in crate::fight) stacking: Option<CompiledBuffStacking>,
    pub(in crate::fight) template: BuffStatTemplate,
    pub(in crate::fight) entries: Vec<Entry>,
    pub(in crate::fight) slow_entries: Vec<Entry>,
    pub(in crate::fight) on_death_summon: Option<BoundBuffDeathSummon>,
}

impl BuffRow {
    /// Builds a simple timed stat-overlay row (used by tower loss and sentry
    /// missile debuffs).
    pub(in crate::fight) fn from_spec(spec: BuffSpec, ticks: u32, entries: Vec<Entry>) -> Self {
        let mut regular = Vec::with_capacity(entries.len());
        let mut slow = Vec::new();
        for entry in entries {
            let is_slow = entry.index == Index::MoveSpeed
                && match entry.correction {
                    Correction::Rate { add, reduce } => reduce > 0 && add == 0,
                    Correction::Value(v) => v < 0,
                };
            if is_slow {
                slow.push(entry);
            } else {
                regular.push(entry);
            }
        }
        Self {
            spec,
            permanent: false,
            ticks,
            step_ticks: 0,
            debuff: true,
            invincible: false,
            disable_technology: false,
            disable_recover: false,
            clear_on_emp: false,
            is_tower_loss: false,
            life_change_rate_q32: 0,
            current_life_rate_q32: 0,
            stacking: None,
            template: BuffStatTemplate::default(),
            entries: regular,
            slow_entries: slow,
            on_death_summon: None,
        }
    }

    /// Marks this row as a tower-destruction loss debuff (for explicit
    /// `ignore_tower_loss_buffs` checks).
    pub(in crate::fight) const fn into_tower_loss(mut self) -> Self {
        self.is_tower_loss = true;
        self
    }

    /// Materializes a [`BuffRow`] from a compiled `ModPack` v2 [`CompiledBuff`].
    pub(in crate::fight) fn from_compiled(buff: &CompiledBuff) -> Self {
        // Permanent buffs encode their MCFR duration as 9,999 seconds (199,980 ticks)
        // while `permanent: true` prevents expiry.
        const PERMANENT_BUFF_DURATION_SECS: i64 = 9_999;
        let ticks = if buff.permanent {
            u32::try_from(seconds_q32_to_steps(PERMANENT_BUFF_DURATION_SECS << 32))
                .unwrap_or(u32::MAX)
        } else {
            u32::try_from(seconds_q32_to_steps(buff.duration_q32)).unwrap_or(u32::MAX)
        };
        let step_ticks = if buff.step_time_q32 > 0 {
            u32::try_from(seconds_q32_to_steps(buff.step_time_q32).max(1)).unwrap_or(u32::MAX)
        } else {
            0
        };
        let template = BuffStatTemplate::from_compiled(buff);
        // Stacking buffs start at 0 stacks and write stat entries as stacks accrue.
        let initial_mult = i64::from(buff.stacking.is_none());
        let (entries, slow_entries) = template.build_entries(initial_mult);
        Self {
            spec: BuffSpec {
                id: buff.id,
                divide: buff.divide,
                additive: buff.additive,
            },
            permanent: buff.permanent,
            ticks,
            step_ticks,
            debuff: buff.debuff,
            invincible: buff.invincible,
            disable_technology: buff.disable_technology,
            disable_recover: buff.disable_recover,
            clear_on_emp: buff.clear_on_emp,
            is_tower_loss: false,
            life_change_rate_q32: buff.life_change_rate_q32,
            current_life_rate_q32: buff.current_life_rate_q32,
            stacking: buff.stacking,
            template,
            entries,
            slow_entries,
            on_death_summon: buff.on_death_summon,
        }
    }
}

/// Active timed buffs and buff-channel overlays held on one fortification
/// construction building.
#[derive(Debug, Default, Clone)]
pub(in crate::fight) struct BuildingBuffs {
    pub(in crate::fight) buffs: Vec<RunningBuff>,
    pub(in crate::fight) overlays: Overlays,
}

#[derive(Debug, Clone)]
enum PeriodicSourcePhase {
    WaitingArrival,
    Delay { elapsed_steps: u32, repeats: bool },
    Repeat { elapsed_steps: u32 },
    Starting,
    Tracking { frame: u32, members: Vec<u64> },
    Done,
}

#[derive(Debug, Clone)]
struct PeriodicBuffSource {
    owner_unit_id: u64,
    original_team: u32,
    enabled: bool,
    trigger: BoundBuffTrigger,
    phase: PeriodicSourcePhase,
}

#[derive(Debug, Clone)]
struct PendingUnitBuff {
    source: Option<ObjectRef>,
    source_team: u32,
    buff: CompiledBuff,
    probability_q32: i64,
}

#[derive(Debug, Clone, Copy, Default)]
struct MoveDistanceTracker {
    prev_pos: Option<(i64, i64)>,
    moved_q32: i64,
}

/// Fight-level buff triggers, immunities, periodic aura sources, pending buff
/// queues, distance-stacking trackers, per-source EMP tech overlays, and
/// construction buff side-tables.
#[derive(Default)]
pub(in crate::fight) struct BuffState {
    /// Active buffs on deployed structures, keyed by normalized building ID.
    pub(in crate::fight) building_buffs: BTreeMap<u64, BuildingBuffs>,
    /// Buffs dropped during a dead unit's cleanup, emitted in the `cleared`
    /// event following `unit_died`.
    pub(in crate::fight) dropped: BTreeMap<u64, Vec<u32>>,
    /// `buff_applied` events produced by a tower's destruction, emitted right
    /// after its `building_destroyed` event.
    pub(in crate::fight) tower_events: BTreeMap<u64, Vec<Event>>,
    /// Bound `on_hit`, `on_be_hit`, and `on_damaged` buff triggers per unit.
    pub(in crate::fight) hit_triggers: BTreeMap<u64, Vec<BoundBuffTrigger>>,
    be_hit_triggers: BTreeMap<u64, Vec<BoundBuffTrigger>>,
    damaged_triggers: BTreeMap<u64, Vec<BoundBuffTrigger>>,
    /// Bound buff/control immunities per unit.
    immunities: BTreeMap<u64, Vec<BoundBuffImmunity>>,
    /// Battle-start and periodic aura buff sources in deterministic unit order.
    periodic_sources: Vec<PeriodicBuffSource>,
    /// Queued buffs waiting for the target unit's end-of-buff-tick flush.
    pending_unit_buffs: BTreeMap<u64, Vec<PendingUnitBuff>>,
    /// Cumulative 2D displacement trackers for units with `distance_moved` stacking.
    move_trackers: BTreeMap<u64, MoveDistanceTracker>,
    /// Per-technology non-`emp_immune` stat/targeting overlay groups toggled
    /// and refreshed individually when EMP disables or re-enables a unit.
    pub(in crate::fight) emp_tech_sources: BTreeMap<u64, Vec<crate::modifier::EmpTechSource>>,
}

impl BuffState {
    /// Populates all per-unit buff triggers, immunities, periodic sources, and
    /// movement trackers from compiled per-formation declarations.
    pub(in crate::fight) fn enter(
        actors: &ActorMap,
        formation_triggers: &BTreeMap<(u32, i32), Vec<BoundBuffTrigger>>,
        formation_immunities: &BTreeMap<(u32, i32), Vec<BoundBuffImmunity>>,
        formation_emp_sources: &BTreeMap<(u32, i32), Vec<crate::modifier::EmpTechSource>>,
    ) -> Self {
        let mut state = Self::default();
        if !formation_emp_sources.is_empty() {
            for (&unit_id, actor) in actors {
                let key = (actor.placement.team, actor.placement.formation_index);
                if let Some(sources) = formation_emp_sources.get(&key)
                    && !sources.is_empty()
                {
                    state.emp_tech_sources.insert(unit_id, sources.clone());
                }
            }
        }
        if !formation_triggers.is_empty() {
            for (&unit_id, actor) in actors {
                let key = (actor.placement.team, actor.placement.formation_index);
                let Some(triggers) = formation_triggers.get(&key) else {
                    continue;
                };
                for trigger in triggers {
                    match trigger.trigger {
                        BuffTriggerKind::OnHit => {
                            state
                                .hit_triggers
                                .entry(unit_id)
                                .or_default()
                                .push(trigger.clone());
                        }
                        BuffTriggerKind::OnBeHit => {
                            state
                                .be_hit_triggers
                                .entry(unit_id)
                                .or_default()
                                .push(trigger.clone());
                        }
                        BuffTriggerKind::OnDamaged => {
                            state
                                .damaged_triggers
                                .entry(unit_id)
                                .or_default()
                                .push(trigger.clone());
                        }
                        BuffTriggerKind::OnBattleStart | BuffTriggerKind::Periodic => {
                            let phase = if actor.placement.travelling {
                                PeriodicSourcePhase::WaitingArrival
                            } else {
                                initial_periodic_phase(trigger)
                            };
                            state.periodic_sources.push(PeriodicBuffSource {
                                owner_unit_id: unit_id,
                                original_team: actor.original_team,
                                enabled: !actor.placement.travelling,
                                trigger: trigger.clone(),
                                phase,
                            });
                        }
                    }
                }
            }
        }
        if !formation_immunities.is_empty() {
            for (&unit_id, actor) in actors {
                let key = (actor.placement.team, actor.placement.formation_index);
                if let Some(list) = formation_immunities.get(&key)
                    && !list.is_empty()
                {
                    state.immunities.insert(unit_id, list.clone());
                }
            }
        }
        state
    }
}

/// Converts a signed Q32.32 buff rate into an additive enhancement or
/// multiplicative impairment correction.
pub(in crate::fight) const fn rate(raw: i64) -> Correction {
    if raw >= 0 {
        Correction::Rate {
            add: raw,
            reduce: 0,
        }
    } else {
        Correction::Rate {
            add: 0,
            reduce: -raw,
        }
    }
}

impl super::Actor {
    pub(super) fn withdraw_buff(&mut self, buff: &RunningBuff) {
        buff.withdraw_from(&mut self.stats.overlays);
    }

    /// Rescales current life from `before` max life to `after` max life via the
    /// rounded Q32.32 ratio (note: can drop by 1 even when `before == after`).
    pub(super) fn share_life(&mut self, before: i64, after: i64) -> Result<()> {
        self.life = if self.life >= before {
            after
        } else {
            let share =
                ((i128::from(self.life) << 32) + i128::from(before) / 2) / i128::from(before);
            let life = i64::try_from((share * i128::from(after)) >> 32)
                .map_err(|_| crate::Error::new("a unit's life is outside i64"))?;
            if self.life > 0 { life.max(1) } else { life }
        };
        Ok(())
    }

    /// Recomputes derived unit stats and scales current life if max life
    /// changed (full life stays full; otherwise preserves the rounded Q32.32
    /// life ratio, floored at 1 while alive). Returns `Some(after)` when
    /// `max_life` changed.
    pub(in crate::fight) fn refresh_life_data(&mut self) -> Result<Option<i64>> {
        let before = self.stats.max_life();
        self.stats.refresh(&self.rules)?;
        let after = self.stats.max_life();
        if after == before {
            return Ok(None);
        }
        self.share_life(before, after)?;
        Ok(Some(after))
    }
}

impl Simulation {
    /// Withdraws `buff`'s stat overlays from `actor_id`. Removing a max-life
    /// buff always rescales current life and refreshes any active personal
    /// shield against the post-refresh maximum, even if EMP had already held
    /// its rate at the same maximum.
    pub(super) fn withdraw_unit_buff(&mut self, actor_id: u64, buff: &RunningBuff) -> Result<()> {
        let travelling = self.is_travelling(actor_id);
        let (alive, max_life) = {
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            let before = actor.stats.max_life();
            actor.withdraw_buff(buff);
            if buff.template.max_life_rate_q32 != 0 {
                actor.stats.refresh(&actor.rules)?;
                let after = actor.stats.max_life();
                actor.share_life(before, after)?;
                (actor.alive(), Some(after))
            } else {
                (actor.alive(), None)
            }
        };
        if alive
            && !travelling
            && let Some(max_life) = max_life
        {
            self.shields
                .refresh_personal_shield_on_max_life(actor_id, max_life);
        }
        Ok(())
    }

    /// Recomputes derived stats, rescales life on max-life change, and
    /// refreshes any active personal energy shield proportionally on living
    /// non-travelling units.
    pub(in crate::fight) fn refresh_unit_life_data(&mut self, actor_id: u64) -> Result<()> {
        let travelling = self.is_travelling(actor_id);
        let (alive, changed_max) = {
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            let changed = actor.refresh_life_data()?;
            (actor.alive(), changed)
        };
        if alive
            && !travelling
            && let Some(max_life) = changed_max
        {
            self.shields
                .refresh_personal_shield_on_max_life(actor_id, max_life);
        }
        Ok(())
    }
    /// Attempts to apply a compiled `ModPack` v2 buff to `target_id`, enforcing
    /// exact rejection and RNG ordering:
    /// 1. Dead-target gate (`disable_technology` still applies to dying units).
    /// 2. `exclude_unit_types` and explicit `BuffImmunity` rejection (NO RNG draw).
    /// 3. Probability draw `[0, 999]` from target side's RNG stream when `< 1.0`.
    /// 4. `invincible` debuff rejection (AFTER RNG draw).
    pub(in crate::fight) fn try_apply_compiled_buff(
        &mut self,
        target_id: u64,
        source: Option<ObjectRef>,
        source_team: u32,
        buff: &CompiledBuff,
        probability_q32: i64,
        events: &mut Vec<Event>,
    ) -> Result<bool> {
        let Some((alive, target_team, target_unit_type)) = self
            .actors
            .get(&target_id)
            .map(|a| (a.alive(), a.placement.team, a.rules.unit_type_id))
        else {
            return Ok(false);
        };
        if !alive && !buff.disable_technology && buff.on_death_summon.is_none() {
            return Ok(false);
        }
        if buff.exclude_unit_types.contains(&target_unit_type) {
            return Ok(false);
        }
        if self.unit_explicitly_ignores_buff(
            target_id,
            buff.id,
            buff.debuff,
            buff.disable_technology,
            false,
        ) {
            return Ok(false);
        }
        if probability_q32 <= 0 {
            return Ok(false);
        }
        if probability_q32 < Q32_ONE {
            let threshold =
                i32::try_from(super::math::q32_mul(probability_q32, 1000_i64 << 32) >> 32)
                    .unwrap_or(1000);
            let roll = self
                .team_random
                .get_mut(&target_team)
                .ok_or_else(|| Error::new("buff target team random stream is absent"))?
                .next_between_inclusive(0, 999);
            if roll >= threshold {
                return Ok(false);
            }
        }
        if buff.debuff && self.unit_is_invincible(target_id) {
            return Ok(false);
        }
        let row = BuffRow::from_compiled(buff);
        self.write_buff(target_id, source, source_team, &row, events)?;
        Ok(true)
    }

    /// Applies or refreshes a buff on a unit and emits `buff_applied`,
    /// enforcing immunity checks and triggering global EMP transitions.
    #[allow(clippy::too_many_lines)]
    pub(in crate::fight) fn write_buff(
        &mut self,
        actor_id: u64,
        source: Option<ObjectRef>,
        team: u32,
        row: &BuffRow,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if self.unit_explicitly_ignores_buff(
            actor_id,
            row.spec.id,
            row.debuff,
            row.disable_technology,
            row.is_tower_loss,
        ) {
            return Ok(());
        }
        if row.debuff && !row.is_tower_loss && self.unit_is_invincible(actor_id) {
            return Ok(());
        }
        let (running, added, regular_written) = {
            let level_of = |unit: Option<ObjectRef>| {
                unit.filter(|unit| unit.kind == ObjectKind::Unit)
                    .and_then(|unit| self.actors.get(&unit.id))
                    .map(|actor| actor.placement.level)
            };
            let takes_source = row.on_death_summon.is_some()
                && self.actors[&actor_id]
                    .buffs
                    .iter()
                    .find(|running| same_buff(running, row))
                    .is_some_and(|running| {
                        matches!(
                            (level_of(running.source_actor), level_of(source)),
                            (Some(was), Some(now)) if was < now
                        )
                    });
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            add_buff(&mut actor.buffs, row, (source, takes_source), team)
        };
        if added {
            if let Some(st) = row.stacking
                && matches!(
                    st.condition,
                    CompiledBuffStackCondition::DistanceMoved { .. }
                )
            {
                let prev_pos = {
                    let actor = &self.actors[&actor_id];
                    actor
                        .motion
                        .moved_mark_set
                        .then_some((actor.x_q32, actor.z_q32))
                };
                self.buffs
                    .move_trackers
                    .entry(actor_id)
                    .or_insert(MoveDistanceTracker {
                        prev_pos,
                        moved_q32: 0,
                    });
            }
            if !regular_written.is_empty() {
                let actor = self
                    .actors
                    .get_mut(&actor_id)
                    .expect("actor identity is stable");
                for entry in &regular_written {
                    actor.stats.overlays.channel(Channel::Buff).write(*entry);
                }
            }
            if let Some(life_entry) = running.life_entry() {
                let actor = self
                    .actors
                    .get_mut(&actor_id)
                    .expect("actor identity is stable");
                actor
                    .stats
                    .overlays
                    .channel(Channel::Unit)
                    .write(life_entry);
            }
            if row.disable_technology {
                self.sync_unit_emp_state(actor_id, events)?;
            }
            if row.disable_recover {
                self.sync_unit_recover_disabled(actor_id);
            }
            let apply_slow = !self.unit_ignores_buff_slow(actor_id);
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            if apply_slow
                && !row.slow_entries.is_empty()
                && let Some(last) = actor
                    .buffs
                    .iter_mut()
                    .rev()
                    .find(|b| b.buff_id == running.buff_id)
                && !last.slow_applied
            {
                last.slow_applied = true;
                for entry in &row.slow_entries {
                    actor.stats.overlays.channel(Channel::Buff).write(*entry);
                }
            }
            self.refresh_unit_life_data(actor_id)?;
        } else if !regular_written.is_empty() {
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            for entry in &regular_written {
                actor.stats.overlays.channel(Channel::Buff).write(*entry);
            }
            actor.stats.refresh(&actor.rules)?;
        }
        if row.current_life_rate_q32 != 0 {
            self.apply_buff_current_life_rate(
                actor_id,
                running.team,
                running.source_ref,
                row.current_life_rate_q32,
                events,
            )?;
        }
        let mut application = buff_applied(ObjectRef::new(ObjectKind::Unit, actor_id), &running);
        application.source = source;
        events.push(application);
        Ok(())
    }

    /// Removes every active buff (in reverse order) except those listed in
    /// `kept` when a unit changes teams, emitting `team_changed` events and
    /// refreshing stats and EMP status.
    pub(in crate::fight) fn remove_buffs_on_turn(
        &mut self,
        actor_id: u64,
        kept: &[u32],
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let subject = ObjectRef::new(ObjectKind::Unit, actor_id);
        let removed_buffs = {
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            let mut removed = Vec::new();
            for index in (0..actor.buffs.len()).rev() {
                if kept.contains(&actor.buffs[index].buff_id) {
                    continue;
                }
                let buff = actor.buffs.remove(index);
                events.push(buff_removed(
                    subject,
                    buff.buff_id,
                    BuffRemovedReason::TeamChanged,
                ));
                removed.push(buff);
            }
            removed
        };
        let removed = !removed_buffs.is_empty();
        let mut removed_emp = false;
        let mut removed_recover = false;
        for buff in &removed_buffs {
            self.withdraw_unit_buff(actor_id, buff)?;
            removed_emp |= buff.disable_technology;
            removed_recover |= buff.disable_recover;
        }
        if removed_recover {
            self.sync_unit_recover_disabled(actor_id);
        }
        if removed_emp {
            self.sync_unit_emp_state(actor_id, events)?;
        }
        if removed {
            self.prune_move_tracker_if_unused(actor_id);
            self.refresh_unit_life_data(actor_id)?;
        }
        Ok(())
    }

    /// Emits `cleared` events (in reverse order) after `unit_died` for buffs
    /// still active on a unit that died this tick or already dropped during
    /// death cleanup.
    pub(in crate::fight) fn buffs_cleared_by_death(&mut self, actor_id: u64) -> Vec<Event> {
        let running = self
            .actors
            .get(&actor_id)
            .map(|actor| {
                actor
                    .buffs
                    .iter()
                    .rev()
                    .map(|buff| buff.buff_id)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let dropped = self.buffs.dropped.remove(&actor_id).unwrap_or_default();
        let ids = if running.is_empty() { dropped } else { running };
        ids.into_iter()
            .map(|buff_id| {
                buff_removed(
                    ObjectRef::new(ObjectKind::Unit, actor_id),
                    buff_id,
                    BuffRemovedReason::Cleared,
                )
            })
            .collect()
    }

    /// Applies or refreshes a buff on a fortification structure, updating its
    /// attack damage overlay if newly added, and emits `buff_applied`.
    pub(in crate::fight) fn write_building_buff(
        &mut self,
        building_id: u64,
        team: u32,
        row: &BuffRow,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let buffed = self.buffs.building_buffs.entry(building_id).or_default();
        let (running, added, written) = add_buff(&mut buffed.buffs, row, (None, false), team);
        events.push(buff_applied(
            ObjectRef::new(ObjectKind::Building, building_id),
            &running,
        ));
        if added {
            for entry in &written {
                buffed.overlays.channel(Channel::Buff).write(*entry);
            }
            self.refresh_construction(building_id)?;
        }
        Ok(())
    }

    /// Recomputes a firing construction's effective attack damage from its base
    /// damage and any active building buff overlays.
    fn refresh_construction(&mut self, building_id: u64) -> Result<()> {
        let Some(construction) = self.constructions.active.get_mut(&building_id) else {
            return Ok(());
        };
        let base = construction.attack.base_damage;
        construction.attack_damage = match self.buffs.building_buffs.get(&building_id) {
            Some(buffed) => buffed.overlays.resolve(Index::AttackDamage, base)?,
            None => base,
        };
        Ok(())
    }

    /// Resolves `(dealt_after_amplification, taken_stat_raised)` for incoming
    /// damage against building `building_id`.
    pub(in crate::fight) fn construction_damage_taken(
        &self,
        building_id: u64,
        amount: i64,
    ) -> Result<(i64, i64)> {
        match self.buffs.building_buffs.get(&building_id) {
            Some(buffed) => Ok((
                buffed.overlays.resolve(Index::AmplifyDamage, amount)?,
                buffed
                    .overlays
                    .resolve_raised(Index::AmplifyDamage, amount)?,
            )),
            None => Ok((amount, amount)),
        }
    }

    /// Advances every running buff on a construction by one tick and withdraws
    /// expired buffs.
    pub(in crate::fight) fn update_construction_buffs(
        &mut self,
        building_id: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let Some(buffed) = self.buffs.building_buffs.get_mut(&building_id) else {
            return Ok(());
        };
        let subject = ObjectRef::new(ObjectKind::Building, building_id);
        let mut changed = false;
        for index in (0..buffed.buffs.len()).rev() {
            buffed.buffs[index].elapsed = buffed.buffs[index].elapsed.saturating_add(1);
            if let Some(buff) = take_expired_buff(&mut buffed.buffs, index, subject, events) {
                buff.withdraw_from(&mut buffed.overlays);
                changed = true;
            }
        }
        if changed {
            if buffed.buffs.is_empty() {
                self.buffs.building_buffs.remove(&building_id);
            }
            self.refresh_construction(building_id)?;
        }
        Ok(())
    }

    /// Clears buffs on a destroyed construction before `BuildingDestroyed`
    /// emits, restoring unbuffed `attack_damage` for in-flight projectiles.
    pub(in crate::fight) fn construction_buffs_cleared(&mut self, building_id: u64) -> Vec<Event> {
        if let Some(construction) = self.constructions.active.get_mut(&building_id) {
            construction.attack_damage = construction.attack.base_damage;
        }
        let subject = ObjectRef::new(ObjectKind::Building, building_id);
        self.buffs
            .building_buffs
            .remove(&building_id)
            .map(|buffed| {
                buffed
                    .buffs
                    .iter()
                    .rev()
                    .map(|buff| buff_removed(subject, buff.buff_id, BuffRemovedReason::Cleared))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Clears all remaining buffs on surviving units and constructions at fight
    /// end (per team: units first, then constructions in ascending building ID
    /// order, each entity's buffs in reverse order).
    pub(in crate::fight) fn clear_buffs_as_the_fight_ends(
        &mut self,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let unit_order = self.units_in_update_order();
        let teams = self.team_random.keys().copied().collect::<Vec<_>>();
        for team in teams {
            for actor_id in unit_order.iter().copied() {
                if !self.actors.get(&actor_id).is_some_and(|actor| {
                    actor.placement.team == team && actor.alive() && !actor.buffs.is_empty()
                }) {
                    continue;
                }
                loop {
                    let (buff, emp_cleared) = {
                        let actor = self
                            .actors
                            .get_mut(&actor_id)
                            .expect("actor identity is stable");
                        let Some(buff) = actor.buffs.pop() else {
                            break;
                        };
                        events.push(buff_removed(
                            ObjectRef::new(ObjectKind::Unit, actor_id),
                            buff.buff_id,
                            BuffRemovedReason::Cleared,
                        ));
                        let emp_cleared = buff.disable_technology
                            && !actor.buffs.iter().any(|b| b.disable_technology);
                        (buff, emp_cleared)
                    };
                    self.withdraw_unit_buff(actor_id, &buff)?;
                    if buff.disable_recover {
                        self.sync_unit_recover_disabled(actor_id);
                    }
                    if emp_cleared {
                        self.sync_unit_emp_state(actor_id, events)?;
                    }
                }
                self.refresh_unit_life_data(actor_id)?;
            }
            let buildings = self
                .buffs
                .building_buffs
                .keys()
                .copied()
                .filter(|id| {
                    self.buildings
                        .iter()
                        .any(|building| building.building_id == *id && building.team_id == team)
                })
                .collect::<Vec<_>>();
            for building_id in buildings {
                let buffed = self
                    .buffs
                    .building_buffs
                    .remove(&building_id)
                    .expect("selected buffed building exists");
                let subject = ObjectRef::new(ObjectKind::Building, building_id);
                events.extend(
                    buffed.buffs.iter().rev().map(|buff| {
                        buff_removed(subject, buff.buff_id, BuffRemovedReason::Cleared)
                    }),
                );
                self.refresh_construction(building_id)?;
            }
        }
        Ok(())
    }

    /// Clears a dead unit's buffs during end-of-tick death cleanup, after the
    /// tick's projectiles resolve so same-tick projectiles see active buffs
    /// while later-tick projectiles read cleared stats and re-enabled techs.
    pub(in crate::fight) fn drop_buffs_of_the_dead(&mut self, actor_id: u64) -> Result<()> {
        let (dropped_ids, had_emp, had_recover) = {
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            if actor.buffs.is_empty() {
                return Ok(());
            }
            let ids = actor.buffs.iter().rev().map(|buff| buff.buff_id).collect();
            let mut had_emp = false;
            let mut had_recover = false;
            for buff in std::mem::take(&mut actor.buffs).into_iter().rev() {
                actor.withdraw_buff(&buff);
                had_emp |= buff.disable_technology;
                had_recover |= buff.disable_recover;
            }
            (ids, had_emp, had_recover)
        };
        self.buffs.dropped.insert(actor_id, dropped_ids);
        if had_recover {
            self.sync_unit_recover_disabled(actor_id);
        }
        if had_emp {
            // In-flight hits read restored attacker stats. Notify explicit-EMP
            // behaviors (e.g. `domain_transition` scheduling an `allow_dead`
            // callback) while keeping `Suspend`/`Reset` behaviors paused
            // through their death hook.
            self.damage_rules.set_tech_disabled(actor_id, false);
            self.restore_tech_overlays(actor_id);
            self.on_behaviors_dead_emp_cleared(actor_id)?;
        }
        self.refresh_unit_life_data(actor_id)
    }

    /// Advances every running buff on a unit by one tick (step DoT/HoT,
    /// stacking updates, and duration expiry), then flushes any pending buffs
    /// queued onto `actor_id` this tick.
    #[allow(clippy::too_many_lines)]
    pub(in crate::fight) fn update_buffs(
        &mut self,
        actor_id: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let subject = ObjectRef::new(ObjectKind::Unit, actor_id);
        let len = self.actors[&actor_id].buffs.len();
        for index in (0..len).rev() {
            if !self.actors[&actor_id].alive() {
                break;
            }
            if index >= self.actors[&actor_id].buffs.len() {
                continue;
            }
            let (step_due, stacking, life_change_rate_q32, clear_on_emp, source_ref, team) = {
                let buff = &mut self
                    .actors
                    .get_mut(&actor_id)
                    .expect("actor identity is stable")
                    .buffs[index];
                buff.elapsed = buff.elapsed.saturating_add(1);
                let step_due = if buff.step_ticks > 0 {
                    buff.step_elapsed = buff.step_elapsed.saturating_add(1);
                    if buff.step_elapsed >= buff.step_ticks {
                        buff.step_elapsed = 0;
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                (
                    step_due,
                    buff.stacking,
                    buff.life_change_rate_q32,
                    buff.clear_on_emp,
                    buff.source_ref,
                    buff.team,
                )
            };

            if step_due {
                if let Some(st) = stacking {
                    self.step_buff_stacking(actor_id, index, st, clear_on_emp)?;
                }
                if life_change_rate_q32 != 0 {
                    self.step_buff_life_change(
                        actor_id,
                        life_change_rate_q32,
                        source_ref,
                        team,
                        events,
                    )?;
                }
            }

            if index >= self.actors[&actor_id].buffs.len() {
                continue;
            }

            let expired = {
                let actor = self
                    .actors
                    .get_mut(&actor_id)
                    .expect("actor identity is stable");
                take_expired_buff(&mut actor.buffs, index, subject, events)
            };
            if let Some(buff) = expired {
                self.withdraw_unit_buff(actor_id, &buff)?;
                self.refresh_unit_life_data(actor_id)?;
                if buff.disable_recover {
                    self.sync_unit_recover_disabled(actor_id);
                }
                if buff.disable_technology {
                    self.sync_unit_emp_state(actor_id, events)?;
                }
                self.prune_move_tracker_if_unused(actor_id);
            }
            if !self.actors[&actor_id].alive() {
                break;
            }
        }

        // Flush pending queued buffs (`on_be_hit` with `queued: true`) after
        // existing buffs advance, so newly applied buffs start at `elapsed = 0`.
        if let Some(pending) = self.buffs.pending_unit_buffs.remove(&actor_id) {
            for item in pending {
                self.try_apply_compiled_buff(
                    actor_id,
                    item.source,
                    item.source_team,
                    &item.buff,
                    item.probability_q32,
                    events,
                )?;
            }
        }
        Ok(())
    }

    /// Resets stacking buffs configured with `resets_on_projectile_hit` after
    /// the unit's primary projectile deals damage, zeroing stack counts and
    /// `Channel::Buff` entries while letting the periodic step timer continue.
    pub(in crate::fight) fn reset_stacks_on_projectile_hit(&mut self, actor_id: u64) -> Result<()> {
        let Some(actor) = self.actors.get_mut(&actor_id) else {
            return Ok(());
        };
        let mut reset = false;
        for buff in &mut actor.buffs {
            if !buff.stacking.is_some_and(|st| st.resets_on_projectile_hit) {
                continue;
            }
            let old_entries = std::mem::take(&mut buff.entries);
            let old_slow = std::mem::take(&mut buff.slow_entries);
            let was_slow_applied = std::mem::replace(&mut buff.slow_applied, false);
            let channel = actor.stats.overlays.channel(Channel::Buff);
            for entry in &old_entries {
                channel.remove(*entry);
            }
            if was_slow_applied {
                for entry in &old_slow {
                    channel.remove(*entry);
                }
            }
            buff.stacks = 0;
            buff.written_stacks = 0;
            reset = true;
        }
        if reset {
            actor.stats.refresh(&actor.rules)?;
        }
        Ok(())
    }

    fn apply_buff_sourceless_damage(
        &mut self,
        actor_id: u64,
        amount: i64,
        source_ref: Option<ObjectRef>,
        source_team: u32,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if amount <= 0 {
            return Ok(());
        }
        let target = FightActorRef::Unit(actor_id);
        // Direct buff sourceless damage applies flat armor mitigation (`first_hit`)
        // and bypasses personal shields on solo targets, while damage-sharing
        // links mitigate once on the struck unit and redistribute each member
        // share as an ordinary hit that personal shields still absorb.
        let strokes: Vec<(FightActorRef, super::damage::Stroke)> =
            if let Some(members) = self.squad_links.shared_damage_members(actor_id) {
                let (_, mitigated) =
                    self.first_hit(actor_id, (amount, false), super::Provider::Other)?;
                let count = i64::try_from(members.len())
                    .map_err(|_| Error::new("squad link group size exceeds i64"))?;
                let share = super::math::q32_div(mitigated << 32, count << 32) >> 32;
                let mut out = Vec::with_capacity(members.len());
                for member_id in members {
                    if !self.actors.get(&member_id).is_some_and(Actor::alive) {
                        continue;
                    }
                    let stroke = self.land(
                        member_id,
                        Some((source_ref, source_team)),
                        (share, share),
                        false,
                        events,
                    )?;
                    out.push((FightActorRef::Unit(member_id), stroke));
                }
                out
            } else {
                let (taken, mitigated) =
                    self.first_hit(actor_id, (amount, false), super::Provider::Other)?;
                let stroke = self.land(
                    actor_id,
                    Some((source_ref, source_team)),
                    (mitigated, taken),
                    true,
                    events,
                )?;
                vec![(target, stroke)]
            };
        // Sourceless buff damage charges target `damage_taken` and triggers
        // death experience payout without crediting attacker damage/kill counters.
        let mut ends = Vec::new();
        for (reached, stroke) in strokes {
            self.count_hit(None, source_team, reached, &stroke)?;
            self.turned_unit_fell(reached, &stroke);
            if stroke.actual > 0 {
                self.trace_cause(reached, source_ref, source_team, &stroke);
                events.push(event(
                    None,
                    source_ref,
                    Some(source_team),
                    Some(reached.object_ref()),
                    EventPayload::Damage {
                        amount: i32::try_from(stroke.actual)
                            .map_err(|_| Error::new("buff dot damage exceeds i32"))?,
                        skill_slot: None,
                    },
                ));
            }
            if let Some(position) = stroke.death {
                ends.push((reached, position));
            }
        }
        if !ends.is_empty() {
            self.record_ends(ends, events);
        }
        Ok(())
    }

    fn apply_buff_current_life_rate(
        &mut self,
        actor_id: u64,
        source_team: u32,
        source_ref: Option<ObjectRef>,
        rate_q32: i64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let change =
            i64::try_from((i128::from(self.actors[&actor_id].life) * i128::from(rate_q32)) >> 32)
                .unwrap_or(0);
        match change.cmp(&0) {
            std::cmp::Ordering::Less => self.apply_buff_sourceless_damage(
                actor_id,
                change.saturating_neg(),
                source_ref,
                source_team,
                events,
            ),
            std::cmp::Ordering::Equal => Ok(()),
            std::cmp::Ordering::Greater => Err(Error::new(format!(
                "buff current_life_rate heals unit {actor_id}, which is not supported"
            ))),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn step_buff_stacking(
        &mut self,
        actor_id: u64,
        index: usize,
        stacking: CompiledBuffStacking,
        clear_on_emp: bool,
    ) -> Result<()> {
        let self_ref = ObjectRef::new(ObjectKind::Unit, actor_id);
        let held = clear_on_emp
            && self.is_tech_disabled(actor_id)
            && self.actors[&actor_id].buffs[index].source_actor == Some(self_ref);
        let ignores_slow = self.unit_ignores_buff_slow(actor_id);
        if !held {
            let current_stacks = self.actors[&actor_id].buffs[index].stacks;
            if stacking.max_stacks > 0 && current_stacks >= stacking.max_stacks {
                return Ok(());
            }
            let new_stacks = match stacking.condition {
                CompiledBuffStackCondition::PeriodicStep => current_stacks.saturating_add(1),
                CompiledBuffStackCondition::DistanceMoved { param_q32 } => {
                    let moved = self
                        .buffs
                        .move_trackers
                        .get(&actor_id)
                        .map_or(0, |t| t.moved_q32);
                    let count = (q32_div(moved, param_q32) >> 32).max(0);
                    u32::try_from(count).unwrap_or(u32::MAX)
                }
            };
            let new_stacks = if stacking.max_stacks > 0 {
                new_stacks.min(stacking.max_stacks)
            } else {
                new_stacks
            };
            if new_stacks == current_stacks {
                return Ok(());
            }
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            let old_entries = std::mem::take(&mut actor.buffs[index].entries);
            let old_slow = std::mem::take(&mut actor.buffs[index].slow_entries);
            let was_slow_applied = actor.buffs[index].slow_applied;
            {
                let channel = actor.stats.overlays.channel(Channel::Buff);
                for entry in &old_entries {
                    channel.remove(*entry);
                }
                if was_slow_applied {
                    for entry in &old_slow {
                        channel.remove(*entry);
                    }
                }
            }
            let (new_entries, new_slow) = actor.buffs[index]
                .template
                .build_entries(i64::from(new_stacks));
            {
                let channel = actor.stats.overlays.channel(Channel::Buff);
                for entry in &new_entries {
                    channel.write(*entry);
                }
                if !ignores_slow {
                    for entry in &new_slow {
                        channel.write(*entry);
                    }
                }
            }
            let buff = &mut actor.buffs[index];
            buff.stacks = new_stacks;
            buff.written_stacks = new_stacks;
            buff.entries = new_entries;
            buff.slow_entries = new_slow;
            buff.slow_applied = !ignores_slow && !buff.slow_entries.is_empty();
        }
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        if actor.buffs[index].template.max_life_rate_q32 == 0 {
            return actor.stats.refresh(&actor.rules);
        }
        // Step max-life rate in `Channel::Unit`: on the first step while EMP-
        // held, withdraw the held rate and rescale; skip subsequent held steps;
        // restore and advance when un-held.
        let prev_life_held = actor.buffs[index].life_held;
        if prev_life_held && held {
            return actor.stats.refresh(&actor.rules);
        }
        let held_entry = actor.buffs[index].life_entry_at(actor.buffs[index].life_stacks);
        actor.buffs[index].life_held = held;
        if prev_life_held {
            if let Some(entry) = held_entry {
                self.actors
                    .get_mut(&actor_id)
                    .expect("actor identity is stable")
                    .stats
                    .overlays
                    .channel(Channel::Unit)
                    .write(entry);
            }
            self.refresh_unit_life_data(actor_id)?;
        }
        if let Some(entry) = held_entry {
            self.actors
                .get_mut(&actor_id)
                .expect("actor identity is stable")
                .stats
                .overlays
                .channel(Channel::Unit)
                .remove(entry);
        }
        self.refresh_unit_life_data(actor_id)?;
        if held {
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            let max = actor.stats.max_life();
            return actor.share_life(max, max);
        }
        let life_entry = {
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            let written = actor.buffs[index].written_stacks;
            actor.buffs[index].life_stacks = written;
            actor.buffs[index].life_entry_at(written)
        };
        if let Some(entry) = life_entry {
            self.actors
                .get_mut(&actor_id)
                .expect("actor identity is stable")
                .stats
                .overlays
                .channel(Channel::Unit)
                .write(entry);
            self.refresh_unit_life_data(actor_id)?;
        }
        Ok(())
    }

    fn step_buff_life_change(
        &mut self,
        actor_id: u64,
        life_change_rate_q32: i64,
        source_ref: Option<ObjectRef>,
        source_team: u32,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let max_life = self.actors[&actor_id].stats.max_life();
        let delta = i64::try_from((i128::from(max_life) * i128::from(life_change_rate_q32)) >> 32)
            .unwrap_or(0);
        if delta < 0 {
            self.apply_buff_sourceless_damage(
                actor_id,
                delta.saturating_neg(),
                source_ref,
                source_team,
                events,
            )?;
        } else if delta > 0 && !self.is_recover_disabled(actor_id) {
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            if !actor.alive() {
                return Ok(());
            }
            let missing = actor.stats.max_life().saturating_sub(actor.life).max(0);
            let actual = delta.min(missing);
            if actual > 0 {
                actor.life = actor.life.saturating_add(actual);
                let target_ref = actor.object_ref();
                events.push(event(
                    None,
                    None,
                    None,
                    Some(target_ref),
                    EventPayload::Healing {
                        amount: i32::try_from(actual)
                            .map_err(|_| Error::new("buff heal amount exceeds i32"))?,
                    },
                ));
            }
        }
        Ok(())
    }
}

/// Adds a new buff or refreshes an existing matching buff (same ID or same
/// nonzero `divide`), extending duration in additive mode or restarting
/// `elapsed` (preserving `step_elapsed` and `source_actor`) otherwise.
fn add_buff(
    buffs: &mut Vec<RunningBuff>,
    row: &BuffRow,
    (source_actor, takes_source): (Option<ObjectRef>, bool),
    team: u32,
) -> (RunningBuff, bool, Vec<Entry>) {
    if let Some(running) = buffs.iter_mut().find(|running| same_buff(running, row)) {
        if takes_source {
            running.source_ref = source_actor;
            running.source_actor = source_actor
                .filter(|source| matches!(source.kind, ObjectKind::Unit | ObjectKind::Building));
        }
        if running.additive {
            running.duration = running.duration.saturating_add(row.ticks);
        } else {
            running.elapsed = 0;
        }
        running.is_tower_loss |= row.is_tower_loss;
        return (running.clone(), false, Vec::new());
    }
    let running = RunningBuff {
        buff_id: row.spec.id,
        divide: row.spec.divide,
        additive: row.spec.additive,
        permanent: row.permanent,
        elapsed: 0,
        duration: row.ticks,
        step_ticks: row.step_ticks,
        step_elapsed: 0,
        stacks: 0,
        written_stacks: u32::from(row.stacking.is_none()),
        life_stacks: 1,
        life_held: false,
        stacking: row.stacking,
        debuff: row.debuff,
        invincible: row.invincible,
        disable_technology: row.disable_technology,
        disable_recover: row.disable_recover,
        clear_on_emp: row.clear_on_emp,
        is_tower_loss: row.is_tower_loss,
        life_change_rate_q32: row.life_change_rate_q32,
        team,
        source_ref: source_actor,
        source_actor: source_actor
            .filter(|source| matches!(source.kind, ObjectKind::Unit | ObjectKind::Building)),
        template: row.template,
        entries: row.entries.clone(),
        slow_entries: row.slow_entries.clone(),
        slow_applied: false,
        on_death_summon: row.on_death_summon,
    };
    buffs.push(running.clone());
    (running, true, row.entries.clone())
}

/// Two buffs match when they share the same ID or the same nonzero divide.
const fn same_buff(running: &RunningBuff, row: &BuffRow) -> bool {
    running.buff_id == row.spec.id || (row.spec.divide != 0 && running.divide == row.spec.divide)
}

/// Removes an expired buff once elapsed ticks reach duration (permanent buffs
/// never expire on duration).
fn take_expired_buff(
    buffs: &mut Vec<RunningBuff>,
    index: usize,
    subject: ObjectRef,
    events: &mut Vec<Event>,
) -> Option<RunningBuff> {
    if buffs[index].permanent || buffs[index].elapsed < buffs[index].duration {
        return None;
    }
    let running = buffs.remove(index);
    events.push(buff_removed(
        subject,
        running.buff_id,
        BuffRemovedReason::Expired,
    ));
    Some(running)
}

fn buff_applied(subject: ObjectRef, running: &RunningBuff) -> Event {
    event(
        None,
        running.source_actor,
        Some(running.team),
        Some(subject),
        EventPayload::BuffApplied {
            buff_id: running.buff_id,
            duration: i32::try_from(running.duration.saturating_sub(running.elapsed))
                .unwrap_or(i32::MAX),
        },
    )
}

fn buff_removed(subject: ObjectRef, buff_id: u32, reason: BuffRemovedReason) -> Event {
    event(
        None,
        None,
        None,
        Some(subject),
        EventPayload::BuffRemoved { buff_id, reason },
    )
}
