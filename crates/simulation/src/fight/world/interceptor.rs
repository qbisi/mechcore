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
        fpoint_greater_or_equal, fpoint_less_than, native_q32_magnitude_3d, q32_div, space_to_q32,
    },
    skill::SkillState,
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
    state: SlotState,
    target: Option<u64>,
    hit_success: bool,
    sum_time_q32: i64,
    sum_cooling_q32: i64,
    cooling: bool,
    current_attack: i64,
}

impl InterceptorSlot {
    const fn new(base_attack: i64) -> Self {
        Self {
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
    /// Current team used for enemy-projectile discovery and RNG consumption.
    current_team: u32,
    /// Battle-start spatial sort key (or monotonic arrival key).
    update_key: u64,
    /// Discovery order key within `current_team`.
    discovery_key: u64,
    config: CompiledInterceptConfig,
    preemptive: bool,
    slots: Vec<InterceptorSlot>,
    /// Enemy interceptable projectile IDs currently inside `[range_min, range_max)`.
    candidates: Vec<u64>,
    active: bool,
}

impl InterceptorGroup {
    fn new(
        owner: InterceptorOwner,
        team: u32,
        config: CompiledInterceptConfig,
        weapon_count: u32,
        preemptive: bool,
        active: bool,
    ) -> Self {
        let slot_count = usize::try_from(weapon_count).unwrap_or(1).max(1);
        Self {
            owner,
            origin_team: team,
            current_team: team,
            update_key: 0,
            discovery_key: 0,
            config,
            preemptive,
            slots: vec![InterceptorSlot::new(config.attack); slot_count],
            candidates: Vec::new(),
            active,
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
    next_update_key: u64,
    next_discovery_key: u64,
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
                ));
            }
        }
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
            (group.current_team, z_q32, x_q32)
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

    /// Updates candidate pools for all active opposing interceptor groups after
    /// an interceptable projectile completes a non-climbing movement step.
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
        let mut discovery_order: Vec<usize> = self
            .interceptors
            .groups
            .iter()
            .enumerate()
            .filter(|(_, group)| group.active && group.current_team != projectile_team)
            .map(|(index, _)| index)
            .collect();
        discovery_order.sort_by_key(|&idx| self.interceptors.groups[idx].discovery_key);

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
            let in_range = fpoint_greater_or_equal(dist, range_min_q32)
                && fpoint_less_than(dist, range_max_q32);
            let group = &mut self.interceptors.groups[idx];
            if in_range {
                if !group.candidates.contains(&projectile_id) {
                    group.candidates.push(projectile_id);
                }
            } else if let Some(pos) = group.candidates.iter().position(|&id| id == projectile_id) {
                group.candidates.remove(pos);
                for slot in &mut group.slots {
                    if slot.target == Some(projectile_id) {
                        slot.target = None;
                        slot.sum_time_q32 = 0;
                        if slot.state == SlotState::Preparing {
                            slot.state = SlotState::Resetting;
                        }
                    }
                }
            }
        }
    }

    /// Removes `projectile_id` from every interceptor group's candidate pool
    /// and clears active target bindings on it (`sum_time_q32 = 0`, moving any
    /// `Preparing` slot into `Resetting` so its reset interval runs before
    /// returning to `Idle`).
    pub(in crate::fight) fn on_projectile_removed(&mut self, projectile_id: u64) {
        if self.interceptors.is_empty() {
            return;
        }
        for group in &mut self.interceptors.groups {
            group.candidates.retain(|&id| id != projectile_id);
            for slot in &mut group.slots {
                if slot.target == Some(projectile_id) {
                    slot.target = None;
                    slot.sum_time_q32 = 0;
                    if slot.state == SlotState::Preparing {
                        slot.state = SlotState::Resetting;
                    }
                }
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
            let (owner, current_team, config, preemptive, slot_count) = {
                let g = &self.interceptors.groups[idx];
                if !g.active {
                    continue;
                }
                (
                    g.owner,
                    g.current_team,
                    g.config,
                    g.preemptive,
                    g.slots.len(),
                )
            };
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
                        let roll_rate = q32_div(i64::from(roll) << 32, 1000_i64 << 32);
                        let hit_success = roll_rate < config.probability_q32;
                        let slot = &mut self.interceptors.groups[idx].slots[slot_idx];
                        slot.state = SlotState::Preparing;
                        slot.target = Some(proj_id);
                        slot.hit_success = hit_success;
                        slot.sum_time_q32 = 0;
                        slot.sum_cooling_q32 = 0;
                        slot.cooling = false;
                        if preemptive && let InterceptorOwner::Unit { unit_id, .. } = owner {
                            self.lock_preemptive_main_skill(unit_id);
                        }
                    } else {
                        let slot = &mut self.interceptors.groups[idx].slots[slot_idx];
                        if slot.current_attack < config.attack {
                            if slot.cooling {
                                slot.sum_cooling_q32 =
                                    slot.sum_cooling_q32.saturating_add(NATIVE_LOGIC_DELTA_Q32);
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
                            } else {
                                slot.sum_cooling_q32 =
                                    slot.sum_cooling_q32.saturating_add(NATIVE_LOGIC_DELTA_Q32);
                                if fpoint_greater_or_equal(
                                    slot.sum_cooling_q32,
                                    config.cooling_time_q32,
                                ) {
                                    slot.cooling = true;
                                    slot.sum_cooling_q32 = 0;
                                }
                            }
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
                let finished_reset = {
                    let slot = &mut self.interceptors.groups[idx].slots[slot_idx];
                    if slot.state == SlotState::Resetting {
                        slot.sum_time_q32 =
                            slot.sum_time_q32.saturating_add(NATIVE_LOGIC_DELTA_Q32);
                        if fpoint_greater_or_equal(slot.sum_time_q32, config.reset_time_q32) {
                            slot.sum_time_q32 = 0;
                            slot.target = None;
                            slot.state = SlotState::Idle;
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                };
                if finished_reset
                    && preemptive
                    && let InterceptorOwner::Unit { unit_id, .. } = owner
                {
                    self.unlock_preemptive_main_skill(unit_id);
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

    /// Sums `current_attack` across every active slot currently targeting
    /// `proj_id` (both `Preparing` and `Resetting` slots retain their target
    /// until their cycle finishes or the projectile is removed).
    fn reserved_intercept_attack(&self, proj_id: u64) -> i64 {
        let mut total = 0_i64;
        for group in &self.interceptors.groups {
            if !group.active {
                continue;
            }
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

    /// Preemptively locks `unit_id`'s main attack skill while intercepting.
    fn lock_preemptive_main_skill(&mut self, unit_id: u64) {
        let Some(actor) = self.actors.get_mut(&unit_id) else {
            return;
        };
        if !actor.alive() {
            return;
        }
        let skill = &mut actor.skills.main;
        if matches!(skill.state, SkillState::Lock) {
            return;
        }
        skill.drop_lock();
        skill.attack_target_left = None;
        skill.set_pending(None);
        skill.set_backswing_finish_step(None);
        skill.enter(SkillState::Lock);
        skill.clear_slots();
    }

    /// Unlocks `unit_id`'s main attack skill once all preemptive interception
    /// slots owned by `unit_id` are idle.
    fn unlock_preemptive_main_skill(&mut self, unit_id: u64) {
        let still_busy = self.interceptors.groups.iter().any(|group| {
            group.active
                && group.preemptive
                && matches!(group.owner, InterceptorOwner::Unit { unit_id: id, .. } if id == unit_id)
                && group.slots.iter().any(|slot| slot.state != SlotState::Idle)
        });
        if still_busy {
            return;
        }
        let Some(actor) = self.actors.get_mut(&unit_id) else {
            return;
        };
        let skill = &mut actor.skills.main;
        if matches!(skill.state, SkillState::Lock) {
            skill.enter(SkillState::Idle { ready_step: None });
            skill.search_target_time = 0;
        }
    }

    /// Deactivates a destroyed interceptor contraption building during
    /// end-of-tick death cleanup so it finishes its death tick and goes silent
    /// starting on the next tick.
    pub(in crate::fight) fn on_interceptor_building_dead(&mut self, building_id: u64) {
        for group in &mut self.interceptors.groups {
            if group.owner == InterceptorOwner::Building(building_id) {
                group.active = false;
                group.candidates.clear();
                for slot in &mut group.slots {
                    slot.state = SlotState::Idle;
                    slot.target = None;
                    slot.sum_time_q32 = 0;
                }
            }
        }
    }

    /// Removes unit-owned interceptor groups when `unit_id` dies.
    pub(in crate::fight) fn on_interceptor_unit_dead(&mut self, unit_id: u64) {
        self.interceptors.groups.retain(|group| {
            !matches!(group.owner, InterceptorOwner::Unit { unit_id: id, .. } if id == unit_id)
        });
    }

    /// Activates flank-arriving unit interceptors and appends them to the end
    /// of both update and discovery order.
    pub(in crate::fight) fn on_interceptor_unit_arrived(&mut self, unit_id: u64) {
        for group in &mut self.interceptors.groups {
            if !group.active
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
    /// discovery order under `new_team` and clearing prior locks/candidates.
    pub(in crate::fight) fn on_interceptor_team_changed(&mut self, unit_id: u64, new_team: u32) {
        let mut unlock = false;
        for group in &mut self.interceptors.groups {
            if matches!(group.owner, InterceptorOwner::Unit { unit_id: id, .. } if id == unit_id) {
                group.current_team = new_team;
                group.discovery_key = self.interceptors.next_discovery_key;
                self.interceptors.next_discovery_key =
                    self.interceptors.next_discovery_key.saturating_add(1);
                group.candidates.clear();
                for slot in &mut group.slots {
                    slot.state = SlotState::Idle;
                    slot.target = None;
                    slot.sum_time_q32 = 0;
                }
                if group.preemptive {
                    unlock = true;
                }
            }
        }
        if unlock {
            self.unlock_preemptive_main_skill(unit_id);
        }
    }

    /// Immediately clears lock targets, releases reserved projectile damage,
    /// and unlocks preemptive main skills when `unit_id`'s technologies are
    /// EMP-disabled.
    #[allow(
        dead_code,
        reason = "wired for EMP technology-disable integration and exercised by unit tests"
    )]
    pub(in crate::fight) fn on_interceptor_tech_disabled(&mut self, unit_id: u64) {
        let mut unlock = false;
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
                    slot.state = SlotState::Idle;
                    slot.target = None;
                    slot.sum_time_q32 = 0;
                }
                if group.preemptive {
                    unlock = true;
                }
            }
        }
        if unlock {
            self.unlock_preemptive_main_skill(unit_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use mechcore_modpack::{ModPack, pack_rules};

    use super::*;
    use crate::SimulationCatalog;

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
        assert!(matches!(
            sim.actors[&immune_id].skills.main.state,
            SkillState::Idle { .. }
        ));
        assert_eq!(sim.reserved_intercept_attack(proj_id), 0);
        let immune_group = sim
            .interceptors
            .groups
            .iter()
            .find(|g| {
                matches!(g.owner, InterceptorOwner::Unit { unit_id, .. } if unit_id == immune_id)
            })
            .unwrap();
        assert_eq!(immune_group.origin_team, 0);
        assert_eq!(immune_group.current_team, 1);
        assert_eq!(immune_group.candidates, Vec::<u64>::new());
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
