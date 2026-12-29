//! Authoritative skill slot metadata and MCFR state-machine projection for
//! unit attack cycles, skill states, per-slot targets, preemptive stances, and
//! runtime sweep geometry.

use std::collections::{BTreeMap, HashMap, HashSet};

use mechcore_document::{CompiledCatalog, Layout};
use mechcore_mcfr::{
    AttackPhase, EnabledSkill, LiveUnitState, ObjectKind, ObjectRef, ShieldState,
    SkillMachineState, SkillState,
};
use mechcore_modpack::pack_rules::AttackTiming;
use mechcore_modpack::skills::{
    CadenceGate, SkillDelivery, SkillSlotRole, SkillSpec, SlotScheduling, WeaponLayout,
};
use serde::Serialize;

use super::{TICKS_PER_SECOND, centimetres};

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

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
            SkillDelivery::Laser { .. } => Self::Laser,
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
    SideArm,
    TransientPreemptive,
    FsmControlled,
}

impl From<&SlotScheduling> for SlotSchedulingKind {
    fn from(scheduling: &SlotScheduling) -> Self {
        match scheduling {
            SlotScheduling::Primary => Self::Primary,
            SlotScheduling::Independent => Self::Independent,
            SlotScheduling::JoinGroup { .. } => Self::JoinGroup,
            SlotScheduling::SideArm { .. } => Self::SideArm,
            SlotScheduling::TransientPreemptive { .. } => Self::TransientPreemptive,
            SlotScheduling::FsmControlled => Self::FsmControlled,
        }
    }
}

/// Fast-path cadence gate discriminant projected from [`CadenceGate`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CadenceGateKind {
    AroundEnemyCount,
}

impl From<CadenceGate> for CadenceGateKind {
    fn from(gate: CadenceGate) -> Self {
        match gate {
            CadenceGate::AroundEnemyCount { .. } => Self::AroundEnemyCount,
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

/// Runtime geometry of one sweep attack stroke.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct SweepStroke {
    /// Sweep strip start point `[x, z]` in centimetres.
    pub start: [i64; 2],
    /// Sweep strip end point `[x, z]` in centimetres.
    pub end: [i64; 2],
    /// Strip width in centimetres.
    pub width: i64,
    /// Nominal visual sweep duration in logic ticks (`damage_interval * damage_times`).
    pub duration_ticks: u32,
    /// Whether the sweep targets airborne units.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub targets_air: bool,
    /// Whether the sweep passes through blocking energy shields.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub crosses_shields: bool,
}

/// Static authoritative metadata for one unit runtime skill subslot.
#[allow(
    clippy::struct_excessive_bools,
    reason = "serialized skill slot metadata carries independent capability flags"
)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SkillSlotMeta {
    pub slot: u16,
    pub slot_id: String,
    pub subslot_index: u16,
    pub skill_slug: String,
    pub skill_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tech_key: Option<String>,
    pub role: SkillRole,
    pub delivery_kind: SkillDeliveryKind,
    pub scheduling: SlotSchedulingKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cadence_gate: Option<CadenceGateKind>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub self_destruct: bool,
    pub melee: bool,
    pub weapon_layout: WeaponLayout,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fusillade: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub preemptive: bool,
    /// Nominal transition window in logic ticks for permanent preemptive skills
    /// (also populates [`PreemptiveSpan::duration_ticks`]).
    #[serde(skip_serializing_if = "is_zero_u32")]
    pub preemptive_duration_ticks: u32,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub emp_immune: bool,
    pub weapon_indices: Vec<i32>,
    pub timing: SkillTiming,
}

/// One attack cycle extracted directly from MCFR `EnabledSkill` transitions and
/// same-tick release/damage events.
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
    /// Per-attack-state counter from MCFR `EnabledSkill.attack_count` (resets on re-entry).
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
/// charge stance), projected from MCFR main/preemptive slot
/// `SkillMachineState::Lock` transitions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PreemptiveSpan {
    pub slot: u16,
    pub skill_key: String,
    /// Tick when the permanent preemptive skill activated (main skill entered `Lock`).
    pub from: u32,
    /// Last tick the preemptive state remained active in this alive span.
    pub to: u32,
    /// Nominal transition duration in logic ticks from the build catalog (`0`
    /// for instant permanent preemptive skills).
    pub duration_ticks: u32,
    /// Tick when the active transition finished and the preemptive skill left
    /// `Lock` (`ready_tick == from` for zero-transition skills; `None` if the
    /// unit died or the fight ended before transition finished).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ready_tick: Option<u32>,
}

/// Static sweep parameters for either the base sweep skill or its intensified
/// technology variant.
#[allow(
    clippy::struct_excessive_bools,
    reason = "sweep skill flags are independent boolean configuration fields"
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SweepParams {
    pub length_cm: i64,
    pub width_cm: i64,
    pub perpendicular: bool,
    pub reverse: bool,
    pub fixed_direction: bool,
    pub crosses_shields: bool,
    pub duration_ticks: u32,
}

/// Per-unit sweep runtime configuration resolved once from the catalog and
/// team's opening technologies; `normal` composes all active sweep overrides
/// while `emp_disabled` composes only EMP-immune overrides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SweepRuntimeConfig {
    pub slot: u16,
    pub normal: SweepParams,
    pub emp_disabled: SweepParams,
}

/// Minimal actor snapshot needed to compute sweep attack area geometry.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SweepActorPos {
    pub x_q32: i64,
    pub y_q32: i64,
    pub z_q32: i64,
    pub team_id: u32,
    pub air: bool,
}

/// Read-only per-tick battlefield view passed into [`UnitSkillTracker::on_tick`]
/// for computing runtime [`SweepStroke`] geometry.
pub(crate) struct SweepTickContext<'a> {
    pub config: Option<SweepRuntimeConfig>,
    pub tech_disabled: bool,
    pub owner: &'a LiveUnitState,
    pub actors: &'a HashMap<ObjectRef, SweepActorPos>,
    pub shields: &'a [ShieldState],
}

/// Collects every catalog `BuffDataKind::Buff` ID whose `disable_technology`
/// flag is `true` (EMP effects across powers, unit technologies, equipment,
/// unit skills, and inline behaviors).
#[must_use]
pub(crate) fn collect_emp_buff_ids(catalog: &CompiledCatalog) -> HashSet<u32> {
    catalog.emp_buff_ids().iter().copied().collect()
}

/// Resolves the deterministic unit skill slot table and optional
/// runtime sweep configuration for a unit type on its `original_team`.
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    reason = "Q32.32 transition delays are small durations exact enough in f64 for tick rounding"
)]
pub(crate) fn resolve_unit_skills(
    catalog: &CompiledCatalog,
    unit_kind: &str,
    original_team: u32,
    layout: &Layout,
) -> (Vec<SkillSlotMeta>, Option<SweepRuntimeConfig>) {
    if !catalog.is_known_unit_name(unit_kind) {
        return (Vec::new(), None);
    }
    let techs: HashSet<i32> = super::layout_side_techs(layout, original_team)
        .iter()
        .copied()
        .collect();
    let mut sweep_config = None;
    let skills = catalog
        .resolve_unit_skill_slots(unit_kind, &techs)
        .into_iter()
        .map(|resolved| {
            let permanent_delay_q32 =
                catalog.slot_permanent_preemption(unit_kind, resolved.slot_id, &techs);
            let preemptive = permanent_delay_q32.is_some();
            let preemptive_duration_ticks = permanent_delay_q32.map_or(0, |delay_q32| {
                if delay_q32 > 0 {
                    super::ticks_from_seconds(
                        delay_q32 as f64 / mechcore_modpack::fixed::Q32_ONE as f64,
                    )
                } else {
                    0
                }
            });
            let emp_immune = resolved.role == SkillSlotRole::Extra && resolved.emp_immune;
            if sweep_config.is_none()
                && let Some(cfg) = resolve_sweep_runtime_config(
                    catalog,
                    unit_kind,
                    resolved.slot,
                    resolved.slot_id,
                    resolved.skill,
                    &techs,
                )
            {
                sweep_config = Some(cfg);
            }
            let tech_key = resolved.tech_slug.map(ToOwned::to_owned);
            let skill_key = if resolved.role == SkillSlotRole::Main {
                "main".to_owned()
            } else if let Some(ref key) = tech_key {
                key.clone()
            } else {
                resolved.slot_id.to_owned()
            };
            SkillSlotMeta {
                slot: resolved.slot,
                slot_id: resolved.slot_id.to_owned(),
                subslot_index: resolved.subslot_index,
                skill_slug: resolved.slot_id.to_owned(),
                skill_key,
                tech_key,
                role: match resolved.role {
                    SkillSlotRole::Main => SkillRole::Main,
                    SkillSlotRole::Extra => SkillRole::Extra,
                },
                delivery_kind: SkillDeliveryKind::from(&resolved.skill.delivery),
                scheduling: SlotSchedulingKind::from(&resolved.slot_spec.scheduling),
                cadence_gate: resolved.skill.cadence.gate.map(CadenceGateKind::from),
                self_destruct: resolved.skill.is_self_destruct(),
                melee: resolved.skill.targeting.melee,
                weapon_layout: resolved.slot_spec.topology.layout,
                fusillade: resolved.slot_spec.topology.fusillade.unwrap_or(false),
                preemptive,
                preemptive_duration_ticks,
                emp_immune,
                weapon_indices: resolved.weapon_indices,
                timing: SkillTiming::from(&resolved.skill.cadence.timing),
            }
        })
        .collect();
    (skills, sweep_config)
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "sweep duration in logic ticks and centimetre dimensions stay well within target integer ranges"
)]
fn resolve_sweep_runtime_config(
    catalog: &CompiledCatalog,
    unit_kind: &str,
    slot: u16,
    slot_id: &str,
    skill: &SkillSpec,
    techs: &HashSet<i32>,
) -> Option<SweepRuntimeConfig> {
    let SkillDelivery::Sweep {
        perpendicular,
        length,
        width,
        damage_times,
        damage_interval,
        ..
    } = &skill.delivery
    else {
        return None;
    };
    let duration_ticks = ((damage_interval.max(0.0) * f64::from((*damage_times).max(1)))
        * f64::from(TICKS_PER_SECOND))
    .round() as u32;
    let overrides = catalog.sweep_override_techs(unit_kind);
    let active: Vec<_> = overrides
        .iter()
        .filter(|ov| techs.contains(&ov.tech_id) && (ov.slot.is_empty() || ov.slot == slot_id))
        .collect();
    let changed_cm = |base_m: u32, delta_m: f64| -> i64 {
        let total = f64::from(base_m) + delta_m;
        if total < 1.0 {
            0
        } else {
            (total * 100.0).round() as i64
        }
    };
    let compose = |emp_immune_only: bool| -> SweepParams {
        let mut length_delta = 0.0_f64;
        let mut width_delta = 0.0_f64;
        let mut perp = *perpendicular;
        let mut reverse = false;
        let mut fixed_direction = false;
        for ov in &active {
            if emp_immune_only && !catalog.is_tech_emp_immune(unit_kind, &ov.tech_slug) {
                continue;
            }
            length_delta += ov.length_delta;
            width_delta += ov.width_delta;
            if let Some(p) = ov.perpendicular {
                perp = p;
            }
            reverse ^= ov.reverse;
            fixed_direction |= ov.fixed_direction;
        }
        SweepParams {
            length_cm: changed_cm(*length, length_delta),
            width_cm: changed_cm(*width, width_delta),
            perpendicular: perp,
            reverse,
            fixed_direction,
            crosses_shields: skill.targeting.crosses_shields,
            duration_ticks: duration_ticks.max(1),
        }
    };
    Some(SweepRuntimeConfig {
        slot,
        normal: compose(false),
        emp_disabled: compose(true),
    })
}

/// Computes the deterministic sweep stroke geometry for a sweep attack.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "world positions in Q32.32 / cm stay well within f64 53-bit precision for cm rounding"
)]
fn compute_sweep_stroke(
    ctx: &SweepTickContext<'_>,
    enabled: &EnabledSkill,
    total_attack_count: i32,
) -> Option<SweepStroke> {
    let cfg = ctx.config?;
    let params = if ctx.tech_disabled {
        cfg.emp_disabled
    } else {
        cfg.normal
    };
    let center_ref = enabled
        .attack_target
        .filter(|target| target.kind == ObjectKind::Building)
        .or(enabled.lock_target)
        .or(enabled.attack_target)?;
    let center_actor = ctx.actors.get(&center_ref)?;
    let (mut cx, mut cz) = (center_actor.x_q32, center_actor.z_q32);
    let (ox, oz) = (ctx.owner.position.x, ctx.owner.position.z);
    let (mut dx, mut dz) = ((ox - cx) as f64, (oz - cz) as f64);
    if cx == ox && cz == oz {
        let deg = (ctx.owner.body_rotation as f64) / 4_294_967_296.0;
        let rad = deg.to_radians();
        dx = -rad.sin();
        dz = -rad.cos();
    }
    if !params.crosses_shields
        && let Some(lock_ref) = enabled.lock_target
        && let Some(lock_actor) = ctx.actors.get(&lock_ref)
    {
        let target_dist_sq = ((cx - ox) as f64).powi(2) + ((cz - oz) as f64).powi(2);
        for shield in ctx.shields {
            if !shield.active || shield.energy.current <= 0 || shield.team_id != lock_actor.team_id
            {
                continue;
            }
            let lx = (lock_actor.x_q32 - shield.position.x) as f64;
            let ly = lock_actor.y_q32 as f64;
            let lz = (lock_actor.z_q32 - shield.position.z) as f64;
            let sr = shield.radius as f64;
            if lx * lx + ly * ly + lz * lz < sr * sr {
                let sx = (shield.position.x - ox) as f64;
                let sz = (shield.position.z - oz) as f64;
                if sx * sx + sz * sz < target_dist_sq {
                    cx = shield.position.x;
                    cz = shield.position.z;
                }
                break;
            }
        }
    }
    if params.perpendicular {
        (dx, dz) = (dz, -dx);
    }
    if params.reverse {
        (dx, dz) = (-dx, -dz);
    }
    if !params.fixed_direction && total_attack_count.rem_euclid(2) == 0 {
        (dx, dz) = (-dx, -dz);
    }
    let mag = dx.hypot(dz);
    let (ux, uz) = if mag > 0.0 {
        (dx / mag, dz / mag)
    } else {
        (0.0, 1.0)
    };
    let center = [centimetres(cx) as f64, centimetres(cz) as f64];
    let half_cm = (params.length_cm as f64) * 0.5;
    let start = [
        (center[0] + ux * half_cm).round() as i64,
        (center[1] + uz * half_cm).round() as i64,
    ];
    let end = [
        (center[0] - ux * half_cm).round() as i64,
        (center[1] - uz * half_cm).round() as i64,
    ];
    let aimed_ref = enabled.attack_target.or(enabled.lock_target);
    let targets_air = aimed_ref
        .and_then(|r| ctx.actors.get(&r))
        .is_some_and(|actor| actor.air);
    Some(SweepStroke {
        start,
        end,
        width: params.width_cm,
        duration_ticks: params.duration_ticks,
        targets_air,
        crosses_shields: params.crosses_shields,
    })
}

/// Ensures `skills` covers every `skill_slot` actually observed in MCFR (in
/// case a catalog entry is incomplete for an exotic unit).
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
                skill_slug: slot_id.clone(),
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
                cadence_gate: None,
                self_destruct: false,
                melee: false,
                weapon_layout: WeaponLayout::Single,
                fusillade: false,
                preemptive: false,
                preemptive_duration_ticks: 0,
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
    /// Last contiguous tick observed while this cycle remained open (including
    /// ticks suspended by EMP disable).
    last_seen_tick: u32,
    interval_ticks: u32,
    attack_index: u32,
    target: Option<ObjectRef>,
    sweep: Option<SweepStroke>,
    /// `perform_count` before this cycle completed (`attack_count` baseline).
    baseline_perform: i32,
    saw_before_or_attacking: bool,
    released_counted: bool,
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

/// Per-unit incremental extractor converting MCFR per-tick `SkillState` slices
/// and same-tick impact events into [`AttackCycle`], [`SkillStateSpan`],
/// [`SkillTargetSpan`], and [`PreemptiveSpan`].
#[derive(Debug, Default)]
pub(crate) struct UnitSkillTracker {
    prev: BTreeMap<u16, PrevSlotSample>,
    next_sequence: BTreeMap<u16, u32>,
    /// 1-based attack release counter per slot (reset only on rebirth or
    /// re-initialization via `close_all`).
    released_count: BTreeMap<u16, i32>,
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
    /// Processes one tick of `LiveUnitState.skills`.
    pub(crate) fn on_tick(
        &mut self,
        tick: u32,
        skills: &[SkillState],
        slot_metas: &[SkillSlotMeta],
        sweep_ctx: &SweepTickContext<'_>,
    ) {
        let mut seen = HashSet::with_capacity(skills.len());
        for state in skills {
            seen.insert(state.skill_slot);
            self.on_slot_tick(tick, state.skill_slot, state.enabled.as_ref(), sweep_ctx);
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
        self.update_preemptive(tick, skills, slot_metas);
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
                if !cycle.released_counted {
                    cycle.released_counted = true;
                    Self::bump_released(&mut self.released_count, slot);
                }
                let finished = self.open_cycles.remove(&slot).expect("just mutated");
                self.push_cycle(finished, false);
            }
            return;
        }
        // If an instant 1-tick cycle already closed on `tick`, anchor its impact
        // if it wasn't set yet.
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
        self.released_count.clear();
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

    fn on_slot_tick(
        &mut self,
        tick: u32,
        slot: u16,
        enabled: Option<&EnabledSkill>,
        sweep_ctx: &SweepTickContext<'_>,
    ) {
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
            // An extra skill disabled by EMP mid-windup still completes its
            // already-started blow and delivers its impact event. Keep an
            // uncompleted open cycle suspended across contiguous disabled ticks
            // so `on_impact` anchors it cleanly instead of marking it cancelled.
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
                self.continue_attack_cycle(
                    tick,
                    slot,
                    enabled,
                    None,
                    sweep_ctx.config.is_some_and(|cfg| cfg.slot == slot),
                    sweep_ctx,
                );
            } else {
                self.advance_attack_cycle(
                    tick,
                    slot,
                    enabled,
                    prev.filter(|_| contiguous),
                    sweep_ctx,
                );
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

    fn bump_released(counts: &mut BTreeMap<u16, i32>, slot: u16) -> i32 {
        let entry = counts.entry(slot).or_insert(0);
        *entry = entry.saturating_add(1);
        *entry
    }

    fn advance_attack_cycle(
        &mut self,
        tick: u32,
        slot: u16,
        enabled: &EnabledSkill,
        prev: Option<PrevSlotSample>,
        sweep_ctx: &SweepTickContext<'_>,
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
        let is_sweep_slot = sweep_ctx.config.is_some_and(|cfg| cfg.slot == slot);
        if is_new_cycle {
            self.start_attack_cycle(tick, slot, enabled, prev, is_sweep_slot, sweep_ctx);
        } else {
            self.continue_attack_cycle(tick, slot, enabled, prev, is_sweep_slot, sweep_ctx);
        }
    }

    fn start_attack_cycle(
        &mut self,
        tick: u32,
        slot: u16,
        enabled: &EnabledSkill,
        prev: Option<PrevSlotSample>,
        is_sweep_slot: bool,
        sweep_ctx: &SweepTickContext<'_>,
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
        let total_attack_count =
            released.then(|| Self::bump_released(&mut self.released_count, slot));
        let sweep = if is_sweep_slot && let Some(count) = total_attack_count {
            compute_sweep_stroke(sweep_ctx, enabled, count)
        } else {
            None
        };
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
            sweep,
            baseline_perform,
            saw_before_or_attacking: matches!(
                enabled.attack_phase,
                Some(AttackPhase::Before | AttackPhase::Attacking)
            ),
            released_counted: released,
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
        is_sweep_slot: bool,
        sweep_ctx: &SweepTickContext<'_>,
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
                let count = if cycle.released_counted {
                    self.released_count.get(&slot).copied().unwrap_or(1)
                } else {
                    cycle.released_counted = true;
                    Self::bump_released(&mut self.released_count, slot)
                };
                if is_sweep_slot && cycle.sweep.is_none() {
                    cycle.sweep = compute_sweep_stroke(sweep_ctx, enabled, count);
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
            if !cycle.released_counted {
                cycle.released_counted = true;
                Self::bump_released(&mut self.released_count, slot);
            }
        }
        if enabled.attack_phase.is_some() || enabled.perform_count > cycle.baseline_perform {
            cycle.end_tick = tick;
        }
        if enabled.perform_count > cycle.baseline_perform && enabled.attack_phase.is_none() {
            cycle.status = CycleStatus::Completed;
            if cycle.impact_tick.is_none() {
                cycle.impact_tick = Some(tick);
            }
            if !cycle.released_counted {
                cycle.released_counted = true;
                Self::bump_released(&mut self.released_count, slot);
            }
            let finished = self.open_cycles.remove(&slot).expect("just mutated");
            self.push_cycle(finished, false);
        }
    }

    fn update_preemptive(
        &mut self,
        tick: u32,
        skills: &[SkillState],
        slot_metas: &[SkillSlotMeta],
    ) {
        let main_locked = skills
            .iter()
            .find(|s| s.skill_slot == 0)
            .and_then(|s| s.enabled.as_ref())
            .is_some_and(|e| e.state == SkillMachineState::Lock);
        for meta in slot_metas {
            if !meta.preemptive {
                continue;
            }
            let p_state = skills
                .iter()
                .find(|s| s.skill_slot == meta.slot)
                .and_then(|s| s.enabled.as_ref())
                .map(|e| e.state);
            let p_unlocked = p_state.is_some_and(|st| st != SkillMachineState::Lock);
            let active = main_locked || p_unlocked;
            if active {
                if let Some(open) = self.open_preemptive.get_mut(&meta.slot)
                    && open.to + 1 == tick
                {
                    open.to = tick;
                    if open.ready_tick.is_none() && p_unlocked {
                        open.ready_tick = Some(tick);
                    }
                } else {
                    if let Some(prev) = self.open_preemptive.remove(&meta.slot) {
                        self.preemptive.push(prev);
                    }
                    self.open_preemptive.insert(
                        meta.slot,
                        PreemptiveSpan {
                            slot: meta.slot,
                            skill_key: meta.skill_key.clone(),
                            from: tick,
                            to: tick,
                            duration_ticks: meta.preemptive_duration_ticks,
                            ready_tick: p_unlocked.then_some(tick),
                        },
                    );
                }
            } else if let Some(finished) = self.open_preemptive.remove(&meta.slot) {
                self.preemptive.push(finished);
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use mechcore_mcfr::{
        Domain, GaugeI32, MotionState, PersonalShieldState, QPlanar, QVec3, Visibility,
    };

    fn dummy_live_unit() -> LiveUnitState {
        LiveUnitState {
            unit_id: 1,
            unit_type_id: 5,
            team_id: 0,
            original_team_id: 0,
            formation_id: None,
            collision_radius: 0,
            position: QVec3 { x: 0, y: 0, z: 0 },
            velocity: QPlanar { x: 0, z: 0 },
            body_rotation: 0,
            turret_rotation: None,
            life: GaugeI32 {
                current: 100,
                maximum: 100,
            },
            personal_shield: PersonalShieldState {
                energy: GaugeI32 {
                    current: 0,
                    maximum: 0,
                },
                active: false,
                enabled: false,
            },
            motion_state: MotionState::Attacking,
            move_speed: 0,
            domain: Domain::Ground,
            visibility: Visibility::Normal,
            active: true,
            targetable: true,
            rebirth_count: 0,
            mech_lock_target: None,
            skills: Vec::new(),
            buffs: Vec::new(),
            production_lines: Vec::new(),
            siege_elapsed: None,
            control: None,
        }
    }

    fn attack_enabled(attack_phase: Option<AttackPhase>, attack_time: i32) -> EnabledSkill {
        EnabledSkill {
            lock_target: None,
            attack_target: None,
            state: SkillMachineState::Attack,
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
        let owner = dummy_live_unit();
        let actors = HashMap::new();
        let sweep_ctx = SweepTickContext {
            config: None,
            tech_disabled: false,
            owner: &owner,
            actors: &actors,
            shields: &[],
        };
        let slot_metas = vec![SkillSlotMeta {
            slot: 1,
            slot_id: "around_spin".to_owned(),
            subslot_index: 0,
            skill_slug: "around_spin".to_owned(),
            skill_key: "around_spin".to_owned(),
            tech_key: Some("around_spin".to_owned()),
            role: SkillRole::Extra,
            delivery_kind: SkillDeliveryKind::Instant,
            scheduling: SlotSchedulingKind::TransientPreemptive,
            cadence_gate: Some(CadenceGateKind::AroundEnemyCount),
            self_destruct: false,
            melee: true,
            weapon_layout: WeaponLayout::Single,
            fusillade: false,
            preemptive: false,
            preemptive_duration_ticks: 0,
            emp_immune: false,
            weapon_indices: vec![0],
            timing: SkillTiming {
                prepare_ms: 0,
                attack_point_ms: 600,
                backswing_ms: 500,
                cooling_ms: 0,
            },
        }];

        // Case A: EMP disables slot 1 mid-windup at tick 12, but blow lands at tick 20.
        let mut tracker = UnitSkillTracker::default();
        tracker.on_tick(
            10,
            &[SkillState {
                skill_slot: 1,
                enabled: Some(attack_enabled(Some(AttackPhase::Before), 0)),
            }],
            &slot_metas,
            &sweep_ctx,
        );
        tracker.on_tick(
            11,
            &[SkillState {
                skill_slot: 1,
                enabled: Some(attack_enabled(Some(AttackPhase::Before), 1)),
            }],
            &slot_metas,
            &sweep_ctx,
        );
        for tick in 12..=20 {
            tracker.on_tick(
                tick,
                &[SkillState {
                    skill_slot: 1,
                    enabled: None,
                }],
                &slot_metas,
                &sweep_ctx,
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
                enabled: Some(attack_enabled(Some(AttackPhase::Before), 0)),
            }],
            &slot_metas,
            &sweep_ctx,
        );
        tracker_b.on_tick(
            11,
            &[SkillState {
                skill_slot: 1,
                enabled: None,
            }],
            &slot_metas,
            &sweep_ctx,
        );
        tracker_b.close_all();
        let out_b = tracker_b.finish();
        assert_eq!(out_b.attack_cycles.len(), 1);
        assert_eq!(out_b.attack_cycles[0].impact_tick, None);
        assert!(out_b.attack_cycles[0].cancelled);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn sweep_override_composition_and_preemption_require_active_techs() {
        use mechcore_modpack::behaviors::{
            BehaviorActionSpec, BehaviorEffect, BehaviorEmpPolicy, BehaviorHook,
            BehaviorMachineSpec, BehaviorPreemptKind, BehaviorStartPhase, BehaviorStateSpec,
            BehaviorTransitionSpec, TransitionFrom,
        };
        use mechcore_modpack::pack_rules::{Effect, SweepOverrideEffect, TechSpec};
        use mechcore_modpack::skills::{SkillDelivery, SkillSlotSpec, SlotScheduling, SlotUnlock};
        use std::collections::BTreeMap;
        use std::path::Path;
        use std::sync::Arc;

        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
        let base_catalog = CompiledCatalog::load_pack(dir).expect("reference pack loads");
        let mut rules = (*base_catalog.rules).clone();
        let guardian = rules.units.get_mut("guardian").unwrap();
        let main_slot = guardian.skill_slots.get_mut("main").unwrap();
        let main_topology = main_slot.topology.clone();
        let main_skill = main_slot.skill.as_mut().unwrap();
        let extra_skill = main_skill.clone();
        main_skill.delivery = SkillDelivery::Sweep {
            perpendicular: true,
            length: 100,
            width: 10,
            damage_times: 10,
            damage_delay: 0.0,
            damage_interval: 0.1,
            sweeps: 1,
            hit_caps: Vec::new(),
        };
        guardian.skill_slots.insert(
            "bonus_mode".to_owned(),
            SkillSlotSpec {
                order: 10,
                unlock: SlotUnlock::Always,
                initial_state: mechcore_modpack::skills::SlotInitialState::default(),
                deferred_on_travel: false,
                scheduling: SlotScheduling::FsmControlled,
                topology: main_topology,
                overrides: None,
                policy: None,
                skill: Some(extra_skill),
            },
        );
        guardian.technologies.insert(
            "sweep_emp_sensitive".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![Effect::SweepOverride(SweepOverrideEffect {
                    perpendicular: None,
                    reverse: true,
                    disable_direction_change: false,
                    length_add: 0.0,
                    width_add: 10.0,
                })],
            },
        );
        guardian.technologies.insert(
            "sweep_emp_immune".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: true,
                deferred: false,
                init_order: None,
                effects: vec![Effect::SweepOverride(SweepOverrideEffect {
                    perpendicular: Some(false),
                    reverse: true,
                    disable_direction_change: true,
                    length_add: 40.0,
                    width_add: 5.0,
                })],
            },
        );
        guardian.technologies.insert(
            "permanent_bonus".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: true,
                deferred: false,
                init_order: None,
                effects: vec![Effect::Behavior(BehaviorEffect::Inline(
                    BehaviorMachineSpec {
                        initial: "idle".to_owned(),
                        emp_policy: BehaviorEmpPolicy::Suspend,
                        start_phase: BehaviorStartPhase::default(),
                        states: BTreeMap::from([
                            ("idle".to_owned(), BehaviorStateSpec::default()),
                            ("active".to_owned(), BehaviorStateSpec::default()),
                        ]),
                        transitions: vec![BehaviorTransitionSpec {
                            from: TransitionFrom::Single("idle".to_owned()),
                            on: BehaviorHook::OnPreemptiveCheck.into(),
                            guard: None,
                            actions: vec![
                                BehaviorActionSpec::TryPreempt {
                                    slot: "bonus_mode".to_owned(),
                                    mode: BehaviorPreemptKind::Permanent,
                                },
                                BehaviorActionSpec::ScheduleTimer {
                                    delay: 1.5.into(),
                                    allow_dead: false.into(),
                                },
                            ],
                            to: "active".to_owned(),
                        }],
                    },
                ))],
            },
        );
        let catalog =
            Arc::new(CompiledCatalog::from_rules(Arc::new(rules), None).expect("compiles"));
        let sens_id = catalog
            .ids
            .technology_id("guardian", "sweep_emp_sensitive")
            .unwrap();
        let imm_id = catalog
            .ids
            .technology_id("guardian", "sweep_emp_immune")
            .unwrap();
        let pre_id = catalog
            .ids
            .technology_id("guardian", "permanent_bonus")
            .unwrap();

        let mut layout = catalog
            .parse_layout_yaml(
                b"kind: layout\nround: 1\nblue:\n  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]\nred:\n  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]\n",
            )
            .expect("parse test layout");
        layout.blue.techs = vec![sens_id, imm_id];
        let (slots, sweep) = resolve_unit_skills(&catalog, "guardian", 0, &layout);
        // Unresearched permanent preemption tech must NOT mark the always-unlocked slot preemptive.
        let bonus = slots.iter().find(|s| s.skill_key == "bonus_mode").unwrap();
        assert!(!bonus.preemptive);
        assert_eq!(bonus.preemptive_duration_ticks, 0);

        // Both sweep overrides compose in `normal` (width +15m, length +40m, perpendicular=false,
        // reverse=true^true=false, fixed=true), while `emp_disabled` keeps only the EMP-immune one.
        let cfg = sweep.expect("sweep runtime config present");
        assert_eq!(cfg.normal.length_cm, 14_000);
        assert_eq!(cfg.normal.width_cm, 2_500);
        assert!(!cfg.normal.perpendicular);
        assert!(!cfg.normal.reverse);
        assert!(cfg.normal.fixed_direction);

        assert_eq!(cfg.emp_disabled.length_cm, 14_000);
        assert_eq!(cfg.emp_disabled.width_cm, 1_500);
        assert!(!cfg.emp_disabled.perpendicular);
        assert!(cfg.emp_disabled.reverse);
        assert!(cfg.emp_disabled.fixed_direction);

        // Researching `permanent_bonus` enables permanent preemption on `bonus_mode` (30 ticks = 1.5s).
        layout.blue.techs.push(pre_id);
        let (slots_active, _) = resolve_unit_skills(&catalog, "guardian", 0, &layout);
        let bonus_active = slots_active
            .iter()
            .find(|s| s.skill_key == "bonus_mode")
            .unwrap();
        assert!(bonus_active.preemptive);
        assert_eq!(bonus_active.preemptive_duration_ticks, 30);
    }
}
