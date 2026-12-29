//! Anti-missile interception runtime side-table (`InterceptorSystem`).
//!
//! Unifies deployed missile interceptor contraption buildings and unit
//! `intercept_missile` technologies under one deterministic multi-slot
//! interception state machine without adding fields to [`Actor`].

use std::collections::BTreeMap;

use mechcore_mcfr::{BuildingState, Event, EventPayload, QVec3};

use super::{
    ActorMap, NATIVE_LOGIC_DELTA_Q32, Simulation, building_alive, deploy, event,
    math::{
        fpoint_greater_or_equal, fpoint_less_than, native_q32_magnitude_3d, q32_mul, space_to_q32,
    },
    skill::{PreemptionHolder, PreemptionKind},
    unit_height,
};
use crate::{
    Error, Result,
    layout::CompiledInterceptorContraption,
    modifier::{BoundUnitInterceptor, CompiledInterceptConfig},
};

/// Ownership of one active interception group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::fight) enum InterceptorOwner {
    Building(u64),
    Unit {
        unit_id: u64,
        source_id: i32,
        emp_immune: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SlotState {
    Idle,
    Preparing,
    Resetting,
}

#[derive(Debug, Clone, Copy)]
struct InterceptorSlot {
    lease_key: u64,
    state: SlotState,
    target: Option<u64>,
    hit_success: bool,
    sum_time_q32: i64,
    sum_cooling_q32: i64,
    cooling: bool,
    current_attack: i64,
}

impl InterceptorSlot {
    const fn new(lease_key: u64, base_attack: i64) -> Self {
        Self {
            lease_key,
            state: SlotState::Idle,
            target: None,
            hit_success: false,
            sum_time_q32: 0,
            sum_cooling_q32: 0,
            cooling: false,
            current_attack: base_attack,
        }
    }
}

#[derive(Debug, Clone)]
struct InterceptorGroup {
    owner: InterceptorOwner,
    /// Original team fixed at deployment for deterministic update ordering
    /// across team conversions.
    origin_team: u32,
    /// Team responsible for discovering new projectiles: starts as `origin_team`
    /// and updates on post-activation team conversions.
    discovery_team: u32,
    /// Battle-start spatial sort key (or monotonic arrival key).
    update_key: u64,
    /// Discovery order key within `discovery_team`.
    discovery_key: u64,
    config: CompiledInterceptConfig,
    preemptive: bool,
    slots: Vec<InterceptorSlot>,
    /// Enemy interceptable projectile IDs currently inside `[range_min, range_max)`.
    candidates: Vec<u64>,
    active: bool,
    /// Set permanently on death/destruction so existing target locks continue
    /// contributing reserved damage while preventing updates or re-activation.
    removed: bool,
}

impl InterceptorGroup {
    fn new(
        owner: InterceptorOwner,
        team: u32,
        config: CompiledInterceptConfig,
        weapon_count: u32,
        preemptive: bool,
        active: bool,
        next_lease_key: &mut u64,
    ) -> Self {
        let slot_count = usize::try_from(weapon_count).unwrap_or(1).max(1);
        let slots = (0..slot_count)
            .map(|_| {
                let key = *next_lease_key;
                *next_lease_key = next_lease_key.saturating_add(1);
                InterceptorSlot::new(key, config.attack)
            })
            .collect();
        Self {
            owner,
            origin_team: team,
            discovery_team: team,
            update_key: 0,
            discovery_key: 0,
            config,
            preemptive,
            slots,
            candidates: Vec::new(),
            active,
            removed: false,
        }
    }
}

/// Side-table managing both interceptor contraption buildings and unit
/// `intercept_missile` technology groups.
#[derive(Debug, Default)]
pub(in crate::fight) struct InterceptorSystem {
    groups: Vec<InterceptorGroup>,
    /// Deployed interceptor contraption building metadata: `building_id -> (team, contraption_index)`.
    building_contraptions: BTreeMap<u64, (u32, i32)>,
    /// Group indices currently tracking each in-flight projectile (`projectile_id -> group indices`).
    projectile_sources: BTreeMap<u64, Vec<usize>>,
    next_update_key: u64,
    next_discovery_key: u64,
    next_lease_key: u64,
}

impl InterceptorSystem {
    /// Seeds interceptor groups for all deployed interceptor contraptions and
    /// units carrying `intercept_missile` technologies.
    pub(in crate::fight) fn enter(
        buildings: &[BuildingState],
        contraptions: &[CompiledInterceptorContraption],
        actors: &ActorMap,
        unit_interceptors: &BTreeMap<(u32, i32), Vec<BoundUnitInterceptor>>,
    ) -> Result<Self> {
        let mut system = Self::default();
        let mut next_lease_key = 1_u64;
        for interceptor in contraptions {
            let building = buildings
                .iter()
                .find(|building| {
                    building.team_id == interceptor.team
                        && building.building_type_id == interceptor.building_type_id
                        && building.position.x == space_to_q32(interceptor.x)
                        && building.position.z == space_to_q32(interceptor.z)
                })
                .ok_or_else(|| Error::new("an interceptor contraption is absent from the board"))?;
            system.building_contraptions.insert(
                building.building_id,
                (interceptor.team, interceptor.contraption_index),
            );
            system.groups.push(InterceptorGroup::new(
                InterceptorOwner::Building(building.building_id),
                interceptor.team,
                interceptor.intercept,
                1,
                false,
                true,
                &mut next_lease_key,
            ));
        }

        for (&unit_id, actor) in actors {
            let key = (actor.placement.team, actor.placement.formation_index);
            let Some(bound) = unit_interceptors.get(&key) else {
                continue;
            };
            let active = !actor.placement.travelling;
            for entry in bound {
                system.groups.push(InterceptorGroup::new(
                    InterceptorOwner::Unit {
                        unit_id,
                        source_id: entry.source_id,
                        emp_immune: entry.emp_immune,
                    },
                    actor.placement.team,
                    entry.intercept,
                    entry.weapon_count,
                    entry.preemptive,
                    active,
                    &mut next_lease_key,
                ));
            }
        }
        system.next_lease_key = next_lease_key;
        Ok(system)
    }

    /// Returns whether `building_id` is a deployed missile interceptor contraption.
    #[inline]
    pub(in crate::fight) fn is_interceptor_building(&self, building_id: u64) -> bool {
        self.building_contraptions.contains_key(&building_id)
    }

    /// Returns surviving interceptor contraption indices retained by `team`.
    pub(in crate::fight) fn retained_indices(
        &self,
        team: u32,
        buildings: &[BuildingState],
    ) -> Vec<i32> {
        self.building_contraptions
            .iter()
            .filter(|&(&bid, &(bteam, _))| {
                bteam == team
                    && buildings
                        .iter()
                        .any(|b| b.building_id == bid && building_alive(b))
            })
            .map(|(_, &(_, idx))| idx)
            .collect()
    }

    #[inline]
    pub(in crate::fight) fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }
}

impl Simulation {
    /// Assigns dense battle-start update and discovery keys to all initially
    /// active interceptor groups (units + contraption buildings) sorted by
    /// `(current_team, z_q32, x_q32)`.
    pub(in crate::fight) fn sort_interceptors_at_battle_start(&mut self) {
        if self.interceptors.is_empty() {
            return;
        }
        let active_indices: Vec<usize> = self
            .interceptors
            .groups
            .iter()
            .enumerate()
            .filter(|(_, group)| group.active)
            .map(|(index, _)| index)
            .collect();
        let ordered = deploy::sort_by_actor_comparer(active_indices, |idx| {
            let group = &self.interceptors.groups[idx];
            let (x_q32, _, z_q32) = self.interceptor_position(group.owner).unwrap_or((0, 0, 0));
            let team = self.interceptor_team(group.owner, group.origin_team);
            (team, z_q32, x_q32)
        });
        for (ordinal, idx) in ordered.into_iter().enumerate() {
            let key = u64::try_from(ordinal).unwrap_or(u64::MAX);
            let group = &mut self.interceptors.groups[idx];
            group.update_key = key;
            group.discovery_key = key;
        }
        let next = u64::try_from(self.interceptors.groups.len()).unwrap_or(u64::MAX);
        self.interceptors.next_update_key = next;
        self.interceptors.next_discovery_key = next;
    }

    /// Returns the live team of an interceptor owner (reading the actor's
    /// current team dynamically so team conversions and converted-unit death
    /// restoration are observed immediately).
    fn interceptor_team(&self, owner: InterceptorOwner, fallback: u32) -> u32 {
        match owner {
            InterceptorOwner::Building(bid) => self
                .interceptors
                .building_contraptions
                .get(&bid)
                .map_or(fallback, |&(team, _)| team),
            InterceptorOwner::Unit { unit_id, .. } => self
                .actors
                .get(&unit_id)
                .map_or(fallback, |actor| actor.placement.team),
        }
    }

    /// Returns the live 3D Q32.32 position of an interceptor owner.
    fn interceptor_position(&self, owner: InterceptorOwner) -> Option<(i64, i64, i64)> {
        match owner {
            InterceptorOwner::Building(bid) => self
                .buildings
                .iter()
                .find(|b| b.building_id == bid)
                .map(|b| (b.position.x, 0, b.position.z)),
            InterceptorOwner::Unit { unit_id, .. } => self
                .actors
                .get(&unit_id)
                .map(|a| (a.x_q32, space_to_q32(unit_height(a.domain)), a.z_q32)),
        }
    }

    /// Updates candidate pools for all interceptor groups after an
    /// interceptable projectile completes a non-climbing movement step.
    ///
    /// Previously registered sources are drained and re-checked against the
    /// owner's live team and 3D reach; only active non-removed groups whose
    /// discovery team matches their live opposing team are re-registered.
    pub(in crate::fight) fn on_projectile_moved(
        &mut self,
        projectile_id: u64,
        projectile_team: u32,
        proj_x_q32: i64,
        proj_y_q32: i64,
        proj_z_q32: i64,
    ) {
        if self.interceptors.is_empty() {
            return;
        }
        if let Some(previous_sources) = self.interceptors.projectile_sources.remove(&projectile_id)
        {
            for idx in previous_sources {
                let (owner, origin_team, range_min_q32, range_max_q32) = {
                    let group = &self.interceptors.groups[idx];
                    (
                        group.owner,
                        group.origin_team,
                        group.config.range_min_q32,
                        group.config.range_max_q32,
                    )
                };
                let live_team = self.interceptor_team(owner, origin_team);
                let keeps = live_team != projectile_team
                    && self
                        .interceptor_position(owner)
                        .is_some_and(|(ix, iy, iz)| {
                            let dist = native_q32_magnitude_3d(
                                proj_x_q32.saturating_sub(ix),
                                proj_y_q32.saturating_sub(iy),
                                proj_z_q32.saturating_sub(iz),
                            );
                            fpoint_greater_or_equal(dist, range_min_q32)
                                && fpoint_less_than(dist, range_max_q32)
                        });
                if !keeps {
                    self.detach_projectile_from_group(idx, projectile_id);
                }
            }
        }

        // Join active non-removed opposing groups whose discovery team matches
        // their live team, in discovery order.
        let mut discovery_order: Vec<usize> = self
            .interceptors
            .groups
            .iter()
            .enumerate()
            .filter(|(_, group)| {
                if !group.active || group.removed {
                    return false;
                }
                let live_team = self.interceptor_team(group.owner, group.origin_team);
                group.discovery_team == live_team && live_team != projectile_team
            })
            .map(|(index, _)| index)
            .collect();
        discovery_order.sort_by_key(|&idx| self.interceptors.groups[idx].discovery_key);

        let mut next_sources = Vec::new();
        for idx in discovery_order {
            let (owner, range_min_q32, range_max_q32) = {
                let group = &self.interceptors.groups[idx];
                (
                    group.owner,
                    group.config.range_min_q32,
                    group.config.range_max_q32,
                )
            };
            let Some((ix, iy, iz)) = self.interceptor_position(owner) else {
                continue;
            };
            let dist = native_q32_magnitude_3d(
                proj_x_q32.saturating_sub(ix),
                proj_y_q32.saturating_sub(iy),
                proj_z_q32.saturating_sub(iz),
            );
            if fpoint_greater_or_equal(dist, range_min_q32) && fpoint_less_than(dist, range_max_q32)
            {
                next_sources.push(idx);
                let group = &mut self.interceptors.groups[idx];
                if !group.candidates.contains(&projectile_id) {
                    group.candidates.push(projectile_id);
                }
            }
        }
        if !next_sources.is_empty() {
            self.interceptors
                .projectile_sources
                .insert(projectile_id, next_sources);
        }
    }

    /// Detaches `projectile_id` from one group, resetting any slot locked onto it.
    fn detach_projectile_from_group(&mut self, idx: usize, projectile_id: u64) {
        let group = &mut self.interceptors.groups[idx];
        group.candidates.retain(|&id| id != projectile_id);
        for slot in &mut group.slots {
            if slot.target == Some(projectile_id) {
                slot.target = None;
                slot.sum_time_q32 = 0;
                slot.state = SlotState::Resetting;
            }
        }
    }

    /// Removes `projectile_id` from every interceptor group currently tracking
    /// it and clears active target bindings on it (`sum_time_q32 = 0`, moving
    /// any locked slot into `Resetting`).
    pub(in crate::fight) fn on_projectile_removed(&mut self, projectile_id: u64) {
        if self.interceptors.is_empty() {
            return;
        }
        if let Some(sources) = self.interceptors.projectile_sources.remove(&projectile_id) {
            for idx in sources {
                self.detach_projectile_from_group(idx, projectile_id);
            }
        }
    }

    /// Advances all active interceptor groups in `(origin_team, update_key)` order.
    #[allow(clippy::too_many_lines)]
    pub(in crate::fight) fn step_interceptors(&mut self, events: &mut Vec<Event>) -> Result<()> {
        if self.interceptors.is_empty() {
            return Ok(());
        }
        let mut order: Vec<usize> = self
            .interceptors
            .groups
            .iter()
            .enumerate()
            .filter(|(_, group)| group.active)
            .map(|(index, _)| index)
            .collect();
        order.sort_by_key(|&idx| {
            let g = &self.interceptors.groups[idx];
            (g.origin_team, g.update_key)
        });

        for idx in order {
            let (owner, origin_team, config, preemptive, slot_count) = {
                let g = &self.interceptors.groups[idx];
                if !g.active || g.removed {
                    continue;
                }
                (
                    g.owner,
                    g.origin_team,
                    g.config,
                    g.preemptive,
                    g.slots.len(),
                )
            };
            let current_team = self.interceptor_team(owner, origin_team);
            if let InterceptorOwner::Unit {
                unit_id,
                emp_immune: false,
                ..
            } = owner
                && self.is_tech_disabled(unit_id)
            {
                continue;
            }
            let Some((ix, iy, iz)) = self.interceptor_position(owner) else {
                continue;
            };

            for slot_idx in 0..slot_count {
                let state = self.interceptors.groups[idx].slots[slot_idx].state;
                if state == SlotState::Idle {
                    let chosen = self.pick_intercept_candidate(idx, (ix, iy, iz));
                    if let Some(proj_id) = chosen {
                        let roll = self
                            .team_random
                            .get_mut(&current_team)
                            .ok_or_else(|| Error::new("interceptor team random stream is absent"))?
                            .next_between_inclusive(0, 999);
                        let threshold =
                            i32::try_from(q32_mul(config.probability_q32, 1000_i64 << 32) >> 32)
                                .unwrap_or(1000);
                        let hit_success = roll < threshold;
                        let slot = &mut self.interceptors.groups[idx].slots[slot_idx];
                        slot.state = SlotState::Preparing;
                        slot.target = Some(proj_id);
                        slot.hit_success = hit_success;
                        slot.sum_time_q32 = 0;
                        slot.cooling = false;
                        let lease_key = slot.lease_key;
                        if preemptive && let InterceptorOwner::Unit { unit_id, .. } = owner {
                            self.lock_preemptive_main_skill(unit_id, lease_key);
                        }
                    } else {
                        let slot = &mut self.interceptors.groups[idx].slots[slot_idx];
                        slot.sum_cooling_q32 =
                            slot.sum_cooling_q32.saturating_add(NATIVE_LOGIC_DELTA_Q32);
                        if slot.cooling {
                            if fpoint_greater_or_equal(
                                slot.sum_cooling_q32,
                                config.rise_interval_q32,
                            ) {
                                slot.sum_cooling_q32 = 0;
                                slot.current_attack = slot
                                    .current_attack
                                    .saturating_add(config.rise_step)
                                    .min(config.attack);
                            }
                        } else if fpoint_greater_or_equal(
                            slot.sum_cooling_q32,
                            config.cooling_time_q32,
                        ) {
                            slot.cooling = true;
                            slot.sum_cooling_q32 = 0;
                        }
                    }
                    continue;
                }

                // Active cycle (`Preparing` and/or `Resetting`): execute two
                // sequential checks in the same tick.
                let fire_shot = {
                    let slot = &mut self.interceptors.groups[idx].slots[slot_idx];
                    if slot.state == SlotState::Preparing
                        && let Some(proj_id) = slot.target
                    {
                        slot.sum_time_q32 =
                            slot.sum_time_q32.saturating_add(NATIVE_LOGIC_DELTA_Q32);
                        if fpoint_greater_or_equal(slot.sum_time_q32, config.prepare_time_q32) {
                            slot.sum_time_q32 = 0;
                            slot.state = SlotState::Resetting;
                            Some((proj_id, slot.hit_success, slot.current_attack))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                };

                if let Some((proj_id, hit_success, attack_power)) = fire_shot
                    && hit_success
                {
                    let killed_pos = self.apply_intercept_shot(
                        idx,
                        slot_idx,
                        proj_id,
                        attack_power,
                        config,
                        events,
                    );
                    if killed_pos {
                        self.on_projectile_removed(proj_id);
                    }
                }

                // Second sequential check in the SAME tick: advance `Resetting`.
                let finished_lease = {
                    let slot = &mut self.interceptors.groups[idx].slots[slot_idx];
                    if slot.state == SlotState::Resetting {
                        slot.sum_time_q32 =
                            slot.sum_time_q32.saturating_add(NATIVE_LOGIC_DELTA_Q32);
                        if fpoint_greater_or_equal(slot.sum_time_q32, config.reset_time_q32) {
                            slot.sum_time_q32 = 0;
                            slot.target = None;
                            slot.state = SlotState::Idle;
                            Some(slot.lease_key)
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                };
                if let Some(lease_key) = finished_lease
                    && preemptive
                    && let InterceptorOwner::Unit { unit_id, .. } = owner
                {
                    self.unlock_preemptive_main_skill(unit_id, lease_key);
                }
            }
        }
        Ok(())
    }

    /// Selects the nearest eligible candidate projectile for group `idx`,
    /// skipping projectiles whose remaining HP is strictly less than the sum of
    /// attack power already reserved by active slots targeting them.
    fn pick_intercept_candidate(&self, idx: usize, (ix, iy, iz): (i64, i64, i64)) -> Option<u64> {
        let candidates = &self.interceptors.groups[idx].candidates;
        if candidates.is_empty() {
            return None;
        }
        let mut best: Option<(i64, u64)> = None;
        for &proj_id in candidates {
            let Some(proj) = self.projectiles.iter().find(|p| p.id == proj_id) else {
                continue;
            };
            let reserved = self.reserved_intercept_attack(proj_id);
            if proj.life < reserved {
                continue;
            }
            let dist = native_q32_magnitude_3d(
                proj.x_q32.saturating_sub(ix),
                proj.y_q32.saturating_sub(iy),
                proj.z_q32.saturating_sub(iz),
            );
            if best.is_none_or(|(best_dist, _)| fpoint_less_than(dist, best_dist)) {
                best = Some((dist, proj_id));
            }
        }
        best.map(|(_, proj_id)| proj_id)
    }

    /// Sums `current_attack` across every slot currently targeting `proj_id`,
    /// including recently removed groups whose existing target locks remain
    /// reserved against new target selection until the projectile is removed.
    fn reserved_intercept_attack(&self, proj_id: u64) -> i64 {
        let mut total = 0_i64;
        for group in &self.interceptors.groups {
            for slot in &group.slots {
                if slot.target == Some(proj_id) {
                    total = total.saturating_add(slot.current_attack);
                }
            }
        }
        total
    }

    /// Applies one hitting interception shot to `proj_id`, decaying the slot's
    /// attack power and removing the projectile if its HP reaches `<= 0`.
    /// Returns `true` when the projectile was intercepted and removed.
    fn apply_intercept_shot(
        &mut self,
        idx: usize,
        slot_idx: usize,
        proj_id: u64,
        attack_power: i64,
        config: CompiledInterceptConfig,
        events: &mut Vec<Event>,
    ) -> bool {
        let Some(pos) = self.projectiles.iter().position(|p| p.id == proj_id) else {
            return false;
        };
        let slot = &mut self.interceptors.groups[idx].slots[slot_idx];
        slot.current_attack = slot
            .current_attack
            .saturating_sub(config.decline_step)
            .max(config.lower_limit_attack);
        self.projectiles[pos].life = self.projectiles[pos].life.saturating_sub(attack_power);
        if self.projectiles[pos].life > 0 {
            return false;
        }
        let projectile = self.projectiles.remove(pos);
        let source = projectile.event_source();
        let source_team = projectile.event_source_team(self);
        events.push(event(
            Some(projectile.object_ref()),
            source,
            source_team,
            projectile.target_ref(),
            EventPayload::ProjectileRemoved {
                position: QVec3 {
                    x: projectile.x_q32,
                    y: projectile.y_q32,
                    z: projectile.z_q32,
                },
                intercepted: true,
                absorbed_by: None,
            },
        ));
        true
    }

    /// Acquires a transient main-slot preemption lease on `unit_id`'s
    /// unified [`SkillManager`] arbiter while intercepting.
    fn lock_preemptive_main_skill(&mut self, unit_id: u64, lease_key: u64) {
        let Some(actor) = self.actors.get_mut(&unit_id) else {
            return;
        };
        if !actor.alive() {
            return;
        }
        actor.skills.try_preempt(
            PreemptionHolder::Interceptor(lease_key),
            PreemptionKind::Transient,
        );
    }

    /// Releases the transient main-slot preemption lease owned by `lease_key`.
    fn unlock_preemptive_main_skill(&mut self, unit_id: u64, lease_key: u64) {
        if let Some(actor) = self.actors.get_mut(&unit_id) {
            actor
                .skills
                .release_preemption(PreemptionHolder::Interceptor(lease_key));
        }
    }

    /// Deactivates a destroyed interceptor contraption building during
    /// end-of-tick death cleanup without clearing existing target locks (their
    /// reserved damage still counts against new target selection).
    pub(in crate::fight) fn on_interceptor_building_dead(&mut self, building_id: u64) {
        for group in &mut self.interceptors.groups {
            if group.owner == InterceptorOwner::Building(building_id) {
                group.active = false;
                group.removed = true;
            }
        }
    }

    /// Marks unit-owned interceptor groups as removed on death without clearing
    /// existing target locks (their reserved damage still counts against new
    /// target selection).
    pub(in crate::fight) fn on_interceptor_unit_dead(&mut self, unit_id: u64) {
        for group in &mut self.interceptors.groups {
            if matches!(group.owner, InterceptorOwner::Unit { unit_id: id, .. } if id == unit_id) {
                group.active = false;
                group.removed = true;
            }
        }
    }

    /// Registers and activates unit interceptors for a mid-battle joining
    /// summoned unit.
    pub(in crate::fight) fn join_interceptors_unit(
        &mut self,
        unit_id: u64,
        interceptors: Vec<BoundUnitInterceptor>,
    ) {
        if interceptors.is_empty() {
            return;
        }
        let team = self.actors[&unit_id].placement.team;
        let next_lease = &mut self.interceptors.next_lease_key;
        if *next_lease == 0 {
            *next_lease = 1;
        }
        for entry in interceptors {
            let mut group = InterceptorGroup::new(
                InterceptorOwner::Unit {
                    unit_id,
                    source_id: entry.source_id,
                    emp_immune: entry.emp_immune,
                },
                team,
                entry.intercept,
                entry.weapon_count,
                entry.preemptive,
                true,
                next_lease,
            );
            group.update_key = self.interceptors.next_update_key;
            self.interceptors.next_update_key = self.interceptors.next_update_key.saturating_add(1);
            group.discovery_key = self.interceptors.next_discovery_key;
            self.interceptors.next_discovery_key =
                self.interceptors.next_discovery_key.saturating_add(1);
            self.interceptors.groups.push(group);
        }
    }

    /// Re-activates unit interceptor groups when a previously dead unit revives.
    pub(in crate::fight) fn on_interceptor_unit_reborn(&mut self, unit_id: u64) {
        let team = self.actors[&unit_id].placement.team;
        for group in &mut self.interceptors.groups {
            if matches!(group.owner, InterceptorOwner::Unit { unit_id: id, .. } if id == unit_id) {
                group.removed = false;
                group.active = true;
                group.discovery_team = team;
                group.candidates.clear();
                for slot in &mut group.slots {
                    slot.state = SlotState::Idle;
                    slot.target = None;
                    slot.sum_time_q32 = 0;
                    slot.sum_cooling_q32 = 0;
                    slot.cooling = false;
                    slot.current_attack = group.config.attack;
                }
                group.update_key = self.interceptors.next_update_key;
                self.interceptors.next_update_key =
                    self.interceptors.next_update_key.saturating_add(1);
                group.discovery_key = self.interceptors.next_discovery_key;
                self.interceptors.next_discovery_key =
                    self.interceptors.next_discovery_key.saturating_add(1);
            }
        }
    }

    /// Activates flank-arriving unit interceptors and appends them to the end
    /// of both update and discovery order.
    pub(in crate::fight) fn on_interceptor_unit_arrived(&mut self, unit_id: u64) {
        for group in &mut self.interceptors.groups {
            if !group.active
                && !group.removed
                && matches!(group.owner, InterceptorOwner::Unit { unit_id: id, .. } if id == unit_id)
            {
                group.active = true;
                group.update_key = self.interceptors.next_update_key;
                self.interceptors.next_update_key =
                    self.interceptors.next_update_key.saturating_add(1);
                group.discovery_key = self.interceptors.next_discovery_key;
                self.interceptors.next_discovery_key =
                    self.interceptors.next_discovery_key.saturating_add(1);
            }
        }
    }

    /// Updates a team-converted unit's interceptor group: keeps its original
    /// `(origin_team, update_key)` for updates while moving it to the back of
    /// discovery order under `new_team`. Existing candidates are detached on
    /// the next projectile step when the unit's live team matches `projectile_team`.
    pub(in crate::fight) fn on_interceptor_team_changed(&mut self, unit_id: u64, new_team: u32) {
        for group in &mut self.interceptors.groups {
            if !group.removed
                && group.active
                && matches!(group.owner, InterceptorOwner::Unit { unit_id: id, .. } if id == unit_id)
            {
                group.discovery_team = new_team;
                group.discovery_key = self.interceptors.next_discovery_key;
                self.interceptors.next_discovery_key =
                    self.interceptors.next_discovery_key.saturating_add(1);
            }
        }
    }

    /// Immediately clears lock targets, releases reserved projectile damage,
    /// and releases transient preemption leases when `unit_id`'s technologies
    /// are EMP-disabled.
    pub(in crate::fight) fn on_interceptor_tech_disabled(&mut self, unit_id: u64) {
        let mut released_keys = Vec::new();
        for group in &mut self.interceptors.groups {
            if matches!(
                group.owner,
                InterceptorOwner::Unit {
                    unit_id: id,
                    emp_immune: false,
                    ..
                } if id == unit_id
            ) {
                for slot in &mut group.slots {
                    if group.preemptive && slot.state != SlotState::Idle {
                        released_keys.push(slot.lease_key);
                    }
                    slot.state = SlotState::Idle;
                    slot.target = None;
                    slot.sum_time_q32 = 0;
                }
            }
        }
        for key in released_keys {
            self.unlock_preemptive_main_skill(unit_id, key);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use mechcore_modpack::{ModPack, pack_rules};

    use super::*;
    use crate::SimulationCatalog;
    use crate::fight::combat::skill::SkillState;

    fn make_interceptor_pack() -> ModPack {
        let pack_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
        let mut pack = ModPack::load(pack_dir).expect("load reference pack");
        let spec = pack_rules::InterceptSpec {
            attack: 100_000,
            range_min: 25.0,
            range_max: 150.0,
            prepare_time: 0.2,
            interval: 0.4,
            cooling_time: 0.05,
            rise_interval: 0.05,
            decline: 0.1,
            lower_limit: 0.5,
            rise: 0.05,
            probability: 1.0,
        };
        let sniper = std::sync::Arc::make_mut(&mut pack.rules)
            .units
            .get_mut("sniper")
            .unwrap();
        sniper.technologies.insert(
            "am_normal".to_owned(),
            pack_rules::TechSpec {
                supply: 200,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![pack_rules::Effect::InterceptMissile(
                    pack_rules::InterceptMissileEffect {
                        intercept: spec,
                        weapon_count: 1,
                        preemptive: true,
                    },
                )],
            },
        );
        let guardian = std::sync::Arc::make_mut(&mut pack.rules)
            .units
            .get_mut("guardian")
            .unwrap();
        guardian.technologies.insert(
            "am_immune".to_owned(),
            pack_rules::TechSpec {
                supply: 200,
                emp_immune: true,
                deferred: false,
                init_order: None,
                effects: vec![pack_rules::Effect::InterceptMissile(
                    pack_rules::InterceptMissileEffect {
                        intercept: spec,
                        weapon_count: 1,
                        preemptive: true,
                    },
                )],
            },
        );
        pack
    }

    fn locked_interceptor_sim() -> (Simulation, u64, u64, u64) {
        let pack = make_interceptor_pack();
        let catalog = SimulationCatalog::from_pack(&pack).expect("catalog compiles");
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {sniper: [am_normal], guardian: [am_immune]}
  units:
  - {name: sniper, index: 0, position: {x: -40, y: -60}}
  - {name: guardian, index: 1, position: {x: 20, y: -60}}
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -150}}]
  contraptions: [{name: missile, index: 0, position: {x: 0, y: -10}}]
";
        let parsed = catalog.document.parse_layout_yaml(yaml).unwrap();
        let (_, compiled) = crate::layout::compile_deployment(parsed, &catalog, false).unwrap();
        let mut sim = Simulation::new_unprepared_with_catalog(&compiled, &catalog, 42).unwrap();
        sim.prepare_and_enter_fight().unwrap();

        let normal_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0 && a.placement.type_name == "sniper")
            .unwrap()
            .placement
            .unit_id;
        let immune_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0 && a.placement.type_name == "guardian")
            .unwrap()
            .placement
            .unit_id;

        let mut locked_proj = None;
        for step in 0..20_u64 {
            sim.step(step).unwrap();
            sim.close_tick().unwrap();
            if matches!(sim.actors[&normal_id].skills.main.state, SkillState::Lock)
                && matches!(sim.actors[&immune_id].skills.main.state, SkillState::Lock)
            {
                locked_proj = sim.projectiles.first().map(|p| p.id);
                break;
            }
        }
        let proj_id = locked_proj.expect("both unit interceptors locked enemy missile");
        (sim, normal_id, immune_id, proj_id)
    }

    #[test]
    fn emp_disable_and_team_change_clear_interceptor_locks_and_reservations() {
        let (mut sim, normal_id, immune_id, proj_id) = locked_interceptor_sim();
        assert_eq!(sim.reserved_intercept_attack(proj_id), 200_000);

        sim.on_interceptor_tech_disabled(normal_id);
        assert!(matches!(
            sim.actors[&normal_id].skills.main.state,
            SkillState::Idle { .. }
        ));
        assert_eq!(sim.reserved_intercept_attack(proj_id), 100_000);

        sim.on_interceptor_tech_disabled(immune_id);
        assert!(matches!(
            sim.actors[&immune_id].skills.main.state,
            SkillState::Lock
        ));

        sim.on_interceptor_team_changed(immune_id, 1);
        // Team conversion updates discovery team and clears stale candidates
        // while keeping any in-flight interception cycle running until reset.
        assert!(matches!(
            sim.actors[&immune_id].skills.main.state,
            SkillState::Lock
        ));
        assert_eq!(sim.reserved_intercept_attack(proj_id), 100_000);
        let immune_group = sim
            .interceptors
            .groups
            .iter()
            .find(|g| {
                matches!(g.owner, InterceptorOwner::Unit { unit_id, .. } if unit_id == immune_id)
            })
            .unwrap();
        assert_eq!(immune_group.origin_team, 0);
        assert_eq!(immune_group.discovery_team, 1);
    }

    #[test]
    fn interceptor_attack_decays_on_hit_and_recovers_after_cooling() {
        let (mut sim, normal_id, _, proj_id) = locked_interceptor_sim();
        let normal_idx = sim
            .interceptors
            .groups
            .iter()
            .position(|g| {
                matches!(g.owner, InterceptorOwner::Unit { unit_id, .. } if unit_id == normal_id)
            })
            .unwrap();
        let config = sim.interceptors.groups[normal_idx].config;
        let mut events = Vec::new();
        assert!(!sim.apply_intercept_shot(normal_idx, 0, proj_id, 100_000, config, &mut events));
        // Q32.32 truncation: trunc(100_000 * trunc(0.1 * 2^32) / 2^32) = 9_999.
        assert_eq!(config.decline_step, 9_999);
        assert_eq!(
            sim.interceptors.groups[normal_idx].slots[0].current_attack,
            90_001
        );

        sim.on_interceptor_tech_disabled(normal_id);
        sim.projectiles.clear();
        sim.on_projectile_removed(proj_id);
        sim.step_interceptors(&mut events).unwrap();
        assert!(sim.interceptors.groups[normal_idx].slots[0].cooling);
        sim.step_interceptors(&mut events).unwrap();
        // Q32.32 truncation: trunc(100_000 * trunc(0.05 * 2^32) / 2^32) = 4_999.
        assert_eq!(config.rise_step, 4_999);
        assert_eq!(
            sim.interceptors.groups[normal_idx].slots[0].current_attack,
            95_000
        );
    }
}
