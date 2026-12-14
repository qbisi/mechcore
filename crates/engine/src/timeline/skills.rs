//! Authoritative skill slot metadata and MCFR state-machine projection for
//! unit attack cycles, skill states, per-slot targets, preemptive stances, and
//! runtime sweep geometry.

use std::collections::{BTreeMap, HashMap, HashSet};

use mechcore_document::build_catalog::{
    AttackConfig, AttackPath, AttackTiming, CommanderSkillEffectSpec, UnitSpec, WeaponMode,
};
use mechcore_document::{CompiledCatalog, Layout};
use mechcore_mcfr::{
    AttackPhase, EnabledSkill, LiveUnitState, ObjectKind, ObjectRef, ShieldState,
    SkillMachineState, SkillState,
};
use serde::Serialize;

use super::{TICKS_PER_SECOND, centimetres};

/// Whether a skill slot belongs to the unit's main skill or a technology extra
/// weapon (mirroring `GameRiver.Client.Skill.isMainskill`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillRole {
    Main,
    Extra,
}

/// High-level delivery kind of a skill slot, derived directly from the build
/// catalog's [`AttackPath`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillPathKind {
    Projectile,
    Direct,
    Suicide,
    Support,
    Around,
    Laser,
    ControlBeam,
    Sweep,
}

impl From<&AttackPath> for SkillPathKind {
    fn from(path: &AttackPath) -> Self {
        match path {
            AttackPath::Projectile { .. } => Self::Projectile,
            AttackPath::Direct => Self::Direct,
            AttackPath::Suicide => Self::Suicide,
            AttackPath::Support => Self::Support,
            AttackPath::Around { .. } => Self::Around,
            AttackPath::Laser { .. } => Self::Laser,
            AttackPath::ControlBeam { .. } => Self::ControlBeam,
            AttackPath::Sweep { .. } => Self::Sweep,
        }
    }
}

/// Static attack timing milestones from the build catalog, in milliseconds
/// (mirroring `Skill.GetDefaultAttackPoint`, `GetDefaultAttackBackswing`,
/// `prepare`, and `cooling`).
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

/// Runtime geometry of one sweep attack stroke, mirroring native
/// `FightSweepSkill.CreateAttackArea` and `CreateSweepEffectEvent`.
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
    /// Whether the sweep targets airborne units (`SweepAttackPerformer.m_isTargetFly`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub targets_air: bool,
    /// Whether the sweep passes through blocking energy shields.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub crosses_shields: bool,
}

/// Static authoritative metadata for one slot of `FightMech.GetSkills()`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SkillSlotMeta {
    pub slot: u16,
    pub skill_id: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tech_id: Option<i32>,
    pub role: SkillRole,
    pub kind: SkillPathKind,
    pub melee: bool,
    pub weapon_mode: WeaponMode,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fusillade: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub preemptive: bool,
    pub weapon_indices: Vec<i32>,
    pub timing: SkillTiming,
}

/// One attack cycle extracted directly from MCFR `EnabledSkill` transitions and
/// same-tick release/damage events.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AttackCycle {
    pub slot: u16,
    /// Monotonic per-slot cycle index across the fight (`SkillAttackController.totalAttackCount`).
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

/// Active window of a permanent preemptive skill (such as Centurion's
/// `melee_mode` or Fire Badger's `scorching_charge`), projected from MCFR
/// main/preemptive slot `SkillMachineState::Lock` transitions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct PreemptiveSpan {
    pub slot: u16,
    pub skill_id: i32,
    /// Tick when the permanent preemptive skill activated (main skill entered `Lock`).
    pub from: u32,
    /// Last tick the preemptive state remained active in this alive span.
    pub to: u32,
    /// Tick when the active transition finished and the preemptive skill left
    /// `Lock` (`ready_tick == from` for zero-transition skills; `None` if the
    /// unit died or the fight ended before transition finished).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ready_tick: Option<u32>,
}

/// Static sweep parameters for either the base sweep skill or its intensified
/// technology variant (such as Abyss's Vertical Sweep).
#[allow(
    clippy::struct_excessive_bools,
    reason = "mirrors native SweepSkillData and SweepSkillIntensifyTechDatas flags 1:1"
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
/// team's opening technologies; EMP disables `intensified` unless immune.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SweepRuntimeConfig {
    pub slot: u16,
    pub base: SweepParams,
    pub intensified: Option<SweepParams>,
    pub intensify_emp_immune: bool,
}

/// Minimal actor snapshot needed to compute `FightSweepSkill.CreateAttackArea`.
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
/// flag is `true` (EMP effects across commander skills, unit technologies,
/// equipment, and unit extra weapons).
#[must_use]
pub(crate) fn collect_emp_buff_ids(catalog: &CompiledCatalog) -> HashSet<u32> {
    let mut ids = HashSet::new();
    for skill in catalog.raw.commander_skills.values() {
        match &skill.effect {
            CommanderSkillEffectSpec::Buff { buff, .. }
            | CommanderSkillEffectSpec::Damage {
                buff: Some(buff), ..
            }
            | CommanderSkillEffectSpec::Terrain {
                buff: Some(buff), ..
            } if buff.disable_technology => {
                ids.insert(buff.id);
            }
            _ => {}
        }
    }
    for tech_map in catalog.raw.technologies.values() {
        for tech in tech_map.values() {
            if let Some(buff) = &tech.effect.buff
                && buff.disable_technology
            {
                ids.insert(buff.id);
            }
            if let Some(ri) = &tech.effect.buff_range_item
                && ri.buff.disable_technology
            {
                ids.insert(ri.buff.id);
            }
            if let Some(acid) = &tech.effect.dead_acid
                && acid.buff.disable_technology
            {
                ids.insert(acid.buff.id);
            }
        }
    }
    for eq in catalog.raw.equipments.values() {
        if let Some(buff) = &eq.effect.buff
            && buff.disable_technology
        {
            ids.insert(buff.id);
        }
        if let Some(ri) = &eq.effect.buff_range_item
            && ri.buff.disable_technology
        {
            ids.insert(ri.buff.id);
        }
    }
    for unit in catalog.raw.units.values() {
        for extra in &unit.extra_weapons {
            if let Some(buff) = &extra.buff
                && buff.disable_technology
            {
                ids.insert(buff.id);
            }
            if let Some(pre) = &extra.preemptive
                && let Some(buff) = &pre.buff
                && buff.disable_technology
            {
                ids.insert(buff.id);
            }
        }
    }
    ids
}

/// Resolves the deterministic `FightMech.GetSkills()` slot table and optional
/// runtime sweep configuration for a unit type on its `original_team`.
#[must_use]
pub(crate) fn resolve_unit_skills(
    catalog: &CompiledCatalog,
    unit_kind: &str,
    original_team: u32,
    layout: &Layout,
) -> (Vec<SkillSlotMeta>, Option<SweepRuntimeConfig>) {
    let Some(spec) = catalog.raw.units.get(unit_kind) else {
        return (Vec::new(), None);
    };
    let techs: HashSet<i32> = match original_team {
        0 => layout.blue.techs.iter().copied().collect(),
        1 => layout.red.techs.iter().copied().collect(),
        _ => HashSet::new(),
    };
    let mut sweep_config = None;
    let skills = spec
        .resolve_skill_slots(&techs)
        .into_iter()
        .map(|resolved| {
            let preemptive = !resolved.is_main
                && spec
                    .extra_weapons
                    .iter()
                    .any(|ew| ew.skill == resolved.skill_id && ew.preemptive.is_some());
            if sweep_config.is_none()
                && let Some(cfg) = resolve_sweep_runtime_config(
                    catalog,
                    unit_kind,
                    resolved.slot,
                    resolved.skill_id,
                    resolved.attack,
                    &techs,
                )
            {
                sweep_config = Some(cfg);
            }
            SkillSlotMeta {
                slot: resolved.slot,
                skill_id: resolved.skill_id,
                tech_id: resolved.tech_id,
                role: if resolved.is_main {
                    SkillRole::Main
                } else {
                    SkillRole::Extra
                },
                kind: SkillPathKind::from(&resolved.attack.path),
                melee: resolved.attack.melee,
                weapon_mode: resolved.attack.weapons.mode,
                fusillade: resolved.attack.weapons.fusillade.unwrap_or(false),
                preemptive,
                weapon_indices: resolved.weapon_indices,
                timing: SkillTiming::from(&resolved.attack.timing),
            }
        })
        .collect();
    (skills, sweep_config)
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "sweep duration in logic ticks is a small positive integer"
)]
fn resolve_sweep_runtime_config(
    catalog: &CompiledCatalog,
    unit_kind: &str,
    slot: u16,
    skill_id: i32,
    attack: &AttackConfig,
    techs: &HashSet<i32>,
) -> Option<SweepRuntimeConfig> {
    let AttackPath::Sweep {
        perpendicular,
        length,
        width,
        damage_times,
        damage_interval,
        ..
    } = &attack.path
    else {
        return None;
    };
    let duration_ticks = ((damage_interval.max(0.0) * f64::from((*damage_times).max(1)))
        * f64::from(TICKS_PER_SECOND))
    .round() as u32;
    let base = SweepParams {
        length_cm: i64::from(*length) * 100,
        width_cm: i64::from(*width) * 100,
        perpendicular: *perpendicular,
        reverse: false,
        fixed_direction: false,
        crosses_shields: attack.crosses_shields,
        duration_ticks: duration_ticks.max(1),
    };
    let intensify = catalog.raw.technologies.get(unit_kind).and_then(|map| {
        map.values().find(|tech| {
            techs.contains(&tech.id)
                && tech.effect.kind == "sweepSkillIntensifyTechDatas"
                && (tech.effect.sweep_skill_id == 0
                    || tech.effect.sweep_skill_id == i64::from(skill_id))
        })
    });
    let changed = |b: u32, delta: i32| {
        let total = i64::from(b) + i64::from(delta);
        if total < 1 { 0 } else { total }
    };
    let intensified = intensify.map(|tech| SweepParams {
        length_cm: changed(*length, tech.effect.sweep_length_value) * 100,
        width_cm: changed(*width, tech.effect.sweep_width_value) * 100,
        perpendicular: tech.effect.sweep_perpendicular,
        reverse: tech.effect.sweep_reverse,
        fixed_direction: tech.effect.sweep_fixed_direction,
        crosses_shields: attack.crosses_shields,
        duration_ticks: duration_ticks.max(1),
    });
    let intensify_emp_immune = intensify.is_some_and(|tech| tech.effect.ignore_electric_effect);
    Some(SweepRuntimeConfig {
        slot,
        base,
        intensified,
        intensify_emp_immune,
    })
}

/// Computes the exact sweep stroke mirroring `FightSweepSkill.CreateAttackArea`
/// and `SweepAttackPerformer.FirstPrepare`.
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
    let use_intensified =
        cfg.intensified.is_some() && (!ctx.tech_disabled || cfg.intensify_emp_immune);
    let params = if use_intensified {
        cfg.intensified.expect("checked above")
    } else {
        cfg.base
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
    spec: Option<&UnitSpec>,
    observed_skills: &[SkillState],
) {
    let fallback_skill_id = spec.map_or(0, |s| s.main_skill);
    for state in observed_skills {
        while skills.len() <= usize::from(state.skill_slot) {
            let slot = u16::try_from(skills.len()).unwrap_or(u16::MAX);
            skills.push(SkillSlotMeta {
                slot,
                skill_id: fallback_skill_id,
                tech_id: None,
                role: if slot == 0 {
                    SkillRole::Main
                } else {
                    SkillRole::Extra
                },
                kind: SkillPathKind::Direct,
                melee: false,
                weapon_mode: WeaponMode::Normal,
                fusillade: false,
                preemptive: false,
                weapon_indices: Vec::new(),
                timing: SkillTiming::default(),
            });
        }
    }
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
    interval_ticks: u32,
    attack_index: u32,
    target: Option<ObjectRef>,
    sweep: Option<SweepStroke>,
    /// `perform_count` before this cycle completed (`attack_count` baseline).
    baseline_perform: i32,
    saw_before_or_attacking: bool,
    released_counted: bool,
    completed: bool,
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
    /// Mirrors `SkillAttackController.totalAttackCount` (1-based on release,
    /// reset only on rebirth/re-initialization via `close_all`).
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
            self.close_open_cycle(slot, true);
            self.prev.remove(&slot);
            return;
        };

        let prev = self.prev.get(&slot).copied();
        let contiguous = prev.is_some_and(|p| p.tick + 1 == tick);
        if !contiguous {
            self.close_open_cycle(slot, true);
        }

        if enabled.state == SkillMachineState::Attack && enabled.attack_count >= 0 {
            self.advance_attack_cycle(tick, slot, enabled, prev.filter(|_| contiguous), sweep_ctx);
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
            completed: completed_immediately,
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
            cycle.completed = true;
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
                            skill_id: meta.skill_id,
                            from: tick,
                            to: tick,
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
            let cancelled = interrupted && !cycle.completed;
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
