//! L1 physical shield and barrier side-table (`ShieldSystem`).
//!
//! Manages three orthogonal physical shield kinds without adding fields to
//! [`Actor`] or [`Placement`]:
//! - Deployed battlefield shield contraptions (`ShieldSourceKind::Contraption`,
//!   persisting across rounds while `energy > 0`).
//! - Unit-carried dome barriers (`ShieldSourceKind::OwnerAdvanced`, following
//!   their host's live `(x, z)` coordinates, with optional timed recovery and
//!   priority-based equipment-over-tech override).
//! - Dynamically spawned temporary dome shields
//!   (`ShieldSourceKind::SpawnedTemporary`, e.g. triggered by L3 behavior actions).
//! - Personal unit energy shields (`PersonalShieldState`, absorbing any hit of
//!   `>= 1` damage with zero HP bleed-through while `energy > 0`).

use std::collections::BTreeMap;

use mechcore_frame::{
    Event, EventPayload, GaugeI32, ObjectKind, ObjectRef, PersonalShieldState, QVec3,
    ShieldControllerState, ShieldDestroyedReason, ShieldIdentity, ShieldOrigin, ShieldRoundPolicy,
    ShieldSourceKind, ShieldState,
};

use crate::{
    Error, Result,
    layout::{CompiledShieldContraption, CompiledStandingShield},
    modifier::{BoundCarriedShield, BoundPersonalShield, RuleSourceKind},
};

use super::{
    Actor, ActorMap, FightActorRef, Q32_ONE, Simulation, SkillRef, event,
    math::{
        Vector, angle_rad, fpoint_greater_than, fpoint_less_or_equal, fpoint_less_than,
        native_q32_magnitude, native_q32_magnitude_3d, normalized, q32_cos, q32_div, q32_mul,
        q32_raw_mul, q32_sin, q32_sqrt, scale, seconds_q32_to_steps, space_to_q32,
        square_magnitude,
    },
    unit_height,
};

/// Radians-to-degrees factor in Q32.32 (`180 / pi`).
const RAD_TO_DEG_Q32: i64 = 0x0039_4BB8_34C8;
/// Degrees-to-radians factor in Q32.32 (`pi / 180`).
const DEG_TO_RAD_Q32: i64 = 0x0477_D1A9;
/// Detonation and surface-aim stand-off margin outside a shield sphere: `0.5` m.
const SURFACE_MARGIN_Q32: i64 = Q32_ONE / 2;

/// One unit's active personal energy shield (highest-priority winning source).
#[derive(Debug, Clone)]
struct PersonalShield {
    source_kind: RuleSourceKind,
    emp_immune: bool,
    life_rate_q32: i64,
    active: bool,
    enabled: bool,
    energy: i64,
    max_energy: i64,
    /// Saved remaining energy fraction (Q32.32) while EMP-disabled.
    saved_fraction_q32: i64,
}

impl PersonalShield {
    const fn affected_by_emp(&self) -> bool {
        matches!(self.source_kind, RuleSourceKind::Technology) && !self.emp_immune
    }

    fn state(&self) -> PersonalShieldState {
        PersonalShieldState {
            active: self.active,
            enabled: self.enabled,
            energy: GaugeI32 {
                current: i32::try_from(self.energy).unwrap_or(i32::MAX),
                maximum: i32::try_from(self.max_energy).unwrap_or(i32::MAX),
            },
        }
    }
}

/// Carried dome barrier controller state (`ShieldSourceKind::OwnerAdvanced`).
#[derive(Debug, Clone, Copy)]
struct CarriedController {
    source_kind: RuleSourceKind,
    emp_immune: bool,
    enabled: bool,
    energy_record: i64,
    recover_ticks: Option<u64>,
    recover_due_step: Option<u64>,
}

impl CarriedController {
    const fn affected_by_emp(&self) -> bool {
        matches!(self.source_kind, RuleSourceKind::Technology) && !self.emp_immune
    }

    fn state(&self) -> ShieldControllerState {
        ShieldControllerState {
            enabled: self.enabled,
            energy_record: i32::try_from(self.energy_record).unwrap_or(i32::MAX),
            recover_due_tick: self
                .recover_due_step
                .and_then(|step| u32::try_from(step.saturating_add(1)).ok()),
        }
    }
}

/// One battlefield spherical dome shield (contraption, carried, or spawned).
#[derive(Debug, Clone)]
pub(in crate::fight) struct BattleShield {
    /// Dense MCFR shield ID (`1..=N`, assigned in `finalize_initial_shields` or at spawn).
    pub(in crate::fight) id: u64,
    /// Original owning team (never changes across host team conversion).
    pub(in crate::fight) team_id: u32,
    /// Current active-list protection group (tracks host team on conversion).
    pub(in crate::fight) group: u32,
    pub(in crate::fight) source_kind: ShieldSourceKind,
    pub(in crate::fight) round_policy: ShieldRoundPolicy,
    pub(in crate::fight) contraption_index: Option<i32>,
    /// Battlefield skill ID for airdropped `CommanderSkill` shields.
    pub(in crate::fight) skill_id: Option<u64>,
    /// Side-local standing-shield ordinal for prior-round `CommanderSkill` shields.
    pub(in crate::fight) layout_ordinal: Option<u32>,
    /// Live host unit for `OwnerAdvanced`; `None` for contraptions and `SpawnedTemporary`.
    pub(in crate::fight) owner: Option<ObjectRef>,
    /// Unit ordering tie-breaker for initial carried shields before IDs are assigned.
    initial_owner_unit_id: Option<u64>,
    pub(in crate::fight) x_q32: i64,
    pub(in crate::fight) z_q32: i64,
    pub(in crate::fight) radius_q32: i64,
    pub(in crate::fight) energy: i64,
    pub(in crate::fight) max_energy: i64,
    pub(in crate::fight) active: bool,
    /// Non-carried shields destroyed in combat are omitted from snapshots.
    pub(in crate::fight) destroyed: bool,
    /// Step on which a dynamically spawned shield was created (`None` for
    /// initial `S(0)` shields), used to record `initial_max_energy` if a
    /// `CommanderSkill` shield breaks before its first tick snapshot.
    created_step: Option<u64>,
    controller: Option<CarriedController>,
}

impl BattleShield {
    /// Strict 3D spherical containment check centered at `(x_q32, 0, z_q32)`.
    ///
    /// Returns `false` when squared distance overflows negative or equals/exceeds radius.
    #[inline]
    pub(in crate::fight) fn contains_3d(&self, x_q32: i64, y_q32: i64, z_q32: i64) -> bool {
        let dx = x_q32.saturating_sub(self.x_q32);
        let dz = z_q32.saturating_sub(self.z_q32);
        let dist = native_q32_magnitude_3d(dx, y_q32, dz);
        dist >= 0 && fpoint_less_than(dist, self.radius_q32)
    }

    /// Strict 3D spherical enclosure check for a circle of `radius_q32`
    /// centered at `(x_q32, y_q32, z_q32)`: returns `true` when this shield is
    /// active, non-destroyed, has positive energy, and 3D center distance is
    /// strictly less than `self.radius_q32 - radius_q32`.
    #[inline]
    pub(in crate::fight) fn holds_circle(
        &self,
        (x_q32, y_q32, z_q32): (i64, i64, i64),
        radius_q32: i64,
    ) -> bool {
        if !self.active || self.destroyed || self.energy <= 0 {
            return false;
        }
        let dist = native_q32_magnitude_3d(
            x_q32.saturating_sub(self.x_q32),
            y_q32,
            z_q32.saturating_sub(self.z_q32),
        );
        dist >= 0 && fpoint_less_than(dist, self.radius_q32.saturating_sub(radius_q32))
    }

    /// Computes the ray-sphere surface point `0.5` m outside this shield along
    /// the ray from `inside` (a point inside the sphere) toward `outside`.
    pub(in crate::fight) fn surface_point(&self, inside: Vector, outside: Vector) -> Vector {
        shield_surface_point(
            (self.x_q32, 0, self.z_q32),
            self.radius_q32,
            inside,
            outside,
        )
    }

    #[inline]
    pub(in crate::fight) fn position_qvec3(&self) -> QVec3 {
        QVec3 {
            x: self.x_q32,
            y: 0,
            z: self.z_q32,
        }
    }

    #[inline]
    pub(in crate::fight) const fn object_ref(&self) -> ObjectRef {
        ObjectRef::new(ObjectKind::Shield, self.id)
    }

    const fn source_kind_rank(&self) -> u8 {
        match self.source_kind {
            ShieldSourceKind::Contraption => 0,
            ShieldSourceKind::CommanderSkill => 1,
            ShieldSourceKind::OwnerAdvanced => 2,
            ShieldSourceKind::SpawnedTemporary => 3,
        }
    }
}

/// Fixed-point `asin(v)` in Q32.32 radians via `atan2(v, sqrt((1 - v)(1 + v)))`,
/// returning `None` outside `[-1, 1]` to preserve native NaN fallback behavior.
#[inline]
fn q32_asin(value: i64) -> Option<i64> {
    if !(-Q32_ONE..=Q32_ONE).contains(&value) {
        return None;
    }
    let complement = q32_mul(Q32_ONE.saturating_sub(value), Q32_ONE.saturating_add(value));
    Some(super::math::q32_atan2(
        value,
        super::math::q32_sqrt(complement),
    ))
}

/// Clamps a 3D vector to `length` using wrapping native `square_magnitude`:
/// `None` (from out-of-domain `asin`) or negative wrapped `square_magnitude`
/// leaves `vector` unchanged, matching native C# `Fix64` behavior.
#[inline]
fn shield_clamp_magnitude(vector: Vector, length: Option<i64>) -> Vector {
    let Some(length) = length else {
        return vector;
    };
    let square = square_magnitude(vector);
    if !fpoint_greater_than(square, q32_raw_mul(length, length)) {
        return vector;
    }
    let inverse = q32_div(Q32_ONE, q32_sqrt(square));
    scale(scale(vector, inverse), length)
}

/// Computes the exact ray-sphere surface point `radius + 0.5m` along the ray
/// from `inside` toward `outside`.
pub(in crate::fight) fn shield_surface_point(
    center: Vector,
    radius_q32: i64,
    inside: Vector,
    outside: Vector,
) -> Vector {
    let from_center = (
        inside.0.saturating_sub(center.0),
        inside.1.saturating_sub(center.1),
        inside.2.saturating_sub(center.2),
    );
    let dist = native_q32_magnitude_3d(from_center.0, from_center.1, from_center.2);
    let out_from_inside = (
        outside.0.saturating_sub(inside.0),
        outside.1.saturating_sub(inside.1),
        outside.2.saturating_sub(inside.2),
    );
    if fpoint_less_or_equal(dist, 0) {
        let dir = normalized(out_from_inside);
        let offset = scale(dir, radius_q32.wrapping_add(SURFACE_MARGIN_Q32));
        return (
            center.0.wrapping_add(offset.0),
            center.1.wrapping_add(offset.1),
            center.2.wrapping_add(offset.2),
        );
    }
    let to_center = (
        center.0.saturating_sub(inside.0),
        center.1.saturating_sub(inside.1),
        center.2.saturating_sub(inside.2),
    );
    let theta_deg = q32_raw_mul(angle_rad(to_center, out_from_inside), RAD_TO_DEG_Q32);
    if fpoint_less_than(theta_deg, 180_i64 << 32) {
        let theta = q32_raw_mul(theta_deg, DEG_TO_RAD_Q32);
        let across = q32_raw_mul(q32_sin(theta), dist);
        let len = q32_asin(q32_div(across, radius_q32)).map(|chord_rad| {
            let chord_deg = q32_raw_mul(chord_rad, RAD_TO_DEG_Q32);
            let chord = q32_raw_mul(chord_deg, DEG_TO_RAD_Q32);
            let along = q32_raw_mul(q32_cos(theta), dist);
            along
                .wrapping_add(q32_raw_mul(radius_q32, q32_cos(chord)))
                .wrapping_add(SURFACE_MARGIN_Q32)
        });
        let scaled = scale(out_from_inside, 100_i64 << 32);
        let step = shield_clamp_magnitude(scaled, len);
        (
            inside.0.wrapping_add(step.0),
            inside.1.wrapping_add(step.1),
            inside.2.wrapping_add(step.2),
        )
    } else {
        let out_from_center = (
            outside.0.saturating_sub(center.0),
            outside.1.saturating_sub(center.1),
            outside.2.saturating_sub(center.2),
        );
        let scaled = scale(out_from_center, 100_i64 << 32);
        let step =
            shield_clamp_magnitude(scaled, Some(radius_q32.wrapping_add(SURFACE_MARGIN_Q32)));
        (
            center.0.wrapping_add(step.0),
            center.1.wrapping_add(step.1),
            center.2.wrapping_add(step.2),
        )
    }
}

/// Side-table managing all personal and battlefield shields in a fight.
#[derive(Debug, Default)]
pub(in crate::fight) struct ShieldSystem {
    personal: BTreeMap<u64, PersonalShield>,
    shields: Vec<BattleShield>,
    /// Index into `shields` by assigned `shield_id`.
    by_id: BTreeMap<u64, usize>,
    /// Active shield indices per protection `group` (`team_id`), in `active_order`.
    active_by_group: BTreeMap<u32, Vec<usize>>,
    /// Host `unit_id` -> index into `shields` for carried dome barriers.
    owner_shield: BTreeMap<u64, usize>,
    /// Deferred `ShieldCreated` events emitted at end of `step()` sorted by `shield_id`.
    created_events: Vec<Event>,
    /// Deferred `ShieldDestroyed` events emitted at end of `step()` sorted by `shield_id`.
    destroyed_events: Vec<Event>,
}

impl ShieldSystem {
    /// Initializes pre-battle personal shields, fixed shield contraptions,
    /// standing battlefield power shields, and carried unit dome barriers
    /// (prior to final dense ID assignment in `finalize_initial_shields`).
    #[allow(clippy::too_many_lines)]
    pub(in crate::fight) fn enter(
        actors: &ActorMap,
        contraptions: &[CompiledShieldContraption],
        standing_shields: &[CompiledStandingShield],
        personal_by_formation: &BTreeMap<(u32, i32), Vec<BoundPersonalShield>>,
        carried_by_formation: &BTreeMap<(u32, i32), Vec<BoundCarriedShield>>,
    ) -> Result<Self> {
        let mut system = Self::default();

        // 1. Personal energy shields: highest `(priority, source_kind, source_id)` wins.
        if !personal_by_formation.is_empty() {
            for (&unit_id, actor) in actors {
                let key = (actor.placement.team, actor.placement.formation_index);
                let Some(candidates) = personal_by_formation.get(&key) else {
                    continue;
                };
                let Some(winner) = candidates
                    .iter()
                    .max_by_key(|c| (c.priority, c.source_kind, c.source_id))
                else {
                    continue;
                };
                let max_energy = i64::try_from(
                    (i128::from(actor.stats.max_life()) * i128::from(winner.life_rate_q32)) >> 32,
                )
                .ok()
                .filter(|&v| v >= 0 && i32::try_from(v).is_ok())
                .ok_or_else(|| {
                    Error::new(format!(
                        "unit {unit_id}: personal shield energy resolved outside 0..=i32::MAX"
                    ))
                })?;
                let travelling = actor.placement.travelling;
                system.personal.insert(
                    unit_id,
                    PersonalShield {
                        source_kind: winner.source_kind,
                        emp_immune: winner.emp_immune,
                        life_rate_q32: winner.life_rate_q32,
                        active: max_energy > 0,
                        enabled: true,
                        energy: if travelling { 0 } else { max_energy },
                        max_energy,
                        saved_fraction_q32: Q32_ONE,
                    },
                );
            }
        }

        // 2. Battlefield shield contraptions and standing battlefield power shields.
        for c in contraptions {
            system.shields.push(BattleShield {
                id: 0,
                team_id: c.team,
                group: c.team,
                source_kind: ShieldSourceKind::Contraption,
                round_policy: ShieldRoundPolicy::ResetToMax,
                contraption_index: Some(c.contraption_index),
                skill_id: None,
                layout_ordinal: None,
                owner: None,
                initial_owner_unit_id: None,
                x_q32: c.x_q32,
                z_q32: c.z_q32,
                radius_q32: c.radius_q32,
                energy: c.energy,
                max_energy: c.energy,
                active: true,
                destroyed: false,
                created_step: None,
                controller: None,
            });
        }
        for s in standing_shields {
            system.shields.push(BattleShield {
                id: 0,
                team_id: s.team,
                group: s.team,
                source_kind: ShieldSourceKind::CommanderSkill,
                round_policy: ShieldRoundPolicy::ResetToMax,
                contraption_index: None,
                skill_id: None,
                layout_ordinal: Some(s.layout_ordinal),
                owner: None,
                initial_owner_unit_id: None,
                x_q32: s.x_q32,
                z_q32: s.z_q32,
                radius_q32: s.radius_q32,
                energy: s.energy,
                max_energy: s.energy,
                active: true,
                destroyed: false,
                created_step: None,
                controller: None,
            });
        }

        // 3. Carried dome barriers: highest `(priority, source_kind, source_id)` wins.
        if !carried_by_formation.is_empty() {
            for (&unit_id, actor) in actors {
                let key = (actor.placement.team, actor.placement.formation_index);
                let Some(candidates) = carried_by_formation.get(&key) else {
                    continue;
                };
                let Some(winner) = candidates
                    .iter()
                    .max_by_key(|c| (c.priority, c.source_kind, c.source_id))
                else {
                    continue;
                };
                let travelling = actor.placement.travelling;
                let recover_ticks = winner
                    .recover_seconds_q32
                    .map(seconds_q32_to_steps)
                    .filter(|&ticks| ticks > 0);
                let energy = if travelling { 0 } else { winner.energy };
                let idx = system.shields.len();
                system.shields.push(BattleShield {
                    id: 0,
                    team_id: actor.placement.team,
                    group: actor.placement.team,
                    source_kind: ShieldSourceKind::OwnerAdvanced,
                    round_policy: ShieldRoundPolicy::ResetToMax,
                    contraption_index: None,
                    skill_id: None,
                    layout_ordinal: None,
                    owner: Some(ObjectRef::new(ObjectKind::Unit, unit_id)),
                    initial_owner_unit_id: Some(unit_id),
                    x_q32: actor.x_q32,
                    z_q32: actor.z_q32,
                    radius_q32: winner.radius_q32,
                    energy,
                    max_energy: winner.energy,
                    active: !travelling,
                    destroyed: false,
                    created_step: None,
                    controller: Some(CarriedController {
                        source_kind: winner.source_kind,
                        emp_immune: winner.emp_immune,
                        enabled: true,
                        energy_record: 0,
                        recover_ticks,
                        recover_due_step: None,
                    }),
                });
                system.owner_shield.insert(unit_id, idx);
            }
        }

        Ok(system)
    }

    #[inline]
    pub(in crate::fight) fn has_battle_shields(&self) -> bool {
        !self.shields.is_empty()
    }

    #[inline]
    pub(in crate::fight) fn get(&self, shield_id: u64) -> Option<&BattleShield> {
        self.by_id.get(&shield_id).map(|&idx| &self.shields[idx])
    }

    #[inline]
    pub(in crate::fight) fn is_active(&self, shield_id: u64) -> bool {
        self.get(shield_id)
            .is_some_and(|s| s.active && !s.destroyed && s.energy > 0)
    }

    /// Recomputes a living non-travelling unit's personal shield capacity and
    /// energy after a max-life change (keeping full energy if full, or scaling
    /// proportionally via the rounded Q32.32 energy ratio).
    pub(in crate::fight) fn refresh_personal_shield_on_max_life(
        &mut self,
        unit_id: u64,
        max_life: i64,
    ) {
        let Some(shield) = self.personal.get_mut(&unit_id) else {
            return;
        };
        if shield.max_energy < 1 {
            return;
        }
        let maximum = super::math::q32_mul(max_life << 32, shield.life_rate_q32) >> 32;
        shield.energy = if shield.energy == shield.max_energy {
            maximum
        } else {
            let old = i128::from(shield.max_energy);
            let share = ((i128::from(shield.energy) << 32) + old / 2) / old;
            i64::try_from((share * i128::from(maximum)) >> 32)
                .expect("a share of personal shield maximum fits i64")
        };
        shield.max_energy = maximum;
    }

    #[inline]
    pub(in crate::fight) fn personal_shield_state(&self, unit_id: u64) -> PersonalShieldState {
        self.personal.get(&unit_id).map_or(
            PersonalShieldState {
                active: false,
                enabled: true,
                energy: GaugeI32 {
                    current: 0,
                    maximum: 0,
                },
            },
            PersonalShield::state,
        )
    }

    /// Returns whether `unit_id` currently has positive personal shield energy
    /// (regardless of `enabled`), used by `Execute` pre-damage guards.
    #[inline]
    pub(in crate::fight) fn personal_shield_energy(&self, unit_id: u64) -> i64 {
        self.personal.get(&unit_id).map_or(0, |s| s.energy)
    }

    /// Projects all non-destroyed battlefield shields into canonical MCFR snapshots.
    pub(in crate::fight) fn snapshots(&self) -> Vec<ShieldState> {
        if self.shields.is_empty() {
            return Vec::new();
        }
        let mut active_orders = BTreeMap::<u64, u32>::new();
        for list in self.active_by_group.values() {
            for (pos, &idx) in list.iter().enumerate() {
                let id = self.shields[idx].id;
                active_orders.insert(
                    id,
                    u32::try_from(pos).expect("active shield order fits u32"),
                );
            }
        }
        let mut out: Vec<ShieldState> = self
            .shields
            .iter()
            .filter(|s| !s.destroyed)
            .map(|s| ShieldState {
                shield_id: s.id,
                team_id: s.team_id,
                source_kind: s.source_kind,
                round_policy: s.round_policy,
                position: s.position_qvec3(),
                radius: s.radius_q32,
                energy: GaugeI32 {
                    current: i32::try_from(s.energy).unwrap_or(i32::MAX),
                    maximum: i32::try_from(s.max_energy).unwrap_or(i32::MAX),
                },
                active: s.active,
                active_order: s.active.then(|| active_orders[&s.id]),
                owner: s.owner,
                controller: s.controller.map(|c| c.state()),
            })
            .collect();
        out.sort_by_key(|s| s.shield_id);
        out
    }

    /// Returns surviving shield contraption indices for `team` in strictly ascending order.
    pub(in crate::fight) fn retained_contraptions(&self, team: u32) -> Vec<i32> {
        let mut out: Vec<i32> = self
            .shields
            .iter()
            .filter(|s| {
                s.team_id == team
                    && s.source_kind == ShieldSourceKind::Contraption
                    && !s.destroyed
                    && s.energy > 0
            })
            .filter_map(|s| s.contraption_index)
            .collect();
        out.sort_unstable();
        out
    }

    fn remove_from_active_list(&mut self, idx: usize) {
        let group = self.shields[idx].group;
        if let Some(list) = self.active_by_group.get_mut(&group) {
            list.retain(|&entry| entry != idx);
        }
    }

    fn append_to_active_list(&mut self, idx: usize) {
        let group = self.shields[idx].group;
        let list = self.active_by_group.entry(group).or_default();
        if !list.contains(&idx) {
            list.push(idx);
        }
    }

    /// Returns all currently active enemy shields (`group != shooter_team`) containing
    /// `(x_q32, y_q32, z_q32)`, sorted ascending by `ObjectRef`.
    pub(in crate::fight) fn enemy_shields_containing(
        &self,
        shooter_team: u32,
        x_q32: i64,
        y_q32: i64,
        z_q32: i64,
    ) -> Vec<ObjectRef> {
        if self.active_by_group.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for (&group, indices) in &self.active_by_group {
            if group == shooter_team {
                continue;
            }
            for &idx in indices {
                let shield = &self.shields[idx];
                if shield.active
                    && !shield.destroyed
                    && shield.energy > 0
                    && shield.contains_3d(x_q32, y_q32, z_q32)
                {
                    out.push(shield.object_ref());
                }
            }
        }
        out.sort();
        out
    }

    /// Finds the active standing shield (across either side) containing `now`
    /// that minimizes `dist_3d(prev, (shield.x, 0, shield.z)) - shield.radius`,
    /// used for falling terrain-power interception.
    pub(in crate::fight) fn first_any_shield_containing_nearest(
        &self,
        now: Vector,
        prev: Vector,
    ) -> Option<u64> {
        let mut best: Option<(i64, u64)> = None;
        for indices in self.active_by_group.values() {
            for &idx in indices {
                let shield = &self.shields[idx];
                if !shield.active || shield.destroyed || shield.energy <= 0 {
                    continue;
                }
                if !shield.contains_3d(now.0, now.1, now.2) {
                    continue;
                }
                let score = native_q32_magnitude_3d(
                    prev.0.saturating_sub(shield.x_q32),
                    prev.1,
                    prev.2.saturating_sub(shield.z_q32),
                )
                .saturating_sub(shield.radius_q32);
                if best.is_none_or(|(best_score, _)| score < best_score) {
                    best = Some((score, shield.id));
                }
            }
        }
        best.map(|(_, id)| id)
    }

    /// Returns `(x_q32, z_q32, radius_q32)` for every active standing shield
    /// (across both sides) whose ground circle overlaps `(cx, cz, radius_q32)`.
    pub(in crate::fight) fn active_shields_overlapping_2d(
        &self,
        cx: i64,
        cz: i64,
        radius_q32: i64,
    ) -> Vec<(i64, i64, i64)> {
        let mut out = Vec::new();
        for indices in self.active_by_group.values() {
            for &idx in indices {
                let shield = &self.shields[idx];
                if !shield.active || shield.destroyed || shield.energy <= 0 {
                    continue;
                }
                let dist = native_q32_magnitude(
                    shield.x_q32.saturating_sub(cx),
                    shield.z_q32.saturating_sub(cz),
                );
                if fpoint_less_or_equal(dist, radius_q32.saturating_add(shield.radius_q32)) {
                    out.push((shield.x_q32, shield.z_q32, shield.radius_q32));
                }
            }
        }
        out
    }

    /// Returns whether any active standing shield (of either team) with
    /// remaining energy strictly encloses in 3D the circle of `radius_q32`
    /// centered at `pos`.
    pub(in crate::fight) fn any_active_shield_holds_circle(
        &self,
        pos: Vector,
        radius_q32: i64,
    ) -> bool {
        self.active_by_group.values().any(|indices| {
            indices
                .iter()
                .any(|&idx| self.shields[idx].holds_circle(pos, radius_q32))
        })
    }

    /// Returns whether any active standing shield owned by `team` contains 3D `pos`.
    pub(in crate::fight) fn has_friendly_shield_containing(&self, team: u32, pos: Vector) -> bool {
        let Some(indices) = self.active_by_group.get(&team) else {
            return false;
        };
        indices.iter().any(|&idx| {
            let shield = &self.shields[idx];
            shield.active
                && !shield.destroyed
                && shield.energy > 0
                && shield.contains_3d(pos.0, pos.1, pos.2)
        })
    }

    /// Finds the first active enemy shield (`group != shooter_team`) in active-list
    /// order containing `(x_q32, y_q32, z_q32)` and not listed in `excluded`.
    pub(in crate::fight) fn first_enemy_shield_containing(
        &self,
        shooter_team: u32,
        x_q32: i64,
        y_q32: i64,
        z_q32: i64,
        excluded: &[ObjectRef],
    ) -> Option<u64> {
        for (&group, indices) in &self.active_by_group {
            if group == shooter_team {
                continue;
            }
            for &idx in indices {
                let shield = &self.shields[idx];
                if !shield.active || shield.destroyed || shield.energy <= 0 {
                    continue;
                }
                if excluded.contains(&shield.object_ref()) {
                    continue;
                }
                if shield.contains_3d(x_q32, y_q32, z_q32) {
                    return Some(shield.id);
                }
            }
        }
        None
    }

    /// Finds the first active enemy shield (`group != attacker_team`) containing
    /// `target_pos` while NOT containing `attacker_pos`.
    pub(in crate::fight) fn first_blocking_enemy_shield(
        &self,
        attacker_team: u32,
        attacker_pos: Vector,
        target_pos: Vector,
    ) -> Option<u64> {
        for (&group, indices) in &self.active_by_group {
            if group == attacker_team {
                continue;
            }
            for &idx in indices {
                let shield = &self.shields[idx];
                if !shield.active || shield.destroyed || shield.energy <= 0 {
                    continue;
                }
                if shield.contains_3d(attacker_pos.0, attacker_pos.1, attacker_pos.2) {
                    continue;
                }
                if shield.contains_3d(target_pos.0, target_pos.1, target_pos.2) {
                    return Some(shield.id);
                }
            }
        }
        None
    }

    /// Returns whether `shield_id` is an active enemy shield (`group != attacker_team`)
    /// that covers `target_pos` while not containing `attacker_pos`.
    pub(in crate::fight) fn is_blocking_enemy_shield(
        &self,
        shield_id: u64,
        attacker_team: u32,
        attacker_pos: Vector,
        target_pos: Vector,
    ) -> bool {
        let Some(shield) = self.get(shield_id) else {
            return false;
        };
        shield.active
            && !shield.destroyed
            && shield.energy > 0
            && shield.group != attacker_team
            && !shield.contains_3d(attacker_pos.0, attacker_pos.1, attacker_pos.2)
            && shield.contains_3d(target_pos.0, target_pos.1, target_pos.2)
    }

    /// Returns the first active shield whose team is struck by
    /// `(attacker_team, hits_friendly)` that covers `target_pos`
    /// (`target_team == shield.group`) while not containing `attacker_pos`.
    pub(in crate::fight) fn first_blocking_shield_for_target(
        &self,
        attacker_team: u32,
        hits_friendly: bool,
        target_team: u32,
        attacker_pos: Vector,
        target_pos: Vector,
    ) -> Option<u64> {
        if !hits_friendly && target_team == attacker_team {
            return None;
        }
        let indices = self.active_by_group.get(&target_team)?;
        for &idx in indices {
            let shield = &self.shields[idx];
            if !shield.active || shield.destroyed || shield.energy <= 0 {
                continue;
            }
            if shield.contains_3d(attacker_pos.0, attacker_pos.1, attacker_pos.2) {
                continue;
            }
            if shield.contains_3d(target_pos.0, target_pos.1, target_pos.2) {
                return Some(shield.id);
            }
        }
        None
    }

    /// Returns all active shields in standing / active-list order belonging to
    /// teams struck by `(attacker_team, hits_friendly)` that should absorb
    /// splash damage centered at `center_pos` with radius `splash_radius_q32`:
    /// - `primary_shield`, if active and struck, is always included;
    /// - any other active struck shield not containing `center_pos` whose 2D
    ///   circle intersects `splash_radius_q32` (`dist_2d - shield_radius <= splash_radius`)
    ///   or that is listed in `extra_blocked`.
    pub(in crate::fight) fn shields_for_splash(
        &self,
        attacker_team: u32,
        hits_friendly: bool,
        center_pos: Vector,
        splash_radius_q32: i64,
        primary_shield: Option<u64>,
        extra_blocked: &[u64],
    ) -> Vec<u64> {
        let mut out = Vec::new();
        if self.active_by_group.is_empty() || splash_radius_q32 <= 0 {
            return out;
        }
        for (&group, indices) in &self.active_by_group {
            if !hits_friendly && group == attacker_team {
                continue;
            }
            for &idx in indices {
                let shield = &self.shields[idx];
                if !shield.active || shield.destroyed || shield.energy <= 0 {
                    continue;
                }
                if primary_shield == Some(shield.id) {
                    out.push(shield.id);
                    continue;
                }
                if shield.contains_3d(center_pos.0, center_pos.1, center_pos.2) {
                    continue;
                }
                if extra_blocked.contains(&shield.id) {
                    out.push(shield.id);
                    continue;
                }
                let dx = center_pos.0.saturating_sub(shield.x_q32);
                let dz = center_pos.2.saturating_sub(shield.z_q32);
                let dist_2d = native_q32_magnitude(dx, dz);
                let edge_dist = dist_2d.saturating_sub(shield.radius_q32);
                if dist_2d >= 0 && fpoint_less_or_equal(edge_dist, splash_radius_q32) {
                    out.push(shield.id);
                }
            }
        }
        out
    }

    /// Finds the nearest active enemy shield blocking `target_pos` from `attacker_pos`
    /// subject to the skill targeting range gate `[min_range, max_range]`.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::fight) fn find_blocking_shield_for_skill(
        &self,
        attacker_team: u32,
        attacker_pos: Vector,
        attacker_radius_q32: i64,
        target_pos: Vector,
        target_radius_q32: i64,
        min_range_q32: i64,
        max_range_q32: i64,
    ) -> Option<u64> {
        if self.active_by_group.is_empty() {
            return None;
        }
        let mut best: Option<(i64, u64)> = None;
        for (&group, indices) in &self.active_by_group {
            if group == attacker_team {
                continue;
            }
            for &idx in indices {
                let shield = &self.shields[idx];
                if !shield.active || shield.destroyed || shield.energy <= 0 {
                    continue;
                }
                if shield.contains_3d(attacker_pos.0, attacker_pos.1, attacker_pos.2) {
                    continue;
                }
                if !shield.contains_3d(target_pos.0, target_pos.1, target_pos.2) {
                    continue;
                }
                let center_dist = native_q32_magnitude_3d(
                    shield.x_q32.saturating_sub(attacker_pos.0),
                    0_i64.saturating_sub(attacker_pos.1),
                    shield.z_q32.saturating_sub(attacker_pos.2),
                );
                let gap = center_dist
                    .saturating_sub(attacker_radius_q32)
                    .saturating_sub(shield.radius_q32)
                    .saturating_sub(target_radius_q32)
                    .max(0);
                if gap < min_range_q32 || gap > max_range_q32 {
                    continue;
                }
                if best.is_none_or(|(best_dist, _)| fpoint_less_than(center_dist, best_dist)) {
                    best = Some((center_dist, shield.id));
                }
            }
        }
        best.map(|(_, id)| id)
    }

    /// Finds the first active enemy shield covering `target_pos` whose 2D center
    /// is strictly closer to `attacker_2d` than `corridor_center_2d`, for sweep
    /// corridor re-centering.
    pub(in crate::fight) fn find_sweep_recenter_shield(
        &self,
        attacker_team: u32,
        attacker_pos: Vector,
        target_pos: Vector,
        corridor_center_2d: (i64, i64),
    ) -> Option<(i64, i64)> {
        let dx_c = corridor_center_2d.0.saturating_sub(attacker_pos.0);
        let dz_c = corridor_center_2d.1.saturating_sub(attacker_pos.2);
        let corridor_sq = q32_mul(dx_c, dx_c).saturating_add(q32_mul(dz_c, dz_c));
        for (&group, indices) in &self.active_by_group {
            if group == attacker_team {
                continue;
            }
            for &idx in indices {
                let shield = &self.shields[idx];
                if !shield.active || shield.destroyed || shield.energy <= 0 {
                    continue;
                }
                if shield.contains_3d(attacker_pos.0, attacker_pos.1, attacker_pos.2) {
                    continue;
                }
                if !shield.contains_3d(target_pos.0, target_pos.1, target_pos.2) {
                    continue;
                }
                let dx_s = shield.x_q32.saturating_sub(attacker_pos.0);
                let dz_s = shield.z_q32.saturating_sub(attacker_pos.2);
                let shield_sq = q32_mul(dx_s, dx_s).saturating_add(q32_mul(dz_s, dz_s));
                if fpoint_less_than(shield_sq, corridor_sq) {
                    return Some((shield.x_q32, shield.z_q32));
                }
            }
        }
        None
    }
}

impl Simulation {
    /// Finalizes initial active lists, dense MCFR `shield_id`s (`1..=N`), and
    /// `ShieldIdentity` manifest entries right before `S(0)` capture.
    #[allow(clippy::too_many_lines)]
    pub(in crate::fight) fn finalize_initial_shields(&mut self) -> Result<()> {
        if self.shields.shields.is_empty() {
            return Ok(());
        }
        // Build per-team active order: all active initial shields (fixed
        // contraptions, standing power shields, and active carried domes)
        // sorted together by `(x, z, energy, radius)`.
        let mut active_order_by_idx = BTreeMap::<usize, u32>::new();
        for team in [0_u32, 1] {
            let mut active: Vec<usize> = self
                .shields
                .shields
                .iter()
                .enumerate()
                .filter(|(_, s)| s.group == team && s.active)
                .map(|(i, _)| i)
                .collect();
            active.sort_by_key(|&i| {
                let s = &self.shields.shields[i];
                (
                    s.x_q32,
                    s.z_q32,
                    s.energy,
                    s.radius_q32,
                    s.source_kind_rank(),
                    s.contraption_index,
                    s.layout_ordinal,
                    s.initial_owner_unit_id.unwrap_or(0),
                )
            });

            for (pos, &idx) in active.iter().enumerate() {
                active_order_by_idx.insert(idx, u32::try_from(pos).expect("order fits u32"));
            }
            if !active.is_empty() {
                self.shields.active_by_group.insert(team, active);
            }
        }

        // Assign dense `1..=N` IDs across all unfinalized initial shields sorted by:
        // `(team_id, !active, active_order, inactive_key)`.
        let mut id_order: Vec<usize> = (0..self.shields.shields.len())
            .filter(|&i| self.shields.shields[i].id == 0)
            .collect();
        id_order.sort_by_key(|&i| {
            let s = &self.shields.shields[i];
            (
                s.team_id,
                !s.active,
                active_order_by_idx.get(&i).copied().unwrap_or(u32::MAX),
                s.source_kind_rank(),
                s.initial_owner_unit_id.unwrap_or(0),
                s.x_q32,
                s.z_q32,
                s.radius_q32,
                s.max_energy,
                s.energy,
                s.contraption_index,
            )
        });

        for idx in id_order {
            let shield_id = self.ids.objects.allocate_object(ObjectKind::Shield)?.id;
            let s = &mut self.shields.shields[idx];
            s.id = shield_id;
            self.shields.by_id.insert(shield_id, idx);
            let source = match s.source_kind {
                ShieldSourceKind::Contraption => ShieldOrigin::Contraption {
                    contraption_index: s
                        .contraption_index
                        .expect("contraption shield carries contraption_index"),
                },
                ShieldSourceKind::OwnerAdvanced => ShieldOrigin::OwnerAdvanced {
                    owner: s.owner.expect("carried shield carries owner"),
                },
                ShieldSourceKind::SpawnedTemporary => ShieldOrigin::SpawnedTemporary {
                    owner: s
                        .owner
                        .unwrap_or_else(|| ObjectRef::new(ObjectKind::Unit, 0)),
                },
                ShieldSourceKind::CommanderSkill => ShieldOrigin::CommanderSkill {
                    skill_id: s.skill_id,
                    layout_ordinal: s.layout_ordinal,
                },
            };
            self.manifest.shields.push(ShieldIdentity {
                initial_max_energy: None,
                shield_id,
                team_id: s.team_id,
                source,
            });
        }
        self.manifest.shields.sort_by_key(|s| s.shield_id);
        Ok(())
    }

    /// Stage 3 carried-shield recovery tick (runs after `update_translations`,
    /// before `update_squad_links`).
    pub(in crate::fight) fn update_shield_recovery(&mut self, step: u64) {
        if self.shields.owner_shield.is_empty() {
            return;
        }
        let entries: Vec<(u64, usize)> = self
            .shields
            .owner_shield
            .iter()
            .map(|(&uid, &idx)| (uid, idx))
            .collect();
        for (unit_id, idx) in entries {
            if !self.actors.get(&unit_id).is_some_and(Actor::alive) || self.is_travelling(unit_id) {
                continue;
            }
            let Some(ctrl) = self.shields.shields[idx].controller else {
                continue;
            };
            let Some(recover_ticks) = ctrl.recover_ticks else {
                continue;
            };
            if !ctrl.enabled {
                continue;
            }
            let tech_disabled = self.is_tech_disabled(unit_id);
            let shield = &mut self.shields.shields[idx];
            if shield.energy > 0 {
                if let Some(c) = &mut shield.controller {
                    c.recover_due_step = Some(step.saturating_add(recover_ticks));
                }
            } else if step >= ctrl.recover_due_step.unwrap_or(0) && !tech_disabled {
                shield.energy = shield.max_energy;
                shield.active = true;
                if let Some(c) = &mut shield.controller {
                    c.recover_due_step = Some(step.saturating_add(recover_ticks));
                }
                self.shields.append_to_active_list(idx);
            }
        }
    }

    /// Moves any carried barrier owned by `unit_id` to `(x_q32, z_q32)`.
    pub(in crate::fight) fn on_shield_unit_moved(&mut self, unit_id: u64, x_q32: i64, z_q32: i64) {
        if let Some(&idx) = self.shields.owner_shield.get(&unit_id) {
            let shield = &mut self.shields.shields[idx];
            shield.x_q32 = x_q32;
            shield.z_q32 = z_q32;
        }
    }

    /// Registers and activates personal/carried shields for a mid-battle
    /// joining summoned unit.
    pub(in crate::fight) fn join_shields_unit(
        &mut self,
        unit_id: u64,
        personal: &[BoundPersonalShield],
        carried: &[BoundCarriedShield],
    ) -> Result<()> {
        if let Some(winner) = personal
            .iter()
            .max_by_key(|c| (c.priority, c.source_kind, c.source_id))
        {
            let max_life = self.actors[&unit_id].stats.max_life();
            let max_energy =
                i64::try_from((i128::from(max_life) * i128::from(winner.life_rate_q32)) >> 32)
                    .ok()
                    .filter(|&v| v >= 0 && i32::try_from(v).is_ok())
                    .ok_or_else(|| {
                        Error::new(format!(
                            "unit {unit_id}: personal shield energy resolved outside 0..=i32::MAX"
                        ))
                    })?;
            self.shields.personal.insert(
                unit_id,
                PersonalShield {
                    source_kind: winner.source_kind,
                    emp_immune: winner.emp_immune,
                    life_rate_q32: winner.life_rate_q32,
                    active: max_energy > 0,
                    enabled: true,
                    energy: max_energy,
                    max_energy,
                    saved_fraction_q32: Q32_ONE,
                },
            );
        }
        if let Some(winner) = carried
            .iter()
            .max_by_key(|c| (c.priority, c.source_kind, c.source_id))
        {
            let (team_id, x_q32, z_q32) = {
                let actor = &self.actors[&unit_id];
                (actor.placement.team, actor.x_q32, actor.z_q32)
            };
            let recover_ticks = winner
                .recover_seconds_q32
                .map(seconds_q32_to_steps)
                .filter(|&ticks| ticks > 0);
            let shield_id = self.ids.objects.allocate_object(ObjectKind::Shield)?.id;
            let idx = self.shields.shields.len();
            self.shields.shields.push(BattleShield {
                id: shield_id,
                team_id,
                group: team_id,
                source_kind: ShieldSourceKind::OwnerAdvanced,
                round_policy: ShieldRoundPolicy::ResetToMax,
                contraption_index: None,
                skill_id: None,
                layout_ordinal: None,
                owner: Some(ObjectRef::new(ObjectKind::Unit, unit_id)),
                initial_owner_unit_id: None,
                x_q32,
                z_q32,
                radius_q32: winner.radius_q32,
                energy: winner.energy,
                max_energy: winner.energy,
                active: true,
                destroyed: false,
                created_step: Some(self.step_now),
                controller: Some(CarriedController {
                    source_kind: winner.source_kind,
                    emp_immune: winner.emp_immune,
                    enabled: true,
                    energy_record: 0,
                    recover_ticks,
                    recover_due_step: None,
                }),
            });
            self.shields.by_id.insert(shield_id, idx);
            self.shields.owner_shield.insert(unit_id, idx);
            self.shields.append_to_active_list(idx);
            self.manifest.shields.push(ShieldIdentity {
                initial_max_energy: None,
                shield_id,
                team_id,
                source: ShieldOrigin::OwnerAdvanced {
                    owner: ObjectRef::new(ObjectKind::Unit, unit_id),
                },
            });
            self.manifest.shields.sort_by_key(|s| s.shield_id);
            self.shields.created_events.push(event(
                Some(ObjectRef::new(ObjectKind::Shield, shield_id)),
                Some(ObjectRef::new(ObjectKind::Unit, unit_id)),
                Some(team_id),
                None,
                EventPayload::ShieldCreated {
                    position: QVec3 {
                        x: x_q32,
                        y: 0,
                        z: z_q32,
                    },
                    source_kind: ShieldSourceKind::OwnerAdvanced,
                    team_id,
                },
            ));
        }
        Ok(())
    }

    /// Raises an arriving flank-travelling unit's personal shield and carried
    /// barrier at full energy, appending any carried barrier to the end of its
    /// team's active shield list.
    pub(in crate::fight) fn on_shield_unit_arrived(&mut self, unit_id: u64) {
        if !self.actors.get(&unit_id).is_some_and(Actor::alive) {
            return;
        }
        let tech_disabled = self.is_tech_disabled(unit_id);
        if let Some(ps) = self.shields.personal.get_mut(&unit_id)
            && ps.active
            && ps.enabled
            && (!ps.affected_by_emp() || !tech_disabled)
        {
            ps.energy = ps.max_energy;
        }
        let Some(&idx) = self.shields.owner_shield.get(&unit_id) else {
            return;
        };
        let (x_q32, z_q32, team) = {
            let actor = &self.actors[&unit_id];
            (actor.x_q32, actor.z_q32, actor.placement.team)
        };
        let shield = &mut self.shields.shields[idx];
        shield.x_q32 = x_q32;
        shield.z_q32 = z_q32;
        shield.group = team;
        let can_enable = shield
            .controller
            .is_none_or(|c| c.enabled && (!c.affected_by_emp() || !tech_disabled));
        if can_enable {
            shield.energy = shield.max_energy;
            shield.active = true;
            self.shields.append_to_active_list(idx);
        }
    }

    /// Moves a unit's carried barrier active-list membership to `new_team`
    /// while preserving its original `team_id`.
    pub(in crate::fight) fn on_shield_team_changed(&mut self, unit_id: u64, new_team: u32) {
        let Some(&idx) = self.shields.owner_shield.get(&unit_id) else {
            return;
        };
        let was_active = self.shields.shields[idx].active;
        if was_active {
            self.shields.remove_from_active_list(idx);
        }
        self.shields.shields[idx].group = new_team;
        if was_active {
            self.shields.append_to_active_list(idx);
        }
    }

    /// Deactivates a carried barrier when its host unit dies (during end-of-tick
    /// death cleanup, after same-tick projectiles finish). Emits no
    /// `ShieldDestroyed` event and retains the inactive row in MCFR snapshots.
    pub(in crate::fight) fn on_shield_unit_dead(&mut self, unit_id: u64) {
        let Some(&idx) = self.shields.owner_shield.get(&unit_id) else {
            return;
        };
        if self.shields.shields[idx].active {
            self.shields.remove_from_active_list(idx);
        }
        let shield = &mut self.shields.shields[idx];
        shield.active = false;
        shield.energy = 0;
    }

    /// Spawns a temporary unattached dome shield (`SpawnedTemporary`) at
    /// `owner_unit_id`'s current `(x, z)` coordinates and queues `ShieldCreated`.
    pub(in crate::fight) fn spawn_temporary_shield(
        &mut self,
        owner_unit_id: u64,
        radius_q32: i64,
        energy: i64,
    ) -> Result<u64> {
        if radius_q32 <= 0 || energy <= 0 || i32::try_from(energy).is_err() {
            return Err(Error::new(
                "spawned temporary shield parameters are out of range",
            ));
        }
        let (team_id, x_q32, z_q32) = {
            let actor = self
                .actors
                .get(&owner_unit_id)
                .ok_or_else(|| Error::new("temporary shield spawner unit is absent"))?;
            (actor.placement.team, actor.x_q32, actor.z_q32)
        };
        let shield_id = self.ids.objects.allocate_object(ObjectKind::Shield)?.id;
        let idx = self.shields.shields.len();
        self.shields.shields.push(BattleShield {
            id: shield_id,
            team_id,
            group: team_id,
            source_kind: ShieldSourceKind::SpawnedTemporary,
            round_policy: ShieldRoundPolicy::DestroyAtRoundEnd,
            contraption_index: None,
            skill_id: None,
            layout_ordinal: None,
            owner: None,
            initial_owner_unit_id: None,
            x_q32,
            z_q32,
            radius_q32,
            energy,
            max_energy: energy,
            active: true,
            destroyed: false,
            created_step: Some(self.step_now),
            controller: None,
        });
        self.shields.by_id.insert(shield_id, idx);
        self.shields.append_to_active_list(idx);
        self.manifest.shields.push(ShieldIdentity {
            initial_max_energy: None,
            shield_id,
            team_id,
            source: ShieldOrigin::SpawnedTemporary {
                owner: ObjectRef::new(ObjectKind::Unit, owner_unit_id),
            },
        });
        self.manifest.shields.sort_by_key(|s| s.shield_id);
        self.shields.created_events.push(event(
            Some(ObjectRef::new(ObjectKind::Shield, shield_id)),
            Some(ObjectRef::new(ObjectKind::Unit, owner_unit_id)),
            Some(team_id),
            None,
            EventPayload::ShieldCreated {
                position: QVec3 {
                    x: x_q32,
                    y: 0,
                    z: z_q32,
                },
                source_kind: ShieldSourceKind::SpawnedTemporary,
                team_id,
            },
        ));
        Ok(shield_id)
    }

    /// Spawns a battlefield power dome shield (`CommanderSkill`) at `(x_q32, z_q32)`
    /// attributed to `BattleSkill(skill_id)` and queues `ShieldCreated`.
    pub(in crate::fight) fn spawn_commander_skill_shield(
        &mut self,
        team_id: u32,
        skill_id: u64,
        x_q32: i64,
        z_q32: i64,
        radius_q32: i64,
        energy: i64,
    ) -> Result<u64> {
        if radius_q32 <= 0 || energy <= 0 || i32::try_from(energy).is_err() {
            return Err(Error::new(
                "commander skill shield parameters are out of range",
            ));
        }
        let shield_id = self.ids.objects.allocate_object(ObjectKind::Shield)?.id;
        let idx = self.shields.shields.len();
        self.shields.shields.push(BattleShield {
            id: shield_id,
            team_id,
            group: team_id,
            source_kind: ShieldSourceKind::CommanderSkill,
            round_policy: ShieldRoundPolicy::ResetToMax,
            contraption_index: None,
            skill_id: Some(skill_id),
            layout_ordinal: None,
            owner: None,
            initial_owner_unit_id: None,
            x_q32,
            z_q32,
            radius_q32,
            energy,
            max_energy: energy,
            active: true,
            destroyed: false,
            created_step: Some(self.step_now),
            controller: None,
        });
        self.shields.by_id.insert(shield_id, idx);
        self.shields.append_to_active_list(idx);
        self.manifest.shields.push(ShieldIdentity {
            initial_max_energy: None,
            shield_id,
            team_id,
            source: ShieldOrigin::CommanderSkill {
                skill_id: Some(skill_id),
                layout_ordinal: None,
            },
        });
        self.manifest.shields.sort_by_key(|s| s.shield_id);
        self.shields.created_events.push(event(
            Some(ObjectRef::new(ObjectKind::Shield, shield_id)),
            Some(ObjectRef::new(ObjectKind::BattleSkill, skill_id)),
            Some(team_id),
            None,
            EventPayload::ShieldCreated {
                position: QVec3 {
                    x: x_q32,
                    y: 0,
                    z: z_q32,
                },
                source_kind: ShieldSourceKind::CommanderSkill,
                team_id,
            },
        ));
        Ok(shield_id)
    }

    /// Returns whether `unit_id` currently has an active personal shield with
    /// remaining energy > 0.
    pub(in crate::fight) fn personal_shield_available(&self, unit_id: u64) -> bool {
        self.shields
            .personal
            .get(&unit_id)
            .is_some_and(|s| s.active && s.enabled && s.energy > 0)
    }

    /// Returns the first active friendly battlefield shield containing `target`.
    pub(in crate::fight) fn shield_around(&self, target: FightActorRef) -> Option<u64> {
        if !self.shields.has_battle_shields() {
            return None;
        }
        let team = self.fight_actor(target)?.team;
        let (x_q32, y_q32, z_q32) = self.fight_actor_3d_pos(target)?;
        self.shields
            .active_by_group
            .get(&team)?
            .iter()
            .filter_map(|&idx| self.shields.shields.get(idx))
            .find(|s| {
                s.active && !s.destroyed && s.energy > 0 && s.contains_3d(x_q32, y_q32, z_q32)
            })
            .map(|s| s.id)
    }

    /// Returns the shield's world transform `(x_q32, z_q32, body_radius)`:
    /// the host unit's transform and collision radius when carried, or the
    /// placed shield's fixed position with radius `0` (spherical coverage
    /// radius is stored separately on the shield).
    pub(in crate::fight) fn shield_transform(&self, shield_id: u64) -> Option<(i64, i64, i64)> {
        let shield = self.shields.get(shield_id)?;
        if !shield.active || shield.destroyed || shield.energy <= 0 {
            return None;
        }
        if let Some(owner) = shield.owner.filter(|o| o.kind == ObjectKind::Unit) {
            let actor = self.fight_actor(FightActorRef::Unit(owner.id))?;
            Some((actor.x_q32, actor.z_q32, actor.radius))
        } else {
            Some((shield.x_q32, shield.z_q32, 0))
        }
    }

    /// Absorbs `amount` into `unit_id`'s active personal energy shield if energy > 0.
    /// Returns `Some(actual_absorbed)` when absorbed (preventing HP loss), or
    /// `None` when no active personal shield energy remains.
    pub(in crate::fight) fn absorb_personal_shield(
        &mut self,
        unit_id: u64,
        amount: i64,
    ) -> Option<i64> {
        let shield = self.shields.personal.get_mut(&unit_id)?;
        if !shield.active || !shield.enabled || shield.energy <= 0 || amount <= 0 {
            return None;
        }
        let actual = shield.energy.min(amount);
        shield.energy = shield.energy.saturating_sub(actual);
        Some(actual)
    }

    /// Applies `amount` damage to battlefield shield `shield_id`, emitting
    /// `Damage { target: Shield(id) }` and queueing `ShieldDestroyed` when a
    /// non-carried shield reaches `0` energy. Returns actual energy drained.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::fight) fn damage_battle_shield(
        &mut self,
        shield_id: u64,
        subject: Option<ObjectRef>,
        source: Option<ObjectRef>,
        source_team: u32,
        skill_slot: Option<u16>,
        amount: i64,
        events: &mut Vec<Event>,
    ) -> Result<i64> {
        if amount <= 0 {
            return Ok(0);
        }
        let Some(&idx) = self.shields.by_id.get(&shield_id) else {
            return Ok(0);
        };
        let (actual, broke, source_kind, position, created_step, max_energy) = {
            let shield = &mut self.shields.shields[idx];
            if !shield.active || shield.destroyed || shield.energy <= 0 {
                return Ok(0);
            }
            let actual = shield.energy.min(amount);
            shield.energy = shield.energy.saturating_sub(actual);
            let broke = shield.energy == 0;
            if broke {
                shield.active = false;
                if shield.source_kind != ShieldSourceKind::OwnerAdvanced {
                    shield.destroyed = true;
                }
            }
            (
                actual,
                broke,
                shield.source_kind,
                shield.position_qvec3(),
                shield.created_step,
                shield.max_energy,
            )
        };
        if broke {
            self.shields.remove_from_active_list(idx);
            if source_kind == ShieldSourceKind::CommanderSkill
                && created_step == Some(self.step_now)
                && let Some(identity) = self
                    .manifest
                    .shields
                    .iter_mut()
                    .find(|s| s.shield_id == shield_id)
            {
                identity.initial_max_energy = Some(
                    i32::try_from(max_energy)
                        .map_err(|_| Error::new("shield initial_max_energy exceeds i32"))?,
                );
            }
        }
        if actual > 0 {
            events.push(event(
                subject,
                source,
                Some(source_team),
                Some(ObjectRef::new(ObjectKind::Shield, shield_id)),
                EventPayload::Damage {
                    amount: i32::try_from(actual)
                        .map_err(|_| Error::new("shield damage exceeds i32"))?,
                    skill_slot,
                },
            ));
        }
        if broke && source_kind != ShieldSourceKind::OwnerAdvanced {
            self.shields.destroyed_events.push(event(
                Some(ObjectRef::new(ObjectKind::Shield, shield_id)),
                source,
                Some(source_team),
                None,
                EventPayload::ShieldDestroyed {
                    position,
                    reason: ShieldDestroyedReason::EnergyDepleted,
                },
            ));
        }
        Ok(actual)
    }

    /// Toggles EMP technology disable for `unit_id`'s tech-owned personal and
    /// carried shields (equipment-owned shields are unaffected).
    pub(in crate::fight) fn set_shield_tech_disabled(&mut self, unit_id: u64, disabled: bool) {
        if let Some(personal) = self.shields.personal.get_mut(&unit_id)
            && personal.affected_by_emp()
            && personal.enabled == disabled
        {
            if disabled {
                personal.saved_fraction_q32 = if personal.max_energy > 0 {
                    if let (Ok(num), Ok(den)) = (
                        i32::try_from(personal.energy),
                        i32::try_from(personal.max_energy),
                    ) {
                        q32_div(i64::from(num) << 32, i64::from(den) << 32)
                    } else {
                        let num = u128::try_from(personal.energy.max(0)).unwrap_or(0);
                        let den = u128::try_from(personal.max_energy).unwrap_or(1);
                        let rounded = ((num << 32) + (den >> 1)) / den;
                        i64::try_from(rounded).unwrap_or(Q32_ONE)
                    }
                } else {
                    0
                };
                // EMP suspends absorption without changing stored energy.
                personal.enabled = false;
            } else {
                personal.enabled = true;
                personal.energy = i64::try_from(
                    (i128::from(personal.max_energy) * i128::from(personal.saved_fraction_q32))
                        >> 32,
                )
                .unwrap_or(0)
                .clamp(0, personal.max_energy);
                personal.active = personal.max_energy > 0;
            }
        }
        if let Some(&idx) = self.shields.owner_shield.get(&unit_id) {
            let Some(ctrl) = self.shields.shields[idx].controller else {
                return;
            };
            if !ctrl.affected_by_emp() || ctrl.enabled != disabled {
                return;
            }
            if disabled {
                let shield = &mut self.shields.shields[idx];
                if !(shield.active && shield.energy > 0) {
                    return;
                }
                if let Some(c) = &mut shield.controller {
                    c.enabled = false;
                    c.energy_record = shield.energy;
                }
                let was_active = shield.active;
                shield.active = false;
                shield.energy = 0;
                if was_active {
                    self.shields.remove_from_active_list(idx);
                }
            } else {
                let alive = self.actors.get(&unit_id).is_some_and(Actor::alive);
                let travelling = self.is_travelling(unit_id);
                let shield = &mut self.shields.shields[idx];
                let restored = shield.controller.map_or(0, |c| c.energy_record);
                if let Some(c) = &mut shield.controller {
                    c.enabled = true;
                }
                if alive && !travelling && restored > 0 {
                    shield.energy = restored;
                    shield.active = true;
                    self.shields.append_to_active_list(idx);
                }
            }
        }
    }

    /// Flushes deferred `ShieldCreated` then `ShieldDestroyed` events at the
    /// end of `step()`, each pass sorted ascending by `subject.id`.
    pub(in crate::fight) fn flush_shield_events(&mut self, events: &mut Vec<Event>) {
        if !self.shields.created_events.is_empty() {
            let mut created = std::mem::take(&mut self.shields.created_events);
            created.sort_by_key(|ev| ev.subject.map_or(0, |s| s.id));
            events.extend(created);
        }
        if !self.shields.destroyed_events.is_empty() {
            let mut destroyed = std::mem::take(&mut self.shields.destroyed_events);
            destroyed.sort_by_key(|ev| ev.subject.map_or(0, |s| s.id));
            events.extend(destroyed);
        }
    }

    /// Returns the 3D position `(x_q32, y_q32, z_q32)` of a unit or building.
    pub(in crate::fight) fn fight_actor_3d_pos(&self, reference: FightActorRef) -> Option<Vector> {
        let view = self.fight_actor(reference)?;
        let y_q32 = match reference {
            FightActorRef::Unit(_) => space_to_q32(unit_height(view.domain)),
            FightActorRef::Building(_) => 0,
        };
        Some((view.x_q32, y_q32, view.z_q32))
    }

    /// A sweep can begin when its strip reaches the nearer dome center or
    /// the locked target's center. Other attacks aim at the dome surface.
    pub(in crate::fight) fn shield_range_target(
        &self,
        skill_ref: SkillRef,
        shield_id: u64,
        lock: Option<FightActorRef>,
    ) -> Option<(i64, i64, i64)> {
        let shield = self.shields.get(shield_id)?;
        let attacker = self.skill_attacker(skill_ref)?;
        let outside = (attacker.x_q32, space_to_q32(attacker.y), attacker.z_q32);
        if self.skill(skill_ref).kind == super::SkillKind::Sweep {
            let view = self.fight_actor(lock?)?;
            let distance = |x: i64, z: i64| {
                native_q32_magnitude(
                    x.saturating_sub(attacker.x_q32),
                    z.saturating_sub(attacker.z_q32),
                )
            };
            if distance(shield.x_q32, shield.z_q32) < distance(view.x_q32, view.z_q32) {
                return Some((shield.x_q32, shield.z_q32, 0));
            }
            return Some((view.x_q32, view.z_q32, 0));
        }
        let inside = match lock {
            Some(t) => self.fight_actor_3d_pos(t)?,
            None => (shield.x_q32, 0, shield.z_q32),
        };
        let (x, _, z) = shield.surface_point(inside, outside);
        Some((x, z, 0))
    }

    pub(in crate::fight) fn skill_shield_in_attack_range(
        &self,
        skill_ref: SkillRef,
        slot: Option<usize>,
        shield_id: u64,
        lock: Option<FightActorRef>,
    ) -> bool {
        let Some(attacker) = self.skill_attacker(skill_ref) else {
            return false;
        };
        let range = self
            .slot_attack_range(skill_ref, slot)
            .saturating_add(attacker.attack.extra_shield_range());
        self.shield_range_target(skill_ref, shield_id, lock)
            .is_some_and(|(x, z, radius)| attacker.reaches_within(x, z, radius, range))
    }

    /// Checks whether a skill targeting `shield_id` is within its attack angle
    /// toward the locked target (falling back to shield center when absent).
    pub(in crate::fight) fn skill_shield_in_attack_angle(
        &self,
        skill_ref: SkillRef,
        slot: Option<usize>,
        shield_id: u64,
        lock: Option<FightActorRef>,
    ) -> bool {
        let Some(shield) = self.shields.get(shield_id) else {
            return false;
        };
        let (aim_x, aim_z) = lock
            .and_then(|t| self.fight_actor(t))
            .map_or((shield.x_q32, shield.z_q32), |v| (v.x_q32, v.z_q32));
        if slot.is_none_or(|s| s == 0) {
            let Some(attacker) = self.skill_attacker(skill_ref) else {
                return false;
            };
            attacker.faces_point(aim_x, aim_z)
        } else {
            let FightActorRef::Unit(actor_id) = skill_ref.owner else {
                return false;
            };
            let actor = &self.actors[&actor_id];
            let skill = self.skill(skill_ref);
            let attack = self.skill_rules(skill_ref);
            let slot = slot.unwrap_or(0);
            let half_angle = skill
                .joined(slot)
                .map_or(attack.attack_half_angle_mdeg(), |joined| {
                    joined.half_angle_mdeg
                });
            let rotation = if skill.standalone() {
                skill.weapon_rotations_q32[attack.weapons.first_weapon_for_member(slot)]
            } else {
                actor.slot_main_rotation_q32(attack, skill, slot)
            };
            super::math::calculate_angle_q32(
                rotation,
                aim_x.saturating_sub(actor.x_q32),
                aim_z.saturating_sub(actor.z_q32),
            )
            .0 <= super::math::mdeg_to_degrees_q32(half_angle)
        }
    }

    /// Queries the blocking shield for `skill_ref` (at optional group `slot`)
    /// aiming at `lock`, respecting `crosses_shields`, `min_range`, and
    /// `range + extra_shield_range`.
    pub(in crate::fight) fn blocking_shield_for_skill(
        &self,
        skill_ref: SkillRef,
        slot: Option<usize>,
        lock: FightActorRef,
    ) -> Option<u64> {
        if !self.shields.has_battle_shields() {
            return None;
        }
        let attacker = self.skill_attacker(skill_ref)?;
        if attacker.attack.crosses_shields {
            return None;
        }
        let target_view = self.fight_actor(lock)?;
        let target_pos = self.fight_actor_3d_pos(lock)?;
        let attacker_pos = (attacker.x_q32, space_to_q32(attacker.y), attacker.z_q32);
        let max_range = self
            .slot_attack_range(skill_ref, slot)
            .saturating_add(attacker.attack.extra_shield_range());
        self.shields.find_blocking_shield_for_skill(
            attacker.team,
            attacker_pos,
            space_to_q32(attacker.radius),
            target_pos,
            space_to_q32(target_view.radius),
            space_to_q32(attacker.min_range),
            space_to_q32(max_range),
        )
    }

    /// Returns the active enemy shield blocking `target_pos` from `attacker_id`,
    /// honoring `skill_ref`'s selected `shield_target` (for overlapping domes)
    /// while it remains active and covering `target_pos`, before falling back
    /// to active-list order.
    pub(in crate::fight) fn blocking_shield_for_skill_hit(
        &self,
        skill_ref: SkillRef,
        slot_offset: usize,
        attacker_id: u64,
        attacker_team: u32,
        target_pos: Vector,
    ) -> Option<u64> {
        if !self.shields.has_battle_shields() {
            return None;
        }
        let attacker = self.actors.get(&attacker_id)?;
        if self
            .skill_attack_rules(skill_ref)
            .is_some_and(|attack| attack.crosses_shields)
        {
            return None;
        }
        let attacker_pos = (
            attacker.x_q32,
            space_to_q32(unit_height(attacker.domain)),
            attacker.z_q32,
        );
        if let Some((selected_id, _)) = self
            .skill(skill_ref)
            .group_skill(slot_offset)
            .active_shield_target()
            && self.shields.is_blocking_enemy_shield(
                selected_id,
                attacker_team,
                attacker_pos,
                target_pos,
            )
        {
            return Some(selected_id);
        }
        self.shields
            .first_blocking_enemy_shield(attacker_team, attacker_pos, target_pos)
    }

    /// Returns the first active enemy shield covering a unit at `target_pos`
    /// from `attacker_id` in standing/active-list order.
    pub(in crate::fight) fn blocking_shield_for_hit(
        &self,
        attacker_id: u64,
        attacker_team: u32,
        target_pos: Vector,
    ) -> Option<u64> {
        if !self.shields.has_battle_shields() {
            return None;
        }
        let attacker = self.actors.get(&attacker_id)?;
        if attacker.rules.attack.crosses_shields {
            return None;
        }
        let attacker_pos = (
            attacker.x_q32,
            space_to_q32(unit_height(attacker.domain)),
            attacker.z_q32,
        );
        self.shields
            .first_blocking_enemy_shield(attacker_team, attacker_pos, target_pos)
    }

    /// Returns whether `unit_id`'s main skill (or active motion slot) currently
    /// holds a cached `shield_target` (cleared only when `search_attack_target`
    /// or `drop_lock` refreshes the skill's target, matching backswing/same-tick
    /// break retention).
    pub(in crate::fight) fn motion_active_shield(
        &self,
        actor_id: u64,
    ) -> Option<(u64, FightActorRef)> {
        let actor = &self.actors[&actor_id];
        let main = &actor.skills.main;
        if main.mech_searches() {
            return None;
        }
        let skill = if main.standalone() {
            main.group_skill(main.group.as_ref().map_or(0, |group| group.motion_slot))
        } else {
            main
        };
        skill.active_shield_target()
    }
}

#[cfg(test)]
mod tests;
