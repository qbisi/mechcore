//! Authoritative skill slot metadata and per-tick attack-cycle, skill-state,
//! target, sweep-stroke, and preemptive-span tracking.

use std::collections::{BTreeMap, HashSet};

use mechcore_document::CompiledCatalog;
use mechcore_frame::{
    AttackPhase, EnabledSkill, ObjectRef, SkillMachineState, SkillState,
    annotations::{SkillSlotRoleTag, SweepAnnotation, UnitSkillBinding},
};
use mechcore_modpack::pack_rules::AttackTiming;
use mechcore_modpack::skills::{SkillDelivery, SkillSlotRole, SlotScheduling, WeaponLayout};
use serde::Serialize;

/// Whether a skill slot belongs to the unit's main skill or an extra slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillRole {
    Main,
    Extra,
}

/// Physical delivery kind of a skill slot, derived directly from [`SkillDelivery`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillDeliveryKind {
    Projectile,
    Instant,
    Laser,
    ControlBeam,
    Sweep,
    GateProduction,
}

impl From<&SkillDelivery> for SkillDeliveryKind {
    fn from(delivery: &SkillDelivery) -> Self {
        match delivery {
            SkillDelivery::Projectile { .. } => Self::Projectile,
            SkillDelivery::Instant => Self::Instant,
            SkillDelivery::Laser => Self::Laser,
            SkillDelivery::ControlBeam { .. } => Self::ControlBeam,
            SkillDelivery::Sweep { .. } => Self::Sweep,
            SkillDelivery::GateProduction { .. } => Self::GateProduction,
        }
    }
}

/// Cross-slot macro scheduling discriminant projected from [`SlotScheduling`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotSchedulingKind {
    Primary,
    Independent,
    JoinGroup,
    TransientPreemptive,
    FsmControlled,
}

impl From<&SlotScheduling> for SlotSchedulingKind {
    fn from(scheduling: &SlotScheduling) -> Self {
        match scheduling {
            SlotScheduling::Primary => Self::Primary,
            SlotScheduling::Independent => Self::Independent,
            SlotScheduling::JoinGroup => Self::JoinGroup,
            SlotScheduling::TransientPreemptive => Self::TransientPreemptive,
            SlotScheduling::FsmControlled => Self::FsmControlled,
        }
    }
}

/// Static attack timing milestones from the build catalog, in milliseconds
/// (`prepare`, `attack_point`, `backswing`, and `cooling`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SkillTiming {
    pub prepare_ms: u32,
    pub attack_point_ms: u32,
    pub backswing_ms: u32,
    pub cooling_ms: u32,
}

impl From<&AttackTiming> for SkillTiming {
    fn from(timing: &AttackTiming) -> Self {
        Self {
            prepare_ms: seconds_to_ms(timing.prepare),
            attack_point_ms: seconds_to_ms(timing.attack_point),
            backswing_ms: seconds_to_ms(timing.backswing),
            cooling_ms: seconds_to_ms(timing.cooling),
        }
    }
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "catalog attack timings are non-negative durations well within u32 ms"
)]
fn seconds_to_ms(seconds: f64) -> u32 {
    (seconds.max(0.0) * 1_000.0).round() as u32
}

/// Authoritative runtime geometry of one sweep attack stroke.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct SweepStroke {
    /// Sweep strip start point `[x, z]` in centimetres.
    pub start: [i64; 2],
    /// Sweep strip end point `[x, z]` in centimetres.
    pub end: [i64; 2],
    /// Strip width in centimetres.
    pub width: i64,
    /// Nominal visual sweep duration in logic ticks.
    pub duration_ticks: u32,
    /// Whether the sweep targets airborne units.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub targets_air: bool,
    /// Whether the sweep passes through blocking energy shields.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub crosses_shields: bool,
}

impl From<&SweepAnnotation> for SweepStroke {
    fn from(ann: &SweepAnnotation) -> Self {
        Self {
            start: ann.start,
            end: ann.end,
            width: ann.width,
            duration_ticks: ann.duration_ticks,
            targets_air: ann.targets_air,
            crosses_shields: ann.crosses_shields,
        }
    }
}

/// Static authoritative metadata for one unit runtime skill subslot, enriched
/// from simulation's [`UnitSkillBinding`] and static `UnitSpec.skill_slots`.
#[allow(
    clippy::struct_excessive_bools,
    reason = "serialized skill slot metadata carries independent capability flags"
)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SkillSlotMeta {
    pub slot: u16,
    pub slot_id: String,
    pub subslot_index: u16,
    pub skill_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tech_key: Option<String>,
    pub role: SkillRole,
    pub delivery_kind: SkillDeliveryKind,
    pub scheduling: SlotSchedulingKind,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub self_destruct: bool,
    pub melee: bool,
    pub weapon_layout: WeaponLayout,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fusillade: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub emp_immune: bool,
    pub weapon_indices: Vec<i32>,
    pub timing: SkillTiming,
}

/// One attack cycle extracted directly from `EnabledSkill` transitions,
/// same-tick release/damage events, and authoritative [`SweepAnnotation`]s.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AttackCycle {
    pub slot: u16,
    /// Monotonic per-slot cycle index across the fight.
    pub sequence: u32,
    pub start_tick: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub impact_tick: Option<u32>,
    /// Last tick observed in `AttackPhase::Attacking` for multi-tick attacking
    /// cycles (such as sweeps or sustained bursts); omitted for single-tick impacts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attacking_end_tick: Option<u32>,
    pub end_tick: u32,
    pub interval_ticks: u32,
    /// Per-attack-state counter from `EnabledSkill.attack_count` (resets on re-entry).
    pub attack_index: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<ObjectRef>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub cancelled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sweep: Option<SweepStroke>,
}

/// Non-idle skill slot status (including `Disabled` when `enabled == None`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillSlotStatus {
    Disabled,
    Prepare,
    Attack,
    Cooling,
    Reloading,
    Lock,
}

/// One contiguous inclusive `[from, to]` non-idle status span on a skill slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct SkillStateSpan {
    pub slot: u16,
    pub status: SkillSlotStatus,
    pub from: u32,
    pub to: u32,
}

/// One contiguous inclusive `[from, to]` non-empty target span on a skill slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct SkillTargetSpan {
    pub slot: u16,
    pub from: u32,
    pub to: u32,
    pub target: ObjectRef,
}

/// Active window of a permanent preemptive skill (such as a melee mode or
/// charge stance), opened authoritatively by [`mechcore_frame::annotations::PreemptionAnnotation`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PreemptiveSpan {
    pub slot: u16,
    pub skill_key: String,
    /// Tick when the permanent preemptive skill activated.
    pub from: u32,
    /// Last tick the preemptive state remained active in this alive span.
    pub to: u32,
    /// Authoritative transition duration in logic ticks (`0` for instant takeover).
    pub duration_ticks: u32,
    /// First tick on or after `from` when the preemptive slot was unlocked (`state != Lock`);
    /// `None` if the unit died or combat ended before the transition completed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ready_tick: Option<u32>,
}

/// Collects every catalog `BuffDataKind::Buff` ID whose `disable_technology`
/// flag is `true` (used to project `Unit.tech_disabled` intervals).
#[must_use]
pub(crate) fn collect_emp_buff_ids(catalog: &CompiledCatalog) -> HashSet<u32> {
    catalog.emp_buff_ids().iter().copied().collect()
}

/// Enriches simulation's authoritative [`UnitSkillBinding`] with static catalog
/// delivery, scheduling, topology, and timing metadata from `UnitSpec.skill_slots`.
///
/// # Errors
///
/// Returns an invalid-stream error when `binding.slots` does not declare
/// contiguous ascending flat slot indices (`0..n`) or contains duplicate
/// `(slot_id, subslot_index)` identities.
pub(crate) fn build_skill_slot_metas(
    catalog: &CompiledCatalog,
    unit_kind: &str,
    binding: &UnitSkillBinding,
) -> mechcore_frame::Result<Vec<SkillSlotMeta>> {
    validate_skill_binding(binding)?;
    let unit_spec = catalog.rules.units.get(unit_kind);
    let main_skill = unit_spec.and_then(|u| {
        u.skill_slots
            .values()
            .find(|s| s.role() == SkillSlotRole::Main)
            .and_then(|s| s.skill.as_ref())
    });

    Ok(binding
        .slots
        .iter()
        .map(|slot| {
            let role = match slot.role {
                SkillSlotRoleTag::Main => SkillRole::Main,
                SkillSlotRoleTag::Extra => SkillRole::Extra,
            };
            let slot_spec = unit_spec.and_then(|u| u.skill_slots.get(&slot.slot_id));
            let skill = slot_spec.and_then(|s| s.skill.as_ref()).or(main_skill);
            let tech_key = if role == SkillRole::Main {
                None
            } else {
                slot_spec
                    .and_then(|s| s.unlock.tech_slug())
                    .map(ToOwned::to_owned)
            };
            let skill_key = if role == SkillRole::Main {
                "main".to_owned()
            } else if let Some(ref key) = tech_key {
                key.clone()
            } else {
                slot.slot_id.clone()
            };
            let scheduling = slot_spec.map_or(
                if role == SkillRole::Main {
                    SlotSchedulingKind::Primary
                } else {
                    SlotSchedulingKind::Independent
                },
                |s| SlotSchedulingKind::from(&s.scheduling),
            );
            let (weapon_layout, fusillade) = slot_spec.map_or((WeaponLayout::Single, false), |s| {
                (s.topology.layout, s.topology.fusillade.unwrap_or(false))
            });
            let (delivery_kind, self_destruct, melee, timing) = skill.map_or(
                (
                    SkillDeliveryKind::Instant,
                    false,
                    false,
                    SkillTiming::default(),
                ),
                |sk| {
                    (
                        SkillDeliveryKind::from(&sk.delivery),
                        sk.is_self_destruct(),
                        sk.melee,
                        SkillTiming::from(&sk.timing),
                    )
                },
            );
            SkillSlotMeta {
                slot: slot.slot,
                slot_id: slot.slot_id.clone(),
                subslot_index: slot.subslot_index,
                skill_key,
                tech_key,
                role,
                delivery_kind,
                scheduling,
                self_destruct,
                melee,
                weapon_layout,
                fusillade,
                emp_immune: slot.emp_immune,
                weapon_indices: slot.weapon_indices.clone(),
                timing,
            }
        })
        .collect())
}

/// Validates that an authoritative [`UnitSkillBinding`] uses strictly
/// contiguous ascending flat slot indices (`0..n`) and unique
/// `(slot_id, subslot_index)` identities.
pub(crate) fn validate_skill_binding(binding: &UnitSkillBinding) -> mechcore_frame::Result<()> {
    let mut seen_identities = HashSet::with_capacity(binding.slots.len());
    for (idx, slot) in binding.slots.iter().enumerate() {
        let expected = u16::try_from(idx).map_err(|_| {
            mechcore_frame::Error::invalid(format!(
                "unit {} skill binding exceeds u16 slot count",
                binding.unit_id
            ))
        })?;
        if slot.slot != expected {
            return Err(mechcore_frame::Error::invalid(format!(
                "unit {} skill binding has non-contiguous or out-of-order slot {} at index {expected}",
                binding.unit_id, slot.slot
            )));
        }
        if !seen_identities.insert((slot.slot_id.as_str(), slot.subslot_index)) {
            return Err(mechcore_frame::Error::invalid(format!(
                "unit {} skill binding contains duplicate slot identity ({:?}, {})",
                binding.unit_id, slot.slot_id, slot.subslot_index
            )));
        }
    }
    Ok(())
}

/// Ensures `skills` covers every `skill_slot` actually observed in `TickFrame`
/// (defensive fallback if a synthetic test feeds frames without `unit_skills`).
pub(crate) fn ensure_observed_slots(
    skills: &mut Vec<SkillSlotMeta>,
    observed_skills: &[SkillState],
) {
    for state in observed_skills {
        while skills.len() <= usize::from(state.skill_slot) {
            let slot = u16::try_from(skills.len()).unwrap_or(u16::MAX);
            let slot_id = if slot == 0 {
                "main".to_owned()
            } else {
                format!("extra_{slot}")
            };
            skills.push(SkillSlotMeta {
                slot,
                slot_id: slot_id.clone(),
                subslot_index: 0,
                skill_key: slot_id,
                tech_key: None,
                role: if slot == 0 {
                    SkillRole::Main
                } else {
                    SkillRole::Extra
                },
                delivery_kind: SkillDeliveryKind::Instant,
                scheduling: if slot == 0 {
                    SlotSchedulingKind::Primary
                } else {
                    SlotSchedulingKind::Independent
                },
                self_destruct: false,
                melee: false,
                weapon_layout: WeaponLayout::Single,
                fusillade: false,
                emp_immune: false,
                weapon_indices: Vec::new(),
                timing: SkillTiming::default(),
            });
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CycleStatus {
    Active,
    SuspendedByDisable,
    Completed,
}

#[derive(Clone, Copy, Debug)]
struct OpenCycle {
    slot: u16,
    sequence: u32,
    start_tick: u32,
    impact_tick: Option<u32>,
    first_attacking_tick: Option<u32>,
    last_attacking_tick: Option<u32>,
    end_tick: u32,
    last_seen_tick: u32,
    interval_ticks: u32,
    attack_index: u32,
    target: Option<ObjectRef>,
    sweep: Option<SweepStroke>,
    baseline_perform: i32,
    saw_before_or_attacking: bool,
    status: CycleStatus,
}

#[derive(Clone, Copy, Debug)]
struct PrevSlotSample {
    tick: u32,
    state: SkillMachineState,
    attack_phase: Option<AttackPhase>,
    attack_time: i32,
    attack_count: i32,
    perform_count: i32,
}

pub(crate) struct SkillTrackerOutput {
    pub attack_cycles: Vec<AttackCycle>,
    pub skill_states: Vec<SkillStateSpan>,
    pub skill_targets: Vec<SkillTargetSpan>,
    pub skill_lock_targets: Vec<SkillTargetSpan>,
    pub preemptive: Vec<PreemptiveSpan>,
}

/// Per-unit incremental extractor converting per-tick `SkillState` slices,
/// same-tick impact events, and authoritative [`SweepAnnotation`] /
/// [`mechcore_frame::annotations::PreemptionAnnotation`] facts into
/// [`AttackCycle`], [`SkillStateSpan`], [`SkillTargetSpan`], and [`PreemptiveSpan`].
#[derive(Debug, Default)]
pub(crate) struct UnitSkillTracker {
    prev: BTreeMap<u16, PrevSlotSample>,
    next_sequence: BTreeMap<u16, u32>,
    open_cycles: BTreeMap<u16, OpenCycle>,
    open_states: BTreeMap<u16, SkillStateSpan>,
    open_targets: BTreeMap<u16, SkillTargetSpan>,
    open_lock_targets: BTreeMap<u16, SkillTargetSpan>,
    open_preemptive: BTreeMap<u16, PreemptiveSpan>,
    pub(crate) attack_cycles: Vec<AttackCycle>,
    pub(crate) skill_states: Vec<SkillStateSpan>,
    pub(crate) skill_targets: Vec<SkillTargetSpan>,
    pub(crate) skill_lock_targets: Vec<SkillTargetSpan>,
    pub(crate) preemptive: Vec<PreemptiveSpan>,
}

impl UnitSkillTracker {
    /// Remaps all open and closed flat slot indices when deferred slot
    /// activation renumbers a unit's flat skill slots.
    pub(crate) fn remap_slots(&mut self, remap: &std::collections::HashMap<u16, u16>) {
        if remap.is_empty() {
            return;
        }
        let map_slot = |slot: u16| remap.get(&slot).copied().unwrap_or(slot);
        self.prev = std::mem::take(&mut self.prev)
            .into_iter()
            .map(|(slot, sample)| (map_slot(slot), sample))
            .collect();
        self.next_sequence = std::mem::take(&mut self.next_sequence)
            .into_iter()
            .map(|(slot, seq)| (map_slot(slot), seq))
            .collect();
        self.open_cycles = std::mem::take(&mut self.open_cycles)
            .into_iter()
            .map(|(slot, mut cycle)| {
                let new_slot = map_slot(slot);
                cycle.slot = new_slot;
                (new_slot, cycle)
            })
            .collect();
        self.open_states = std::mem::take(&mut self.open_states)
            .into_iter()
            .map(|(slot, mut span)| {
                let new_slot = map_slot(slot);
                span.slot = new_slot;
                (new_slot, span)
            })
            .collect();
        self.open_targets = std::mem::take(&mut self.open_targets)
            .into_iter()
            .map(|(slot, mut span)| {
                let new_slot = map_slot(slot);
                span.slot = new_slot;
                (new_slot, span)
            })
            .collect();
        self.open_lock_targets = std::mem::take(&mut self.open_lock_targets)
            .into_iter()
            .map(|(slot, mut span)| {
                let new_slot = map_slot(slot);
                span.slot = new_slot;
                (new_slot, span)
            })
            .collect();
        self.open_preemptive = std::mem::take(&mut self.open_preemptive)
            .into_iter()
            .map(|(slot, mut span)| {
                let new_slot = map_slot(slot);
                span.slot = new_slot;
                (new_slot, span)
            })
            .collect();
        for cycle in &mut self.attack_cycles {
            cycle.slot = map_slot(cycle.slot);
        }
        for span in &mut self.skill_states {
            span.slot = map_slot(span.slot);
        }
        for span in &mut self.skill_targets {
            span.slot = map_slot(span.slot);
        }
        for span in &mut self.skill_lock_targets {
            span.slot = map_slot(span.slot);
        }
        for span in &mut self.preemptive {
            span.slot = map_slot(span.slot);
        }
    }

    /// Processes one tick of `LiveUnitState.skills`.
    pub(crate) fn on_tick(&mut self, tick: u32, skills: &[SkillState]) {
        let mut seen = HashSet::with_capacity(skills.len());
        for state in skills {
            seen.insert(state.skill_slot);
            self.on_slot_tick(tick, state.skill_slot, state.enabled.as_ref());
        }
        let missing: Vec<u16> = self
            .prev
            .keys()
            .copied()
            .filter(|slot| !seen.contains(slot))
            .collect();
        for slot in missing {
            self.close_slot(slot);
        }
        self.advance_preemptive(tick, skills);
    }

    /// Attaches an authoritative [`SweepStroke`] emitted on `tick` to the
    /// active, same-tick-closed, or same-tick-interrupted attack cycle on `slot`.
    pub(crate) fn on_sweep(&mut self, tick: u32, slot: u16, stroke: SweepStroke) {
        if let Some(cycle) = self.open_cycles.get_mut(&slot) {
            if cycle.sweep.is_none() {
                cycle.sweep = Some(stroke);
            }
            return;
        }
        if let Some(last) = self
            .attack_cycles
            .iter_mut()
            .rev()
            .find(|c| c.slot == slot && c.start_tick <= tick && tick <= c.end_tick)
            && last.sweep.is_none()
        {
            last.sweep = Some(stroke);
            return;
        }
        if let Some(last) = self.attack_cycles.iter_mut().rev().find(|c| {
            c.slot == slot && c.start_tick <= tick && c.end_tick + 1 == tick && c.cancelled
        }) && last.sweep.is_none()
        {
            last.sweep = Some(stroke);
            last.end_tick = tick;
            if last.impact_tick.is_none() {
                last.impact_tick = Some(tick);
            }
        }
    }

    /// Opens an authoritative [`PreemptiveSpan`] emitted on `tick` for `slot`.
    pub(crate) fn on_preemption(
        &mut self,
        tick: u32,
        slot: u16,
        skill_key: String,
        duration_ticks: u32,
        skills: &[SkillState],
    ) {
        if let Some(prev) = self.open_preemptive.remove(&slot) {
            self.preemptive.push(prev);
        }
        let unlocked = slot_is_unlocked(skills, slot);
        self.open_preemptive.insert(
            slot,
            PreemptiveSpan {
                slot,
                skill_key,
                from: tick,
                to: tick,
                duration_ticks,
                ready_tick: unlocked.then_some(tick),
            },
        );
    }

    /// Records a same-tick `ProjectileReleased` or direct `Damage` impact for
    /// `slot`, anchoring `impact_tick` on the open cycle.
    pub(crate) fn on_impact(&mut self, tick: u32, slot: u16) {
        if let Some(cycle) = self.open_cycles.get_mut(&slot) {
            if cycle.impact_tick.is_none() {
                cycle.impact_tick = Some(tick);
            }
            cycle.end_tick = cycle.end_tick.max(tick);
            if cycle.status == CycleStatus::SuspendedByDisable {
                cycle.status = CycleStatus::Completed;
                let finished = self.open_cycles.remove(&slot).expect("just mutated");
                self.push_cycle(finished, false);
            }
            return;
        }
        if let Some(last) = self
            .attack_cycles
            .iter_mut()
            .rev()
            .find(|c| c.slot == slot && c.start_tick <= tick && tick <= c.end_tick)
            && last.impact_tick.is_none()
        {
            last.impact_tick = Some(tick);
        }
    }

    /// Closes all currently open cycles/states when the unit leaves the live
    /// snapshot (death, rebirth entry, or gap).
    pub(crate) fn close_all(&mut self) {
        let slots: Vec<u16> = self
            .open_cycles
            .keys()
            .chain(self.open_states.keys())
            .chain(self.open_targets.keys())
            .chain(self.open_lock_targets.keys())
            .chain(self.prev.keys())
            .copied()
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        for slot in slots {
            self.close_slot(slot);
        }
        for (_, span) in std::mem::take(&mut self.open_preemptive) {
            self.preemptive.push(span);
        }
    }

    /// Finalizes and canonically sorts all extracted spans and cycles.
    pub(crate) fn finish(mut self) -> SkillTrackerOutput {
        self.close_all();
        self.attack_cycles
            .sort_by_key(|c| (c.start_tick, c.slot, c.sequence));
        self.skill_states.sort_by_key(|s| (s.slot, s.from));
        self.skill_targets.sort_by_key(|t| (t.slot, t.from));
        self.skill_lock_targets.sort_by_key(|t| (t.slot, t.from));
        self.preemptive.sort_by_key(|p| (p.from, p.slot));
        SkillTrackerOutput {
            attack_cycles: self.attack_cycles,
            skill_states: self.skill_states,
            skill_targets: self.skill_targets,
            skill_lock_targets: self.skill_lock_targets,
            preemptive: self.preemptive,
        }
    }

    fn advance_preemptive(&mut self, tick: u32, skills: &[SkillState]) {
        for (&slot, span) in &mut self.open_preemptive {
            if span.to + 1 == tick {
                span.to = tick;
                if span.ready_tick.is_none() && slot_is_unlocked(skills, slot) {
                    span.ready_tick = Some(tick);
                }
            }
        }
    }

    fn on_slot_tick(&mut self, tick: u32, slot: u16, enabled: Option<&EnabledSkill>) {
        let status = match enabled {
            None => Some(SkillSlotStatus::Disabled),
            Some(e) => match e.state {
                SkillMachineState::Idle => None,
                SkillMachineState::Prepare => Some(SkillSlotStatus::Prepare),
                SkillMachineState::Attack => Some(SkillSlotStatus::Attack),
                SkillMachineState::Cooling => Some(SkillSlotStatus::Cooling),
                SkillMachineState::Reloading => Some(SkillSlotStatus::Reloading),
                SkillMachineState::Lock => Some(SkillSlotStatus::Lock),
            },
        };
        self.update_state_span(tick, slot, status);
        Self::update_target_map(
            &mut self.open_targets,
            &mut self.skill_targets,
            tick,
            slot,
            enabled.and_then(|e| e.attack_target),
        );
        Self::update_target_map(
            &mut self.open_lock_targets,
            &mut self.skill_lock_targets,
            tick,
            slot,
            enabled.and_then(|e| e.lock_target),
        );

        let Some(enabled) = enabled else {
            if let Some(cycle) = self.open_cycles.get_mut(&slot) {
                if cycle.status != CycleStatus::Completed && cycle.last_seen_tick + 1 == tick {
                    cycle.status = CycleStatus::SuspendedByDisable;
                    cycle.last_seen_tick = tick;
                } else {
                    self.close_open_cycle(slot, true);
                }
            }
            self.prev.remove(&slot);
            return;
        };

        let prev = self.prev.get(&slot).copied();
        let contiguous = prev.is_some_and(|p| p.tick + 1 == tick);
        let resuming_from_disable = self.open_cycles.get(&slot).is_some_and(|c| {
            c.status == CycleStatus::SuspendedByDisable && c.last_seen_tick + 1 == tick
        });
        if !contiguous && !resuming_from_disable {
            self.close_open_cycle(slot, true);
        }

        if enabled.state == SkillMachineState::Attack && enabled.attack_count >= 0 {
            if resuming_from_disable && let Some(cycle) = self.open_cycles.get_mut(&slot) {
                cycle.status = CycleStatus::Active;
                cycle.last_seen_tick = tick;
                self.continue_attack_cycle(tick, slot, enabled, None);
            } else {
                self.advance_attack_cycle(tick, slot, enabled, prev.filter(|_| contiguous));
            }
        } else {
            self.close_open_cycle(slot, true);
        }

        self.prev.insert(
            slot,
            PrevSlotSample {
                tick,
                state: enabled.state,
                attack_phase: enabled.attack_phase,
                attack_time: enabled.attack_time,
                attack_count: enabled.attack_count,
                perform_count: enabled.perform_count,
            },
        );
    }

    fn advance_attack_cycle(
        &mut self,
        tick: u32,
        slot: u16,
        enabled: &EnabledSkill,
        prev: Option<PrevSlotSample>,
    ) {
        let is_new_cycle = match prev {
            None => true,
            Some(p) => {
                p.state != SkillMachineState::Attack
                    || p.attack_count < 0
                    || enabled.attack_count != p.attack_count
                    || enabled.perform_count < p.perform_count
                    || (enabled.attack_time == 0 && p.attack_time > 0)
            }
        };
        if is_new_cycle {
            self.start_attack_cycle(tick, slot, enabled, prev);
        } else {
            self.continue_attack_cycle(tick, slot, enabled, prev);
        }
    }

    fn start_attack_cycle(
        &mut self,
        tick: u32,
        slot: u16,
        enabled: &EnabledSkill,
        prev: Option<PrevSlotSample>,
    ) {
        self.close_open_cycle(slot, false);
        let baseline_perform = prev
            .filter(|p| p.state == SkillMachineState::Attack && p.attack_count >= 0)
            .map_or(0, |p| {
                if enabled.perform_count < p.perform_count {
                    0
                } else {
                    p.perform_count
                }
            });
        let completed_immediately =
            enabled.perform_count > baseline_perform && enabled.attack_phase.is_none();
        let in_attacking = enabled.attack_phase == Some(AttackPhase::Attacking);
        let released = in_attacking || completed_immediately;
        let seq_entry = self.next_sequence.entry(slot).or_insert(0);
        let sequence = *seq_entry;
        *seq_entry = sequence.saturating_add(1);
        let cycle = OpenCycle {
            slot,
            sequence,
            start_tick: tick,
            impact_tick: released.then_some(tick),
            first_attacking_tick: in_attacking.then_some(tick),
            last_attacking_tick: in_attacking.then_some(tick),
            end_tick: tick,
            last_seen_tick: tick,
            interval_ticks: u32::try_from(enabled.current_attack_interval.max(0)).unwrap_or(0),
            attack_index: u32::try_from(enabled.attack_count).unwrap_or(0),
            target: enabled.attack_target,
            sweep: None,
            baseline_perform,
            saw_before_or_attacking: matches!(
                enabled.attack_phase,
                Some(AttackPhase::Before | AttackPhase::Attacking)
            ),
            status: if completed_immediately {
                CycleStatus::Completed
            } else {
                CycleStatus::Active
            },
        };
        if completed_immediately {
            self.push_cycle(cycle, false);
        } else {
            self.open_cycles.insert(slot, cycle);
        }
    }

    fn continue_attack_cycle(
        &mut self,
        tick: u32,
        slot: u16,
        enabled: &EnabledSkill,
        prev: Option<PrevSlotSample>,
    ) {
        let Some(cycle) = self.open_cycles.get_mut(&slot) else {
            return;
        };
        cycle.last_seen_tick = tick;
        let prev_phase = prev.and_then(|p| p.attack_phase);
        if matches!(
            enabled.attack_phase,
            Some(AttackPhase::Before | AttackPhase::Attacking)
        ) {
            cycle.saw_before_or_attacking = true;
        }
        if enabled.attack_phase == Some(AttackPhase::Attacking) {
            if cycle.first_attacking_tick.is_none() {
                cycle.first_attacking_tick = Some(tick);
                if cycle.impact_tick.is_none() {
                    cycle.impact_tick = Some(tick);
                }
            }
            cycle.last_attacking_tick = Some(tick);
        }
        if cycle.impact_tick.is_none()
            && (matches!(
                (prev_phase, enabled.attack_phase),
                (
                    Some(AttackPhase::Before | AttackPhase::Attacking),
                    Some(AttackPhase::After) | None
                )
            ) || (enabled.perform_count > cycle.baseline_perform
                && !cycle.saw_before_or_attacking))
        {
            cycle.impact_tick = Some(tick);
        }
        if enabled.attack_phase.is_some() || enabled.perform_count > cycle.baseline_perform {
            cycle.end_tick = tick;
        }
        if enabled.perform_count > cycle.baseline_perform && enabled.attack_phase.is_none() {
            cycle.status = CycleStatus::Completed;
            if cycle.impact_tick.is_none() {
                cycle.impact_tick = Some(tick);
            }
            let finished = self.open_cycles.remove(&slot).expect("just mutated");
            self.push_cycle(finished, false);
        }
    }

    fn update_state_span(&mut self, tick: u32, slot: u16, status: Option<SkillSlotStatus>) {
        match (self.open_states.get_mut(&slot), status) {
            (Some(span), Some(st)) if span.status == st && span.to + 1 == tick => {
                span.to = tick;
            }
            (existing, next) => {
                if existing.is_some()
                    && let Some(finished) = self.open_states.remove(&slot)
                {
                    self.skill_states.push(finished);
                }
                if let Some(st) = next {
                    self.open_states.insert(
                        slot,
                        SkillStateSpan {
                            slot,
                            status: st,
                            from: tick,
                            to: tick,
                        },
                    );
                }
            }
        }
    }

    fn update_target_map(
        open_map: &mut BTreeMap<u16, SkillTargetSpan>,
        out: &mut Vec<SkillTargetSpan>,
        tick: u32,
        slot: u16,
        target: Option<ObjectRef>,
    ) {
        match (open_map.get_mut(&slot), target) {
            (Some(span), Some(tgt)) if span.target == tgt && span.to + 1 == tick => {
                span.to = tick;
            }
            (existing, next) => {
                if existing.is_some()
                    && let Some(finished) = open_map.remove(&slot)
                {
                    out.push(finished);
                }
                if let Some(tgt) = next {
                    open_map.insert(
                        slot,
                        SkillTargetSpan {
                            slot,
                            from: tick,
                            to: tick,
                            target: tgt,
                        },
                    );
                }
            }
        }
    }

    fn close_slot(&mut self, slot: u16) {
        self.close_open_cycle(slot, true);
        if let Some(finished) = self.open_states.remove(&slot) {
            self.skill_states.push(finished);
        }
        if let Some(finished) = self.open_targets.remove(&slot) {
            self.skill_targets.push(finished);
        }
        if let Some(finished) = self.open_lock_targets.remove(&slot) {
            self.skill_lock_targets.push(finished);
        }
        self.prev.remove(&slot);
    }

    fn close_open_cycle(&mut self, slot: u16, interrupted: bool) {
        if let Some(cycle) = self.open_cycles.remove(&slot) {
            let cancelled = interrupted && cycle.status != CycleStatus::Completed;
            self.push_cycle(cycle, cancelled);
        }
    }

    fn push_cycle(&mut self, cycle: OpenCycle, cancelled: bool) {
        let attacking_end_tick = cycle.last_attacking_tick.filter(|&last| {
            cycle.first_attacking_tick.is_some_and(|first| last > first)
                || cycle.impact_tick.is_some_and(|imp| last > imp)
        });
        self.attack_cycles.push(AttackCycle {
            slot: cycle.slot,
            sequence: cycle.sequence,
            start_tick: cycle.start_tick,
            impact_tick: cycle.impact_tick,
            attacking_end_tick,
            end_tick: cycle.end_tick,
            interval_ticks: cycle.interval_ticks,
            attack_index: cycle.attack_index,
            target: cycle.target,
            cancelled,
            sweep: cycle.sweep,
        });
    }
}

fn slot_is_unlocked(skills: &[SkillState], slot: u16) -> bool {
    skills
        .iter()
        .find(|s| s.skill_slot == slot)
        .and_then(|s| s.enabled.as_ref())
        .is_some_and(|e| e.state != SkillMachineState::Lock)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill_in_state(
        state: SkillMachineState,
        attack_phase: Option<AttackPhase>,
        attack_time: i32,
    ) -> EnabledSkill {
        EnabledSkill {
            lock_target: None,
            attack_target: None,
            state,
            attack_phase,
            attack_time,
            current_attack_interval: 30,
            attack_count: 0,
            perform_count: 0,
            attack_range: 0,
            splash_range: 0,
            attack_damage: 100,
            weapons: Vec::new(),
        }
    }

    #[test]
    fn emp_mid_windup_preserves_cycle_when_impact_lands_and_cancels_on_death() {
        // Case A: EMP disables slot 1 mid-windup at tick 12, but blow lands at tick 20.
        let mut tracker = UnitSkillTracker::default();
        tracker.on_tick(
            10,
            &[SkillState {
                skill_slot: 1,
                enabled: Some(skill_in_state(
                    SkillMachineState::Attack,
                    Some(AttackPhase::Before),
                    0,
                )),
            }],
        );
        tracker.on_tick(
            11,
            &[SkillState {
                skill_slot: 1,
                enabled: Some(skill_in_state(
                    SkillMachineState::Attack,
                    Some(AttackPhase::Before),
                    1,
                )),
            }],
        );
        for tick in 12..=20 {
            tracker.on_tick(
                tick,
                &[SkillState {
                    skill_slot: 1,
                    enabled: None,
                }],
            );
        }
        tracker.on_impact(20, 1);
        let out = tracker.finish();
        assert_eq!(out.attack_cycles.len(), 1);
        assert_eq!(out.attack_cycles[0].start_tick, 10);
        assert_eq!(out.attack_cycles[0].impact_tick, Some(20));
        assert!(!out.attack_cycles[0].cancelled);

        // Case B: EMP disables slot 1 mid-windup and unit dies before impact.
        let mut tracker_b = UnitSkillTracker::default();
        tracker_b.on_tick(
            10,
            &[SkillState {
                skill_slot: 1,
                enabled: Some(skill_in_state(
                    SkillMachineState::Attack,
                    Some(AttackPhase::Before),
                    0,
                )),
            }],
        );
        tracker_b.on_tick(
            11,
            &[SkillState {
                skill_slot: 1,
                enabled: None,
            }],
        );
        tracker_b.close_all();
        let out_b = tracker_b.finish();
        assert_eq!(out_b.attack_cycles.len(), 1);
        assert_eq!(out_b.attack_cycles[0].impact_tick, None);
        assert!(out_b.attack_cycles[0].cancelled);
    }

    #[test]
    fn preemption_and_sweep_annotations_attach_authoritatively() {
        let mut tracker = UnitSkillTracker::default();
        let locked = vec![SkillState {
            skill_slot: 1,
            enabled: Some(skill_in_state(SkillMachineState::Lock, None, 0)),
        }];
        tracker.on_tick(5, &locked);
        tracker.on_preemption(5, 1, "overdrive".to_owned(), 10, &locked);

        let unlocked = vec![SkillState {
            skill_slot: 1,
            enabled: Some(skill_in_state(
                SkillMachineState::Attack,
                Some(AttackPhase::Attacking),
                0,
            )),
        }];
        tracker.on_tick(6, &unlocked);
        let stroke = SweepStroke {
            start: [0, 0],
            end: [2_000, 0],
            width: 1_000,
            duration_ticks: 6,
            targets_air: false,
            crosses_shields: true,
        };
        tracker.on_sweep(6, 1, stroke);

        let out = tracker.finish();
        assert_eq!(out.preemptive.len(), 1);
        assert_eq!(out.preemptive[0].from, 5);
        assert_eq!(out.preemptive[0].to, 6);
        assert_eq!(out.preemptive[0].duration_ticks, 10);
        assert_eq!(out.preemptive[0].ready_tick, Some(6));
        assert_eq!(out.attack_cycles.len(), 1);
        assert_eq!(out.attack_cycles[0].sweep, Some(stroke));
    }

    #[test]
    fn validate_skill_binding_rejects_malformed_slots_and_duplicates() {
        use mechcore_frame::annotations::SkillSlotBinding;

        let slot = |idx: u16, id: &str, sub: u16| SkillSlotBinding {
            slot: idx,
            slot_id: id.to_owned(),
            subslot_index: sub,
            role: if idx == 0 {
                SkillSlotRoleTag::Main
            } else {
                SkillSlotRoleTag::Extra
            },
            emp_immune: false,
            weapon_indices: vec![i32::from(idx)],
        };

        let valid = UnitSkillBinding {
            unit_id: 1,
            slots: vec![slot(0, "main", 0), slot(1, "extra_a", 0)],
        };
        assert!(validate_skill_binding(&valid).is_ok());

        for bad in [
            vec![slot(1, "extra_a", 0), slot(0, "main", 0)],
            vec![slot(0, "main", 0), slot(2, "extra_a", 0)],
            vec![slot(0, "main", 0), slot(1, "main", 0)],
        ] {
            let binding = UnitSkillBinding {
                unit_id: 1,
                slots: bad,
            };
            assert!(validate_skill_binding(&binding).is_err());
        }
    }

    #[test]
    fn remap_slots_moves_open_and_closed_tracks_without_collision() {
        let mut tracker = UnitSkillTracker::default();
        tracker.on_tick(
            0,
            &[
                SkillState {
                    skill_slot: 0,
                    enabled: Some(skill_in_state(SkillMachineState::Idle, None, 0)),
                },
                SkillState {
                    skill_slot: 1,
                    enabled: Some(skill_in_state(SkillMachineState::Lock, None, 0)),
                },
            ],
        );
        let remap = std::collections::HashMap::from([(1_u16, 2_u16)]);
        tracker.remap_slots(&remap);
        tracker.on_tick(
            1,
            &[
                SkillState {
                    skill_slot: 0,
                    enabled: Some(skill_in_state(SkillMachineState::Idle, None, 0)),
                },
                SkillState {
                    skill_slot: 1,
                    enabled: Some(skill_in_state(SkillMachineState::Prepare, None, 0)),
                },
                SkillState {
                    skill_slot: 2,
                    enabled: Some(skill_in_state(SkillMachineState::Lock, None, 0)),
                },
            ],
        );
        let out = tracker.finish();
        assert!(
            out.skill_states.iter().any(|s| s.slot == 2
                && s.from == 0
                && s.to == 1
                && s.status == SkillSlotStatus::Lock)
        );
        assert!(out.skill_states.iter().any(|s| s.slot == 1
            && s.from == 1
            && s.to == 1
            && s.status == SkillSlotStatus::Prepare));
    }

    #[test]
    fn sweep_attaches_when_same_tick_preemption_locks_main_slot() {
        let mut tracker = UnitSkillTracker::default();
        tracker.on_tick(
            10,
            &[SkillState {
                skill_slot: 0,
                enabled: Some(skill_in_state(
                    SkillMachineState::Attack,
                    Some(AttackPhase::Before),
                    0,
                )),
            }],
        );
        // Tick 11: sweep starts, then preemption locks slot 0 before snapshot.
        tracker.on_tick(
            11,
            &[SkillState {
                skill_slot: 0,
                enabled: Some(skill_in_state(SkillMachineState::Lock, None, 0)),
            }],
        );
        let stroke = SweepStroke {
            start: [0, 0],
            end: [2_000, 0],
            width: 1_000,
            duration_ticks: 4,
            targets_air: false,
            crosses_shields: true,
        };
        tracker.on_sweep(11, 0, stroke);
        let out = tracker.finish();
        assert_eq!(out.attack_cycles.len(), 1);
        assert_eq!(out.attack_cycles[0].start_tick, 10);
        assert_eq!(out.attack_cycles[0].end_tick, 11);
        assert_eq!(out.attack_cycles[0].impact_tick, Some(11));
        assert_eq!(out.attack_cycles[0].sweep, Some(stroke));
    }
}
