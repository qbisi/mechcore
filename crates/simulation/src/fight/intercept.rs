//! Anti-missile interception system for interceptor buildings and unit
//! interception technologies.
//!
//! Interceptors are grouped by owner (either a stationary interceptor building
//! or a unit's weapon set). Each interceptible projectile updates its
//! in-reach interceptor set after moving, and each interceptor records in-reach
//! projectiles in arrival order. Interceptors step after projectiles each tick.
//!
//! An idle interceptor locks the nearest in-reach projectile whose remaining
//! life is not yet covered by already-locked interceptors, enters preparation,
//! and rolls hit probability against its side's RNG stream. Once prepared, a
//! hit subtracts its current attack from the projectile's life, degrades its
//! attack down to its floor, and transitions to resetting before returning to
//! idle. Idle interceptors with no target gradually recover attack after a
//! cooling delay. Projectiles reduced to zero life are removed immediately as
//! intercepted. Preemptive unit interceptors lock the unit's main skill while
//! preparing and resetting.

use super::*;
use crate::layout::{Interception, InterceptorBuilding};
use crate::modifier::UnitInterception;

/// State machine phase of a single interceptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) enum InterceptState {
    Idle,
    Preparing,
    Resetting,
}

/// Owner of an interceptor: either a stationary building or a unit (optionally
/// preempting its main skill while active).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) enum InterceptorOwner {
    Building {
        building_id: u64,
        team: u32,
        x_q32: i64,
        z_q32: i64,
    },
    Unit {
        actor_id: u64,
        preemptive: bool,
    },
}

/// Runtime state of one interceptor weapon or building.
#[derive(Debug, Clone)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is a field of `InterceptEffectBase`"
)]
pub(in crate::fight) struct Interceptor {
    pub(in crate::fight) deployment_index: Option<i32>,
    /// Unique registration key referenced by projectile in-reach lists.
    key: u64,
    pub(in crate::fight) owner: InterceptorOwner,
    interception: Interception,
    /// Team currently responsible for projectile discovery: starts as the
    /// owner's origin team and updates only on post-activation team changes.
    discovery_team: u32,
    /// Whether this interceptor is enabled (false while disabled by EMP/tech disable).
    enabled: bool,
    /// Whether this interceptor has been removed from active team records:
    /// it no longer updates or accepts new projectiles, while retaining any
    /// existing target lock for lock-damage accounting.
    removed: bool,
    /// Projectiles currently in reach, in arrival order.
    in_reach: Vec<u64>,
    target: Option<u64>,
    state: InterceptState,
    hits: bool,
    sum_time: u32,
    attack: i64,
    sum_cooling: u32,
    cooling: bool,
}

impl Interceptor {
    /// Constructs an enabled, idle interceptor at full attack power.
    fn new(
        key: u64,
        owner: InterceptorOwner,
        interception: Interception,
        discovery_team: u32,
    ) -> Self {
        Self {
            deployment_index: None,
            key,
            owner,
            interception,
            discovery_team,
            enabled: true,
            removed: false,
            in_reach: Vec::new(),
            target: None,
            state: InterceptState::Idle,
            hits: false,
            sum_time: 0,
            attack: interception.attack,
            sum_cooling: 0,
            cooling: false,
        }
    }

    /// An interceptor building's, as the fight is built.
    pub(in crate::fight) fn building(
        key: u64,
        building_id: u64,
        placed: &InterceptorBuilding,
    ) -> Self {
        let mut interceptor = Self::new(
            key,
            InterceptorOwner::Building {
                building_id,
                team: placed.team,
                x_q32: space_to_q32(placed.x),
                z_q32: space_to_q32(placed.z),
            },
            placed.interception,
            placed.team,
        );
        interceptor.deployment_index = Some(placed.deployment_index);
        interceptor
    }

    /// Reduces attack power by `decline` after a successful hit, clamped at `lower`.
    fn drop_attack(&mut self) {
        self.attack = self
            .attack
            .saturating_sub(self.interception.decline)
            .max(self.interception.lower);
    }

    /// Restores attack power by `rise`, clamped at base `attack`.
    fn recover_attack(&mut self) {
        self.attack = self
            .attack
            .saturating_add(self.interception.rise)
            .min(self.interception.attack);
    }

    /// Advances idle cooling: waits `cooling_ticks`, then recovers attack once
    /// every `rise_ticks`.
    fn idle_cooling(&mut self) {
        self.sum_cooling = self.sum_cooling.saturating_add(1);
        if self.cooling {
            if self.sum_cooling >= self.interception.rise_ticks {
                self.sum_cooling = 0;
                self.recover_attack();
            }
        } else if self.sum_cooling >= self.interception.cooling_ticks {
            self.sum_cooling = 0;
            self.cooling = true;
        }
    }
}

impl Simulation {
    /// Steps all active interceptors in `(origin_team, key)` registration order.
    /// A converted unit stays in its origin team's update slot while drawing
    /// RNG and targeting enemies for its current team.
    pub(in crate::fight) fn step_interceptors(&mut self, events: &mut Vec<Event>) -> Result<()> {
        // Team changes alter discovery order, but updates still visit records
        // in `(origin_team, key)` registration order.
        let mut updating = (0..self.interceptors.len()).collect::<Vec<_>>();
        updating.sort_by_key(|&index| {
            let interceptor = &self.interceptors[index];
            let origin_team = match interceptor.owner {
                InterceptorOwner::Building { team, .. } => team,
                InterceptorOwner::Unit { actor_id, .. } => self.actors[&actor_id].original_team,
            };
            (origin_team, interceptor.key)
        });
        for index in updating {
            if !self.interceptors[index].removed {
                self.update_interceptor(index, events)?;
            }
        }
        Ok(())
    }

    /// Registers one enabled, idle interceptor per weapon for `actor_id` using
    /// its origin team for initial discovery (subsequent team changes update
    /// discovery, but prior team changes during travel are not replayed).
    pub(in crate::fight) fn activate_interception(&mut self, actor_id: u64) {
        let Some(UnitInterception {
            interception,
            weapons,
            preemptive,
        }) = self.actors[&actor_id].placement.effects.interception
        else {
            return;
        };
        for _ in 0..weapons {
            let key = self.next_interceptor_key();
            self.interceptors.push(Interceptor::new(
                key,
                InterceptorOwner::Unit {
                    actor_id,
                    preemptive,
                },
                interception,
                self.actors[&actor_id].original_team,
            ));
        }
    }

    /// Activates interception for all non-travelling units at battle start;
    /// travelling units activate upon arrival.
    pub(in crate::fight) fn activate_interceptions(&mut self) {
        let units = self
            .actors
            .iter()
            .filter(|(_, actor)| {
                !actor.travelling && actor.placement.effects.interception.is_some()
            })
            .map(|(&id, _)| id)
            .collect::<Vec<_>>();
        for actor_id in units {
            self.activate_interception(actor_id);
        }
    }

    /// Sorts initial interceptors at battle start by `(team, z_q32, x_q32)`
    /// and assigns dense keys. Later interceptors append in creation order;
    /// converted groups retain their origin update slot.
    pub(in crate::fight) fn start_interceptions_fight(&mut self) {
        let order = deploy::sort_by_actor_comparer(0..self.interceptors.len(), |index| {
            let (x, _, z) = self.interceptor_position(index);
            (self.interceptor_team(index), z, x)
        });
        let registered = std::mem::take(&mut self.interceptors);
        self.interceptors = order
            .into_iter()
            .zip(1..)
            .map(|(index, key)| {
                let mut interceptor = registered[index].clone();
                interceptor.key = key;
                interceptor
            })
            .collect();
    }

    /// Enables or disables every active interceptor owned by `actor_id`,
    /// releasing any target lock and returning each to idle. Disabled
    /// interceptors do not update.
    pub(in crate::fight) fn switch_unit_interception(&mut self, actor_id: u64, on: bool) {
        for index in 0..self.interceptors.len() {
            let interceptor = &mut self.interceptors[index];
            if interceptor.removed
                || !matches!(interceptor.owner, InterceptorOwner::Unit { actor_id: id, .. } if id == actor_id)
            {
                continue;
            }
            interceptor.enabled = on;
            self.enter_intercept_idle(index);
        }
    }

    /// Marks interceptors of dead units as removed during death deactivation.
    pub(in crate::fight) fn deactivate_dead_interceptions(&mut self) {
        let dead = self
            .interceptors
            .iter()
            .filter_map(|interceptor| match interceptor.owner {
                InterceptorOwner::Unit { actor_id, .. }
                    if !interceptor.removed && !self.actors[&actor_id].alive() =>
                {
                    Some(actor_id)
                }
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        for actor_id in dead {
            self.remove_interceptors(|owner| {
                matches!(owner, InterceptorOwner::Unit { actor_id: id, .. } if id == actor_id)
            });
        }
    }

    /// Moves a converted unit's active interceptors to the back of discovery
    /// order under its new team while keeping its origin-team update slot.
    pub(in crate::fight) fn interceptors_change_side(&mut self, actor_id: u64) {
        let (turned, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.interceptors)
            .into_iter()
            .partition(|interceptor| {
                !interceptor.removed
                    && matches!(interceptor.owner, InterceptorOwner::Unit { actor_id: id, .. } if id == actor_id)
            });
        self.interceptors = kept;
        let team = self.actors[&actor_id].placement.team;
        self.interceptors
            .extend(turned.into_iter().map(|mut interceptor| {
                interceptor.discovery_team = team;
                interceptor
            }));
    }

    /// Marks matching interceptors as removed without clearing their existing
    /// locks (their locked damage still counts against new target selection).
    fn remove_interceptors(&mut self, owned: impl Fn(InterceptorOwner) -> bool) {
        for interceptor in &mut self.interceptors {
            if owned(interceptor.owner) {
                interceptor.removed = true;
            }
        }
    }

    fn next_interceptor_key(&self) -> u64 {
        self.interceptors
            .iter()
            .map(|interceptor| interceptor.key)
            .max()
            .map_or(1, |key| key + 1)
    }

    /// Returns the interceptor's current team (building team or unit's current team).
    fn interceptor_team(&self, index: usize) -> u32 {
        match self.interceptors[index].owner {
            InterceptorOwner::Building { team, .. } => team,
            InterceptorOwner::Unit { actor_id, .. } => self.actors[&actor_id].placement.team,
        }
    }

    /// Returns the interceptor's 3D world position (ground level for buildings,
    /// unit domain altitude for units).
    fn interceptor_position(&self, index: usize) -> (i64, i64, i64) {
        match self.interceptors[index].owner {
            InterceptorOwner::Building { x_q32, z_q32, .. } => (x_q32, 0, z_q32),
            InterceptorOwner::Unit { actor_id, .. } => {
                let actor = &self.actors[&actor_id];
                (
                    actor.x_q32,
                    space_to_q32(unit_height(actor.domain)),
                    actor.z_q32,
                )
            }
        }
    }

    /// Returns whether `(x_q32, y_q32, z_q32)` lies in `[range_min_q32, range_max_q32)`
    /// in 3D Euclidean distance.
    fn interceptor_reaches(&self, index: usize, x_q32: i64, y_q32: i64, z_q32: i64) -> bool {
        let distance = self.interceptor_distance(index, x_q32, y_q32, z_q32);
        let interception = &self.interceptors[index].interception;
        distance < interception.range_max_q32 && distance >= interception.range_min_q32
    }

    fn interceptor_distance(&self, index: usize, x_q32: i64, y_q32: i64, z_q32: i64) -> i64 {
        let (x, y, z) = self.interceptor_position(index);
        native_q32_magnitude_3d(
            x_q32.saturating_sub(x),
            y_q32.saturating_sub(y),
            z_q32.saturating_sub(z),
        )
    }

    /// Advances one interceptor state machine by a single tick.
    fn update_interceptor(&mut self, index: usize, events: &mut Vec<Event>) -> Result<()> {
        let interceptor = &mut self.interceptors[index];
        if !interceptor.enabled {
            return Ok(());
        }
        if interceptor.target.is_some() {
            if interceptor.state == InterceptState::Preparing {
                interceptor.sum_time = interceptor.sum_time.saturating_add(1);
                if interceptor.sum_time >= interceptor.interception.prepare_ticks {
                    interceptor.sum_time = 0;
                    self.try_intercept(index, events)?;
                    self.interceptors[index].state = InterceptState::Resetting;
                }
            }
        } else if interceptor.state == InterceptState::Idle {
            interceptor.sum_time = 0;
            let target = self.intercept_target(index);
            self.set_intercept_target(index, target);
            if target.is_none() {
                self.interceptors[index].idle_cooling();
                return Ok(());
            }
            self.enter_prepare(index)?;
        }
        let interceptor = &mut self.interceptors[index];
        if interceptor.state == InterceptState::Resetting {
            interceptor.sum_time = interceptor.sum_time.saturating_add(1);
            let reset = interceptor
                .interception
                .interval_ticks
                .saturating_sub(interceptor.interception.prepare_ticks);
            if interceptor.sum_time >= reset {
                interceptor.sum_time = 0;
                self.enter_intercept_idle(index);
            }
        }
        Ok(())
    }

    /// Selects the nearest in-reach projectile whose remaining life is not yet
    /// strictly exceeded by total attack already locked onto it (ties keep the
    /// first visited).
    fn intercept_target(&self, index: usize) -> Option<u64> {
        let interceptor = &self.interceptors[index];
        let mut chosen = None;
        let mut nearest = i64::MAX;
        for &projectile_id in &interceptor.in_reach {
            let Some(projectile) = self.projectile(projectile_id) else {
                continue;
            };
            // Sum locked attack from live interceptor target links directly;
            // an EMP hit can clear a lock while projectiles are held outside
            // `self.projectiles` during projectile stepping.
            let locked = self
                .interceptors
                .iter()
                .filter(|source| source.target == Some(projectile_id))
                .map(|source| source.attack)
                .sum::<i64>();
            if projectile.life < locked {
                continue;
            }
            let distance = self.interceptor_distance(
                index,
                projectile.x_q32,
                projectile.y_q32,
                projectile.z_q32,
            );
            if nearest > distance {
                nearest = distance;
                chosen = Some(projectile_id);
            }
        }
        chosen
    }

    /// Updates the interceptor's locked projectile target.
    fn set_intercept_target(&mut self, index: usize, target: Option<u64>) {
        self.interceptors[index].target = target;
    }

    /// Transitions to `Preparing`, rolling `[0, 999]` from the team's RNG
    /// stream against `probability` (even when guaranteed). Preemptive unit
    /// interceptors lock the unit's main skill.
    fn enter_prepare(&mut self, index: usize) -> Result<()> {
        let team = self.interceptor_team(index);
        let probability = self.interceptors[index].interception.probability;
        let draw = self.side_random(team)?.next_between_inclusive(0, 999);
        let interceptor = &mut self.interceptors[index];
        interceptor.hits = draw < probability;
        interceptor.cooling = false;
        interceptor.state = InterceptState::Preparing;
        if let InterceptorOwner::Unit {
            actor_id,
            preemptive: true,
        } = interceptor.owner
        {
            let key = interceptor.key;
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            actor.skills.try_preempt(
                super::skill::PreemptionHolder::Interceptor(key),
                super::skill::PreemptionKind::Transient,
            );
        }
        Ok(())
    }

    /// Clears the target lock and transitions to `Idle`, unlocking a
    /// preemptive unit's main skill if it was not already idle.
    fn enter_intercept_idle(&mut self, index: usize) {
        self.set_intercept_target(index, None);
        let interceptor = &mut self.interceptors[index];
        if interceptor.state == InterceptState::Idle {
            return;
        }
        interceptor.state = InterceptState::Idle;
        if let InterceptorOwner::Unit {
            actor_id,
            preemptive: true,
        } = interceptor.owner
        {
            let key = interceptor.key;
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            actor
                .skills
                .release_preemption(super::skill::PreemptionHolder::Interceptor(key));
        }
    }

    /// Resolves a prepared interception shot: on hit, subtracts `attack` from
    /// the projectile's life (removing it as intercepted if depleted) and
    /// applies attack decline.
    fn try_intercept(&mut self, index: usize, events: &mut Vec<Event>) -> Result<()> {
        let interceptor = &self.interceptors[index];
        if !interceptor.hits {
            return Ok(());
        }
        let Some(target) = interceptor.target else {
            return Ok(());
        };
        let attack = interceptor.attack;
        let position = self
            .projectiles
            .iter()
            .position(|projectile| projectile.id == target)
            .ok_or_else(|| Error::new("an interceptor's lock is not in the air"))?;
        let projectile = &mut self.projectiles[position];
        projectile.life = projectile.life.saturating_sub(attack).max(0);
        if projectile.life <= 0 {
            let projectile = self.projectiles.remove(position);
            events.push(event(
                Some(projectile.object_ref()),
                projectile.shooter.actor().map(FightActorRef::object_ref),
                projectile.shooter.actor().map(|_| projectile.team),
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
            self.leave_interceptors(&projectile);
        }
        self.interceptors[index].drop_attack();
        Ok(())
    }

    /// Updates interceptor reach membership after an interceptible projectile
    /// moves: drops interceptors now out of reach or on the same team, and
    /// joins any active opposing interceptors whose discovery team matches
    /// their current team and whose 3D reach contains the projectile.
    pub(in crate::fight) fn track_interceptors(&mut self, projectile: &mut Projectile) {
        if !projectile.interceptible {
            return;
        }
        let (x, y, z) = (projectile.x_q32, projectile.y_q32, projectile.z_q32);
        for source in std::mem::take(&mut projectile.sources) {
            let keeps = self.interceptor_index(source).is_some_and(|index| {
                self.interceptor_team(index) != projectile.team
                    && self.interceptor_reaches(index, x, y, z)
            });
            if !keeps {
                self.leave_interceptor(source, projectile);
            }
        }
        for index in 0..self.interceptors.len() {
            if self.interceptors[index].removed
                || self.interceptors[index].discovery_team != self.interceptor_team(index)
                || self.interceptor_team(index) == projectile.team
                || !self.interceptor_reaches(index, x, y, z)
            {
                continue;
            }
            let interceptor = &mut self.interceptors[index];
            projectile.sources.push(interceptor.key);
            if !interceptor.in_reach.contains(&projectile.id) {
                interceptor.in_reach.push(projectile.id);
            }
        }
    }

    /// Removes `projectile` from all interceptors tracking it when released or destroyed.
    pub(in crate::fight) fn leave_interceptors(&mut self, projectile: &Projectile) {
        for &source in &projectile.sources {
            self.leave_interceptor(source, projectile);
        }
    }

    /// Detaches `projectile` from one interceptor; if it was the locked target,
    /// drops the lock and transitions to `Resetting`.
    fn leave_interceptor(&mut self, source: u64, projectile: &Projectile) {
        let Some(index) = self.interceptor_index(source) else {
            return;
        };
        let interceptor = &mut self.interceptors[index];
        if interceptor.target == Some(projectile.id) {
            interceptor.sum_time = 0;
            interceptor.target = None;
            interceptor.state = InterceptState::Resetting;
        }
        interceptor.in_reach.retain(|&id| id != projectile.id);
    }

    /// Marks interceptors belonging to a destroyed interceptor building as removed.
    pub(in crate::fight) fn lose_interceptor(&mut self, building_id: u64) {
        self.remove_interceptors(|owner| {
            matches!(owner, InterceptorOwner::Building { building_id: id, .. } if id == building_id)
        });
    }

    /// The interceptor a projectile's list names by its key.
    fn interceptor_index(&self, key: u64) -> Option<usize> {
        self.interceptors
            .iter()
            .position(|interceptor| interceptor.key == key)
    }

    fn projectile(&self, id: u64) -> Option<&Projectile> {
        self.projectiles
            .iter()
            .find(|projectile| projectile.id == id)
    }
}
