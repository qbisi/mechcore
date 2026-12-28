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

use mechcore_mcfr::{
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
        Vector, angle_rad, clamp_magnitude_3d, fpoint_less_or_equal, fpoint_less_than,
        native_q32_magnitude, native_q32_magnitude_3d, normalized, q32_cos, q32_div, q32_mul,
        q32_sin, scale, seconds_q32_to_steps, space_to_q32,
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

/// Fixed-point `asin(v)` in Q32.32 radians via `atan2(v, sqrt((1 - v)(1 + v)))`.
#[inline]
fn q32_asin(value: i64) -> i64 {
    let complement = q32_mul(Q32_ONE.saturating_sub(value), Q32_ONE.saturating_add(value));
    super::math::q32_atan2(value, super::math::q32_sqrt(complement))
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
    if dist <= 0 {
        let dir = normalized(out_from_inside);
        let offset = scale(dir, radius_q32.saturating_add(SURFACE_MARGIN_Q32));
        return (
            center.0.saturating_add(offset.0),
            center.1.saturating_add(offset.1),
            center.2.saturating_add(offset.2),
        );
    }
    let to_center = (
        center.0.saturating_sub(inside.0),
        center.1.saturating_sub(inside.1),
        center.2.saturating_sub(inside.2),
    );
    let theta_deg = q32_mul(angle_rad(to_center, out_from_inside), RAD_TO_DEG_Q32);
    if fpoint_less_than(theta_deg, 180_i64 << 32) {
        let theta = q32_mul(theta_deg, DEG_TO_RAD_Q32);
        let across = q32_mul(q32_sin(theta), dist);
        let ratio = q32_div(across, radius_q32).clamp(-Q32_ONE, Q32_ONE);
        let chord_deg = q32_mul(q32_asin(ratio), RAD_TO_DEG_Q32);
        let chord = q32_mul(chord_deg, DEG_TO_RAD_Q32);
        let along = q32_mul(q32_cos(theta), dist);
        let len = along
            .saturating_add(q32_mul(radius_q32, q32_cos(chord)))
            .saturating_add(SURFACE_MARGIN_Q32);
        let scaled = scale(out_from_inside, 100_i64 << 32);
        let step = clamp_magnitude_3d(scaled, len);
        (
            inside.0.saturating_add(step.0),
            inside.1.saturating_add(step.1),
            inside.2.saturating_add(step.2),
        )
    } else {
        let out_from_center = (
            outside.0.saturating_sub(center.0),
            outside.1.saturating_sub(center.1),
            outside.2.saturating_sub(center.2),
        );
        let scaled = scale(out_from_center, 100_i64 << 32);
        let step = clamp_magnitude_3d(scaled, radius_q32.saturating_add(SURFACE_MARGIN_Q32));
        (
            center.0.saturating_add(step.0),
            center.1.saturating_add(step.1),
            center.2.saturating_add(step.2),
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

    /// Returns all active enemy shields (`group != attacker_team`) in standing /
    /// active-list order that should absorb splash damage centered at
    /// `center_pos` with radius `splash_radius_q32`:
    /// - `primary_shield`, if active and enemy, is always included;
    /// - any other active enemy shield not containing `center_pos` whose 2D circle
    ///   intersects `splash_radius_q32` (`dist_2d - shield_radius <= splash_radius`)
    ///   or that is listed in `extra_blocked`.
    pub(in crate::fight) fn enemy_shields_for_splash(
        &self,
        attacker_team: u32,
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
            if group == attacker_team {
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
        // Build per-team active order: deployed fixed shields (contraptions and
        // standing commander-skill shields) sorted by `(x, z, energy, radius)`,
        // then active carried barriers in unit deployment (`preparation_order`) order.
        let mut active_order_by_idx = BTreeMap::<usize, u32>::new();
        for team in [0_u32, 1] {
            let mut fixed: Vec<usize> = self
                .shields
                .shields
                .iter()
                .enumerate()
                .filter(|(_, s)| {
                    s.group == team
                        && s.active
                        && matches!(
                            s.source_kind,
                            ShieldSourceKind::Contraption | ShieldSourceKind::CommanderSkill
                        )
                })
                .map(|(i, _)| i)
                .collect();
            fixed.sort_by_key(|&i| {
                let s = &self.shields.shields[i];
                (
                    s.x_q32,
                    s.z_q32,
                    s.energy,
                    s.radius_q32,
                    s.source_kind_rank(),
                    s.contraption_index,
                    s.layout_ordinal,
                )
            });

            let mut carried: Vec<usize> = self
                .shields
                .shields
                .iter()
                .enumerate()
                .filter(|(_, s)| {
                    s.group == team && s.active && s.source_kind == ShieldSourceKind::OwnerAdvanced
                })
                .map(|(i, _)| i)
                .collect();
            carried.sort_by_key(|&i| {
                let uid = self.shields.shields[i].initial_owner_unit_id.unwrap_or(0);
                let order = self
                    .actors
                    .get(&uid)
                    .map_or(usize::MAX, |actor| actor.preparation_order);
                (order, uid)
            });

            let mut combined = fixed;
            combined.extend(carried);
            for (pos, &idx) in combined.iter().enumerate() {
                active_order_by_idx.insert(idx, u32::try_from(pos).expect("order fits u32"));
            }
            if !combined.is_empty() {
                self.shields.active_by_group.insert(team, combined);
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
                // EMP suspends absorption without undoing deployment.
                personal.enabled = false;
                personal.energy = 0;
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
        let inside = lock
            .and_then(|t| self.fight_actor_3d_pos(t))
            .filter(|&(x, y, z)| shield.contains_3d(x, y, z))
            .unwrap_or((shield.x_q32, 0, shield.z_q32));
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
        if !self.shields.is_active(shield_id) {
            return false;
        }
        let Some(attacker) = self.skill_attacker(skill_ref) else {
            return false;
        };
        let range = self.slot_attack_range(skill_ref, slot);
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
        if !self.shields.is_active(shield_id) {
            return false;
        }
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
            let half_angle = attack.attack_half_angle_mdeg();
            let rotation = if skill.standalone() {
                skill.weapon_rotations_q32[slot]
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
        if attacker.rules.attack.crosses_shields {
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
mod tests {
    use std::{path::Path, sync::OnceLock};

    use mechcore_mcfr::{EventPayload, ObjectKind, ObjectRef, ShieldRoundPolicy, ShieldSourceKind};
    use mechcore_modpack::{
        ModPack,
        pack_rules::{
            Effect, EquipmentSpec, ScalarOrByLevel, ShieldEffect, SpecialistSpec,
            StatModifiersEffect, TechSpec,
        },
    };

    use crate::{SimulationCatalog, fight::Simulation, layout::prepare};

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
    fn personal_shield_absorbs_without_bleed_and_respects_priority_and_emp() {
        let mut pack = reference_pack().clone();
        let rules = std::sync::Arc::make_mut(&mut pack.rules);
        rules
            .units
            .get_mut("guardian")
            .unwrap()
            .technologies
            .insert(
                "tech_ps".to_owned(),
                TechSpec {
                    supply: 100,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![Effect::Shield(ShieldEffect::Personal {
                        life_rate: 0.5,
                        priority: 0,
                    })],
                },
            );
        rules.equipments.insert(
            "equip_ps".to_owned(),
            EquipmentSpec {
                card: None,
                filter: None,
                deferred: false,
                effects: vec![Effect::Shield(ShieldEffect::Personal {
                    life_rate: 1.0,
                    priority: 1,
                })],
            },
        );
        let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");

        // Tech personal shield (50% of 25000 = 12500): absorbs large hit with no HP bleed,
        // EMP saves fraction and restores on re-enable.
        let tech_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [tech_ps]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
        let mut sim = build_sim(&catalog, tech_yaml);
        let blue_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        assert_eq!(
            sim.shields.personal_shield_state(blue_id).energy.maximum,
            12_500
        );
        assert_eq!(sim.absorb_personal_shield(blue_id, 6_250), Some(6_250));
        assert_eq!(
            sim.shields.personal_shield_state(blue_id).energy.current,
            6_250
        );

        // EMP disables tech shield, zeroes live energy, then restores 50% fraction.
        sim.set_shield_tech_disabled(blue_id, true);
        let disabled = sim.shields.personal_shield_state(blue_id);
        assert!(disabled.active && !disabled.enabled && disabled.energy.current == 0);
        assert_eq!(sim.absorb_personal_shield(blue_id, 100), None);
        sim.set_shield_tech_disabled(blue_id, false);
        let restored = sim.shields.personal_shield_state(blue_id);
        assert!(restored.active && restored.enabled && restored.energy.current == 6_250);

        // Overkill hit depletes shield to 0 without bleeding into HP; shield stays active=true.
        assert_eq!(sim.absorb_personal_shield(blue_id, 99_999), Some(6_250));
        let depleted = sim.shields.personal_shield_state(blue_id);
        assert!(depleted.active && depleted.enabled && depleted.energy.current == 0);
        assert_eq!(sim.absorb_personal_shield(blue_id, 1), None);

        // Equipment priority (1) overrides tech (0) and is immune to EMP.
        let both_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [tech_ps]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}, equipments: [equip_ps]}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
        let mut sim2 = build_sim(&catalog, both_yaml);
        let blue_id2 = sim2
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        assert_eq!(
            sim2.shields.personal_shield_state(blue_id2).energy.maximum,
            25_000
        );
        sim2.set_shield_tech_disabled(blue_id2, true);
        assert_eq!(
            sim2.shields.personal_shield_state(blue_id2).energy.current,
            25_000
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn carried_barrier_tracks_host_recovers_after_delay_and_overrides_tech() {
        let mut pack = reference_pack().clone();
        let rules = std::sync::Arc::make_mut(&mut pack.rules);
        rules
            .units
            .get_mut("guardian")
            .unwrap()
            .technologies
            .insert(
                "tech_dome".to_owned(),
                TechSpec {
                    supply: 100,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![Effect::Shield(ShieldEffect::CarriedDome {
                        radius: 30.0,
                        energy: ScalarOrByLevel::Scalar(200),
                        recover_time: None,
                        priority: 0,
                    })],
                },
            );
        rules.equipments.insert(
            "regen_dome".to_owned(),
            EquipmentSpec {
                card: None,
                filter: None,
                deferred: false,
                effects: vec![Effect::Shield(ShieldEffect::CarriedDome {
                    radius: 40.0,
                    energy: ScalarOrByLevel::Scalar(500),
                    recover_time: Some(1.0),
                    priority: 1,
                })],
            },
        );
        let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [tech_dome]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}, equipments: [regen_dome]}]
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
        let snaps = sim.shields.snapshots();
        assert_eq!(snaps.len(), 1);
        let sid = snaps[0].shield_id;
        assert_eq!(snaps[0].source_kind, ShieldSourceKind::OwnerAdvanced);
        assert_eq!(snaps[0].round_policy, ShieldRoundPolicy::ResetToMax);
        assert_eq!(snaps[0].energy.maximum, 500);
        assert_eq!(snaps[0].radius, 40_i64 << 32);
        assert_eq!(snaps[0].controller.unwrap().recover_due_tick, None);

        // Step 0 (tick 1) advances recover_due_tick to 1 + 20 = 21.
        sim.update_shield_recovery(0);
        assert_eq!(
            sim.shields.snapshots()[0]
                .controller
                .unwrap()
                .recover_due_tick,
            Some(21)
        );

        // Breaking the carried barrier emits Damage but NO ShieldDestroyed and freezes recover_due_tick.
        let mut events = Vec::new();
        let drained = sim
            .damage_battle_shield(
                sid,
                None,
                Some(ObjectRef::new(ObjectKind::Unit, 2)),
                1,
                Some(0),
                999,
                &mut events,
            )
            .unwrap();
        assert_eq!(drained, 500);
        sim.flush_shield_events(&mut events);
        assert!(
            !events
                .iter()
                .any(|e| matches!(e.payload, EventPayload::ShieldDestroyed { .. }))
        );
        assert!(!sim.shields.is_active(sid));

        // Before step 20, barrier stays down; at step 20 (tick 21), barrier recovers full 500 energy.
        sim.update_shield_recovery(19);
        assert!(!sim.shields.is_active(sid));
        sim.update_shield_recovery(20);
        assert!(sim.shields.is_active(sid));
        assert_eq!(sim.shields.snapshots()[0].energy.current, 500);

        // Host movement updates dome coordinates; host death deactivates without ShieldDestroyed.
        sim.on_shield_unit_moved(blue_id, 12_i64 << 32, -34_i64 << 32);
        let moved = sim.shields.snapshots();
        assert_eq!(moved[0].position.x, 12_i64 << 32);
        assert_eq!(moved[0].position.z, -34_i64 << 32);
        sim.on_shield_unit_dead(blue_id);
        assert!(!sim.shields.is_active(sid));
        assert_eq!(sim.shields.snapshots().len(), 1);
        assert_eq!(sim.shields.snapshots()[0].energy.current, 0);
    }

    #[test]
    fn shield_contraption_scales_with_specialist_and_retains_surviving_index() {
        let mut pack = reference_pack().clone();
        std::sync::Arc::make_mut(&mut pack.rules)
            .specialists
            .insert(
                "shield_booster".to_owned(),
                SpecialistSpec {
                    opening_core_hp: None,
                    card: None,
                    economy: None,
                    filter: None,
                    deferred: false,
                    effects: vec![Effect::StatModifiers(StatModifiersEffect {
                        shield_energy_rate: Some(ScalarOrByLevel::Scalar(0.4)),
                        ..StatModifiersEffect::default()
                    })],
                },
            );
        let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  officers: [shield_booster]
  contraptions: [{name: shield, index: 3, position: {x: 0, y: -80}}]
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]
";
        let mut sim = build_sim(&catalog, yaml);
        let snaps = sim.shields.snapshots();
        assert_eq!(snaps.len(), 1);
        let sid = snaps[0].shield_id;
        assert_eq!(snaps[0].source_kind, ShieldSourceKind::Contraption);
        assert_eq!(snaps[0].round_policy, ShieldRoundPolicy::ResetToMax);
        // 40000 * (1 + trunc(0.4 * 2^32) / 2^32) = 55999 under Q32 truncation.
        assert_eq!(snaps[0].energy.maximum, 55_999);
        assert_eq!(sim.shields.retained_contraptions(0), vec![3]);

        // Destroying contraption shield emits ShieldDestroyed and drops it from retained & snapshots.
        let mut events = Vec::new();
        let drained = sim
            .damage_battle_shield(sid, None, None, 1, Some(0), 60_000, &mut events)
            .unwrap();
        assert_eq!(drained, 55_999);
        sim.flush_shield_events(&mut events);
        assert!(
            events
                .iter()
                .any(|e| matches!(e.payload, EventPayload::ShieldDestroyed { .. }))
        );
        assert_eq!(sim.shields.snapshots().as_slice(), []);
        assert_eq!(sim.shields.retained_contraptions(0), Vec::<i32>::new());
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn shield_surface_splash_hits_exposed_units_for_missile_and_direct_area() {
        let catalog = SimulationCatalog::from_pack(reference_pack()).expect("compile pack");
        // Red shield at red (0, -105) -> world (0, +105), radius 70 -> outer front surface near z = +34.5.
        // Red unit 0 (`guardian`) stands inside at world (0, +110).
        // Red unit 1 (`guardian`, 25000 HP) stands exposed outside at world (0, +30), within 5m splash of surface.
        // Blue `brawler` (direct area, splash_radius = 5m, shield_blocks_center = true) at world (5, -25).
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: brawler, index: 0, position: {x: 5, y: -25}}]
  contraptions: [{name: missile, index: 0, position: {x: 0, y: -15}}]
red:
  contraptions: [{name: shield, index: 0, position: {x: 0, y: -105}}]
  units:
  - {name: guardian, index: 0, position: {x: 0, y: -110}}
  - {name: guardian, index: 1, position: {x: 0, y: -30}}
";
        let mut sim = build_sim(&catalog, yaml);
        let brawler_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        let inside_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 1 && a.placement.formation_index == 0)
            .unwrap()
            .placement
            .unit_id;
        let exposed_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 1 && a.placement.formation_index == 1)
            .unwrap()
            .placement
            .unit_id;
        let shield_id = sim.shields.snapshots()[0].shield_id;
        let initial_inside_hp = sim.actors[&inside_id].life;
        let initial_exposed_hp = sim.actors[&exposed_id].life;
        let initial_shield_energy = sim.shields.snapshots()[0].energy.current;

        // 1. Direct area strike (`brawler`, splash = 5m) aimed at protected unit inside dome
        // redirects to outer surface (0, +9.5): drains shield AND splashes exposed sniper at (0, +5),
        // while protected guardian inside dome takes zero damage.
        let mut events = Vec::new();
        sim.direct_effect(
            brawler_id,
            crate::fight::FightActorRef::Unit(inside_id),
            0,
            &mut events,
        )
        .unwrap();
        assert!(
            sim.shields.snapshots()[0].energy.current < initial_shield_energy,
            "direct area hit must drain blocking shield"
        );
        assert_eq!(
            sim.actors[&inside_id].life, initial_inside_hp,
            "protected unit inside dome must take no direct area splash"
        );
        assert!(
            sim.actors[&exposed_id].life < initial_exposed_hp,
            "exposed unit outside dome within splash_radius of surface must be splashed"
        );

        // 2. Splashing sentry missile absorbed on shield surface (splash = 40m):
        // drains shield AND splashes exposed unit outside the dome while sparing the inside unit.
        let before_missile_shield = sim.shields.snapshots()[0].energy.current;
        let before_missile_exposed = sim.actors[&exposed_id].life;
        let missile_proj = crate::fight::Projectile {
            id: 99,
            hit_buildings: Vec::new(),
            team: 0,
            owner: crate::fight::ProjectileOwner::Missile(
                crate::fight::world::missile::MissilePayload {
                    damage: 500,
                    splash_radius: 40_000,
                    buff: None,
                },
            ),
            target_kind: ObjectKind::Unit,
            target: inside_id,
            target_reach: crate::fight::Reach::Domain(crate::rules::UnitDomain::Ground),
            targetless: false,
            x: 0,
            y: 0,
            z: 40_000,
            x_q32: 0,
            y_q32: 0,
            z_q32: 40_i64 << 32,
            cached_target_x: 0,
            cached_target_y: 0,
            cached_target_z: 110_000,
            cached_target_x_q32: 0,
            cached_target_y_q32: 0,
            cached_target_z_q32: 110_i64 << 32,
            cached_target_radius: 5_000,
            speed: 300_000,
            life: 20_000,
            max_life: 20_000,
            interceptible: true,
            lock_target: true,
            offset_x_q32: 0,
            offset_z_q32: 0,
            climb_to_q32: None,
            move_range_q32: 120_i64 << 32,
            spawn_containing_shields: Vec::new(),
            last_step_q32: (0, 0, 10_i64 << 32),
        };
        let mut missile_events = Vec::new();
        assert!(
            sim.try_absorb_projectile_in_flight(&missile_proj, (0, 0, 0), &mut missile_events)
                .unwrap()
        );
        assert_eq!(
            sim.shields.snapshots()[0].energy.current,
            before_missile_shield - 500
        );
        assert_eq!(sim.actors[&inside_id].life, initial_inside_hp);
        assert_eq!(
            sim.actors[&exposed_id].life,
            before_missile_exposed.saturating_sub(500)
        );
        assert!(missile_events.iter().any(|ev| {
            matches!(
                ev.payload,
                EventPayload::ProjectileRemoved {
                    absorbed_by: Some(ObjectRef {
                        kind: ObjectKind::Shield,
                        id,
                    }),
                    ..
                } if id == shield_id
            )
        }));
    }

    #[test]
    fn secondary_splash_is_blocked_by_intact_enemy_dome() {
        let mut pack = reference_pack().clone();
        std::sync::Arc::make_mut(&mut pack.rules)
            .units
            .get_mut("sniper")
            .unwrap()
            .technologies
            .insert(
                "shock_pulse".to_owned(),
                TechSpec {
                    supply: 100,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![Effect::DamageRule(
                        mechcore_modpack::pack_rules::DamageRuleEffect {
                            trigger: mechcore_modpack::pack_rules::DamageRuleTrigger::OnHit,
                            skill_scope: mechcore_modpack::pack_rules::EffectSkillScope::Main,
                            guard: mechcore_modpack::pack_rules::DamageRuleGuard {
                                primary_only: true,
                                ..mechcore_modpack::pack_rules::DamageRuleGuard::default()
                            },
                            action:
                                mechcore_modpack::pack_rules::DamageRuleAction::SecondarySplash {
                                    damage: 100,
                                    splash_radius: 30.0,
                                    hits_main_target: false,
                                    affected_by_buff: false,
                                    apply_buff: None,
                                },
                        },
                    )],
                },
            );
        let catalog = SimulationCatalog::from_pack(&pack).expect("compile pack");
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {sniper: [shock_pulse]}
  units: [{name: sniper, index: 0, position: {x: 0, y: -50}}]
red:
  contraptions: [{name: shield, index: 0, position: {x: 0, y: -100}}]
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -20}}
  - {name: sniper, index: 1, position: {x: 0, y: -40}}
";
        let mut sim = build_sim(&catalog, yaml);
        let attacker_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        let exposed_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 1 && a.placement.formation_index == 0)
            .unwrap()
            .placement
            .unit_id;
        let protected_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 1 && a.placement.formation_index == 1)
            .unwrap()
            .placement
            .unit_id;
        let shield_before = sim.shields.snapshots()[0].energy.current;
        let protected_hp_before = sim.actors[&protected_id].life;

        // Primary hit lands on exposed guardian at (0, +5); 30m secondary splash reaches
        // red dome (surface at z=+10) and protected sniper inside at (0, +20).
        let mut events = Vec::new();
        sim.direct_effect(
            attacker_id,
            crate::fight::FightActorRef::Unit(exposed_id),
            0,
            &mut events,
        )
        .unwrap();

        assert_eq!(
            sim.shields.snapshots()[0].energy.current,
            shield_before - 100,
            "intact dome must absorb secondary splash"
        );
        assert_eq!(
            sim.actors[&protected_id].life, protected_hp_before,
            "protected unit inside intact dome must not be damaged by secondary splash"
        );
    }

    #[test]
    fn overlapping_enemy_domes_honor_selected_nearest_shield() {
        let catalog = SimulationCatalog::from_pack(reference_pack()).expect("compile pack");

        // Two overlapping red shields:
        // - red (20, -100) -> world (-20, +100): smaller x -> active_order 0 (farther: dist=131.5m)
        // - red (0, -80)   -> world (0, +80):    larger x  -> active_order 1 (nearer:  dist=110.0m)
        // Red guardian at red (0, -80) -> world (0, +80) lies inside BOTH 70m domes,
        // and both surfaces are well within blue sniper's 140m range.
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  units: [{name: sniper, index: 0, position: {x: 0, y: -30}}]
red:
  contraptions:
  - {name: shield, index: 0, position: {x: 20, y: -100}}
  - {name: shield, index: 1, position: {x: 0, y: -80}}
  units: [{name: guardian, index: 0, position: {x: 0, y: -80}}]
";
        let mut sim = build_sim(&catalog, yaml);
        let snaps = sim.shields.snapshots();
        assert_eq!(snaps.len(), 2);
        let farther_id = snaps
            .iter()
            .find(|s| s.position.z == 100_i64 << 32)
            .unwrap()
            .shield_id;
        let nearer_id = snaps
            .iter()
            .find(|s| s.position.z == 80_i64 << 32)
            .unwrap()
            .shield_id;
        assert!(
            snaps
                .iter()
                .find(|s| s.shield_id == farther_id)
                .unwrap()
                .active_order
                < snaps
                    .iter()
                    .find(|s| s.shield_id == nearer_id)
                    .unwrap()
                    .active_order,
            "farther shield must sort earlier in active order to test overlap selection"
        );

        let attacker_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        let target_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 1)
            .unwrap()
            .placement
            .unit_id;
        let skill_ref =
            crate::fight::SkillRef::main(crate::fight::FightActorRef::Unit(attacker_id));
        sim.search_attack_target(skill_ref);
        assert_eq!(
            sim.skill(skill_ref).active_shield_target(),
            Some((nearer_id, crate::fight::FightActorRef::Unit(target_id)))
        );

        let mut events = Vec::new();
        sim.direct_effect(
            attacker_id,
            crate::fight::FightActorRef::Unit(target_id),
            0,
            &mut events,
        )
        .unwrap();
        let after = sim.shields.snapshots();
        assert_eq!(
            after
                .iter()
                .find(|s| s.shield_id == farther_id)
                .unwrap()
                .energy
                .current,
            40_000,
            "farther overlapping dome must remain untouched when nearer dome is selected"
        );
        assert!(
            after
                .iter()
                .find(|s| s.shield_id == nearer_id)
                .unwrap()
                .energy
                .current
                < 40_000,
            "selected nearer overlapping dome must absorb the direct hit"
        );
    }
}
