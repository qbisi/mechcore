use super::skill::Flow;
use super::*;
use crate::modifier::RvoRadiusChange;

#[derive(Debug, Clone, Copy)]
pub(in crate::fight) struct RvoProfile {
    pub(in crate::fight) outer_radius_q32: i64,
    pub(in crate::fight) inner_radius_q32: i64,
    pub(in crate::fight) size: AgentSizeType,
    pub(in crate::fight) collider_priority: i32,
    pub(in crate::fight) priority_q32: i64,
}

/// RVO simulator state and static/dynamic obstacle registries.
pub(in crate::fight) struct RvoState {
    /// Logic ticks elapsed since the last RVO quadtree rebuild (every 4 ticks).
    pub(in crate::fight) counter: u8,
    // Newly created agents have zero initial tree position until the first
    // buffer switch populates their quadtree coordinates.
    pub(in crate::fight) first_tree_pending: bool,
    pub(in crate::fight) workspace: rvo::RvoWorkspace,
    pub(in crate::fight) agents: Vec<RvoAgentInput>,
    pub(in crate::fight) teams: Vec<u32>,
    /// RVO collider priority of every construction, indexed by building ID.
    ///
    /// Passable constructions let friendly units walk through while acting as
    /// immovable obstacles on their `collider_priority` layer to enemies.
    pub(in crate::fight) construction_colliders: BTreeMap<u64, i32>,
    /// Constructions passable by friendly units.
    pub(in crate::fight) passable_constructions: BTreeSet<u64>,
    /// Neutral map crystals in creation order. Priority-1 crystals stay
    /// outside RVO while still participating in building collision checks.
    pub(in crate::fight) map_crystals: Vec<MapCrystal>,
    /// Initial RVO agents in battle-start activation order, frozen so later
    /// team conversions do not reorder initial agents.
    pub(in crate::fight) initial_units: Vec<u64>,
    /// Units whose RVO agents joined after battle start (summons, arrivals),
    /// preserved in join order behind `initial_units`.
    pub(in crate::fight) added_units: Vec<u64>,
}

impl RvoState {
    pub(in crate::fight) fn new(
        initial_units: Vec<u64>,
        construction_colliders: BTreeMap<u64, i32>,
        passable_constructions: BTreeSet<u64>,
        map_crystals: Vec<MapCrystal>,
    ) -> Self {
        Self {
            counter: 0,
            first_tree_pending: true,
            workspace: rvo::RvoWorkspace::default(),
            agents: Vec::new(),
            teams: Vec::new(),
            construction_colliders,
            passable_constructions,
            map_crystals,
            initial_units,
            added_units: Vec::new(),
        }
    }
}

/// Per-unit motion controller state: current motion phase, RVO request/solver
/// buffers, owning attacker slot, pathfinding, and dynamic RVO radius state.
#[derive(Debug, Clone)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the motion mirrors the native agent's independent state flags"
)]
pub(in crate::fight) struct Motion {
    pub(in crate::fight) rvo_tree_x_q32: i64,
    pub(in crate::fight) rvo_tree_z_q32: i64,
    /// True for a newly added RVO agent before its first quadtree build
    /// (causing its initial tree position to read as `(0, 0)`).
    pub(in crate::fight) rvo_new_agent: bool,
    pub(in crate::fight) current_velocity_x_q32: i64,
    pub(in crate::fight) current_velocity_z_q32: i64,
    pub(in crate::fight) next_target_x_q32: i64,
    pub(in crate::fight) next_target_z_q32: i64,
    pub(in crate::fight) next_speed_q32: i64,
    pub(in crate::fight) next_max_speed_q32: i64,
    pub(in crate::fight) solver_target_x_q32: i64,
    pub(in crate::fight) solver_target_z_q32: i64,
    pub(in crate::fight) solver_speed_q32: i64,
    pub(in crate::fight) published_target_x_q32: i64,
    pub(in crate::fight) published_target_z_q32: i64,
    pub(in crate::fight) published_speed_q32: i64,
    pub(in crate::fight) rvo_stopped_snap_since_boundary: bool,
    pub(in crate::fight) state: MotionState,
    /// Target state of an active movement-ability transition.
    pub(in crate::fight) transition_to: Option<MotionState>,
    pub(in crate::fight) attack_hold_fire: bool,
    /// Skill slot currently driving motion (usually `SkillSlot::Main`, or an
    /// extra skill assigned by [`Simulation::hand_motion_after_lock_search`]).
    pub(in crate::fight) attacker: SkillSlot,
    /// Optional obstacle-bypass pathfinding state for this unit.
    pub(in crate::fight) path_finding: Option<path_finding::PathFinding>,
    /// Dynamic RVO team-spacing radius state for loose-formation modifiers.
    pub(in crate::fight) rvo_radius_change: Option<RvoRadiusChangeState>,
}

/// Dynamic RVO same-type spacing radius state (switching between widened move
/// spacing when far from the lock and inner collision radius when near).
#[derive(Debug, Clone, Copy)]
pub(in crate::fight) struct RvoRadiusChangeState {
    source: RvoRadiusChange,
    enabled: bool,
    near: Nearness,
    team_radius_q32: i64,
    /// True when the modifier activated before the RVO agent (e.g. battle start
    /// or immediate spawn), enrolling the agent in its unit-type spacing team.
    /// Delayed summons and travelling units activate their agents beforehand
    /// and therefore do not join a spacing team.
    in_team: bool,
}

/// Last evaluated proximity to the unit's lock (`Unasked` until first check).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Nearness {
    Unasked,
    Near,
    Far,
}

impl RvoRadiusChangeState {
    /// Initializes dynamic RVO radius state with `source.move_radius_q32`,
    /// joining the unit-type spacing team unless the RVO agent was already
    /// active before effect activation.
    pub(in crate::fight) fn of(
        source: Option<RvoRadiusChange>,
        agent_active_before_effects: bool,
    ) -> Option<Self> {
        source.map(|source| Self {
            source,
            enabled: true,
            near: Nearness::Unasked,
            team_radius_q32: source.move_radius_q32,
            in_team: !agent_active_before_effects,
        })
    }

    /// Returns the RVO spacing team ID (unit type ID when enrolled, or 0).
    pub(in crate::fight) const fn team(&self, unit_type_id: u32) -> i32 {
        if self.in_team {
            unit_type_id.cast_signed()
        } else {
            0
        }
    }

    /// Current RVO same-type spacing radius in Q32.32 metres.
    pub(in crate::fight) const fn team_radius_q32(&self) -> i64 {
        self.team_radius_q32
    }
}

/// Movement request submitted to the RVO agent `(target_x, target_z, speed, max_speed)` in Q32.32.
#[derive(Debug, Clone, Copy)]
pub(in crate::fight) struct AgentRequest {
    target_x: i64,
    target_z: i64,
    speed: i64,
    max_speed: i64,
}

impl Simulation {
    /// Updates dynamic RVO team-spacing radius for `actor_id`: switches to the
    /// unit's inner radius when its lock is within `near_target_threshold_q32`
    /// (tolerant Q32.32 `<=`) and to `move_radius_q32` when farther.
    pub(in crate::fight) fn try_update_rvo_change(&mut self, actor_id: u64) {
        let actor = &self.actors[&actor_id];
        let Some(change) = actor
            .motion
            .rvo_radius_change
            .filter(|change| change.enabled)
        else {
            return;
        };
        let near = actor
            .mech_lock()
            .and_then(|lock| self.fight_actor(lock))
            .is_some_and(|view| {
                fpoint_less_or_equal(
                    path_finding::distance_2d(
                        (actor.x_q32, actor.z_q32),
                        space_to_q32(actor.rules.collision_radius()),
                        &view,
                    ),
                    change.source.near_target_threshold_q32,
                )
            });
        let nearness = if near { Nearness::Near } else { Nearness::Far };
        if change.near == nearness {
            return;
        }
        let inner_radius_q32 = rvo_profile(&actor.rules).inner_radius_q32;
        let change = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable")
            .motion
            .rvo_radius_change
            .as_mut()
            .expect("the change was read above");
        change.team_radius_q32 = if near {
            inner_radius_q32
        } else {
            change.source.move_radius_q32
        };
        change.near = nearness;
    }

    /// Toggles dynamic RVO radius switching on or off for `actor_id`.
    /// Disabling reverts `team_radius_q32` to the unit's inner radius and
    /// resets cached nearness; re-enabling resumes switching next tick.
    pub(in crate::fight) fn switch_rvo_radius_change(&mut self, actor_id: u64, on: bool) {
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        let inner_radius_q32 = rvo_profile(&actor.rules).inner_radius_q32;
        let Some(change) = actor.motion.rvo_radius_change.as_mut() else {
            return;
        };
        if !on {
            change.team_radius_q32 = inner_radius_q32;
        }
        change.enabled = on;
        change.near = Nearness::Unasked;
    }
}

impl Motion {
    pub(in crate::fight) fn agent_request(&self) -> AgentRequest {
        AgentRequest {
            target_x: self.next_target_x_q32,
            target_z: self.next_target_z_q32,
            speed: self.next_speed_q32,
            max_speed: self.next_max_speed_q32,
        }
    }

    pub(in crate::fight) fn set_agent_request(&mut self, request: AgentRequest) {
        self.next_target_x_q32 = request.target_x;
        self.next_target_z_q32 = request.target_z;
        self.next_speed_q32 = request.speed;
        self.next_max_speed_q32 = request.max_speed;
    }
}

pub(in crate::fight) fn rvo_profile(rules: &UnitConfig) -> RvoProfile {
    let profile = rules.rvo;
    RvoProfile {
        outer_radius_q32: space_to_q32(profile.outer_radius()),
        inner_radius_q32: space_to_q32(profile.inner_radius()),
        size: match profile.size {
            RvoSize::Xs => AgentSizeType::Xs,
            RvoSize::S => AgentSizeType::S,
            RvoSize::M => AgentSizeType::M,
            RvoSize::L => AgentSizeType::L,
            RvoSize::Xl => AgentSizeType::Xl,
            RvoSize::Xxl => AgentSizeType::Xxl,
        },
        collider_priority: profile.collider_priority,
        priority_q32: profile.priority_q32(),
    }
}

pub(in crate::fight) fn movable_rvo_collision_masks(collider_priority: i32) -> (u32, u32) {
    debug_assert!((1..=16).contains(&collider_priority));
    let layer_index = (collider_priority * 2 - 2).cast_unsigned();
    let layer = 1_u32 << layer_index;
    let higher = if layer_index < 30 {
        0x7fff_ffff_u32 & (!0_u32 << (layer_index + 1))
    } else {
        0
    };
    (layer, layer | higher)
}

pub(in crate::fight) fn immovable_rvo_collision_masks(collider_priority: i32) -> (u32, u32) {
    debug_assert!((1..=16).contains(&collider_priority));
    (1_u32 << (collider_priority * 2 - 1), 0)
}

pub(in crate::fight) fn rvo_position(x_q32: i64, z_q32: i64) -> FixedVec2 {
    FixedVec2 {
        x: x_q32.saturating_add(RVO_SIMULATOR_ORIGIN_OFFSET_Q32),
        y: z_q32.saturating_add(RVO_SIMULATOR_ORIGIN_OFFSET_Q32),
    }
}

pub(in crate::fight) fn turn_limited_move_speed_q32(
    base_speed_q32: i64,
    free_move: bool,
    rotate_speed_mdeg_per_second: i64,
    body_rotation_q32: i64,
    velocity_x_q32: i64,
    velocity_z_q32: i64,
) -> i64 {
    const RIGHT_ANGLE_Q32: i64 = 90_i64 << 32;
    const HALF_ROTATION_Q32: i64 = 180_i64 << 32;
    const MIN_SPEED_FACTOR_Q32: i64 = 0x028f_5c28;

    // Free-moving units and fast turners (>= 180 deg/s) always use full speed.
    if free_move || base_speed_q32 <= 0 || rotate_speed_mdeg_per_second >= 180_000 {
        return base_speed_q32.max(0);
    }
    if velocity_x_q32 == 0 && velocity_z_q32 == 0 {
        return base_speed_q32;
    }
    let velocity_rotation_q32 = direction_degrees_q32_raw(velocity_x_q32, velocity_z_q32);
    let angle_q32 = rotation_distance_q32(body_rotation_q32, velocity_rotation_q32);
    if !fpoint_greater_than(angle_q32, RIGHT_ANGLE_Q32) {
        return base_speed_q32;
    }
    if fpoint_equal(angle_q32, HALF_ROTATION_Q32) {
        return q32_mul(base_speed_q32, MIN_SPEED_FACTOR_Q32);
    }
    let factor_q32 = q32_div(HALF_ROTATION_Q32.saturating_sub(angle_q32), RIGHT_ANGLE_Q32);
    q32_mul(base_speed_q32, factor_q32)
}

pub(in crate::fight) fn normalized_velocity_q32_raw(dx: i64, dz: i64, speed: i64) -> (i64, i64) {
    let magnitude = native_q32_magnitude(dx, dz);
    if magnitude <= 0 {
        return (0, 0);
    }

    let inverse_magnitude = q32_div(Q32_ONE, magnitude);
    (
        q32_mul(q32_mul(dx, inverse_magnitude), speed),
        q32_mul(q32_mul(dz, inverse_magnitude), speed),
    )
}

/// Minimum movement target step distance: 0.2 metres in Q32.32.
pub(in crate::fight) const MIN_MOVE_DISTANCE_Q32: i64 = 0x3333_3333;

#[allow(clippy::too_many_arguments)]
pub(in crate::fight) fn native_auto_move_target_point(
    source_x_q32: i64,
    source_z_q32: i64,
    source_radius: i64,
    target_x_q32: i64,
    target_z_q32: i64,
    target_radius: i64,
    attack_range: i64,
    attacking_shield: bool,
) -> (i64, i64) {
    let delta_x = target_x_q32.saturating_sub(source_x_q32);
    let delta_z = target_z_q32.saturating_sub(source_z_q32);
    let center_distance = native_q32_magnitude(delta_x, delta_z);
    let target_distance = center_distance
        .saturating_sub(space_to_q32(target_radius))
        .saturating_add(space_to_q32(attack_range))
        .saturating_add(if attacking_shield {
            0
        } else {
            space_to_q32(source_radius)
        });
    let requested_distance = if target_distance > MIN_MOVE_DISTANCE_Q32 {
        // Compare exact squared distance against squared `target_distance`
        // (derived from fast-sqrt `center_distance`); when not strictly
        // closer, walk directly to the target centre.
        let squared_distance = q32_mul(delta_x, delta_x).saturating_add(q32_mul(delta_z, delta_z));
        if fpoint_less_than(q32_mul(target_distance, target_distance), squared_distance) {
            target_distance
        } else {
            return (target_x_q32, target_z_q32);
        }
    } else {
        MIN_MOVE_DISTANCE_Q32
    };
    let (target_delta_x, target_delta_z) =
        normalized_velocity_q32_raw(delta_x, delta_z, requested_distance);
    (
        source_x_q32.saturating_add(target_delta_x),
        source_z_q32.saturating_add(target_delta_z),
    )
}

pub(in crate::fight) use mechcore_document::fixed::clamp_magnitude_q32_raw;

impl Simulation {
    pub(in crate::fight) fn step_actor_rvo_position(&mut self, actor_id: u64) {
        let rvo_boundary_due = self.rvo.counter == 3;
        let suicided = self.suicided_this_tick(actor_id);
        let changed = {
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            // Locked RVO agents remain stationary during position integration.
            if (!actor.alive() && !suicided) || actor.agent_locked() {
                return;
            }
            let maximum_delta_q32 =
                q32_mul(actor.motion.published_speed_q32, NATIVE_LOGIC_DELTA_Q32);
            let (movement_x_q32, movement_z_q32) = clamp_magnitude_q32_raw(
                actor
                    .motion
                    .published_target_x_q32
                    .saturating_sub(actor.x_q32),
                actor
                    .motion
                    .published_target_z_q32
                    .saturating_sub(actor.z_q32),
                maximum_delta_q32,
            );
            actor.x_q32 = actor.x_q32.saturating_add(movement_x_q32);
            actor.z_q32 = actor.z_q32.saturating_add(movement_z_q32);
            actor.placed_domain = actor.domain;
            if actor.motion.state != MotionState::Moving
                && actor.motion.published_speed_q32 == 0
                && (movement_x_q32 != 0 || movement_z_q32 != 0)
            {
                actor.motion.rvo_stopped_snap_since_boundary = true;
            }
            if actor.motion.state == MotionState::Moving && !rvo_boundary_due {
                actor.motion.rvo_stopped_snap_since_boundary = false;
            }
            actor.x = q32_to_space_rounded(actor.x_q32);
            actor.z = q32_to_space_rounded(actor.z_q32);
            (
                movement_x_q32 != 0 || movement_z_q32 != 0,
                actor.placement.team,
                actor.x_q32,
                actor.z_q32,
                actor.rules.collision_radius(),
            )
        };
        if changed.0 {
            self.target_quadtrees
                .get_mut(&changed.1)
                .expect("actor team has a target quadtree")
                .position_changed(
                    FightActorRef::Unit(actor_id),
                    changed.2,
                    changed.3,
                    changed.4,
                );
            if let Some(tree) = self.mech_quadtrees.get_mut(&changed.1) {
                tree.position_changed(
                    FightActorRef::Unit(actor_id),
                    changed.2,
                    changed.3,
                    changed.4,
                );
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    pub(in crate::fight) fn step_rvo(&mut self) {
        self.rvo.counter += 1;
        if self.rvo.counter < 4 {
            return;
        }
        self.rvo.counter = 0;
        let first_tree = self.rvo.first_tree_pending;
        for actor in self.actors.values_mut().filter(|actor| actor.alive()) {
            if actor.motion.rvo_stopped_snap_since_boundary
                && actor.motion.state == MotionState::Moving
                && actor.motion.next_speed_q32 > 0
                && actor.motion.solver_speed_q32 == 0
            {
                actor.motion.solver_target_x_q32 = actor.x_q32;
                actor.motion.solver_target_z_q32 = actor.z_q32;
            }
            actor.motion.published_target_x_q32 = actor.motion.solver_target_x_q32;
            actor.motion.published_target_z_q32 = actor.motion.solver_target_z_q32;
            actor.motion.published_speed_q32 = actor.motion.solver_speed_q32;
            (
                actor.motion.current_velocity_x_q32,
                actor.motion.current_velocity_z_q32,
            ) = normalized_velocity_q32_raw(
                actor
                    .motion
                    .published_target_x_q32
                    .saturating_sub(actor.x_q32),
                actor
                    .motion
                    .published_target_z_q32
                    .saturating_sub(actor.z_q32),
                actor.motion.published_speed_q32,
            );
            // Zero velocity for locked agents on RVO buffer switch.
            if actor.agent_locked() {
                actor.motion.current_velocity_x_q32 = 0;
                actor.motion.current_velocity_z_q32 = 0;
            }
        }

        let mut agents = std::mem::take(&mut self.rvo.agents);
        agents.clear();
        let (tower_layer, tower_collides_with) =
            immovable_rvo_collision_masks(TOWER_RVO_COLLIDER_PRIORITY);
        let immovable = |key, layer, collides_with, group, x, z, radius, passable| RvoAgentInput {
            key,
            main_layer: 1,
            layer,
            collides_with,
            passable_by_own_group: passable,
            group,
            team: 0,
            team_radius: 0,
            locked: true,
            tree_position: if first_tree {
                FixedVec2::ZERO
            } else {
                rvo_position(x, z)
            },
            position: rvo_position(x, z),
            current_velocity: FixedVec2::ZERO,
            desired_velocity: FixedVec2::ZERO,
            desired_target_delta: FixedVec2::ZERO,
            desired_speed: 0,
            max_speed: 0,
            published_calculated_speed: 0,
            radius_outer: radius,
            radius_inner: radius,
            size: AgentSizeType::M,
            priority: Q32_ONE,
        };
        let building_agent = |building: &BuildingState| {
            let construction = self
                .rvo
                .construction_colliders
                .get(&building.building_id)
                .copied();
            // Buildings torn down on defeat stay in the RVO solve for the
            // current tick until deferred death cleanup deactivates them next tick.
            let standing = building_alive(building)
                || self
                    .ending
                    .torn_down_buildings
                    .contains(&building.building_id);
            if !standing || !(rvo_collides(building) || construction.is_some()) {
                return None;
            }
            let (layer, collides_with) = construction.map_or(
                (tower_layer, tower_collides_with),
                immovable_rvo_collision_masks,
            );
            Some(immovable(
                RvoAgentKey::Building(building.building_id),
                layer,
                collides_with,
                i32::try_from(building.team_id).unwrap_or(i32::MAX),
                building.position.x,
                building.position.z,
                building.bounds_width / 2,
                // Passable constructions let friendly units walk through.
                self.rvo
                    .passable_constructions
                    .contains(&building.building_id),
            ))
        };
        // Populate immovable agents in activation order: per team (towers,
        // constructions, then interceptor crystals), then neutral map crystals.
        let mut teams = std::mem::take(&mut self.rvo.teams);
        teams.clear();
        teams.extend(self.buildings.iter().map(|building| building.team_id));
        teams.sort_unstable();
        teams.dedup();
        for &team in &teams {
            let (constructions, towers): (Vec<_>, Vec<_>) = self
                .buildings
                .iter()
                .filter(|building| building.team_id == team)
                .partition(|building| {
                    self.rvo
                        .construction_colliders
                        .contains_key(&building.building_id)
                });
            agents.extend(towers.into_iter().filter_map(building_agent));
            // Per team, constructions activate before interceptor crystals,
            // each subset sorted spatially via `sort_by_actor_comparer`.
            for crystals in [false, true] {
                agents.extend(
                    deploy::sort_by_actor_comparer(
                        constructions.iter().copied().filter(|building| {
                            self.construction_blocks.contains(&building.building_id) != crystals
                        }),
                        |building| ((), building.position.z, building.position.x),
                    )
                    .into_iter()
                    .filter_map(building_agent),
                );
            }
        }
        for (index, crystal) in self.rvo.map_crystals.iter().enumerate() {
            if crystal.collider_priority < deploy::CRYSTAL_MIN_COLLIDER_PRIORITY
                || crystal.destroyed
            {
                continue;
            }
            let (layer, collides_with) = immovable_rvo_collision_masks(crystal.collider_priority);
            agents.push(immovable(
                RvoAgentKey::MapBuilding(index),
                layer,
                collides_with,
                NEUTRAL_RVO_GROUP,
                crystal.x_q32,
                crystal.z_q32,
                crystal.radius_q32,
                false,
            ));
        }
        // Populate unit agents in frozen initial spatial activation order,
        // followed by dynamically added units and locked appearing summons.
        let added = &self.rvo.added_units;
        let units = self
            .rvo
            .initial_units
            .iter()
            .filter(|actor_id| !added.contains(actor_id))
            .filter_map(|actor_id| {
                self.actors
                    .get(actor_id)
                    .map(|actor| (*actor_id, actor, false))
            })
            .chain(added.iter().filter_map(|actor_id| {
                self.actors
                    .get(actor_id)
                    .map(|actor| (*actor_id, actor, false))
                    .or_else(|| {
                        self.appearing_actors()
                            .find(|actor| actor.placement.unit_id == *actor_id)
                            .map(|actor| (*actor_id, actor, true))
                    })
            }))
            .filter(|(_, actor, appearing)| *appearing || (actor.alive() && !actor.travelling));
        for (actor_id, actor, appearing) in units {
            let mut profile = rvo_profile(&actor.rules);
            // Movement-ability locks override collider priority and full RVO priority.
            let agent_override = actor.agent_override();
            if let Some((collider_priority, priority_q32)) = agent_override.locked {
                profile.collider_priority = collider_priority;
                profile.priority_q32 = priority_q32;
            }
            let (layer, collides_with) = movable_rvo_collision_masks(profile.collider_priority);
            let target_delta = FixedVec2 {
                x: actor.motion.next_target_x_q32.saturating_sub(actor.x_q32),
                y: actor.motion.next_target_z_q32.saturating_sub(actor.z_q32),
            };
            // Locked agents submit zero desired velocity.
            let (desired_x, desired_z) = if agent_override.locked.is_some() {
                (0, 0)
            } else {
                normalized_velocity_q32_raw(
                    target_delta.x,
                    target_delta.y,
                    actor.motion.next_speed_q32,
                )
            };
            agents.push(RvoAgentInput {
                key: RvoAgentKey::Unit(actor_id),
                main_layer: agent_override.main_layer.unwrap_or(match actor.domain {
                    UnitDomain::Ground => 1,
                    UnitDomain::Air => 2,
                }),
                layer,
                collides_with,
                group: i32::try_from(actor.placement.team).unwrap_or(i32::MAX),
                team: actor
                    .motion
                    .rvo_radius_change
                    .map_or(0, |change| change.team(actor.rules.unit_type_id)),
                team_radius: actor
                    .motion
                    .rvo_radius_change
                    .map_or(0, |change| change.team_radius_q32()),
                passable_by_own_group: false,
                locked: appearing || agent_override.locked.is_some(),
                tree_position: if first_tree || actor.motion.rvo_new_agent {
                    FixedVec2::ZERO
                } else {
                    rvo_position(actor.motion.rvo_tree_x_q32, actor.motion.rvo_tree_z_q32)
                },
                position: rvo_position(actor.x_q32, actor.z_q32),
                current_velocity: FixedVec2 {
                    x: actor.motion.current_velocity_x_q32,
                    y: actor.motion.current_velocity_z_q32,
                },
                desired_velocity: FixedVec2 {
                    x: desired_x,
                    y: desired_z,
                },
                desired_target_delta: target_delta,
                desired_speed: actor.motion.next_speed_q32,
                max_speed: actor.motion.next_max_speed_q32,
                published_calculated_speed: actor.motion.published_speed_q32,
                radius_outer: profile.outer_radius_q32,
                radius_inner: profile.inner_radius_q32,
                size: profile.size,
                priority: profile.priority_q32,
            });
        }

        let inverse_delta_time = q32_div(Q32_ONE, NATIVE_LOGIC_DELTA_Q32.saturating_mul(4));
        super::rvo::solve_agents_into(
            &agents,
            inverse_delta_time,
            &mut self.rvo.workspace,
            &self.parallelism,
        );
        self.rvo.first_tree_pending = false;
        for (agent, &solution) in agents.iter().zip(self.rvo.workspace.solutions()) {
            let RvoAgentKey::Unit(actor_id) = agent.key else {
                continue;
            };
            let Some(actor) = self.actors.get_mut(&actor_id) else {
                continue;
            };
            actor.motion.rvo_new_agent = false;
            actor.motion.solver_target_x_q32 = actor.x_q32.saturating_add(solution.target_delta.x);
            actor.motion.solver_target_z_q32 = actor.z_q32.saturating_add(solution.target_delta.y);
            actor.motion.solver_speed_q32 = solution.speed;
            actor.motion.rvo_tree_x_q32 = actor.x_q32;
            actor.motion.rvo_tree_z_q32 = actor.z_q32;
            actor.motion.rvo_stopped_snap_since_boundary = false;
        }
        self.rvo.agents = agents;
        self.rvo.teams = teams;
        self.appearing_agents_built();
    }
}

/// Where a unit out of range of what it fires at stands against it, and where
/// its body goes if it moves.
#[derive(Debug, Clone, Copy)]
struct Approach {
    target_rotation_q32: Option<i64>,
    body_x_q32: i64,
    body_z_q32: i64,
    body_radius: i64,
}

impl Simulation {
    /// Steps unit motion state transitions (holding dead targets, attacking in
    /// range, leaving attack, or approaching), wrapping state changes in a
    /// movement-ability transition when required. Grouped and standalone main
    /// skills start attacks here; plain main skills start in `perform_main_blow`.
    pub(in crate::fight) fn update_motion(
        &mut self,
        actor_id: u64,
        step: u64,
        events: &mut Vec<Event>,
        update: SkillUpdate,
    ) -> Result<()> {
        let before = self.actors[&actor_id].motion.state;
        let request = self.actors[&actor_id].motion.agent_request();
        self.update_motion_states(actor_id, step, events, update)?;
        // Intercept state transitions that require a movement-ability
        // transition (e.g. burrowing/surfacing): restore the pre-transition
        // RVO request until the destination state is actually entered.
        let after = self.actors[&actor_id].motion.state;
        if before != after && self.transits(actor_id, before, after) {
            self.actors
                .get_mut(&actor_id)
                .expect("actor identity is stable")
                .motion
                .set_agent_request(request);
            self.begin_transition(actor_id, before, after)?;
        }
        Ok(())
    }

    /// Returns the target driving motion: unit lock for self-searching units,
    /// the motion-holding standalone slot's attack target when locked, or the
    /// main skill's batch attack target.
    fn motion_target(&self, actor_id: u64) -> Option<FightActorRef> {
        let actor = &self.actors[&actor_id];
        let skill = &actor.skills.main;
        // Self-searching units drive motion from their unit-level lock.
        if skill.mech_searches() {
            return skill.unit_lock();
        }
        if skill.standalone() {
            let holder = skill.group.as_ref().map_or(0, |group| group.motion_slot);
            return skill
                .slot_lock(holder)
                .and_then(|_| skill.group_attack_target(holder));
        }
        skill.batch_attack_target()
    }

    /// Checks whether the motion-holding standalone weapon's current attack
    /// target (or shield surface) is within that weapon's own range.
    fn standalone_in_reach(&self, actor_id: u64) -> Option<bool> {
        let actor = &self.actors[&actor_id];
        let skill = &actor.skills.main;
        (skill.standalone() && !skill.mech_searches()).then(|| {
            let holder = skill.group.as_ref().map_or(0, |group| group.motion_slot);
            skill.group_attack_target(holder).is_some_and(|aimed| {
                self.slot_target_in_attack_range(
                    SkillRef::main(FightActorRef::Unit(actor_id)),
                    Some(holder),
                    aimed,
                )
            })
        })
    }

    /// Returns the actor the unit body advances toward (lock target rather
    /// than an obstructing construction in the line of fire).
    fn walked_on(&self, actor_id: u64, target: FightActorRef) -> Option<FightActorRef> {
        let skill = &self.actors[&actor_id].skills.main;
        if skill.mech_searches() {
            Some(target)
        } else if skill.standalone() {
            let holder = skill.group.as_ref().map_or(0, |group| group.motion_slot);
            skill.slot_lock(holder)
        } else {
            skill.lock_target
        }
    }

    /// Transitions a self-searching unit from `Attacking` to `Moving` when its
    /// lock leaves range; the newly entered `Moving` state does not update
    /// until the next tick.
    fn mech_leaves_attack(&mut self, actor_id: u64) -> Flow {
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        if actor.skills.main.mech_searches() && actor.motion.state == MotionState::Attacking {
            actor.motion.state = MotionState::Moving;
            return Flow::Done;
        }
        Flow::Next
    }

    /// Returns whether the motion's target is currently in reach (accounting
    /// for preemptive skills, standalone batch weapons, self-searching units,
    /// and shield targets).
    fn motion_in_reach(
        &self,
        actor_id: u64,
        target: FightActorRef,
        sees_target: bool,
        edge_distance_q32: i64,
    ) -> bool {
        let actor = &self.actors[&actor_id];
        if !actor.skills.main.mech_searches()
            && (actor.skills.running_preemptive.is_some() || actor.skills.preemptive_active)
        {
            return self
                .skill_attacker_target_in_range(SkillRef::main(FightActorRef::Unit(actor_id)));
        }
        if let Some(standalone_in_reach) = self.standalone_in_reach(actor_id) {
            standalone_in_reach
        } else if actor.skills.main.mech_searches() {
            // Self-searching units require edge distance strictly under
            // `main_attack_range - 1 m` without testing lock visibility.
            fpoint_less_than(
                edge_distance_q32,
                self.main_attack_range_q32(actor_id)
                    .saturating_sub(1_i64 << 32),
            ) && self.mech_attack_target_in_range(actor_id, target)
        } else if actor.skills.main.shield_target().is_some() {
            // A skill firing at a shield stops once the shield surface is in reach.
            self.target_in_attack_range(SkillRef::main(FightActorRef::Unit(actor_id)), target)
        } else {
            sees_target
                && edge_distance_q32 >= space_to_q32(self.main_min_range(actor_id))
                && edge_distance_q32 <= space_to_q32(self.main_attack_range(actor_id))
        }
    }

    /// Secondary range gate for self-searching units: passes if any non-idle
    /// skill locks `target`, or if no shield covers `target`, or if the
    /// covering shield's edge lies strictly within `main_attack_range_q32`.
    fn mech_attack_target_in_range(&self, actor_id: u64, target: FightActorRef) -> bool {
        let actor = &self.actors[&actor_id];
        let slots = actor.skills.main_slots()
            + actor
                .skills
                .extras
                .iter()
                .map(|extra| extra.skill.group_size().max(1))
                .sum::<usize>();
        if (0..slots).any(|slot| {
            let (holder, offset) = actor.skills.at_slot(slot);
            actor.skills.get(holder).group_skill(offset).lock_target == Some(target)
                && !matches!(
                    actor.skills.get(holder).group_skill(offset).state,
                    super::skill::SkillState::Idle { .. }
                )
        }) {
            return true;
        }
        let Some(shield) = self.shield_around(target) else {
            return true;
        };
        let (x, z, radius) = self
            .shield_transform(shield)
            .expect("a covering shield stands");
        let distance =
            native_q32_magnitude(x.saturating_sub(actor.x_q32), z.saturating_sub(actor.z_q32))
                .saturating_sub(space_to_q32(actor.rules.collision_radius()))
                .saturating_sub(space_to_q32(radius))
                .max(0);
        fpoint_less_than(distance, self.main_attack_range_q32(actor_id))
    }

    #[allow(clippy::too_many_lines)]
    fn update_motion_states(
        &mut self,
        actor_id: u64,
        step: u64,
        events: &mut Vec<Event>,
        update: SkillUpdate,
    ) -> Result<()> {
        let SkillUpdate {
            backswing_just_finished,
            prepare_finished,
            ..
        } = update;
        if let SkillSlot::Extra(index) = self.actors[&actor_id].motion.attacker {
            self.follow_extra_attacker(actor_id, index)?;
            return Ok(());
        }
        // `Stopped` motion (e.g. siege mode) stays stationary while still
        // rotating toward in-range targets.
        let stopped = self.actors[&actor_id].motion.state == MotionState::Stopped;
        let actor = &self.actors[&actor_id];
        if !stopped && actor.command.is_none() && actor.skills.main.standalone() {
            // Automatic movement requires the current attacker's lock (unit
            // lock for self-searching units, or motion-slot lock) to be alive;
            // otherwise enter `Idle`.
            let attacker_lock = if actor.skills.main.mech_searches() {
                actor.skills.main.unit_lock()
            } else {
                let holder = actor
                    .skills
                    .main
                    .group
                    .as_ref()
                    .map_or(0, |group| group.motion_slot);
                actor.skills.main.slot_lock(holder)
            };
            if !attacker_lock.is_some_and(|lock| self.fight_actor_is_alive(lock)) {
                self.enter_motion_idle(actor_id);
                return Ok(());
            }
        }
        // Keep core-slot dead-target handling when slot 0 (or a non-standalone/
        // self-searching unit) owns motion.
        let core_holds_motion = !actor.skills.main.standalone()
            || actor.skills.main.mech_searches()
            || actor
                .skills
                .main
                .group
                .as_ref()
                .is_none_or(|group| group.motion_slot == 0);
        if !stopped
            && core_holds_motion
            && let Flow::Done = self.hold_dead_target_moving(actor_id, backswing_just_finished)
        {
            return Ok(());
        }
        let target = self.motion_target(actor_id);
        // Underground units moving under a waypoint command still test lock
        // exit range even when the idle skill has no attack target.
        if target.is_none()
            && self.actors[&actor_id].motion.state == MotionState::Moving
            && self.actors[&actor_id].underground.is_some()
            && self.actors[&actor_id].command.is_some()
            && let Some(lock) = self.actors[&actor_id].skills.main.lock_target
            && let Some(view) = self.fight_actor(lock)
        {
            let actor = &self.actors[&actor_id];
            let distance = native_q32_magnitude(
                view.x_q32.saturating_sub(actor.x_q32),
                view.z_q32.saturating_sub(actor.z_q32),
            )
            .saturating_sub(space_to_q32(actor.rules.collision_radius()))
            .saturating_sub(space_to_q32(view.radius))
            .max(0);
            let sees = self.reaches_hidden(FightActorRef::Unit(actor_id), view.visibility);
            if self
                .reach_or_surface(actor_id, (lock, distance), (lock, distance), sees)?
                .is_none()
            {
                return Ok(());
            }
        }
        if stopped && target.is_none() {
            return Ok(());
        }
        if target.is_none() && self.actors[&actor_id].command.is_some() {
            if let Flow::Done = self.attack_under_command(actor_id) {
                return Ok(());
            }
            if let Flow::Done = self.move_into_cooled_target(actor_id)? {
                return Ok(());
            }
            // Active waypoint command without a target: stay in or enter `Moving`.
            self.follow_command(actor_id)?;
            return Ok(());
        }
        let Some(target) = target else {
            if let Flow::Next = self.walk_on_idle_lock(actor_id, update) {
                self.enter_motion_idle(actor_id);
            }
            return Ok(());
        };
        let target_view = self.fight_actor(target).expect("target identity is stable");
        let target_x_q32 = target_view.x_q32;
        let target_z_q32 = target_view.z_q32;
        let target_radius = target_view.radius;
        // Skill-owned range checks include visibility; a unit searching
        // for itself measures its retained lock without that condition.
        let sees_target =
            self.reaches_hidden(FightActorRef::Unit(actor_id), target_view.visibility);
        // Where the body goes when it moves is the lock's, not the weapons':
        // a unit held by a construction in its line of fire still advances on
        // the unit behind it, and only stops because the construction is in
        // reach. The two coincide in every fight without one.
        let walked_on = self.walked_on(actor_id, target).unwrap_or(target);
        let (body_x_q32, body_z_q32, body_radius) = self
            .fight_actor(walked_on)
            .map_or((target_x_q32, target_z_q32, target_radius), |view| {
                (view.x_q32, view.z_q32, view.radius)
            });
        let actor = &self.actors[&actor_id];
        let target_turn_q32 = turn_direction_q32(
            target_x_q32.saturating_sub(actor.x_q32),
            target_z_q32.saturating_sub(actor.z_q32),
        );
        let center_distance_q32 = native_q32_magnitude(
            target_x_q32.saturating_sub(actor.x_q32),
            target_z_q32.saturating_sub(actor.z_q32),
        );
        let edge_distance_q32 = center_distance_q32
            .saturating_sub(space_to_q32(actor.rules.collision_radius()))
            .saturating_sub(space_to_q32(target_radius))
            .max(0);
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        if actor.rules.attack.weapons.mode == WeaponMode::Group
            && actor.motion.state == MotionState::Attacking
            && actor.skills.main.lock_target.is_none()
            && actor
                .skills
                .main
                .siblings()
                .iter()
                .any(|slot| slot.lock_target.is_some())
        {
            actor.rotate_body_towards(mdeg_to_degrees_q32(actor.placement.rotation));
            actor.aim_rotation = actor.body_rotation;
            return Ok(());
        }
        let actor = &self.actors[&actor_id];
        let lock_edge_distance_q32 = native_q32_magnitude(
            body_x_q32.saturating_sub(actor.x_q32),
            body_z_q32.saturating_sub(actor.z_q32),
        )
        .saturating_sub(space_to_q32(actor.rules.collision_radius()))
        .saturating_sub(space_to_q32(body_radius))
        .max(0);
        let Some(in_reach) = self.reach_or_surface(
            actor_id,
            (target, edge_distance_q32),
            (walked_on, lock_edge_distance_q32),
            sees_target,
        )?
        else {
            return Ok(());
        };
        if in_reach {
            let was_attacking = self.actors[&actor_id].motion.state == MotionState::Attacking;
            self.attack_in_range(
                actor_id,
                step,
                events,
                target,
                target_turn_q32,
                backswing_just_finished,
                prepare_finished,
            )?;
            self.attack_move(actor_id, was_attacking);
            return Ok(());
        }
        if stopped {
            return Ok(());
        }
        if let Flow::Done = self.mech_leaves_attack(actor_id) {
            return Ok(());
        }
        self.leave_or_approach(
            actor_id,
            Approach {
                target_rotation_q32: target_turn_q32,
                body_x_q32,
                body_z_q32,
                body_radius,
            },
            update,
        );
        Ok(())
    }

    /// Checks reach for normal units or surfacing exit-range for underground
    /// units currently in `Moving`. An underground unit measures its lock
    /// target's distance (`lock_edge_distance_q32`), not any obstructing
    /// construction, and begins surfacing (`Ok(None)`) when within exit range;
    /// fails closed if a non-shield-crossing underground unit approaches a
    /// shielded lock.
    fn reach_or_surface(
        &mut self,
        actor_id: u64,
        (target, edge_distance_q32): (FightActorRef, i64),
        (lock, lock_edge_distance_q32): (FightActorRef, i64),
        sees_target: bool,
    ) -> Result<Option<bool>> {
        let actor = &self.actors[&actor_id];
        let below = actor
            .underground
            .as_ref()
            .filter(|_| actor.motion.state == MotionState::Moving)
            .and_then(|underground| underground.lock_in_exit_range(lock_edge_distance_q32));
        if below == Some(true)
            && !actor.rules.attack.crosses_shields
            && self.shield_around(lock).is_some()
        {
            return Err(Error::new(format!(
                "unit {actor_id} moves below on a lock within an energy shield, and what \
                 UndergroundMoveAbility.IsLockTargetInRange reads through a shield is not \
                 measured"
            )));
        }
        Ok(match below {
            Some(true) => {
                self.begin_transition(actor_id, MotionState::Moving, MotionState::Attacking)?;
                None
            }
            Some(false) => Some(false),
            None => Some(self.motion_in_reach(actor_id, target, sees_target, edge_distance_q32)),
        })
    }

    /// Transitions motion to `Idle`, publishing a zero-speed stop point once
    /// upon state entry (leaving that stop point intact on subsequent idle
    /// ticks so RVO nudges steer back to it).
    pub(in crate::fight) fn enter_motion_idle(&mut self, actor_id: u64) {
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        if actor.motion.state != MotionState::Idle {
            actor.motion.next_target_x_q32 = actor.x_q32;
            actor.motion.next_target_z_q32 = actor.z_q32;
            actor.motion.next_speed_q32 = 0;
            actor.motion.next_max_speed_q32 = actor.rvo_max_speed_q32;
        }
        actor.motion.state = MotionState::Idle;
    }

    /// Handles automatic movement toward an idle skill's living lock
    /// ([`Skill::idle`]): walks toward the lock until whole-metre edge distance
    /// falls within [`Actor::touch_range_q32`], then idles.
    fn walk_on_idle_lock(&mut self, actor_id: u64, update: SkillUpdate) -> Flow {
        let actor = &self.actors[&actor_id];
        let main = &actor.skills.main;
        let skill = if main.standalone() && !main.mech_searches() {
            // Read the standalone weapon slot currently driving motion.
            main.group_skill(main.group.as_ref().map_or(0, |group| group.motion_slot))
        } else {
            main
        };
        if !skill.idle {
            return Flow::Next;
        }
        let Some(view) = skill
            .lock_target
            .filter(|&lock| self.fight_actor_is_alive(lock))
            .and_then(|lock| self.fight_actor(lock))
        else {
            return Flow::Next;
        };
        // `Attacking` enters `Idle` first when its skill is idle; moving starts next tick.
        if actor.motion.state == MotionState::Attacking {
            self.enter_motion_idle(actor_id);
            return Flow::Done;
        }
        let radius_q32 = space_to_q32(actor.rules.collision_radius());
        let edge_distance_q32 = native_q32_magnitude(
            view.x_q32.saturating_sub(actor.x_q32),
            view.z_q32.saturating_sub(actor.z_q32),
        )
        .saturating_sub(radius_q32)
        .saturating_sub(space_to_q32(view.radius))
        .max(0);
        let whole_metres_q32 = edge_distance_q32 & !(Q32_ONE - 1);
        if whole_metres_q32 <= actor.touch_range_q32(actor.motion.state) {
            self.enter_motion_idle(actor_id);
            return Flow::Done;
        }
        let target_rotation_q32 = turn_direction_q32(
            view.x_q32.saturating_sub(actor.x_q32),
            view.z_q32.saturating_sub(actor.z_q32),
        );
        self.leave_or_approach(
            actor_id,
            Approach {
                target_rotation_q32,
                body_x_q32: view.x_q32,
                body_z_q32: view.z_q32,
                body_radius: view.radius,
            },
            update,
        );
        Flow::Done
    }

    /// Assigns `motion.attacker` after a skill finishes lock search.
    ///
    /// Self-searching units keep their own lock. Otherwise the main searcher
    /// (main skill, or active permanent preemptive skill) always reclaims
    /// motion; an ungrouped extra skill claims motion only when the main
    /// searcher currently holds no lock.
    pub(in crate::fight) fn hand_motion_after_lock_search(&mut self, skill_ref: SkillRef) {
        let FightActorRef::Unit(actor_id) = skill_ref.owner else {
            return;
        };
        let Some(actor) = self.actors.get_mut(&actor_id) else {
            return;
        };
        if actor.skills.main.mech_searches() {
            return;
        }
        // When an active permanent preemptive skill acts as main searcher,
        // other ungrouped extra skills can still claim motion if it has no lock.
        if actor.skills.preemptive_active {
            let searcher = actor
                .skills
                .extras
                .iter()
                .position(|extra| extra.rules.preemptive.is_some())
                .expect("active permanent preemptive skill");
            if skill_ref.slot == SkillSlot::Extra(searcher)
                || (actor.skills.extras[searcher].skill.lock_target.is_none()
                    && matches!(skill_ref.slot, SkillSlot::Extra(index)
                        if !actor.skills.extras[index].skill.is_grouped()))
            {
                actor.motion.attacker = skill_ref.slot;
            }
            return;
        }
        match skill_ref.slot {
            SkillSlot::Main => {
                if !actor.skills.main.standalone() {
                    actor.motion.attacker = SkillSlot::Main;
                    let lock = actor.skills.main.lock_target;
                    actor.skills.main.set_mech_lock(lock);
                }
                self.hand_standalone_motion(SkillRef::main(FightActorRef::Unit(actor_id)), 0);
            }
            SkillSlot::Extra(index) => {
                // Check whether any slot in a standalone batch holds a lock.
                let main = &actor.skills.main;
                let slots = if main.standalone() {
                    main.group_size()
                } else {
                    1
                };
                if !(0..slots).any(|slot| main.slot_lock(slot).is_some())
                    && !actor.skills.extras[index].skill.is_grouped()
                {
                    actor.motion.attacker = skill_ref.slot;
                }
            }
        }
    }

    /// Assigns motion ownership to standalone main-weapon `slot` unless
    /// another standalone main slot already holds motion with an active lock
    /// (always replacing an extra-skill motion holder).
    pub(in crate::fight) fn hand_standalone_motion(&mut self, skill_ref: SkillRef, slot: usize) {
        let (FightActorRef::Unit(actor_id), SkillSlot::Main) = (skill_ref.owner, skill_ref.slot)
        else {
            return;
        };
        let Some(actor) = self.actors.get_mut(&actor_id) else {
            return;
        };
        let skill = &actor.skills.main;
        if !skill.standalone() || skill.mech_searches() {
            return;
        }
        let holder = skill.group.as_ref().map_or(0, |group| group.motion_slot);
        if actor.motion.attacker == SkillSlot::Main
            && holder != slot
            && skill.slot_lock(holder).is_some()
        {
            return;
        }
        // Publish the accepted slot's lock even when its target did not change.
        let lock = skill.slot_lock(slot);
        actor.motion.attacker = SkillSlot::Main;
        actor.skills.main.set_mech_lock(lock);
        if let Some(group) = actor.skills.main.group.as_mut() {
            group.motion_slot = slot;
        }
    }

    /// Steps motion when an extra skill (`index`) currently drives motion.
    /// Evaluates idle state, living lock, and extra-skill range (or delegates
    /// to [`Self::follow_extra_attacker_under_command`] when a waypoint
    /// command is active). Newly entered states do not update until next tick.
    #[allow(
        clippy::too_many_lines,
        reason = "the build's move, attack and stop states read the same current attacker"
    )]
    fn follow_extra_attacker(&mut self, actor_id: u64, index: usize) -> Result<()> {
        let skill_ref = SkillRef {
            owner: FightActorRef::Unit(actor_id),
            slot: SkillSlot::Extra(index),
        };
        let skill = self.skill(skill_ref);
        let idle = skill.idle;
        let retained_lock = skill.lock_target.and_then(|lock| self.fight_actor(lock));
        let lock = retained_lock.filter(|view| view.alive);
        let in_range = self.skill_attacker_target_in_range(skill_ref);
        // Aim at a living attack target (such as a blocker) before falling
        // back to the retained lock.
        let aimed = skill
            .attack_target()
            .and_then(|target| self.fight_actor(target))
            .filter(|view| view.alive)
            .or(retained_lock);
        if self.actors[&actor_id].motion.state == MotionState::Stopped {
            // `Stopped` motion still rotates toward an in-range target while
            // keeping the unit stationary.
            let active = self.actors[&actor_id].command.is_some() || lock.is_some();
            if active && in_range {
                let point = aimed
                    .filter(|view| view.alive)
                    .or(lock)
                    .map(|view| (view.x_q32, view.z_q32))
                    .or_else(|| self.command_move_point(actor_id));
                if let Some((x, z)) = point {
                    let actor = self
                        .actors
                        .get_mut(&actor_id)
                        .expect("actor identity is stable");
                    actor.extra_attack_rotate((
                        x.saturating_sub(actor.x_q32),
                        z.saturating_sub(actor.z_q32),
                    ));
                }
            }
            return Ok(());
        }
        if self.actors[&actor_id].command.is_some() {
            let aimed = aimed.map(|aimed| (aimed.x_q32, aimed.z_q32));
            self.follow_extra_attacker_under_command(actor_id, in_range, aimed)?;
            return Ok(());
        }
        let Some(lock) = lock else {
            // No living lock: transition to `Idle`.
            self.enter_motion_idle(actor_id);
            return Ok(());
        };
        let actor = &self.actors[&actor_id];
        let state = actor.motion.state;
        let (dx, dz) = (
            lock.x_q32.saturating_sub(actor.x_q32),
            lock.z_q32.saturating_sub(actor.z_q32),
        );
        let edge_distance_q32 = native_q32_magnitude(dx, dz)
            .saturating_sub(space_to_q32(actor.rules.collision_radius()))
            .saturating_sub(space_to_q32(lock.radius))
            .max(0);
        // Touch-range check matching [`Self::walk_on_idle_lock`].
        let in_touch = edge_distance_q32 & !(Q32_ONE - 1) <= actor.touch_range_q32(state);
        let solve_due = self.rvo_solve_due();
        let attack_range = self
            .skill_attack_range(skill_ref)
            .expect("skill owner identity is stable");
        let attacking_shield = self.motion_attacking_energy_shield(actor_id);
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        match state {
            MotionState::Attacking if idle => self.enter_motion_idle(actor_id),
            MotionState::Attacking if !in_range => actor.motion.state = MotionState::Moving,
            MotionState::Attacking => {
                // Stop movement and rotate toward the aimed target.
                actor.motion.next_target_x_q32 = actor.x_q32;
                actor.motion.next_target_z_q32 = actor.z_q32;
                actor.motion.next_speed_q32 = 0;
                actor.motion.next_max_speed_q32 = actor.rvo_max_speed_q32;
                let direction = aimed.map_or((dx, dz), |aimed| {
                    (
                        aimed.x_q32.saturating_sub(actor.x_q32),
                        aimed.z_q32.saturating_sub(actor.z_q32),
                    )
                });
                actor.extra_attack_rotate(direction);
            }
            MotionState::Idle if idle && in_touch => {}
            // Entering `Attacking` publishes a zero-speed stop point immediately.
            MotionState::Idle | MotionState::Moving if !idle && in_range => {
                actor.motion.state = MotionState::Attacking;
                actor.motion.next_target_x_q32 = actor.x_q32;
                actor.motion.next_target_z_q32 = actor.z_q32;
                actor.motion.next_speed_q32 = 0;
                actor.motion.next_max_speed_q32 = actor.rvo_max_speed_q32;
            }
            MotionState::Idle => actor.motion.state = MotionState::Moving,
            MotionState::Moving if idle && in_touch => self.enter_motion_idle(actor_id),
            MotionState::Moving => {
                // Rotate turret/body and advance toward the lock up to `attack_range`.
                actor.turn_extra_weapons_to(aimed.map(|aimed| (aimed.x_q32, aimed.z_q32)));
                let (x_q32, z_q32) = native_auto_move_target_point(
                    actor.x_q32,
                    actor.z_q32,
                    actor.rules.collision_radius(),
                    lock.x_q32,
                    lock.z_q32,
                    lock.radius,
                    attack_range,
                    attacking_shield,
                );
                actor.turn_to_move_direction();
                self.move_body_to(actor_id, (x_q32, z_q32), false, solve_due);
            }
            MotionState::Stopped | MotionState::Transitioning => {}
        }
        Ok(())
    }

    /// Extra-skill motion under an active waypoint command: switches to
    /// `Attacking` when `in_range` (stopping or walking on as the command
    /// allows), or follows the command path when out of range.
    fn follow_extra_attacker_under_command(
        &mut self,
        actor_id: u64,
        in_range: bool,
        aimed: Option<(i64, i64)>,
    ) -> Result<()> {
        let state = self.actors[&actor_id].motion.state;
        if !in_range {
            self.follow_command(actor_id)?;
            return Ok(());
        }
        match state {
            MotionState::Attacking => {
                let walks_on = self.command_attack_moves(actor_id);
                let actor = self
                    .actors
                    .get_mut(&actor_id)
                    .expect("actor identity is stable");
                if !walks_on {
                    actor.motion.next_target_x_q32 = actor.x_q32;
                    actor.motion.next_target_z_q32 = actor.z_q32;
                    actor.motion.next_speed_q32 = 0;
                    actor.motion.next_max_speed_q32 = actor.rvo_max_speed_q32;
                }
                let direction = aimed.map_or(
                    (
                        actor.motion.current_velocity_x_q32,
                        actor.motion.current_velocity_z_q32,
                    ),
                    |(x, z)| (x.saturating_sub(actor.x_q32), z.saturating_sub(actor.z_q32)),
                );
                actor.extra_attack_rotate(direction);
                self.attack_move(actor_id, true);
            }
            MotionState::Idle | MotionState::Moving => {
                let actor = self
                    .actors
                    .get_mut(&actor_id)
                    .expect("actor identity is stable");
                actor.motion.state = MotionState::Attacking;
                actor.motion.next_target_x_q32 = actor.x_q32;
                actor.motion.next_target_z_q32 = actor.z_q32;
                actor.motion.next_speed_q32 = 0;
                actor.motion.next_max_speed_q32 = actor.rvo_max_speed_q32;
            }
            MotionState::Stopped | MotionState::Transitioning => {}
        }
        Ok(())
    }

    /// Schedules and (if due immediately) releases a blow for a plain main
    /// skill already in attack phase during its own skill update (before later
    /// extra skills run). Grouped, standalone, and self-searching main skills
    /// are handled by motion instead.
    pub(in crate::fight) fn perform_main_blow(
        &mut self,
        actor_id: u64,
        step: u64,
        events: &mut Vec<Event>,
        mut update: SkillUpdate,
    ) -> Result<SkillUpdate> {
        let actor = &self.actors[&actor_id];
        let skill = &actor.skills.main;
        // Skills also fire while stopped (siege mode) or finishing an
        // attack-bound transition while skills are active.
        let attacking = matches!(
            actor.motion.state,
            MotionState::Attacking | MotionState::Stopped
        ) || (actor.motion.state == MotionState::Transitioning
            && actor.motion.transition_to == Some(MotionState::Attacking));
        if !attacking
            || actor.motion.attacker != SkillSlot::Main
            || skill.phase() != FightSkillPhase::Attack
            || skill.is_grouped()
            || skill.standalone()
            || skill.mech_searches()
            || actor.rules.attack.weapons.mode == WeaponMode::Group
        {
            return Ok(update);
        }
        let Some(target) = self.motion_target(actor_id) else {
            return Ok(update);
        };
        let Some(view) = self
            .fight_actor(target)
            .filter(|_| self.fight_actor_is_alive(target))
        else {
            return Ok(update);
        };
        let sees_target = self.reaches_hidden(FightActorRef::Unit(actor_id), view.visibility);
        let (dx, dz) = (
            view.x_q32.saturating_sub(actor.x_q32),
            view.z_q32.saturating_sub(actor.z_q32),
        );
        let edge_distance_q32 = native_q32_magnitude(dx, dz)
            .saturating_sub(space_to_q32(actor.rules.collision_radius()))
            .saturating_sub(space_to_q32(view.radius))
            .max(0);
        if !self.motion_in_reach(actor_id, target, sees_target, edge_distance_q32) {
            return Ok(update);
        }
        let in_attack_angle = self.actor_faces_point(actor_id, view.x_q32, view.z_q32);
        let skill_ref = SkillRef::main(FightActorRef::Unit(actor_id));
        self.try_start_attack(
            skill_ref,
            step,
            target,
            false,
            in_attack_angle,
            update.prepare_finished,
        )?;
        if self
            .skill(skill_ref)
            .pending()
            .is_some_and(|pending| pending.step == step)
        {
            let _attack_point_rejected = self.release(skill_ref, events)?;
            update.blow_released = true;
        }
        Ok(update)
    }

    /// Maintains `Attacking` motion under an active waypoint command while a
    /// dead target or cooling attack target remains within range (rotating
    /// toward the lock or falling back to velocity when no lock remains).
    fn attack_under_command(&mut self, actor_id: u64) -> Flow {
        let actor = &self.actors[&actor_id];
        // Self-searching units drive motion from their own lock rather than
        // falling back to command velocity on one weapon's cooling.
        if actor.skills.main.mech_searches()
            || actor.command.is_none()
            || actor.motion.state != MotionState::Attacking
        {
            return Flow::Next;
        }
        let main = &actor.skills.main;
        let slot = main.group.as_ref().map_or(0, |group| group.motion_slot);
        let skill = main.group_skill(slot);
        let cooling = skill.cooling();
        let target = match cooling {
            Some((_, named)) => named,
            // A living blocker can remain the attack target after the lock
            // behind it dies. The command stays active on that blocker too.
            None => skill.attack_target().filter(|&target| {
                !self.fight_actor_is_alive(target)
                    || skill
                        .lock_target
                        .is_some_and(|lock| !self.fight_actor_is_alive(lock))
            }),
        };
        if target.is_none() && cooling.is_none() {
            return Flow::Next;
        }
        let Some(target_rotation_q32) = self.command_target_in_reach(actor_id, target) else {
            return Flow::Next;
        };
        if !self.command_attack_moves(actor_id) {
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            actor.motion.next_target_x_q32 = actor.x_q32;
            actor.motion.next_target_z_q32 = actor.z_q32;
            actor.motion.next_speed_q32 = 0;
            actor.motion.next_max_speed_q32 = actor.rvo_max_speed_q32;
        }
        if self.actors[&actor_id].skills.main.lock_target.is_some() {
            // Prefer a living attack target's bearing before falling back to
            // the retained lock direction.
            let rotation = if target.is_some_and(|target| self.fight_actor_is_alive(target)) {
                target_rotation_q32
            } else {
                let (dx, dz) = self.calculate_target_direction(actor_id);
                direction_degrees_q32_raw(dx, dz)
            };
            self.track_target_in_range(actor_id, Some(rotation), false);
        } else {
            self.attack_rotate_to_velocity(actor_id);
        }
        self.attack_move(actor_id, true);
        Flow::Done
    }

    /// Checks whether a command-driven unit's cooling or dead target (or
    /// cached shield surface) is within edge-to-edge attack range (ignoring
    /// target liveness), returning its bearing in Q32.32 degrees.
    fn command_target_in_reach(&self, actor_id: u64, target: Option<FightActorRef>) -> Option<i64> {
        let actor = &self.actors[&actor_id];
        let slot = actor
            .skills
            .main
            .group
            .as_ref()
            .map_or(0, |group| group.motion_slot);
        let skill = SkillRef::main(FightActorRef::Unit(actor_id));
        let current = actor.skills.main.group_skill(slot);
        if let Some((shield, _)) = current.target_shield {
            let (x, z) = self.shield_attack_point(shield, skill, current.lock_target)?;
            let mut attacker = self.skill_attacker(skill)?;
            attacker.attack_range = self.slot_attack_range(skill, Some(slot));
            return attacker.reaches_shield(x, z).then(|| {
                direction_degrees_q32_raw(
                    x.saturating_sub(actor.x_q32),
                    z.saturating_sub(actor.z_q32),
                )
            });
        }
        let target = target?;
        let in_range = if slot == 0 {
            self.attack_target_in_range(skill, target)
        } else {
            self.slot_actor_in_attack_range(skill, Some(slot), target)
        };
        if !in_range {
            return None;
        }
        let view = self.fight_actor(target)?;
        Some(direction_degrees_q32_raw(
            view.x_q32.saturating_sub(actor.x_q32),
            view.z_q32.saturating_sub(actor.z_q32),
        ))
    }

    /// Transitions a command-driven moving unit into `Attacking` (publishing a
    /// stop point immediately) when its lockless cooling skill's retained
    /// target enters range; newly entered `Attacking` updates on the next tick.
    pub(in crate::fight) fn move_into_cooled_target(&mut self, actor_id: u64) -> Result<Flow> {
        let actor = &self.actors[&actor_id];
        if actor.skills.main.mech_searches() {
            return Ok(Flow::Next);
        }
        let main = &actor.skills.main;
        let slot = main.group.as_ref().map_or(0, |group| group.motion_slot);
        let Some((_, target)) = main.group_skill(slot).cooling() else {
            return Ok(Flow::Next);
        };
        if actor.motion.state != MotionState::Moving
            || self.command_target_in_reach(actor_id, target).is_none()
        {
            return Ok(Flow::Next);
        }
        if self.transits(actor_id, MotionState::Moving, MotionState::Attacking) {
            self.begin_transition(actor_id, MotionState::Moving, MotionState::Attacking)?;
            return Ok(Flow::Done);
        }
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        actor.motion.state = MotionState::Attacking;
        actor.motion.next_target_x_q32 = actor.x_q32;
        actor.motion.next_target_z_q32 = actor.z_q32;
        actor.motion.next_speed_q32 = 0;
        actor.motion.next_max_speed_q32 = actor.rvo_max_speed_q32;
        Ok(Flow::Done)
    }

    /// Rotates body and weapons (or root for bodyless units) toward current
    /// movement velocity while attacking without a lock; no-op when stationary.
    fn attack_rotate_to_velocity(&mut self, actor_id: u64) {
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        let (dx, dz) = (
            actor.motion.current_velocity_x_q32,
            actor.motion.current_velocity_z_q32,
        );
        if dx == 0 && dz == 0 {
            return;
        }
        let bearing_q32 = direction_degrees_q32_raw(dx, dz);
        actor.rotate_body_towards(bearing_q32);
        if actor.has_body() {
            actor.rotate_weapons_towards(bearing_q32);
        } else {
            actor.aim_rotation = actor.body_rotation;
        }
    }

    /// Handles dead targets for both command-driven and automatic motion:
    /// commands stay active in range via [`Self::attack_under_command`] or
    /// fall through to moving when out of range; automatic motion delegates
    /// to [`Self::hold_dead_target`].
    fn hold_dead_target_moving(&mut self, actor_id: u64, backswing_just_finished: bool) -> Flow {
        if let Flow::Done = self.attack_under_command(actor_id) {
            return Flow::Done;
        }
        // Waypoint commands stay active after target death rather than taking
        // automatic movement's dead-lock idle/stop path; leaving attack enters
        // move without updating until next tick, preserving the last RVO request.
        if self.actors[&actor_id].command.is_some() {
            return Flow::Next;
        }
        self.hold_dead_target(actor_id, backswing_just_finished)
    }

    /// Keeps motion idle without dropping the dead target while a sweep or
    /// multi-projectile burst is still finishing.
    fn idle_through_sweep(&mut self, actor_id: u64) -> Flow {
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        // Keep naming a dead target until any active sweep or burst finishes.
        if !actor.skills.main.performer.sweeping() && !actor.skills.main.burst_releasing {
            return Flow::Next;
        }
        actor.motion.state = MotionState::Idle;
        actor.motion.next_speed_q32 = 0;
        actor.motion.next_max_speed_q32 = actor.rvo_max_speed_q32;
        Flow::Done
    }

    fn hold_dead_target(&mut self, actor_id: u64, backswing_just_finished: bool) -> Flow {
        let lock_target = self.actors[&actor_id].skills.main.attack_target();
        if let Some(target) = lock_target {
            let target_alive = self.fight_actor_is_alive(target);
            // A fallen obstructing building in front of a still-living lock
            // leaves the unit attacking until the skill's next check.
            let lock = self.actors[&actor_id].skills.main.lock_target;
            let block_before_live_lock = !target_alive
                && matches!(target, FightActorRef::Building(_))
                && lock != Some(target)
                && lock.is_some_and(|lock| self.fight_actor_is_alive(lock));
            // Moving units test the retained fallen blocker's range through
            // the normal range path so entering `Attacking` skips rotation on
            // the entry tick.
            if block_before_live_lock && self.actors[&actor_id].motion.state == MotionState::Moving
            {
                return Flow::Next;
            }
            // If pushed out of reach of where the fallen blocker stood,
            // fall through to approach the live lock.
            if block_before_live_lock && !self.reaches_where_it_stood(actor_id, target) {
                return Flow::Next;
            }
            if !target_alive
                && (block_before_live_lock
                    || self.actors[&actor_id]
                        .skills
                        .main
                        .backswing_finish_step()
                        .is_some())
            {
                // Enter `Idle` while retaining the dead target through the
                // remaining backswing (publishing a stop point once on entry).
                // A fallen obstructing building in front of a living lock
                // keeps the unit in `Attacking` instead of `Idle`.
                let holds_a_block = matches!(target, FightActorRef::Building(_))
                    && lock != Some(target)
                    && lock.is_some_and(|lock| self.fight_actor_is_alive(lock));
                // Continue turning toward the live lock behind a fallen blocker.
                self.turn_past_fallen_wall(actor_id, target);
                let actor = self
                    .actors
                    .get_mut(&actor_id)
                    .expect("actor identity is stable");
                let entered_idle = actor.motion.state != MotionState::Idle && !holds_a_block;
                if !holds_a_block {
                    actor.motion.state = MotionState::Idle;
                }
                // Refresh the stopped target point on entry to `Idle` or each
                // tick while holding a fallen blocker in `Attacking`.
                if entered_idle || holds_a_block {
                    actor.motion.next_target_x_q32 = actor.x_q32;
                    actor.motion.next_target_z_q32 = actor.z_q32;
                }
                actor.motion.next_speed_q32 = 0;
                actor.motion.next_max_speed_q32 = actor.rvo_max_speed_q32;
                return Flow::Done;
            }
            if !target_alive && backswing_just_finished {
                let actor = self
                    .actors
                    .get_mut(&actor_id)
                    .expect("actor identity is stable");
                let entered_idle = actor.motion.state != MotionState::Idle;
                actor.skills.main.drop_lock();
                actor.motion.state = MotionState::Idle;
                if entered_idle {
                    actor.motion.next_target_x_q32 = actor.x_q32;
                    actor.motion.next_target_z_q32 = actor.z_q32;
                }
                actor.motion.next_speed_q32 = 0;
                actor.motion.next_max_speed_q32 = actor.rvo_max_speed_q32;
                return Flow::Done;
            }
            let died_this_tick = self
                .fight_actor(target)
                .is_some_and(|view| view.query_alive && !view.alive);
            // Hold a target that died this tick in `Idle` until the skill
            // observes its death on the following tick.
            if !target_alive && died_this_tick {
                let actor = self
                    .actors
                    .get_mut(&actor_id)
                    .expect("actor identity is stable");
                let entered_idle = actor.motion.state != MotionState::Idle;
                actor.stop_in_place(entered_idle);
                return Flow::Done;
            }
            if !target_alive && let Flow::Done = self.idle_through_sweep(actor_id) {
                return Flow::Done;
            }
            if !target_alive {
                self.actors
                    .get_mut(&actor_id)
                    .expect("actor identity is stable")
                    .skills
                    .main
                    .drop_lock();
            }
            // If the lock behind a living obstructing building died, hold
            // `Idle` until the skill searches again.
            if target_alive
                && lock.is_some_and(|lock| lock != target && !self.fight_actor_is_alive(lock))
            {
                let actor = self
                    .actors
                    .get_mut(&actor_id)
                    .expect("actor identity is stable");
                let entered_idle = actor.motion.state != MotionState::Idle;
                actor.stop_in_place(entered_idle);
                return Flow::Done;
            }
        }
        Flow::Next
    }

    /// Tests edge-to-edge attack reach to `target`'s last position regardless of liveness.
    fn reaches_where_it_stood(&self, actor_id: u64, target: FightActorRef) -> bool {
        let (Some(attacker), Some(view)) = (
            self.attacker(FightActorRef::Unit(actor_id)),
            self.fight_actor(target),
        ) else {
            return false;
        };
        attacker.reaches(view.x_q32, view.z_q32, view.radius)
    }

    /// Rotates weapons toward the live lock behind a fallen obstructing wall
    /// while rotating the body toward velocity.
    fn turn_past_fallen_wall(&mut self, actor_id: u64, target: FightActorRef) {
        let skill = &self.actors[&actor_id].skills.main;
        let FightActorRef::Building(building) = target else {
            return;
        };
        if skill.in_the_way.is_none_or(|(wall, _)| wall != building) {
            return;
        }
        let facing = skill
            .lock_target
            .filter(|lock| self.fight_actor_is_alive(*lock));
        let Some(rotation) = facing
            .and_then(|facing| self.fight_actor(facing))
            .map(|view| {
                let actor = &self.actors[&actor_id];
                direction_degrees_q32_raw(
                    view.x_q32.saturating_sub(actor.x_q32),
                    view.z_q32.saturating_sub(actor.z_q32),
                )
            })
        else {
            return;
        };
        self.track_target_in_range(actor_id, Some(rotation), false);
    }

    /// Computes the aim direction vector for `actor_id`: returns current
    /// velocity when the motion attacker has no lock; otherwise prefers a
    /// living valid attack target over the retained lock (self-searching units
    /// always use their unit lock).
    pub(in crate::fight) fn calculate_target_direction(&self, actor_id: u64) -> (i64, i64) {
        let actor = &self.actors[&actor_id];
        let main = &actor.skills.main;
        let (lock, attack_target) = match actor.motion.attacker {
            SkillSlot::Main if main.mech_searches() => (main.unit_lock(), None),
            SkillSlot::Main => {
                let slot = if main.standalone() {
                    main.group.as_ref().map_or(0, |group| group.motion_slot)
                } else {
                    0
                };
                (main.slot_lock(slot), main.group_attack_target(slot))
            }
            SkillSlot::Extra(index) => {
                let skill = &actor.skills.extras[index].skill;
                (skill.lock_target, skill.attack_target())
            }
        };
        let target = lock.map(|lock| {
            attack_target
                .filter(|target| {
                    self.fight_actor(*target).is_some_and(|target| {
                        target.alive
                            && self
                                .skill_targets(SkillRef {
                                    owner: FightActorRef::Unit(actor_id),
                                    slot: actor.motion.attacker,
                                })
                                .is_some_and(|targets| targets.accepts(target.domain))
                    })
                })
                .unwrap_or(lock)
        });
        target.and_then(|target| self.fight_actor(target)).map_or(
            (
                actor.motion.current_velocity_x_q32,
                actor.motion.current_velocity_z_q32,
            ),
            |view| {
                (
                    view.x_q32.saturating_sub(actor.x_q32),
                    view.z_q32.saturating_sub(actor.z_q32),
                )
            },
        )
    }

    /// Starts the core weapon (slot 0) of a standalone weapon batch against
    /// its own target once that target enters its range and attack cone.
    pub(in crate::fight) fn start_standalone_core(
        &mut self,
        actor_id: u64,
        step: u64,
        entered_attack: bool,
        prepare_finished: bool,
    ) -> Result<()> {
        let owner = FightActorRef::Unit(actor_id);
        let Some(own) = self.actors[&actor_id].skills.main.attack_target() else {
            return Ok(());
        };
        if !self.slot_target_in_attack_range(SkillRef::main(owner), Some(0), own) {
            return Ok(());
        }
        let actor = &self.actors[&actor_id];
        let in_own_angle = self.fight_actor(own).is_some_and(|view| {
            rotation_distance_q32(
                actor.skills.main.weapon_rotations_q32[0],
                direction_degrees_q32_raw(
                    view.x_q32.saturating_sub(actor.x_q32),
                    view.z_q32.saturating_sub(actor.z_q32),
                ),
            ) <= mdeg_to_degrees_q32(actor.rules.attack.attack_half_angle_mdeg())
        });
        self.try_start_attack(
            SkillRef::main(owner),
            step,
            own,
            entered_attack,
            in_own_angle,
            prepare_finished,
        )?;
        Ok(())
    }

    #[allow(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "the motion's reading of its target, handed on from update_motion"
    )]
    fn attack_in_range(
        &mut self,
        actor_id: u64,
        step: u64,
        events: &mut Vec<Event>,
        target: FightActorRef,
        target_rotation_q32: Option<i64>,
        backswing_just_finished: bool,
        prepare_finished: bool,
    ) -> Result<()> {
        // Check attack angle against current weapon/root facing before any
        // motion rotation runs.
        let view = self.fight_actor(target).expect("target identity is stable");
        let in_attack_angle = self.actor_faces_point(actor_id, view.x_q32, view.z_q32);
        // Active attack-move commands walk while firing instead of stopping.
        let walks_on = self.actors[&actor_id].motion.state == MotionState::Attacking
            && self.command_attack_moves(actor_id);
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        let (entered_attack, release_now, clear_hold_after_motion) = {
            // Units in `Stopped` (e.g. siege mode) stay stopped while attacking.
            let stopped = actor.motion.state == MotionState::Stopped;
            let entered_attack = !stopped && actor.motion.state != MotionState::Attacking;
            if !stopped {
                actor.motion.state = MotionState::Attacking;
            }
            // Refresh the zero-speed stop point on every stationary attack
            // update while preserving `rvo_max_speed_q32` so neighbours can
            // still push a stopped attacker.
            if !walks_on {
                actor.motion.next_target_x_q32 = actor.x_q32;
                actor.motion.next_target_z_q32 = actor.z_q32;
                actor.motion.next_speed_q32 = 0;
                actor.motion.next_max_speed_q32 = actor.rvo_max_speed_q32;
            }
            let completed_attack_reentry_rejected = entered_attack
                && backswing_just_finished
                && actor.rules.attack.melee
                && !actor.has_body()
                && !in_attack_angle;
            if completed_attack_reentry_rejected {
                actor.motion.state = MotionState::Idle;
                actor.skills.main.drop_lock();
                actor.skills.main.set_phase(FightSkillPhase::Idle);
                actor.motion.next_target_x_q32 = actor.x_q32;
                actor.motion.next_target_z_q32 = actor.z_q32;
                actor.motion.next_speed_q32 = 0;
                actor.motion.next_max_speed_q32 = actor.rvo_max_speed_q32;
                return Ok(());
            }
            if entered_attack {
                // Hold firing when entering attack on a bodyless unit whose
                // root facing is still outside the attack cone; cleared once
                // motion rotates into the cone.
                actor.motion.attack_hold_fire = !actor.has_body() && !in_attack_angle;
            }
            let clear_hold_after_motion = actor.motion.attack_hold_fire && in_attack_angle;
            if self.actors[&actor_id].skills.main.standalone()
                || self.actors[&actor_id].skills.main.mech_searches()
            {
                // Standalone and self-searching skills start in their own skill update.
            } else if entered_attack
                || self.actors[&actor_id].skills.main.is_grouped()
                || self.actors[&actor_id].skills.main.phase() != FightSkillPhase::Idle
            {
                // Plain idle skills already tested start-attack in their own
                // update; grouped skills and newly entered attacks start here.
                self.try_start_attack(
                    SkillRef::main(FightActorRef::Unit(actor_id)),
                    step,
                    target,
                    entered_attack,
                    in_attack_angle,
                    prepare_finished,
                )?;
            }
            self.start_standalone_slots(actor_id, step);
            (
                entered_attack,
                self.actors[&actor_id]
                    .skills
                    .main
                    .pending()
                    .is_some_and(|pending| pending.step == step),
                clear_hold_after_motion,
            )
        };
        if release_now {
            let _attack_point_rejected =
                self.release(SkillRef::main(FightActorRef::Unit(actor_id)), events)?;
        }
        if !matches!(
            self.actors[&actor_id].motion.state,
            MotionState::Attacking | MotionState::Stopped
        ) {
            // Skip rotation if releasing the attack already left `Attacking`
            // (for example on a laser kill during the same tick).
            return Ok(());
        }
        if entered_attack {
            // Newly entered `Attacking` state does not run tracking rotation
            // until the following tick.
            return Ok(());
        }
        // Rotate after release, falling back to the lock direction if the
        // retained attack target (e.g. a blocker) died.
        let target_rotation_q32 = if self.fight_actor_is_alive(target) {
            target_rotation_q32
        } else {
            let (dx, dz) = self.calculate_target_direction(actor_id);
            turn_direction_q32(dx, dz)
        };
        self.track_target_in_range(actor_id, target_rotation_q32, clear_hold_after_motion);
        Ok(())
    }

    /// Rotates weapons (and body/root facing) toward an in-range target and
    /// clears `attack_hold_fire` once facing aligns.
    fn track_target_in_range(
        &mut self,
        actor_id: u64,
        target_rotation_q32: Option<i64>,
        clear_hold_after_motion: bool,
    ) {
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        // Rotate free weapons toward the target bearing.
        if let Some(rotation) = target_rotation_q32 {
            actor.rotate_weapons_towards(rotation);
        }
        if actor.has_body() {
            actor.aim_rotation = degrees_q32_to_mdeg(
                actor
                    .skills
                    .main
                    .weapon_rotations_q32
                    .first()
                    .copied()
                    .unwrap_or(actor.body_rotation_q32),
            );
        } else {
            // Free-fire units moving under a waypoint command turn their root
            // toward movement velocity rather than the target.
            let free_fire_move =
                actor.command.is_some() && actor.rules.attack.attack_half_angle_mdeg() >= 360_000;
            if !free_fire_move {
                if let Some(rotation) = target_rotation_q32 {
                    actor.rotate_body_towards(rotation);
                }
            } else if actor.motion.current_velocity_x_q32 != 0
                || actor.motion.current_velocity_z_q32 != 0
            {
                actor.rotate_body_towards(direction_degrees_q32_raw(
                    actor.motion.current_velocity_x_q32,
                    actor.motion.current_velocity_z_q32,
                ));
            }
            actor.aim_rotation = actor.body_rotation;
            // Apply the subsequent weapon-rotation pass for bodyless units.
            if let Some(rotation) = target_rotation_q32 {
                actor.rotate_weapons_towards(rotation);
            }
        }
        if clear_hold_after_motion {
            // Skills ran before motion on this tick; clearing here allows
            // attacking on the next logic tick.
            actor.motion.attack_hold_fire = false;
        }
        if actor.has_body()
            && (actor.motion.current_velocity_x_q32 != 0
                || actor.motion.current_velocity_z_q32 != 0)
        {
            actor.rotate_body_towards(direction_degrees_q32_raw(
                actor.motion.current_velocity_x_q32,
                actor.motion.current_velocity_z_q32,
            ));
        }
    }

    /// Handles an out-of-range target: exits attack through `Idle` (or
    /// `Moving` under a command) when required, or advances toward the lock.
    fn leave_or_approach(&mut self, actor_id: u64, approach: Approach, update: SkillUpdate) {
        if let Flow::Done = self.leave_attack_range(actor_id, update) {
            // Under an active command, leaving attack enters `Moving` rather
            // than stopping in `Idle`.
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            if actor.command.is_some() && actor.motion.state == MotionState::Idle {
                actor.motion.state = MotionState::Moving;
            }
            return;
        }
        self.approach(actor_id, approach);
    }

    /// Advances along a waypoint command while attacking (for commands that
    /// permit attack-move). Skipped on the tick `Attacking` is first entered;
    /// does not rotate the body toward movement.
    fn attack_move(&mut self, actor_id: u64, was_attacking: bool) {
        if was_attacking
            && self.actors[&actor_id].motion.state == MotionState::Attacking
            && self.command_attack_moves(actor_id)
        {
            let Some((move_target_x_q32, move_target_z_q32)) = self.command_move_point(actor_id)
            else {
                return;
            };
            let solve_due = self.rvo_solve_due();
            self.move_body_to(
                actor_id,
                (move_target_x_q32, move_target_z_q32),
                true,
                solve_due,
            );
        }
    }

    /// Drives motion under an active waypoint command with no target in range:
    /// transitions to `Moving` (without stepping on the entry tick) and walks
    /// toward the current waypoint while aiming weapons toward the attacker's
    /// target direction (or velocity when lockless).
    pub(in crate::fight) fn follow_command(&mut self, actor_id: u64) -> Result<()> {
        let state = self.actors[&actor_id].motion.state;
        if state != MotionState::Moving && self.transits(actor_id, state, MotionState::Moving) {
            self.begin_transition(actor_id, state, MotionState::Moving)?;
            return Ok(());
        }
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        if actor.motion.state != MotionState::Moving {
            actor.motion.state = MotionState::Moving;
            actor.motion.attack_hold_fire = false;
            return Ok(());
        }
        self.move_to_command_point(actor_id);
        // Aim weapons along the current attacker's target direction (falling
        // back to velocity with no lock, or preserving facing when zero).
        let (dx, dz) = self.calculate_target_direction(actor_id);
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        if dx != 0 || dz != 0 {
            actor.rotate_weapons_towards(direction_degrees_q32_raw(dx, dz));
        }
        if actor.has_body() {
            actor.aim_rotation = degrees_q32_to_mdeg(
                actor
                    .skills
                    .main
                    .weapon_rotations_q32
                    .first()
                    .copied()
                    .unwrap_or(actor.body_rotation_q32),
            );
        }
        Ok(())
    }

    /// Rotates body toward velocity and submits the active waypoint to RVO.
    fn move_to_command_point(&mut self, actor_id: u64) {
        let Some((move_target_x_q32, move_target_z_q32)) = self.command_move_point(actor_id) else {
            return;
        };
        let solve_due = self.rvo_solve_due();
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        actor.turn_to_move_direction();
        self.move_body_to(
            actor_id,
            (move_target_x_q32, move_target_z_q32),
            true,
            solve_due,
        );
    }

    /// Submits a destination point (routed through obstacle pathfinding when
    /// an RVO solve is due) to the unit's RVO agent.
    fn move_body_to(
        &mut self,
        actor_id: u64,
        point: (i64, i64),
        static_target: bool,
        solve_due: bool,
    ) {
        let (x_q32, z_q32) = if solve_due {
            self.next_move_point(actor_id, point, static_target)
        } else {
            point
        };
        self.actors
            .get_mut(&actor_id)
            .expect("actor identity is stable")
            .move_to(x_q32, z_q32, solve_due);
    }

    /// Returns whether this tick precedes the 4-tick RVO solve boundary
    /// (the only tick on which movement publishes updated RVO requests).
    fn rvo_solve_due(&self) -> bool {
        self.rvo.counter == 3
    }

    /// Handles bodyless melee exits through `Idle` when an attack target
    /// leaves range at windup rejection or backswing completion.
    fn leave_attack_range(&mut self, actor_id: u64, update: SkillUpdate) -> Flow {
        let SkillUpdate {
            backswing_just_finished,
            attack_point_rejected,
            ..
        } = update;
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        if attack_point_rejected
            && actor.rules.attack.melee
            && !actor.has_body()
            && actor.motion.state == MotionState::Attacking
            && actor.skills.main.pending().is_none()
            && actor.skills.main.backswing_finish_step().is_none()
        {
            // Exit `Attacking` through `Idle` so target reacquisition runs on
            // the following tick rather than entering `Moving` immediately.
            actor.motion.state = MotionState::Idle;
            actor.skills.main.drop_lock();
            actor.skills.main.set_phase(FightSkillPhase::Idle);
            actor.motion.next_target_x_q32 = actor.x_q32;
            actor.motion.next_target_z_q32 = actor.z_q32;
            actor.motion.next_speed_q32 = 0;
            actor.motion.next_max_speed_q32 = actor.rvo_max_speed_q32;
            return Flow::Done;
        }
        if backswing_just_finished && actor.rules.attack.melee && !actor.has_body() {
            // After backswing finishes with an out-of-area target, the skill
            // enters idle synchronously and motion sees one targetless `Idle`
            // tick before reacquiring on the next tick.
            actor.motion.state = MotionState::Idle;
            actor.skills.main.drop_lock();
            actor.skills.main.set_phase(FightSkillPhase::Idle);
            actor.motion.next_target_x_q32 = actor.x_q32;
            actor.motion.next_target_z_q32 = actor.z_q32;
            actor.motion.next_speed_q32 = 0;
            actor.motion.next_max_speed_q32 = actor.rvo_max_speed_q32;
            return Flow::Done;
        }
        Flow::Next
    }

    /// Returns whether the skill driving `actor_id`'s motion currently has a
    /// cached battlefield shield target (always false for self-searching units).
    fn motion_attacking_energy_shield(&self, actor_id: u64) -> bool {
        let actor = &self.actors[&actor_id];
        match actor.motion.attacker {
            SkillSlot::Main if actor.skills.main.mech_searches() => false,
            SkillSlot::Main => {
                let main = &actor.skills.main;
                let slot = if main.standalone() {
                    main.group.as_ref().map_or(0, |group| group.motion_slot)
                } else {
                    0
                };
                main.group_skill(slot).target_shield.is_some()
            }
            SkillSlot::Extra(index) => actor.skills.extras[index].skill.target_shield.is_some(),
        }
    }

    /// Enters or steps `Moving` toward the lock target (or active command
    /// waypoint), rotating weapons toward the lock and body toward velocity.
    fn approach(&mut self, actor_id: u64, approach: Approach) {
        let Approach {
            target_rotation_q32,
            body_x_q32,
            body_z_q32,
            body_radius,
        } = approach;
        let solve_due = self.rvo_solve_due();
        let attack_range = self.main_attack_range(actor_id);
        let attacking_shield = self.motion_attacking_energy_shield(actor_id);
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        let entered_move = actor.motion.state != MotionState::Moving;
        // Skip movement-state weapon rotation on the tick `Moving` is first entered.
        if !entered_move {
            // Preserve current weapon rotation when direction is zero.
            if let Some(rotation) = target_rotation_q32 {
                actor.rotate_weapons_towards(rotation);
            }
            if actor.has_body() {
                actor.aim_rotation = degrees_q32_to_mdeg(
                    actor
                        .skills
                        .main
                        .weapon_rotations_q32
                        .first()
                        .copied()
                        .unwrap_or(actor.body_rotation_q32),
                );
            }
        }
        actor.motion.state = MotionState::Moving;
        actor.motion.attack_hold_fire = false;
        if entered_move {
            return;
        }
        if actor.command.is_some() {
            // Waypoint commands walk toward the waypoint rather than the lock.
            self.move_to_command_point(actor_id);
            return;
        }
        let (move_target_x_q32, move_target_z_q32) = native_auto_move_target_point(
            actor.x_q32,
            actor.z_q32,
            actor.rules.collision_radius(),
            body_x_q32,
            body_z_q32,
            body_radius,
            attack_range,
            attacking_shield,
        );
        actor.turn_to_move_direction();
        self.move_body_to(
            actor_id,
            (move_target_x_q32, move_target_z_q32),
            false,
            solve_due,
        );
    }
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    #[test]
    fn underground_approach_refuses_a_skill_that_cannot_cross_shields() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        // The native crossing skill is pinned by
        // tests/shield/underground-sandworm-crosses.yaml. This synthetic skill
        // checks the refusal for an unsupported underground approach.
        let catalog = crate::SimulationCatalog::test_mechabellum();
        let (_, layout) = crate::layout::compile_with_seed(
            b"kind: layout\nround: 1\nblue:\n  units:\n  - {name: sandworm, index: 0, position: {x: 0, y: -120}}\nred:\n  units:\n  - {name: vulcan, index: 0, position: {x: 0, y: -120}, equipments: [barrier]}\n",
            catalog,
        )
        .unwrap();
        let mut simulation = super::super::Simulation::new(
            &layout,
            &catalog.config.units,
            &catalog.config.towers,
            &catalog.config.maps,
            4242,
        )
        .unwrap();
        let id = simulation
            .actors
            .iter()
            .find_map(|(&id, actor)| (actor.rules.type_name == "sandworm").then_some(id))
            .unwrap();
        let target_id = simulation
            .actors
            .iter()
            .find_map(|(&id, actor)| (actor.rules.type_name == "vulcan").then_some(id))
            .unwrap();
        let lock = super::super::FightActorRef::Unit(target_id);
        assert!(simulation.shield_around(lock).is_some());
        let target_z = simulation.actors[&target_id].z_q32;
        let actor = simulation.actors.get_mut(&id).unwrap();
        actor.z_q32 = target_z - (50 << 32);
        assert!(actor.rules.attack.crosses_shields);
        actor.rules.attack.crosses_shields = false;
        actor.motion.state = super::MotionState::Moving;
        actor.underground.as_mut().unwrap().state = super::super::underground::AbilityState::Moving;
        let edge = (50 << 32)
            - super::super::space_to_q32(actor.rules.collision_radius())
            - super::super::space_to_q32(simulation.actors[&target_id].rules.collision_radius());
        let result = simulation.reach_or_surface(id, (lock, edge), (lock, edge), true);
        assert!(result.unwrap_err().to_string().contains("energy shield"));
    }
}
