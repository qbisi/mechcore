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

use std::collections::{BTreeMap, BTreeSet};

use mechcore_mcfr::{BuffRemovedReason, Event, EventPayload, ObjectKind, ObjectRef, Visibility};
use mechcore_modpack::{
    fixed::Q32_ONE,
    pack_rules::{BuffTargetScope, BuffTriggerKind},
};

use crate::{
    Error, Result,
    data::{Channel, Correction, Entry, Index, Overlays},
    modifier::{
        BoundBuffImmunity, BoundBuffTrigger, CompiledBuff, CompiledBuffStackCondition,
        CompiledBuffStacking, TECH_MODIFIER_SOURCE,
    },
    rules::BuffSpec,
};

use super::{
    Actor, ActorMap, FightActorRef, NATIVE_LOGIC_DELTA_Q32, Simulation, event,
    math::{
        fpoint_greater_or_equal, fpoint_less_or_equal, native_q32_magnitude,
        native_q32_magnitude_3d, q32_div, seconds_q32_to_steps, space_to_q32,
    },
};

/// Overlay source tag for active runtime buffs.
pub(in crate::fight) const SOURCE: &str = "BuffSystem";

/// Number of `Tracking` ticks before a continuous periodic aura first applies
/// (1 tick in `Starting` + 8 ticks counting `frame` `1..=8` => tick 9).
const CONTINUOUS_AURA_WARMUP_FRAMES: u32 = 8;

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
        push_rate(&mut entries, Index::MaxLife, self.max_life_rate_q32);
        push_rate(&mut entries, Index::AttackRange, self.attack_range_rate_q32);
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
    pub(in crate::fight) stacking: Option<CompiledBuffStacking>,
    pub(in crate::fight) debuff: bool,
    pub(in crate::fight) invincible: bool,
    pub(in crate::fight) disable_technology: bool,
    pub(in crate::fight) disable_recover: bool,
    pub(in crate::fight) clear_on_emp: bool,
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
}

impl RunningBuff {
    /// Projects this active buff to its MCFR state snapshot.
    pub(in crate::fight) fn state(&self) -> mechcore_mcfr::BuffState {
        let ticks = |value: u32| i32::try_from(value).unwrap_or(i32::MAX);
        mechcore_mcfr::BuffState {
            data: mechcore_mcfr::BuffDataRef {
                kind: mechcore_mcfr::BuffDataKind::Buff,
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
    pub(in crate::fight) stacking: Option<CompiledBuffStacking>,
    pub(in crate::fight) template: BuffStatTemplate,
    pub(in crate::fight) entries: Vec<Entry>,
    pub(in crate::fight) slow_entries: Vec<Entry>,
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
            stacking: None,
            template: BuffStatTemplate::default(),
            entries: regular,
            slow_entries: slow,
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
        let ticks = if buff.permanent {
            0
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
            stacking: buff.stacking,
            template,
            entries,
            slow_entries,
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
    Immediate,
    Delay { elapsed_q32: i64 },
    Starting,
    Tracking { frame: u32, members: Vec<u64> },
    Interval { elapsed_q32: i64 },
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
    prev_pos: (i64, i64),
    moved_q32: i64,
}

type SuspendedTechOverlays = (Vec<(usize, Entry)>, Vec<(usize, Entry)>);

/// Fight-level buff triggers, immunities, periodic aura sources, pending buff
/// queues, distance-stacking trackers, EMP suspended overlays, and construction
/// buff side-tables.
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
    /// Bound `on_hit` and `on_be_hit` buff triggers per unit.
    hit_triggers: BTreeMap<u64, Vec<BoundBuffTrigger>>,
    be_hit_triggers: BTreeMap<u64, Vec<BoundBuffTrigger>>,
    /// Bound buff/control immunities per unit.
    immunities: BTreeMap<u64, Vec<BoundBuffImmunity>>,
    /// Battle-start and periodic aura buff sources in deterministic unit order.
    periodic_sources: Vec<PeriodicBuffSource>,
    /// Queued buffs waiting for the target unit's end-of-buff-tick flush.
    pending_unit_buffs: BTreeMap<u64, Vec<PendingUnitBuff>>,
    /// Cumulative 2D displacement trackers for units with `distance_moved` stacking.
    move_trackers: BTreeMap<u64, MoveDistanceTracker>,
    /// Saved `(unit_entries, skill_entries)` owned by `TECH_MODIFIER_SOURCE`
    /// while a unit's technologies are EMP-disabled.
    suspended_tech_overlays: BTreeMap<u64, SuspendedTechOverlays>,
    /// Units carrying at least one non-`emp_immune` unit technology.
    emp_tech_units: BTreeSet<u64>,
}

impl BuffState {
    /// Populates all per-unit buff triggers, immunities, periodic sources, and
    /// movement trackers from compiled per-formation declarations.
    pub(in crate::fight) fn enter(
        actors: &ActorMap,
        formation_triggers: &BTreeMap<(u32, i32), Vec<BoundBuffTrigger>>,
        formation_immunities: &BTreeMap<(u32, i32), Vec<BoundBuffImmunity>>,
        emp_tech_units: BTreeSet<u64>,
    ) -> Self {
        let mut state = Self {
            emp_tech_units,
            ..Self::default()
        };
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

fn initial_periodic_phase(trigger: &BoundBuffTrigger) -> PeriodicSourcePhase {
    match trigger.trigger {
        BuffTriggerKind::OnBattleStart => {
            if trigger.delay_q32 > 0 {
                PeriodicSourcePhase::Delay { elapsed_q32: 0 }
            } else {
                PeriodicSourcePhase::Immediate
            }
        }
        BuffTriggerKind::Periodic => {
            if trigger.continuous {
                PeriodicSourcePhase::Starting
            } else {
                PeriodicSourcePhase::Interval { elapsed_q32: 0 }
            }
        }
        BuffTriggerKind::OnHit | BuffTriggerKind::OnBeHit => PeriodicSourcePhase::Done,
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
    fn withdraw_buff(&mut self, buff: &RunningBuff) {
        buff.withdraw_from(&mut self.stats.overlays);
    }

    /// Recomputes derived unit stats and scales current life if max life
    /// changed (full life stays full; otherwise preserves the rounded Q32.32
    /// life ratio, floored at 1 while alive).
    pub(in crate::fight) fn refresh_life_data(&mut self) -> Result<()> {
        let before = self.stats.max_life();
        self.stats.refresh(&self.rules)?;
        let after = self.stats.max_life();
        if after == before {
            return Ok(());
        }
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
}

impl Simulation {
    /// Orders battle-start periodic buff sources in deterministic unit update
    /// order right before `S(0)`.
    pub(in crate::fight) fn sort_periodic_buff_sources(&mut self) {
        if self.buffs.periodic_sources.len() <= 1 {
            return;
        }
        let unit_rank: BTreeMap<u64, usize> = self
            .units_in_update_order()
            .into_iter()
            .enumerate()
            .map(|(rank, id)| (id, rank))
            .collect();
        self.buffs.periodic_sources.sort_by_key(|src| {
            (
                unit_rank
                    .get(&src.owner_unit_id)
                    .copied()
                    .unwrap_or(usize::MAX),
                src.owner_unit_id,
                src.trigger.source_id,
                src.trigger.declaration_index,
            )
        });
    }

    /// Returns whether `unit_id` currently has an active immunity blocking
    /// control-beam conversion.
    pub(in crate::fight) fn unit_ignores_control_beam(&self, unit_id: u64) -> bool {
        let Some(list) = self.buffs.immunities.get(&unit_id) else {
            return false;
        };
        let tech_disabled = self.is_tech_disabled(unit_id);
        list.iter()
            .any(|imm| imm.ignore_control_beam && (!imm.affected_by_emp() || !tech_disabled))
    }

    /// Returns whether `unit_id` currently has an active immunity blocking
    /// buff-applied move-speed impairments.
    pub(in crate::fight) fn unit_ignores_buff_slow(&self, unit_id: u64) -> bool {
        let Some(list) = self.buffs.immunities.get(&unit_id) else {
            return false;
        };
        let tech_disabled = self.is_tech_disabled(unit_id);
        list.iter()
            .any(|imm| imm.ignore_buff_slow && (!imm.affected_by_emp() || !tech_disabled))
    }

    /// Returns whether `unit_id` currently has an active `invincible` buff
    /// (such as photon coating / photon emission).
    pub(in crate::fight) fn unit_is_invincible(&self, unit_id: u64) -> bool {
        self.actors
            .get(&unit_id)
            .is_some_and(|actor| actor.buffs.iter().any(|b| b.invincible))
    }

    /// Checks whether an active `BuffImmunity` explicitly blocks `buff_id`
    /// (prior to any RNG probability draw).
    fn unit_explicitly_ignores_buff(
        &self,
        unit_id: u64,
        buff_id: u32,
        debuff: bool,
        disable_technology: bool,
        is_tower_loss: bool,
    ) -> bool {
        let Some(list) = self.buffs.immunities.get(&unit_id) else {
            return false;
        };
        let tech_disabled = self.is_tech_disabled(unit_id);
        list.iter().any(|imm| {
            if imm.affected_by_emp() && tech_disabled {
                return false;
            }
            (imm.ignore_tower_loss_buffs && is_tower_loss)
                || (imm.ignore_emp_buffs && disable_technology)
                || (imm.ignore_debuffs && debuff)
                || imm.ignore_buff_ids.contains(&buff_id)
        })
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
        if !alive && !buff.disable_technology {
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
            let roll = self
                .team_random
                .get_mut(&target_team)
                .ok_or_else(|| Error::new("buff target team random stream is absent"))?
                .next_between_inclusive(0, 999);
            let roll_rate = q32_div(i64::from(roll) << 32, 1000_i64 << 32);
            if roll_rate >= probability_q32 {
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
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            add_buff(&mut actor.buffs, row, source, team)
        };
        let mut post_emp_events = Vec::new();
        if added {
            if let Some(st) = row.stacking
                && matches!(
                    st.condition,
                    CompiledBuffStackCondition::DistanceMoved { .. }
                )
            {
                let pos = {
                    let actor = &self.actors[&actor_id];
                    (actor.x_q32, actor.z_q32)
                };
                self.buffs
                    .move_trackers
                    .entry(actor_id)
                    .or_insert(MoveDistanceTracker {
                        prev_pos: pos,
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
            if row.disable_technology {
                self.sync_unit_emp_state(actor_id, events, &mut post_emp_events)?;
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
            actor.refresh_life_data()?;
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
        let mut application = buff_applied(ObjectRef::new(ObjectKind::Unit, actor_id), &running);
        application.source = source;
        events.push(application);
        events.extend(post_emp_events);
        Ok(())
    }

    /// Synchronizes ref-counted `disable_recover` status for `actor_id` from
    /// its active buffs.
    fn sync_unit_recover_disabled(&mut self, actor_id: u64) {
        let disabled = self
            .actors
            .get(&actor_id)
            .is_some_and(|actor| actor.buffs.iter().any(|b| b.disable_recover));
        self.damage_rules.set_recover_disabled(actor_id, disabled);
    }

    /// Synchronizes global EMP (`disable_technology`) status for `actor_id`
    /// across every simulation subsystem whenever an EMP buff enters or leaves.
    #[allow(clippy::too_many_lines)]
    pub(in crate::fight) fn sync_unit_emp_state(
        &mut self,
        actor_id: u64,
        events: &mut Vec<Event>,
        post_events: &mut Vec<Event>,
    ) -> Result<()> {
        let was_disabled = self.is_tech_disabled(actor_id);
        let now_disabled = self
            .actors
            .get(&actor_id)
            .is_some_and(|actor| actor.buffs.iter().any(|b| b.disable_technology));
        if now_disabled == was_disabled {
            return Ok(());
        }
        let is_projectile_attacker = self
            .actors
            .get(&actor_id)
            .is_some_and(|actor| actor.skills.main.kind == super::SkillKind::Projectile);
        let prev_projectile_count = is_projectile_attacker
            .then(|| {
                self.attacker(FightActorRef::Unit(actor_id))
                    .map(|attacker| attacker.projectile_count())
            })
            .flatten();
        self.damage_rules.set_tech_disabled(actor_id, now_disabled);

        // 1. Clear self-applied buffs flagged `clear_on_emp` when disabling.
        if now_disabled {
            let self_ref = ObjectRef::new(ObjectKind::Unit, actor_id);
            let mut cleared = Vec::new();
            {
                let actor = self
                    .actors
                    .get_mut(&actor_id)
                    .expect("actor identity is stable");
                for index in (0..actor.buffs.len()).rev() {
                    let b = &actor.buffs[index];
                    if b.clear_on_emp && !b.disable_technology && b.source_actor == Some(self_ref) {
                        let removed = actor.buffs.remove(index);
                        actor.withdraw_buff(&removed);
                        cleared.push(removed.buff_id);
                    }
                }
            }
            for buff_id in cleared {
                events.push(buff_removed(
                    self_ref,
                    buff_id,
                    BuffRemovedReason::TechnologyDisabled,
                ));
            }
            self.sync_unit_recover_disabled(actor_id);
        }

        // 2. Suspend or restore non-emp_immune unit technology stat overlays.
        if now_disabled {
            let (unit_taken, skill_taken) = {
                let actor = self
                    .actors
                    .get_mut(&actor_id)
                    .expect("actor identity is stable");
                (
                    actor
                        .stats
                        .overlays
                        .channel(Channel::Unit)
                        .take_source(TECH_MODIFIER_SOURCE),
                    actor
                        .stats
                        .overlays
                        .channel(Channel::Skill)
                        .take_source(TECH_MODIFIER_SOURCE),
                )
            };
            if !unit_taken.is_empty() || !skill_taken.is_empty() {
                self.buffs
                    .suspended_tech_overlays
                    .insert(actor_id, (unit_taken, skill_taken));
            }
        } else if let Some((unit_saved, skill_saved)) =
            self.buffs.suspended_tech_overlays.remove(&actor_id)
        {
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            actor
                .stats
                .overlays
                .channel(Channel::Unit)
                .restore_entries(unit_saved);
            actor
                .stats
                .overlays
                .channel(Channel::Skill)
                .restore_entries(skill_saved);
        }

        // 3. Reconcile buff-slow overlays if a tech slow-immunity flipped, then
        //    recompute derived stats and proportional life immediately so
        //    downstream subsystems (such as squad-link stat refreshes) never
        //    observe an unscaled life > max_life after tech overlays drop.
        self.sync_buff_slow_overlays(actor_id);
        {
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            actor.refresh_life_data()?;
        }

        // 4. Notify L3 behaviors and shields (BehaviorSystem::set_tech_disabled
        //    also calls set_shield_tech_disabled).
        self.set_tech_disabled(actor_id, now_disabled)?;

        // 5. Notify proximity squad links, interceptors, periodic buff sources, and siege.
        if now_disabled {
            self.on_squad_link_tech_disabled(actor_id)?;
            self.on_interceptor_tech_disabled(actor_id);
            self.on_siege_tech_disabled(actor_id);
        } else {
            self.on_squad_link_tech_enabled(actor_id)?;
        }
        self.on_periodic_buff_sources_tech_disabled(actor_id, now_disabled);
        self.prune_move_tracker_if_unused(actor_id);

        // 6. Recompute derived stats (and proportional life) for any secondary
        //    overlay changes and refresh skill attack intervals to plain
        //    un-staggered durations without resetting elapsed attack clocks.
        {
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            actor.refresh_life_data()?;
        }
        if self.buffs.emp_tech_units.contains(&actor_id) {
            self.refresh_skill_attack_intervals_for_emp(actor_id);
        }
        let next_projectile_count = is_projectile_attacker
            .then(|| {
                self.attacker(FightActorRef::Unit(actor_id))
                    .map(|attacker| attacker.projectile_count())
            })
            .flatten();
        if prev_projectile_count != next_projectile_count {
            self.rebuild_projectile_bursts_for_count_change(actor_id, post_events)?;
        }
        Ok(())
    }

    /// Replaces every active projectile burst performer on `actor_id` (slot 0
    /// and any grouped siblings) when EMP changes `projectile_count` mid-burst,
    /// firing the rebuilt burst's initial shot without starting a new blow.
    fn rebuild_projectile_bursts_for_count_change(
        &mut self,
        actor_id: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if !self.actors.get(&actor_id).is_some_and(Actor::alive) {
            return Ok(());
        }
        let owner = FightActorRef::Unit(actor_id);
        let skill_ref = super::SkillRef::main(owner);
        if self.skill(skill_ref).kind != super::SkillKind::Projectile {
            return Ok(());
        }
        let step = self.step_now;
        let slot_count = self.skill(skill_ref).group_size().max(1);
        let standalone = self.skill(skill_ref).standalone();
        for slot in 0..slot_count {
            let slot_target = {
                let slot_skill = self.skill(skill_ref).group_skill(slot);
                if slot_skill.performer.done() {
                    continue;
                }
                slot_skill.attack_target().or_else(|| {
                    slot_skill.performer.pending().first().map(|pending| {
                        if pending.target_kind == ObjectKind::Building {
                            FightActorRef::Building(pending.target)
                        } else {
                            FightActorRef::Unit(pending.target)
                        }
                    })
                })
            };
            let Some(target) = slot_target else {
                continue;
            };
            if self.fight_actor(target).is_none() {
                continue;
            }
            if slot == 0 {
                self.skill_mut(skill_ref).performer.stop();
                self.start_projectile_burst(skill_ref, target, step, events)?;
                self.finish_attacking(skill_ref);
            } else {
                self.skill_mut(skill_ref).sibling_mut(slot).performer.stop();
                if standalone {
                    self.release_standalone_projectile(actor_id, slot, target, step, events)?;
                } else {
                    match target {
                        FightActorRef::Unit(target_id) => {
                            self.release_projectile(skill_ref, target_id, slot, slot, events)?;
                        }
                        FightActorRef::Building(building_id) => {
                            if let Some(radius) = self
                                .buildings
                                .iter()
                                .find(|b| b.building_id == building_id)
                                .map(super::building_radius)
                            {
                                let aimed = self.attack_position(owner, slot, target, 0, true)?;
                                self.release_projectile_to(
                                    skill_ref,
                                    ObjectKind::Building,
                                    building_id,
                                    aimed,
                                    radius,
                                    slot,
                                    slot,
                                    events,
                                )?;
                            }
                        }
                    }
                }
                self.finish_group_slot_attacking(skill_ref, slot);
            }
        }
        Ok(())
    }

    /// Reconciles `slow_entries` of every running buff on `actor_id` with its
    /// current `unit_ignores_buff_slow` state.
    fn sync_buff_slow_overlays(&mut self, actor_id: u64) {
        let ignores_slow = self.unit_ignores_buff_slow(actor_id);
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        for buff in &mut actor.buffs {
            if buff.slow_entries.is_empty() {
                continue;
            }
            if ignores_slow && buff.slow_applied {
                let channel = actor.stats.overlays.channel(Channel::Buff);
                for entry in &buff.slow_entries {
                    channel.remove(*entry);
                }
                buff.slow_applied = false;
            } else if !ignores_slow && !buff.slow_applied {
                let channel = actor.stats.overlays.channel(Channel::Buff);
                for entry in &buff.slow_entries {
                    channel.write(*entry);
                }
                buff.slow_applied = true;
            }
        }
    }

    /// Refreshes `current_attack_interval` on `actor_id`'s main skill (and
    /// grouped siblings) to the current plain un-staggered interval while
    /// preserving `attack_time_anchor` and already-fitted backswing steps.
    fn refresh_skill_attack_intervals_for_emp(&mut self, actor_id: u64) {
        let new_interval = {
            let actor = &self.actors[&actor_id];
            seconds_q32_to_steps(actor.stats.attack_interval_q32())
        };
        let update_slot = |skill: &mut super::Skill| {
            skill.current_attack_interval = new_interval;
            if skill.attack_time_anchor >= 0 {
                let next = skill
                    .attack_time_anchor
                    .saturating_add(i64::try_from(new_interval).unwrap_or(i64::MAX));
                skill.next_attack_step = u64::try_from(next.max(0)).unwrap_or(0);
            }
        };
        let main = &mut self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable")
            .skills
            .main;
        update_slot(main);
        for sibling in main.siblings_mut() {
            update_slot(sibling);
        }
    }

    /// Dispatches `on_hit` buff triggers owned by `attacker_id` onto `targets`,
    /// and spawns any hit-center buff terrain once per primary hit.
    pub(in crate::fight) fn dispatch_on_hit_buff_triggers(
        &mut self,
        attacker_id: u64,
        source_team: u32,
        targets: &[FightActorRef],
        center_q32: (i64, i64),
        is_primary: bool,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if self.buffs.hit_triggers.is_empty() {
            return Ok(());
        }
        let Some(triggers) = self.buffs.hit_triggers.get(&attacker_id).cloned() else {
            return Ok(());
        };
        let tech_disabled = self.is_tech_disabled(attacker_id);
        let source_ref = ObjectRef::new(ObjectKind::Unit, attacker_id);
        for trigger in triggers {
            if trigger.affected_by_emp() && tech_disabled {
                continue;
            }
            for &target in targets {
                let FightActorRef::Unit(target_id) = target else {
                    continue;
                };
                if !self.unit_matches_buff_filter(target_id, trigger.filter.as_ref()) {
                    continue;
                }
                self.try_apply_compiled_buff(
                    target_id,
                    Some(source_ref),
                    source_team,
                    &trigger.buff,
                    trigger.probability_q32,
                    events,
                )?;
            }
            if is_primary && let Some(terrain) = &trigger.spawn_terrain {
                self.spawn_buff_terrain(
                    source_ref,
                    source_team,
                    terrain.kind,
                    center_q32,
                    terrain.radius_q32,
                    terrain.life_time_q32,
                    terrain.buff.clone(),
                )?;
            }
        }
        Ok(())
    }

    /// Dispatches `on_be_hit` buff triggers owned by `defender_id` back onto
    /// `attacker_id` (immediately or queued onto `attacker_id`'s pending buff
    /// queue when `trigger.queued == true`).
    pub(in crate::fight) fn dispatch_on_be_hit_buff_triggers(
        &mut self,
        defender_id: u64,
        attacker_id: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if self.buffs.be_hit_triggers.is_empty() {
            return Ok(());
        }
        let Some(triggers) = self.buffs.be_hit_triggers.get(&defender_id).cloned() else {
            return Ok(());
        };
        if !self.actors.get(&attacker_id).is_some_and(Actor::alive) {
            return Ok(());
        }
        let defender_team = self.actors[&defender_id].placement.team;
        let tech_disabled = self.is_tech_disabled(defender_id);
        let source_ref = ObjectRef::new(ObjectKind::Unit, defender_id);
        for trigger in triggers {
            if trigger.affected_by_emp() && tech_disabled {
                continue;
            }
            if !self.unit_matches_buff_filter(attacker_id, trigger.filter.as_ref()) {
                continue;
            }
            if trigger.queued {
                self.buffs
                    .pending_unit_buffs
                    .entry(attacker_id)
                    .or_default()
                    .push(PendingUnitBuff {
                        source: Some(source_ref),
                        source_team: defender_team,
                        buff: trigger.buff,
                        probability_q32: trigger.probability_q32,
                    });
            } else {
                self.try_apply_compiled_buff(
                    attacker_id,
                    Some(source_ref),
                    defender_team,
                    &trigger.buff,
                    trigger.probability_q32,
                    events,
                )?;
            }
        }
        Ok(())
    }

    /// Pre-unit tick update for all battle-start and periodic aura buff sources.
    pub(in crate::fight) fn step_periodic_buff_sources(
        &mut self,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if self.buffs.periodic_sources.is_empty() || self.ending.stop_step.is_some() {
            return Ok(());
        }
        let count = self.buffs.periodic_sources.len();
        for idx in 0..count {
            let (owner_id, enabled) = {
                let src = &self.buffs.periodic_sources[idx];
                (src.owner_unit_id, src.enabled)
            };
            if !enabled || !self.actors.get(&owner_id).is_some_and(Actor::alive) {
                continue;
            }
            let action = {
                let src = &mut self.buffs.periodic_sources[idx];
                match &mut src.phase {
                    PeriodicSourcePhase::WaitingArrival | PeriodicSourcePhase::Done => None,
                    PeriodicSourcePhase::Immediate => {
                        src.phase = PeriodicSourcePhase::Done;
                        Some(false)
                    }
                    PeriodicSourcePhase::Delay { elapsed_q32 } => {
                        *elapsed_q32 = elapsed_q32.saturating_add(NATIVE_LOGIC_DELTA_Q32);
                        if fpoint_greater_or_equal(*elapsed_q32, src.trigger.delay_q32) {
                            src.phase = PeriodicSourcePhase::Done;
                            Some(false)
                        } else {
                            None
                        }
                    }
                    PeriodicSourcePhase::Starting => {
                        src.phase = PeriodicSourcePhase::Tracking {
                            frame: 0,
                            members: Vec::new(),
                        };
                        None
                    }
                    PeriodicSourcePhase::Tracking { frame, .. } => {
                        *frame = frame.saturating_add(1);
                        if *frame >= CONTINUOUS_AURA_WARMUP_FRAMES {
                            Some(true)
                        } else {
                            None
                        }
                    }
                    PeriodicSourcePhase::Interval { elapsed_q32 } => {
                        *elapsed_q32 = elapsed_q32.saturating_add(NATIVE_LOGIC_DELTA_Q32);
                        if fpoint_greater_or_equal(*elapsed_q32, src.trigger.interval_q32) {
                            *elapsed_q32 = 0;
                            Some(false)
                        } else {
                            None
                        }
                    }
                }
            };
            let Some(is_tracking) = action else {
                continue;
            };
            let trigger = self.buffs.periodic_sources[idx].trigger.clone();
            let owner_team = self.actors[&owner_id].placement.team;
            let source_ref = ObjectRef::new(ObjectKind::Unit, owner_id);
            let candidates = self.collect_periodic_buff_targets(owner_id, owner_team, &trigger);
            let targets = if is_tracking {
                let PeriodicSourcePhase::Tracking { members, .. } =
                    &mut self.buffs.periodic_sources[idx].phase
                else {
                    unreachable!("tracking action requires tracking phase");
                };
                let candidate_set: BTreeSet<u64> = candidates.iter().copied().collect();
                members.retain(|uid| candidate_set.contains(uid));
                for uid in candidates {
                    if !members.contains(&uid) {
                        members.push(uid);
                    }
                }
                members.clone()
            } else {
                candidates
            };
            for target_id in targets {
                self.try_apply_compiled_buff(
                    target_id,
                    Some(source_ref),
                    owner_team,
                    &trigger.buff,
                    trigger.probability_q32,
                    events,
                )?;
            }
        }
        Ok(())
    }

    fn collect_periodic_buff_targets(
        &self,
        owner_id: u64,
        owner_team: u32,
        trigger: &BoundBuffTrigger,
    ) -> Vec<u64> {
        if trigger.target == BuffTargetScope::SelfUnit {
            return if self.unit_matches_buff_filter(owner_id, trigger.filter.as_ref()) {
                vec![owner_id]
            } else {
                Vec::new()
            };
        }
        let Some(range_q32) = trigger.range_q32 else {
            return Vec::new();
        };
        let owner = &self.actors[&owner_id];
        let (ox, oz) = (owner.x_q32, owner.z_q32);
        let target_team = match trigger.target {
            BuffTargetScope::OtherAllies | BuffTargetScope::AlliesAndSelf => owner_team,
            BuffTargetScope::Enemies => owner_team ^ 1,
            BuffTargetScope::SelfUnit => unreachable!(),
        };
        // Query from the target side's spatial quadtree in deterministic order.
        let mut out = Vec::new();
        if let Some(tree) = self.target_quadtrees.get(&target_team) {
            let query_width = range_q32.saturating_mul(2).saturating_add(40_i64 << 32);
            tree.query_square_visit(ox, oz, query_width, &mut |candidate| {
                let FightActorRef::Unit(uid) = candidate else {
                    return;
                };
                if trigger.target == BuffTargetScope::OtherAllies && uid == owner_id {
                    return;
                }
                let Some(actor) = self.actors.get(&uid) else {
                    return;
                };
                if !actor.alive()
                    || actor.placement.team != target_team
                    || actor.visibility == Visibility::Hide
                    || (trigger.target == BuffTargetScope::Enemies
                        && actor.visibility == Visibility::Stealth)
                {
                    return;
                }
                if !self.unit_matches_buff_filter(uid, trigger.filter.as_ref()) {
                    return;
                }
                let mut dist = native_q32_magnitude(
                    actor.x_q32.saturating_sub(ox),
                    actor.z_q32.saturating_sub(oz),
                );
                if trigger.include_target_radius {
                    dist = dist
                        .saturating_sub(space_to_q32(actor.rules.collision_radius()))
                        .max(0);
                }
                if fpoint_less_or_equal(dist, range_q32) && !out.contains(&uid) {
                    out.push(uid);
                }
            });
        }
        out
    }

    fn unit_matches_buff_filter(
        &self,
        unit_id: u64,
        filter: Option<&mechcore_modpack::pack_rules::UnitFilter>,
    ) -> bool {
        let Some(filter) = filter else {
            return true;
        };
        if filter.is_empty() {
            return true;
        }
        let Some(actor) = self.actors.get(&unit_id) else {
            return false;
        };
        let mut category = actor.rules.category();
        category.ground = actor.domain == crate::rules::UnitDomain::Ground;
        filter.matches(&category)
    }

    /// Activates periodic/battle-start buff sources for an arriving flank
    /// traveller (only if still on its original team).
    pub(in crate::fight) fn on_buff_sources_unit_arrived(&mut self, unit_id: u64) {
        if self.buffs.periodic_sources.is_empty() {
            return;
        }
        let Some(team) = self
            .actors
            .get(&unit_id)
            .filter(|a| a.alive())
            .map(|a| a.placement.team)
        else {
            return;
        };
        let tech_disabled = self.is_tech_disabled(unit_id);
        for src in &mut self.buffs.periodic_sources {
            if src.owner_unit_id != unit_id
                || !matches!(src.phase, PeriodicSourcePhase::WaitingArrival)
            {
                continue;
            }
            if team != src.original_team {
                src.phase = PeriodicSourcePhase::Done;
                src.enabled = false;
                continue;
            }
            src.phase = initial_periodic_phase(&src.trigger);
            src.enabled = !src.trigger.affected_by_emp() || !tech_disabled;
        }
    }

    /// Disables periodic buff sources owned by `unit_id` and drops pending
    /// queued buffs targeting it on death.
    pub(in crate::fight) fn on_buff_unit_dead(&mut self, unit_id: u64) {
        self.buffs.pending_unit_buffs.remove(&unit_id);
        self.buffs.move_trackers.remove(&unit_id);
        for src in &mut self.buffs.periodic_sources {
            if src.owner_unit_id == unit_id {
                src.enabled = false;
                src.phase = PeriodicSourcePhase::Done;
            }
        }
    }

    /// Toggles EMP-affected periodic buff sources owned by `unit_id`.
    fn on_periodic_buff_sources_tech_disabled(&mut self, unit_id: u64, disabled: bool) {
        for src in &mut self.buffs.periodic_sources {
            if src.owner_unit_id != unit_id
                || !src.trigger.affected_by_emp()
                || matches!(
                    src.phase,
                    PeriodicSourcePhase::WaitingArrival | PeriodicSourcePhase::Done
                )
            {
                continue;
            }
            if disabled {
                src.enabled = false;
            } else {
                match &mut src.phase {
                    PeriodicSourcePhase::Delay { elapsed_q32 }
                    | PeriodicSourcePhase::Interval { elapsed_q32 } => {
                        *elapsed_q32 = 0;
                    }
                    _ => {}
                }
                src.enabled = true;
            }
        }
    }

    /// Removes `actor_id`'s movement-distance tracker once it no longer holds
    /// any active `distance_moved` stacking buff.
    fn prune_move_tracker_if_unused(&mut self, actor_id: u64) {
        if !self.buffs.move_trackers.contains_key(&actor_id) {
            return;
        }
        let still_needed = self.actors.get(&actor_id).is_some_and(|actor| {
            actor.buffs.iter().any(|b| {
                matches!(
                    b.stacking,
                    Some(st)
                        if matches!(
                            st.condition,
                            CompiledBuffStackCondition::DistanceMoved { .. }
                        )
                )
            })
        });
        if !still_needed {
            self.buffs.move_trackers.remove(&actor_id);
        }
    }

    /// Accumulates 2D displacement for units carrying a `distance_moved`
    /// stacking buff on each movement update preceding an RVO solve.
    pub(in crate::fight) fn record_unit_moved_distance(&mut self, actor_id: u64) {
        if self.buffs.move_trackers.is_empty() {
            return;
        }
        let tech_disabled = self.is_tech_disabled(actor_id);
        let Some(actor) = self.actors.get(&actor_id).filter(|a| a.alive()) else {
            return;
        };
        let active_distance_buff = actor.buffs.iter().any(|b| {
            matches!(
                b.stacking,
                Some(st)
                    if matches!(
                        st.condition,
                        CompiledBuffStackCondition::DistanceMoved { .. }
                    )
            ) && (!b.clear_on_emp || !tech_disabled)
        });
        let cur = (actor.x_q32, actor.z_q32);
        let Some(tracker) = self.buffs.move_trackers.get_mut(&actor_id) else {
            return;
        };
        if active_distance_buff {
            let dx = cur.0.saturating_sub(tracker.prev_pos.0);
            let dz = cur.1.saturating_sub(tracker.prev_pos.1);
            if dx != 0 || dz != 0 {
                let step_dist = native_q32_magnitude_3d(dx, 0, dz);
                if step_dist > 0 {
                    tracker.moved_q32 = tracker.moved_q32.saturating_add(step_dist);
                }
            }
        }
        tracker.prev_pos = cur;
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
        let (removed, removed_emp, removed_recover) = {
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            let mut removed = false;
            let mut removed_emp = false;
            let mut removed_recover = false;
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
                actor.withdraw_buff(&buff);
                removed_emp |= buff.disable_technology;
                removed_recover |= buff.disable_recover;
                removed = true;
            }
            (removed, removed_emp, removed_recover)
        };
        if removed_recover {
            self.sync_unit_recover_disabled(actor_id);
        }
        if removed_emp {
            let mut post_emp_events = Vec::new();
            self.sync_unit_emp_state(actor_id, events, &mut post_emp_events)?;
            events.extend(post_emp_events);
        }
        if removed {
            self.prune_move_tracker_if_unused(actor_id);
            self.actors
                .get_mut(&actor_id)
                .expect("actor identity is stable")
                .refresh_life_data()?;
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
        let (running, added, written) = add_buff(&mut buffed.buffs, row, None, team);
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
                let (has_buffs, had_emp, had_recover) = {
                    let actor = self
                        .actors
                        .get_mut(&actor_id)
                        .expect("actor identity is stable");
                    if actor.placement.team != team || !actor.alive() || actor.buffs.is_empty() {
                        continue;
                    }
                    let mut had_emp = false;
                    let mut had_recover = false;
                    while let Some(buff) = actor.buffs.pop() {
                        events.push(buff_removed(
                            ObjectRef::new(ObjectKind::Unit, actor_id),
                            buff.buff_id,
                            BuffRemovedReason::Cleared,
                        ));
                        actor.withdraw_buff(&buff);
                        had_emp |= buff.disable_technology;
                        had_recover |= buff.disable_recover;
                    }
                    (true, had_emp, had_recover)
                };
                if had_recover {
                    self.sync_unit_recover_disabled(actor_id);
                }
                if had_emp {
                    let mut post_emp_events = Vec::new();
                    self.sync_unit_emp_state(actor_id, events, &mut post_emp_events)?;
                    events.extend(post_emp_events);
                }
                if has_buffs {
                    self.actors
                        .get_mut(&actor_id)
                        .expect("actor identity is stable")
                        .refresh_life_data()?;
                }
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
            let mut ignored = Vec::new();
            let mut post_ignored = Vec::new();
            self.sync_unit_emp_state(actor_id, &mut ignored, &mut post_ignored)?;
        }
        self.actors
            .get_mut(&actor_id)
            .expect("actor identity is stable")
            .refresh_life_data()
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

            if !self.actors[&actor_id].alive() {
                break;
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
                {
                    let actor = self
                        .actors
                        .get_mut(&actor_id)
                        .expect("actor identity is stable");
                    actor.withdraw_buff(&buff);
                }
                if buff.disable_recover {
                    self.sync_unit_recover_disabled(actor_id);
                }
                if buff.disable_technology {
                    let mut post_emp_events = Vec::new();
                    self.sync_unit_emp_state(actor_id, events, &mut post_emp_events)?;
                    events.extend(post_emp_events);
                }
                self.prune_move_tracker_if_unused(actor_id);
                self.actors
                    .get_mut(&actor_id)
                    .expect("actor identity is stable")
                    .refresh_life_data()?;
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

    fn step_buff_stacking(
        &mut self,
        actor_id: u64,
        index: usize,
        stacking: CompiledBuffStacking,
        clear_on_emp: bool,
    ) -> Result<()> {
        if clear_on_emp && self.is_tech_disabled(actor_id) {
            return Ok(());
        }
        let current_stacks = self.actors[&actor_id].buffs[index].stacks;
        let new_stacks = match stacking.condition {
            CompiledBuffStackCondition::PeriodicStep => {
                current_stacks.saturating_add(1).min(stacking.max_stacks)
            }
            CompiledBuffStackCondition::DistanceMoved { param_q32 } => {
                let moved = self
                    .buffs
                    .move_trackers
                    .get(&actor_id)
                    .map_or(0, |t| t.moved_q32);
                let count = (q32_div(moved, param_q32) >> 32).max(0);
                u32::try_from(count)
                    .unwrap_or(u32::MAX)
                    .min(stacking.max_stacks)
            }
        };
        if new_stacks == current_stacks {
            return Ok(());
        }
        let ignores_slow = self.unit_ignores_buff_slow(actor_id);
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
        buff.entries = new_entries;
        buff.slow_entries = new_slow;
        buff.slow_applied = !ignores_slow && !buff.slow_entries.is_empty();
        actor.refresh_life_data()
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
            let amount = delta.saturating_neg();
            if amount <= 0 {
                return Ok(());
            }
            let target = FightActorRef::Unit(actor_id);
            let stroke = self.land(
                actor_id,
                Some((source_ref, source_team)),
                (amount, amount),
                false,
            )?;
            // Periodic buff DoT charges target `damage_taken` and triggers death
            // experience payout without crediting attacker damage/kill counters.
            self.count_hit(None, source_team, target, &stroke)?;
            self.turned_unit_fell(target, &stroke);
            if stroke.actual > 0 {
                self.trace_cause(target, source_ref, source_team, &stroke);
                events.push(event(
                    None,
                    source_ref,
                    Some(source_team),
                    Some(target.object_ref()),
                    EventPayload::Damage {
                        amount: i32::try_from(stroke.actual)
                            .map_err(|_| Error::new("buff dot damage exceeds i32"))?,
                        skill_slot: None,
                    },
                ));
            }
            if let Some(position) = stroke.death {
                self.record_ends(vec![(target, position)], events);
            }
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
    source_actor: Option<ObjectRef>,
    team: u32,
) -> (RunningBuff, bool, Vec<Entry>) {
    if let Some(running) = buffs.iter_mut().find(|running| same_buff(running, row)) {
        if running.additive {
            running.duration = running.duration.saturating_add(row.ticks);
        } else {
            running.elapsed = 0;
        }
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
        stacking: row.stacking,
        debuff: row.debuff,
        invincible: row.invincible,
        disable_technology: row.disable_technology,
        disable_recover: row.disable_recover,
        clear_on_emp: row.clear_on_emp,
        life_change_rate_q32: row.life_change_rate_q32,
        team,
        source_ref: source_actor,
        source_actor: source_actor
            .filter(|source| matches!(source.kind, ObjectKind::Unit | ObjectKind::Building)),
        template: row.template,
        entries: row.entries.clone(),
        slow_entries: row.slow_entries.clone(),
        slow_applied: false,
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

#[cfg(test)]
mod tests {
    use std::{path::Path, sync::OnceLock};

    use mechcore_mcfr::{MotionState, TerrainRemovedReason, TerrainType};
    use mechcore_modpack::{
        ModPack,
        pack_rules::{
            BuffDuration, BuffImmunityEffect, BuffSpec, BuffStackingSpec, BuffTargetScope,
            BuffTerrainSpec, BuffTriggerEffect, BuffTriggerKind, Effect, EquipmentSpec,
            ScalarOrByLevel, SiegeModeEffect, SquadLinkEffect, SquadLinkMode, StatModifiersEffect,
            TechSpec, TerrainKind,
        },
    };

    use super::*;
    use crate::{SimulationCatalog, layout::prepare};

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

    fn base_buff_spec(slug: &str, duration: f64) -> BuffSpec {
        BuffSpec {
            slug: slug.to_owned(),
            duration: BuffDuration::Seconds(duration),
            step_time: 0.0,
            debuff: false,
            invincible: false,
            disable_technology: false,
            disable_recover: false,
            clear_on_emp: false,
            exclude_units: Vec::new(),
            damage_rate: 0.0,
            amplify_damage_rate: 0.0,
            max_life_rate: 0.0,
            life_change_rate: 0.0,
            current_life_rate: 0.0,
            move_speed_rate: 0.0,
            move_speed_value: 0.0,
            attack_range_value: 0.0,
            attack_range_rate: 0.0,
            extra_attack_range_rate: 0.0,
            stacking: None,
            on_death_summon: None,
        }
    }

    fn emp_buff_spec(slug: &str, duration: f64, move_speed_rate: f64) -> BuffSpec {
        BuffSpec {
            debuff: true,
            disable_technology: true,
            move_speed_rate,
            ..base_buff_spec(slug, duration)
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn emp_sweep_suspends_tech_overlays_reconciles_slow_once_and_preserves_equipment() {
        let mut pack = reference_pack().clone();
        let rules = std::sync::Arc::make_mut(&mut pack.rules);
        let guardian = rules.units.get_mut("guardian").unwrap();
        guardian.technologies.insert(
            "tech_boost".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![
                    Effect::StatModifiers(StatModifiersEffect {
                        damage_rate: Some(ScalarOrByLevel::Scalar(0.5)),
                        ..StatModifiersEffect::default()
                    }),
                    Effect::BuffImmunity(BuffImmunityEffect {
                        ignore_buff_slow: true,
                        ..BuffImmunityEffect::default()
                    }),
                    Effect::BuffTrigger(BuffTriggerEffect {
                        trigger: BuffTriggerKind::OnBattleStart,
                        target: BuffTargetScope::SelfUnit,
                        filter: None,
                        probability: 1.0,
                        range: None,
                        include_target_radius: false,
                        delay: 0.0,
                        interval: 0.0,
                        continuous: false,
                        queued: false,
                        buff: BuffSpec {
                            attack_range_value: 10.0,
                            clear_on_emp: true,
                            ..base_buff_spec("self_emp_clearable", 10.0)
                        },
                        spawn_terrain: None,
                    }),
                ],
            },
        );
        rules.equipments.insert(
            "equip_damage".to_owned(),
            EquipmentSpec {
                card: None,
                filter: None,
                deferred: false,
                effects: vec![Effect::StatModifiers(StatModifiersEffect {
                    damage_rate: Some(ScalarOrByLevel::Scalar(0.2)),
                    ..StatModifiersEffect::default()
                })],
            },
        );
        // Register the test EMP buff slug via a tech on the red unit.
        rules
            .units
            .get_mut("guardian")
            .unwrap()
            .technologies
            .insert(
                "tech_emp".to_owned(),
                TechSpec {
                    supply: 100,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![Effect::BuffTrigger(BuffTriggerEffect {
                        trigger: BuffTriggerKind::OnHit,
                        target: BuffTargetScope::Enemies,
                        filter: None,
                        probability: 1.0,
                        range: None,
                        include_target_radius: false,
                        delay: 0.0,
                        interval: 0.0,
                        continuous: false,
                        queued: false,
                        buff: emp_buff_spec("test_emp_slow", 1.0, -0.4),
                        spawn_terrain: None,
                    })],
                },
            );
        let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [tech_boost]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}, equipments: [equip_damage]}]
red:
  techs: {guardian: [tech_emp]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}, equipments: [equip_damage]}]
";
        let mut sim = build_sim(&catalog, yaml);
        let blue_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        let red_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 1)
            .unwrap()
            .placement
            .unit_id;

        // Tick 1: OnBattleStart applies self_emp_clearable to blue_id.
        let mut events = Vec::new();
        sim.step_periodic_buff_sources(&mut events).unwrap();
        assert_eq!(sim.actors[&blue_id].buffs.len(), 1);

        let base_speed = sim.actors[&blue_id].stats.move_speed_q32();
        let boosted_dmg = sim.actors[&blue_id]
            .stats
            .attack_damage_against(crate::rules::UnitDomain::Ground);
        let equip_only_dmg = sim.actors[&red_id]
            .stats
            .attack_damage_against(crate::rules::UnitDomain::Ground);
        assert!(boosted_dmg > equip_only_dmg);

        // Apply EMP slow buff from red_id onto blue_id.
        // Tech slow-immunity is disabled by EMP, so slow applies EXACTLY ONCE (-40%).
        let emp_compiled = CompiledBuff::compile(
            &emp_buff_spec("test_emp_slow", 0.1, -0.4),
            &catalog.document,
        )
        .unwrap();
        events.clear();
        assert!(
            sim.try_apply_compiled_buff(
                blue_id,
                Some(ObjectRef::new(ObjectKind::Unit, red_id)),
                1,
                &emp_compiled,
                Q32_ONE,
                &mut events,
            )
            .unwrap()
        );
        // Self-applied clear_on_emp buff must be cleared, leaving only the EMP buff.
        assert_eq!(sim.actors[&blue_id].buffs.len(), 1);
        assert!(events.iter().any(|e| matches!(
            e.payload,
            EventPayload::BuffRemoved {
                reason: BuffRemovedReason::TechnologyDisabled,
                ..
            }
        )));
        // Tech damage suspended while equipment damage remains active.
        assert_eq!(
            sim.actors[&blue_id]
                .stats
                .attack_damage_against(crate::rules::UnitDomain::Ground),
            equip_only_dmg
        );
        // Move speed reduced by 40% once (not double-applied to 0.36x).
        let expected_slowed = crate::fight::math::q32_raw_mul(
            base_speed,
            Q32_ONE.saturating_add(emp_compiled.move_speed_rate_q32),
        );
        let actual_slowed = sim.actors[&blue_id].stats.move_speed_q32();
        assert_eq!(
            actual_slowed, expected_slowed,
            "expected exact single 40% slow ({expected_slowed}), got {actual_slowed}"
        );

        // Expire EMP buff (0.1s = 2 ticks): tech overlays & slow immunity restore cleanly.
        for _ in 0..2 {
            sim.update_buffs(blue_id, &mut events).unwrap();
        }
        assert_eq!(sim.actors[&blue_id].buffs.len(), 0);
        assert_eq!(
            sim.actors[&blue_id]
                .stats
                .attack_damage_against(crate::rules::UnitDomain::Ground),
            boosted_dmg
        );
        assert_eq!(sim.actors[&blue_id].stats.move_speed_q32(), base_speed);

        // A unit with ONLY equipment (no EMP-affected tech) must NOT have its staggered
        // current_attack_interval overwritten when EMP hits it.
        let yaml_eq_only = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}, equipments: [equip_damage]}]
red:
  techs: {guardian: [tech_emp]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
        let mut sim_eq = build_sim(&catalog, yaml_eq_only);
        let eq_unit = sim_eq
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        sim_eq
            .actors
            .get_mut(&eq_unit)
            .unwrap()
            .skills
            .main
            .current_attack_interval = 77;
        events.clear();
        sim_eq
            .try_apply_compiled_buff(eq_unit, None, 1, &emp_compiled, Q32_ONE, &mut events)
            .unwrap();
        assert_eq!(
            sim_eq.actors[&eq_unit].skills.main.current_attack_interval,
            77
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn buff_immunity_skips_rng_while_invincible_consumes_rng_before_rejecting_debuff() {
        let mut pack = reference_pack().clone();
        let rules = std::sync::Arc::make_mut(&mut pack.rules);
        rules.equipments.insert(
            "eq_immune_debuffs".to_owned(),
            EquipmentSpec {
                card: None,
                filter: None,
                deferred: false,
                effects: vec![Effect::BuffImmunity(BuffImmunityEffect {
                    ignore_debuffs: true,
                    ..BuffImmunityEffect::default()
                })],
            },
        );
        rules.equipments.insert(
            "eq_invincible".to_owned(),
            EquipmentSpec {
                card: None,
                filter: None,
                deferred: false,
                effects: vec![Effect::BuffTrigger(BuffTriggerEffect {
                    trigger: BuffTriggerKind::OnBattleStart,
                    target: BuffTargetScope::SelfUnit,
                    filter: None,
                    probability: 1.0,
                    range: None,
                    include_target_radius: false,
                    delay: 0.0,
                    interval: 0.0,
                    continuous: false,
                    queued: false,
                    buff: BuffSpec {
                        invincible: true,
                        ..base_buff_spec("test_invincible", 10.0)
                    },
                    spawn_terrain: None,
                })],
            },
        );
        rules
            .units
            .get_mut("guardian")
            .unwrap()
            .technologies
            .insert(
                "tech_dot".to_owned(),
                TechSpec {
                    supply: 100,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![Effect::BuffTrigger(BuffTriggerEffect {
                        trigger: BuffTriggerKind::OnHit,
                        target: BuffTargetScope::Enemies,
                        filter: None,
                        probability: 0.5,
                        range: None,
                        include_target_radius: false,
                        delay: 0.0,
                        interval: 0.0,
                        continuous: false,
                        queued: false,
                        buff: BuffSpec {
                            step_time: 0.5,
                            debuff: true,
                            life_change_rate: -0.02,
                            ..base_buff_spec("test_burn", 2.0)
                        },
                        spawn_terrain: None,
                    })],
                },
            );
        let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
        let dot_spec = BuffSpec {
            step_time: 0.5,
            debuff: true,
            life_change_rate: -0.02,
            ..base_buff_spec("test_burn", 2.0)
        };
        let dot_compiled = CompiledBuff::compile(&dot_spec, &catalog.document).unwrap();
        let half_prob = Q32_ONE / 2;

        // 1. Explicit BuffImmunity must reject WITHOUT drawing from team_random.
        let yaml_imm = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}, equipments: [eq_immune_debuffs]}]
red:
  techs: {guardian: [tech_dot]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
        let mut sim_imm = build_sim(&catalog, yaml_imm);
        let blue_imm = sim_imm
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        let mut before_rng = sim_imm.team_random[&0];
        let mut events = Vec::new();
        assert!(
            !sim_imm
                .try_apply_compiled_buff(blue_imm, None, 1, &dot_compiled, half_prob, &mut events)
                .unwrap()
        );
        assert_eq!(
            sim_imm
                .team_random
                .get_mut(&0)
                .unwrap()
                .next_between_inclusive(0, 999),
            before_rng.next_between_inclusive(0, 999),
            "explicit BuffImmunity must not advance target team_random"
        );

        // 2. Invincible buff must reject debuffs AFTER consuming target team_random.
        let yaml_inv = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}, equipments: [eq_invincible]}]
red:
  techs: {guardian: [tech_dot]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
        let mut sim_inv = build_sim(&catalog, yaml_inv);
        let blue_inv = sim_inv
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        sim_inv.step_periodic_buff_sources(&mut events).unwrap();
        assert!(sim_inv.unit_is_invincible(blue_inv));
        let mut expected_rng = sim_inv.team_random[&0];
        let _consumed_roll = expected_rng.next_between_inclusive(0, 999);
        assert!(
            !sim_inv
                .try_apply_compiled_buff(blue_inv, None, 1, &dot_compiled, half_prob, &mut events)
                .unwrap()
        );
        assert_eq!(
            sim_inv
                .team_random
                .get_mut(&0)
                .unwrap()
                .next_between_inclusive(0, 999),
            expected_rng.next_between_inclusive(0, 999),
            "invincible must consume one team_random draw before rejecting a debuff"
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn queued_be_hit_trigger_and_distance_moved_stacking_behave_deterministically() {
        let mut pack = reference_pack().clone();
        let rules = std::sync::Arc::make_mut(&mut pack.rules);
        let guardian = rules.units.get_mut("guardian").unwrap();
        guardian.technologies.insert(
            "tech_roll_stack".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![Effect::BuffTrigger(BuffTriggerEffect {
                    trigger: BuffTriggerKind::OnBattleStart,
                    target: BuffTargetScope::SelfUnit,
                    filter: None,
                    probability: 1.0,
                    range: None,
                    include_target_radius: false,
                    delay: 0.0,
                    interval: 0.0,
                    continuous: false,
                    queued: false,
                    buff: BuffSpec {
                        step_time: 0.1,
                        attack_range_value: 2.0,
                        stacking: Some(BuffStackingSpec {
                            condition: Some("distance_moved".to_owned()),
                            condition_param: Some(5.0),
                            max_stacks: Some(3),
                            reset_condition: None,
                        }),
                        ..base_buff_spec("roll_range", 100.0)
                    },
                    spawn_terrain: None,
                })],
            },
        );
        guardian.technologies.insert(
            "tech_retaliate".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![Effect::BuffTrigger(BuffTriggerEffect {
                    trigger: BuffTriggerKind::OnBeHit,
                    target: BuffTargetScope::Enemies,
                    filter: None,
                    probability: 1.0,
                    range: None,
                    include_target_radius: false,
                    delay: 0.0,
                    interval: 0.0,
                    continuous: false,
                    queued: true,
                    buff: emp_buff_spec("queued_emp", 1.0, -0.2),
                    spawn_terrain: None,
                })],
            },
        );
        let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [tech_roll_stack]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
red:
  techs: {guardian: [tech_retaliate]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
        let mut sim = build_sim(&catalog, yaml);
        let blue_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        let red_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 1)
            .unwrap()
            .placement
            .unit_id;
        let mut events = Vec::new();
        sim.step_periodic_buff_sources(&mut events).unwrap();
        let base_range = sim.actors[&blue_id]
            .stats
            .attack_range_against(crate::rules::UnitDomain::Ground);

        // Simulate 11 metres of displacement (2 full 5m stacks) and step 2 ticks (0.1s).
        sim.actors.get_mut(&blue_id).unwrap().z_q32 += 11_i64 << 32;
        sim.record_unit_moved_distance(blue_id);
        for _ in 0..2 {
            sim.update_buffs(blue_id, &mut events).unwrap();
        }
        assert_eq!(sim.actors[&blue_id].buffs[0].stacks, 2);
        assert_eq!(
            sim.actors[&blue_id]
                .stats
                .attack_range_against(crate::rules::UnitDomain::Ground),
            base_range + 4_000
        );

        // Additional 20m displacement caps at max_stacks == 3.
        sim.actors.get_mut(&blue_id).unwrap().z_q32 += 20_i64 << 32;
        sim.record_unit_moved_distance(blue_id);
        for _ in 0..2 {
            sim.update_buffs(blue_id, &mut events).unwrap();
        }
        assert_eq!(sim.actors[&blue_id].buffs[0].stacks, 3);
        assert_eq!(
            sim.actors[&blue_id]
                .stats
                .attack_range_against(crate::rules::UnitDomain::Ground),
            base_range + 6_000
        );

        // Queued OnBeHit enqueues onto blue_id without applying immediately; flushes on update_buffs with elapsed == 0.
        sim.dispatch_on_be_hit_buff_triggers(red_id, blue_id, &mut events)
            .unwrap();
        assert_eq!(sim.actors[&blue_id].buffs.len(), 1);
        sim.update_buffs(blue_id, &mut events).unwrap();
        assert_eq!(sim.actors[&blue_id].buffs.len(), 2);
        assert_eq!(sim.actors[&blue_id].buffs[1].elapsed, 0);
    }

    #[test]
    fn siege_mode_entrench_idle_exit_unpacking_and_emp_exit() {
        let mut pack = reference_pack().clone();
        let rules = std::sync::Arc::make_mut(&mut pack.rules);
        rules
            .units
            .get_mut("guardian")
            .unwrap()
            .technologies
            .insert(
                "tech_siege".to_owned(),
                TechSpec {
                    supply: 100,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![Effect::SiegeMode(SiegeModeEffect {
                        max_life_rate: 0.5,
                        attack_interval_rate: -0.2,
                        attack_range_add: 30.0,
                        duration: 0.15,
                        animation_delay: 0.1,
                    })],
                },
            );
        let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [tech_siege]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -150}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -150}}]
";
        let mut sim = build_sim(&catalog, yaml);
        let blue_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        let base_life = sim.actors[&blue_id].rules.max_life;
        assert_eq!(sim.actors[&blue_id].stats.max_life(), base_life * 3 / 2);
        assert_eq!(sim.actors[&blue_id].motion.state, MotionState::Stopped);
        assert_eq!(sim.siege.siege_elapsed(blue_id), Some(0));

        // 3 idle ticks reach duration 0.15s; 4th check exits Entrenched -> Unpacking.
        for _ in 0..3 {
            sim.step_all_siege_entrenched().unwrap();
        }
        assert!(sim.siege.siege_elapsed(blue_id).is_some());
        sim.step_all_siege_entrenched().unwrap();
        assert_eq!(sim.siege.siege_elapsed(blue_id), None);
        assert_eq!(sim.actors[&blue_id].stats.max_life(), base_life);
        assert_eq!(sim.actors[&blue_id].motion.state, MotionState::Stopped);

        // 2 ticks (0.1s) of unpacking release MotionState::Stopped -> Idle.
        sim.step_siege_unpacking();
        assert_eq!(sim.actors[&blue_id].motion.state, MotionState::Stopped);
        sim.step_siege_unpacking();
        assert_eq!(sim.actors[&blue_id].motion.state, MotionState::Idle);

        // EMP disable forces immediate exit on next entrenched step.
        let mut sim_emp = build_sim(&catalog, yaml);
        let blue_emp = sim_emp
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        sim_emp.on_siege_tech_disabled(blue_emp);
        sim_emp.step_all_siege_entrenched().unwrap();
        assert_eq!(sim_emp.siege.siege_elapsed(blue_emp), None);
        assert_eq!(sim_emp.actors[&blue_emp].stats.max_life(), base_life);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn terrain_system_applies_at_center_and_emits_created_time_and_round_expired() {
        let mut pack = reference_pack().clone();
        let rules = std::sync::Arc::make_mut(&mut pack.rules);
        rules
            .units
            .get_mut("guardian")
            .unwrap()
            .technologies
            .insert(
                "tech_acid".to_owned(),
                TechSpec {
                    supply: 100,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![Effect::BuffTrigger(BuffTriggerEffect {
                        trigger: BuffTriggerKind::OnHit,
                        target: BuffTargetScope::Enemies,
                        filter: None,
                        probability: 1.0,
                        range: None,
                        include_target_radius: false,
                        delay: 0.0,
                        interval: 0.0,
                        continuous: false,
                        queued: false,
                        buff: BuffSpec {
                            debuff: true,
                            amplify_damage_rate: 2.5,
                            ..base_buff_spec("acid_debuff", 1.0)
                        },
                        spawn_terrain: Some(BuffTerrainSpec {
                            kind: TerrainKind::Acid,
                            radius: 15.0,
                            life_time: 0.15,
                            buff: BuffSpec {
                                debuff: true,
                                amplify_damage_rate: 2.5,
                                ..base_buff_spec("acid_debuff", 1.0)
                            },
                        }),
                    })],
                },
            );
        let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [tech_acid]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
        let mut sim = build_sim(&catalog, yaml);
        let blue_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        let red_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 1)
            .unwrap()
            .placement
            .unit_id;
        let red_pos = (sim.actors[&red_id].x_q32, sim.actors[&red_id].z_q32);
        let acid_buff = CompiledBuff::compile(
            &BuffSpec {
                debuff: true,
                amplify_damage_rate: 2.5,
                ..base_buff_spec("acid_debuff", 1.0)
            },
            &catalog.document,
        )
        .unwrap();

        // Spawn directly on top of red_id (center_dist == 0 < unit_radius).
        let tid1 = sim
            .spawn_buff_terrain(
                ObjectRef::new(ObjectKind::Unit, blue_id),
                0,
                TerrainKind::Acid,
                red_pos,
                15_i64 << 32,
                crate::fight::NATIVE_LOGIC_DELTA_Q32 * 3,
                acid_buff.clone(),
            )
            .unwrap();
        let mut events = Vec::new();
        sim.flush_terrain_events(&mut events);
        assert!(events.iter().any(|e| matches!(
            e.payload,
            EventPayload::TerrainCreated {
                terrain_type: TerrainType::Acid,
                ..
            }
        )));

        // Tick 1 applies acid buff to unit standing directly at terrain center.
        events.clear();
        sim.step_terrains(&mut events).unwrap();
        assert_eq!(sim.actors[&red_id].buffs.len(), 1);
        assert_eq!(sim.terrains.snapshots().len(), 1);

        // Tick 2 still active; tick 3 expires with TimeExpired.
        sim.step_terrains(&mut events).unwrap();
        assert_eq!(sim.terrains.snapshots().len(), 1);
        sim.step_terrains(&mut events).unwrap();
        assert_eq!(sim.terrains.snapshots().len(), 0);
        assert!(events.iter().any(|e| {
            e.subject == Some(ObjectRef::new(ObjectKind::Terrain, tid1))
                && matches!(
                    e.payload,
                    EventPayload::TerrainRemoved {
                        reason: TerrainRemovedReason::TimeExpired,
                        ..
                    }
                )
        }));

        // Fight-end cleanup removes remaining terrains with RoundExpired.
        let tid2 = sim
            .spawn_buff_terrain(
                ObjectRef::new(ObjectKind::Unit, blue_id),
                0,
                TerrainKind::Acid,
                red_pos,
                15_i64 << 32,
                10_i64 << 32,
                acid_buff,
            )
            .unwrap();
        events.clear();
        sim.clear_terrains_as_the_fight_ends(&mut events);
        assert!(events.iter().any(|e| {
            e.subject == Some(ObjectRef::new(ObjectKind::Terrain, tid2))
                && matches!(
                    e.payload,
                    EventPayload::TerrainRemoved {
                        reason: TerrainRemovedReason::RoundExpired,
                        ..
                    }
                )
        }));
    }

    #[test]
    fn overlapping_emp_buffs_refresh_stats_when_shorter_expires() {
        let mut pack = reference_pack().clone();
        let rules = std::sync::Arc::make_mut(&mut pack.rules);
        let guardian = rules.units.get_mut("guardian").unwrap();
        guardian.technologies.insert(
            "emp_short".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![Effect::BuffTrigger(BuffTriggerEffect {
                    trigger: BuffTriggerKind::OnHit,
                    target: BuffTargetScope::Enemies,
                    filter: None,
                    probability: 1.0,
                    range: None,
                    include_target_radius: false,
                    delay: 0.0,
                    interval: 0.0,
                    continuous: false,
                    queued: false,
                    buff: emp_buff_spec("emp_short_slow", 0.1, -0.4),
                    spawn_terrain: None,
                })],
            },
        );
        guardian.technologies.insert(
            "emp_long".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![Effect::BuffTrigger(BuffTriggerEffect {
                    trigger: BuffTriggerKind::OnHit,
                    target: BuffTargetScope::Enemies,
                    filter: None,
                    probability: 1.0,
                    range: None,
                    include_target_radius: false,
                    delay: 0.0,
                    interval: 0.0,
                    continuous: false,
                    queued: false,
                    buff: emp_buff_spec("emp_long_slow", 0.5, -0.1),
                    spawn_terrain: None,
                })],
            },
        );
        let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
red:
  techs: {guardian: [emp_short, emp_long]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
        let mut sim = build_sim(&catalog, yaml);
        let blue_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        let base_speed = sim.actors[&blue_id].stats.move_speed_q32();
        let short_emp = CompiledBuff::compile(
            &emp_buff_spec("emp_short_slow", 0.1, -0.4),
            &catalog.document,
        )
        .unwrap();
        let long_emp = CompiledBuff::compile(
            &emp_buff_spec("emp_long_slow", 0.5, -0.1),
            &catalog.document,
        )
        .unwrap();
        let mut events = Vec::new();
        sim.try_apply_compiled_buff(blue_id, None, 1, &short_emp, Q32_ONE, &mut events)
            .unwrap();
        sim.try_apply_compiled_buff(blue_id, None, 1, &long_emp, Q32_ONE, &mut events)
            .unwrap();
        let both_slowed = sim.actors[&blue_id].stats.move_speed_q32();

        // After 2 ticks (0.1s), short EMP expires while long EMP remains active.
        for _ in 0..2 {
            sim.update_buffs(blue_id, &mut events).unwrap();
        }
        assert!(sim.is_tech_disabled(blue_id));
        assert_eq!(sim.actors[&blue_id].buffs.len(), 1);
        let only_long = crate::fight::math::q32_raw_mul(
            base_speed,
            Q32_ONE.saturating_add(long_emp.move_speed_rate_q32),
        );
        assert!(sim.actors[&blue_id].stats.move_speed_q32() > both_slowed);
        assert_eq!(sim.actors[&blue_id].stats.move_speed_q32(), only_long);
    }

    #[test]
    fn emp_with_squad_link_scales_current_life_proportionally_without_exceeding_max_life() {
        use mechcore_modpack::pack_rules::{SquadLinkEffect, SquadLinkMode};

        let mut pack = reference_pack().clone();
        let rules = std::sync::Arc::make_mut(&mut pack.rules);
        let guardian = rules.units.get_mut("guardian").unwrap();
        guardian.technologies.insert(
            "tech_life_and_link".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![
                    Effect::StatModifiers(StatModifiersEffect {
                        max_life_rate: Some(ScalarOrByLevel::Scalar(0.5)),
                        ..StatModifiersEffect::default()
                    }),
                    Effect::SquadLink(SquadLinkEffect {
                        link_distance: 60.0,
                        max_group_size: Some(2),
                        mode: SquadLinkMode::ScaleDamage {
                            damage_rate_per_link: 0.5,
                        },
                    }),
                ],
            },
        );
        guardian.technologies.insert(
            "tech_emp".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![Effect::BuffTrigger(BuffTriggerEffect {
                    trigger: BuffTriggerKind::OnHit,
                    target: BuffTargetScope::Enemies,
                    filter: None,
                    probability: 1.0,
                    range: None,
                    include_target_radius: false,
                    delay: 0.0,
                    interval: 0.0,
                    continuous: false,
                    queued: false,
                    buff: emp_buff_spec("emp_link_test", 1.0, 0.0),
                    spawn_terrain: None,
                })],
            },
        );
        let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [tech_life_and_link]}
  units:
  - {name: guardian, index: 0, position: {x: 0, y: -50}}
  - {name: guardian, index: 1, position: {x: 40, y: -50}}
red:
  techs: {guardian: [tech_emp]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
        let mut sim = build_sim(&catalog, yaml);
        let blue_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        let base_life = sim.actors[&blue_id].rules.max_life;
        assert_eq!(sim.actors[&blue_id].stats.max_life(), base_life * 3 / 2);
        assert_eq!(sim.actors[&blue_id].life, base_life * 3 / 2);

        let emp =
            CompiledBuff::compile(&emp_buff_spec("emp_link_test", 1.0, 0.0), &catalog.document)
                .unwrap();
        let mut events = Vec::new();
        sim.try_apply_compiled_buff(blue_id, None, 1, &emp, Q32_ONE, &mut events)
            .unwrap();
        assert_eq!(sim.actors[&blue_id].stats.max_life(), base_life);
        assert_eq!(
            sim.actors[&blue_id].life, base_life,
            "current life must scale down proportionally with max_life under EMP + squad_link"
        );
    }

    #[test]
    fn emp_forced_siege_exit_cannot_be_cancelled_by_same_tick_attack() {
        let mut pack = reference_pack().clone();
        let rules = std::sync::Arc::make_mut(&mut pack.rules);
        let guardian = rules.units.get_mut("guardian").unwrap();
        guardian.technologies.insert(
            "tech_siege".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![Effect::SiegeMode(SiegeModeEffect {
                    max_life_rate: 0.5,
                    attack_interval_rate: -0.2,
                    attack_range_add: 30.0,
                    duration: 7.0,
                    animation_delay: 0.1,
                })],
            },
        );
        let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [tech_siege]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
        let mut sim = build_sim(&catalog, yaml);
        let blue_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        let base_life = sim.actors[&blue_id].rules.max_life;

        // EMP forces siege exit, then the unit releases a blow on the same tick before post-deployment.
        sim.on_siege_tech_disabled(blue_id);
        sim.on_siege_unit_attacked(blue_id);
        sim.step_all_siege_entrenched().unwrap();
        assert_eq!(
            sim.siege.siege_elapsed(blue_id),
            None,
            "same-tick attack must not cancel EMP-forced siege withdrawal"
        );
        assert_eq!(sim.actors[&blue_id].stats.max_life(), base_life);
    }

    #[test]
    fn distance_moved_stacking_tracks_non_self_buff_recipients() {
        let mut pack = reference_pack().clone();
        let rules = std::sync::Arc::make_mut(&mut pack.rules);
        let guardian = rules.units.get_mut("guardian").unwrap();
        guardian.technologies.insert(
            "tech_enemy_roll_debuff".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![Effect::BuffTrigger(BuffTriggerEffect {
                    trigger: BuffTriggerKind::OnHit,
                    target: BuffTargetScope::Enemies,
                    filter: None,
                    probability: 1.0,
                    range: None,
                    include_target_radius: false,
                    delay: 0.0,
                    interval: 0.0,
                    continuous: false,
                    queued: false,
                    buff: BuffSpec {
                        step_time: 0.1,
                        debuff: true,
                        attack_range_value: -2.0,
                        stacking: Some(BuffStackingSpec {
                            condition: Some("distance_moved".to_owned()),
                            condition_param: Some(5.0),
                            max_stacks: Some(4),
                            reset_condition: None,
                        }),
                        ..base_buff_spec("enemy_roll_debuff", 0.25)
                    },
                    spawn_terrain: None,
                })],
            },
        );
        let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
red:
  techs: {guardian: [tech_enemy_roll_debuff]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
        let mut sim = build_sim(&catalog, yaml);
        let blue_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        let red_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 1)
            .unwrap()
            .placement
            .unit_id;
        let base_range = sim.actors[&blue_id]
            .stats
            .attack_range_against(crate::rules::UnitDomain::Ground);
        let mut events = Vec::new();
        sim.dispatch_on_hit_buff_triggers(
            red_id,
            1,
            &[FightActorRef::Unit(blue_id)],
            (0, 0),
            true,
            &mut events,
        )
        .unwrap();
        assert_eq!(sim.actors[&blue_id].buffs.len(), 1);
        assert!(sim.buffs.move_trackers.contains_key(&blue_id));

        // Move the non-owner recipient 11m and tick 0.1s (2 ticks) -> 2 stacks (-4m range).
        sim.actors.get_mut(&blue_id).unwrap().z_q32 += 11_i64 << 32;
        sim.record_unit_moved_distance(blue_id);
        for _ in 0..2 {
            sim.update_buffs(blue_id, &mut events).unwrap();
        }
        assert_eq!(sim.actors[&blue_id].buffs[0].stacks, 2);
        assert_eq!(
            sim.actors[&blue_id]
                .stats
                .attack_range_against(crate::rules::UnitDomain::Ground),
            base_range - 4_000
        );

        // Expire the buff (remaining 3 ticks -> 5 total) and verify tracker is pruned.
        for _ in 0..3 {
            sim.update_buffs(blue_id, &mut events).unwrap();
        }
        assert_eq!(sim.actors[&blue_id].buffs.len(), 0);
        assert!(!sim.buffs.move_trackers.contains_key(&blue_id));
    }

    #[test]
    fn tower_loss_debuff_bypasses_invincible_while_normal_debuffs_do_not() {
        let pack = reference_pack().clone();
        let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
        let mut sim = build_sim(&catalog, yaml);
        let blue_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        let mut events = Vec::new();
        // Apply an invincible buff.
        let mut inv = BuffRow::from_spec(
            crate::rules::BuffSpec {
                id: 9001,
                divide: 0,
                additive: false,
            },
            100,
            Vec::new(),
        );
        inv.invincible = true;
        sim.write_buff(blue_id, None, 0, &inv, &mut events).unwrap();
        assert!(sim.unit_is_invincible(blue_id));

        // Normal debuff is blocked by invincible.
        let mut normal_debuff = BuffRow::from_spec(
            crate::rules::BuffSpec {
                id: 9002,
                divide: 0,
                additive: false,
            },
            40,
            Vec::new(),
        );
        normal_debuff.debuff = true;
        sim.write_buff(blue_id, None, 1, &normal_debuff, &mut events)
            .unwrap();
        assert!(
            sim.actors[&blue_id].buffs.iter().all(|b| b.buff_id != 9002),
            "normal debuff must be blocked while invincible"
        );

        // Tower-loss debuff bypasses invincible.
        let mut tower_debuff = BuffRow::from_spec(
            crate::rules::BuffSpec {
                id: 2,
                divide: 0,
                additive: false,
            },
            100,
            Vec::new(),
        );
        tower_debuff.debuff = true;
        tower_debuff.is_tower_loss = true;
        sim.write_buff(blue_id, None, 0, &tower_debuff, &mut events)
            .unwrap();
        assert!(
            sim.actors[&blue_id].buffs.iter().any(|b| b.buff_id == 2),
            "tower-loss debuff must bypass invincible"
        );
    }

    #[test]
    fn emp_expiry_immediately_relinks_squad_links_on_same_tick() {
        let mut pack = reference_pack().clone();
        let rules = std::sync::Arc::make_mut(&mut pack.rules);
        let guardian = rules.units.get_mut("guardian").unwrap();
        guardian.technologies.insert(
            "tech_scale_link".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![Effect::SquadLink(SquadLinkEffect {
                    link_distance: 80.0,
                    max_group_size: Some(4),
                    mode: SquadLinkMode::ScaleDamage {
                        damage_rate_per_link: 0.8,
                    },
                })],
            },
        );
        guardian.technologies.insert(
            "tech_emp".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![Effect::BuffTrigger(BuffTriggerEffect {
                    trigger: BuffTriggerKind::OnHit,
                    target: BuffTargetScope::Enemies,
                    filter: None,
                    probability: 1.0,
                    range: None,
                    include_target_radius: false,
                    delay: 0.0,
                    interval: 0.0,
                    continuous: false,
                    queued: false,
                    buff: emp_buff_spec("emp_relink_test", 0.1, 0.0),
                    spawn_terrain: None,
                })],
            },
        );
        let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [tech_scale_link]}
  units:
  - {name: guardian, index: 0, position: {x: 0, y: -50}}
  - {name: guardian, index: 1, position: {x: 40, y: -50}}
red:
  techs: {guardian: [tech_emp]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
        let mut sim = build_sim(&catalog, yaml);
        let blues: Vec<u64> = sim
            .actors
            .values()
            .filter(|a| a.placement.team == 0)
            .map(|a| a.placement.unit_id)
            .collect();
        let linked_dmg = sim.actors[&blues[0]]
            .stats
            .attack_damage_against(crate::rules::UnitDomain::Ground);
        let emp = CompiledBuff::compile(
            &emp_buff_spec("emp_relink_test", 0.1, 0.0),
            &catalog.document,
        )
        .unwrap();
        let mut events = Vec::new();
        for &id in &blues {
            sim.try_apply_compiled_buff(id, None, 1, &emp, Q32_ONE, &mut events)
                .unwrap();
        }
        let unlinked_dmg = sim.actors[&blues[0]]
            .stats
            .attack_damage_against(crate::rules::UnitDomain::Ground);
        assert!(unlinked_dmg < linked_dmg);

        // Expire EMP on both guardians in the same tick (`0.1s` = 2 ticks).
        for _ in 0..2 {
            for &id in &blues {
                sim.update_buffs(id, &mut events).unwrap();
            }
        }
        assert_eq!(
            sim.actors[&blues[0]]
                .stats
                .attack_damage_against(crate::rules::UnitDomain::Ground),
            linked_dmg,
            "squad link must relink immediately on the tick EMP expires"
        );
    }
}
