//! Simple path-finding assist allowing huge ground units to steer around
//! their own side's towers. Each movement target query runs through
//! [`Simulation::next_move_point`]: a tower standing between the unit and its
//! destination shifts the waypoint aside by two unit radii, reused for up to
//! ten moves while the target remains near its previous position.

use super::math::fpoint_less_or_equal;
use super::shield::{Vector, normalized, scale};
use super::support_unit::turn_about_vertical;
use super::*;
use crate::rules::UnitSize;

/// Maximum move count for which a cached avoidance waypoint may be reused.
const LAST_REUSED_CHECK: i32 = 9;

/// Check counter reset value when the unit currently has no locked target.
const NO_LOCK_CHECK: i32 = 5;

/// Vertical plane helper offset above the unit's ground plane (Q32.32 10 m).
const PLANE_HEIGHT: i64 = 10 << 32;

/// Maximum angular turn of an avoidance waypoint toward the tower, in degrees.
const MAX_TURN: i64 = 60;

/// Per-unit tower-avoidance path-finding state.
#[derive(Debug, Clone, Default)]
pub(in crate::fight) struct PathFinding {
    /// Locked target for which the cached avoidance point was computed.
    target: Option<FightActorRef>,
    /// Recorded target position and twice its radius.
    target_range: (i64, i64, i64),
    /// Tower being steered around.
    avoidance_actor: Option<FightActorRef>,
    /// Cached avoidance waypoint in Q32.32 world coordinates.
    avoidance_point: (i64, i64),
    /// Moves elapsed since the avoidance point was computed.
    check_count: i32,
}

impl PathFinding {
    /// Creates avoidance state for huge ground units.
    pub(in crate::fight) fn of(rules: &UnitConfig) -> Option<Self> {
        (rules.size == UnitSize::Huge && rules.domain == UnitDomain::Ground).then(Self::default)
    }

    /// Returns whether the cached avoidance point is still fresh and valid for
    /// the current lock and target position.
    fn avoidance_point_available(
        &self,
        lock: FightActorRef,
        target_position: (i64, i64),
        static_target: bool,
    ) -> bool {
        if self.avoidance_actor.is_none() || self.check_count > LAST_REUSED_CHECK {
            return false;
        }
        if !static_target && self.target != Some(lock) {
            return false;
        }
        let (x, z, radius) = self.target_range;
        let distance = native_q32_magnitude(
            target_position.0.saturating_sub(x),
            target_position.1.saturating_sub(z),
        );
        fpoint_less_or_equal(distance, radius)
    }
}

impl Simulation {
    /// Resolves the next move waypoint through tower avoidance when enabled.
    /// Command waypoints are static; locked-target waypoints track the target.
    pub(in crate::fight) fn next_move_point(
        &mut self,
        actor_id: u64,
        point: (i64, i64),
        static_target: bool,
    ) -> (i64, i64) {
        let actor = &self.actors[&actor_id];
        let Some(mut path) = actor.motion.path_finding.clone() else {
            return point;
        };
        let next = self.calculate_next_point(actor_id, &mut path, point, static_target);
        self.actors
            .get_mut(&actor_id)
            .expect("actor identity is stable")
            .motion
            .path_finding = Some(path);
        next
    }

    fn calculate_next_point(
        &self,
        actor_id: u64,
        path: &mut PathFinding,
        point: (i64, i64),
        static_target: bool,
    ) -> (i64, i64) {
        if path.check_count < 0 {
            return point;
        }
        path.check_count += 1;
        let Some(lock) = self.actors[&actor_id].mech_lock() else {
            path.check_count = NO_LOCK_CHECK;
            return point;
        };
        // A moving target is asked where the lock the point was found for
        // stands now, not where the move would go.
        let target_position = path
            .target
            .filter(|_| !static_target)
            .and_then(|target| self.fight_actor(target))
            .map_or(point, |view| (view.x_q32, view.z_q32));
        if path.avoidance_point_available(lock, target_position, static_target) {
            return path.avoidance_point;
        }
        path.check_count = 0;
        path.target = Some(lock);
        let lock_radius = self
            .fight_actor(lock)
            .map_or(0, |view| space_to_q32(view.radius));
        // The stored target-range centre keeps the target's X coordinate with Z
        // zeroed, matching the deterministic 3D-to-2D projection used by the
        // avoidance cache.
        path.target_range = (target_position.0, 0, lock_radius.saturating_mul(2));
        path.avoidance_actor =
            self.find_avoidance_actor(actor_id, path, target_position, lock_radius);
        let Some(tower) = path.avoidance_actor else {
            return point;
        };
        path.avoidance_point = self.calculate_avoidance_point(actor_id, tower, target_position);
        path.avoidance_point
    }

    /// Finds the first allied tower within three unit radii that intersects
    /// the corridor from the unit to its target. Disables further checks only
    /// when no allied towers remain alive.
    fn find_avoidance_actor(
        &self,
        actor_id: u64,
        path: &mut PathFinding,
        target_position: (i64, i64),
        lock_radius: i64,
    ) -> Option<FightActorRef> {
        let actor = &self.actors[&actor_id];
        let radius = space_to_q32(actor.rules.collision_radius());
        let range = radius.saturating_mul(3);
        let start = (actor.x_q32, actor.z_q32);
        let width = if fpoint_less_than(lock_radius, radius) {
            radius
        } else {
            lock_radius
        };
        let neighbours: Vec<_> = self
            .buildings
            .iter()
            .filter(|building| building.team_id == actor.placement.team)
            .map(|building| FightActorRef::Building(building.building_id))
            .filter(|&tower| self.is_tower(tower))
            .filter_map(|tower| self.fight_actor(tower).map(|view| (tower, view)))
            .filter(|(_, view)| view.alive)
            .collect();
        if neighbours.is_empty() {
            path.check_count = -1;
            return None;
        }
        let nearest_distance = neighbours.iter().fold(i64::MAX, |nearest, (_, view)| {
            let distance = distance_2d(start, radius, view);
            if fpoint_less_than(distance, nearest) {
                distance
            } else {
                nearest
            }
        });
        let avoided = neighbours
            .into_iter()
            .filter(|(_, view)| fpoint_less_or_equal(distance_2d(start, radius, view), range))
            .find(|(_, view)| {
                line_range_contains(start, target_position, width, (view.x_q32, view.z_q32))
            })
            .map(|(tower, _)| tower);
        if avoided.is_none() && actor.rules.move_speed() > 0 {
            // Keep checking while any tower lives, recording its nearest edge
            // distance in base-speed logic ticks.
            let seconds = q32_div(nearest_distance, space_to_q32(actor.rules.move_speed()));
            path.check_count =
                i32::try_from(math::seconds_q32_to_steps(seconds)).unwrap_or(i32::MAX);
        }
        avoided
    }

    /// Computes a steering waypoint two unit radii from the unit, perpendicular
    /// to the tower on the target's side of the vertical dividing plane, turned
    /// up to 60 degrees toward the tower as clearance increases.
    fn calculate_avoidance_point(
        &self,
        actor_id: u64,
        tower: FightActorRef,
        target_position: (i64, i64),
    ) -> (i64, i64) {
        let actor = &self.actors[&actor_id];
        let view = self.fight_actor(tower).expect("an avoided tower stands");
        let own: Vector = (actor.x_q32, 0, actor.z_q32);
        // Vertical plane through the unit and tower: normal = normalize(up x to_tower).
        let up: Vector = (0, PLANE_HEIGHT, 0);
        let to_tower: Vector = (
            view.x_q32.wrapping_sub(own.0),
            0,
            view.z_q32.wrapping_sub(own.2),
        );
        let normal = normalized(cross(up, to_tower));
        let distance = dot(normal, own).wrapping_neg();
        let target: Vector = (target_position.0, 0, target_position.1);
        let side = fpoint_greater_than(dot(normal, target).saturating_add(distance), 0);
        let mut direction = if side {
            normal
        } else {
            (
                normal.0.wrapping_neg(),
                normal.1.wrapping_neg(),
                normal.2.wrapping_neg(),
            )
        };
        let radius = space_to_q32(actor.rules.collision_radius());
        let edge = distance_2d((actor.x_q32, actor.z_q32), radius, &view);
        let edge = if fpoint_less_than(edge, 0) { 0 } else { edge };
        let step = radius.saturating_mul(2);
        if fpoint_greater_than(edge, 0) {
            let share = math::fpoint_min(Q32_ONE, q32_div(edge, step));
            let angle = share.saturating_mul(MAX_TURN);
            // Rotate about -Y on the positive half-space and +Y on the negative half-space.
            let axis = if side { -Q32_ONE } else { Q32_ONE };
            let (x, z) = turn_about_vertical(angle, axis, direction.0, direction.2);
            direction = (x, direction.1, z);
        }
        let offset = scale(normalized(direction), step);
        (own.0.wrapping_add(offset.0), own.2.wrapping_add(offset.2))
    }
}

/// Edge-to-edge 2D distance in Q32.32 metres, clamped at zero.
pub(in crate::fight) fn distance_2d(from: (i64, i64), radius: i64, to: &FightActorView) -> i64 {
    native_q32_magnitude(
        to.x_q32.saturating_sub(from.0),
        to.z_q32.saturating_sub(from.1),
    )
    .saturating_sub(radius)
    .saturating_sub(space_to_q32(to.radius))
    .max(0)
}

/// Returns whether `point` lies on or within `width` of the 2D segment
/// `[start, end]` without obtuse endpoint angles, using Q32.32 trigonometry
/// for deterministic boundary behavior.
pub(in crate::fight) fn line_range_contains(
    start: (i64, i64),
    end: (i64, i64),
    width: i64,
    point: (i64, i64),
) -> bool {
    // 90 degrees in Q32.32 radians (deg_to_rad * 90).
    const RIGHT_ANGLE: i64 = 0x0477_D1A9 * 90;
    if point == start || point == end {
        return true;
    }
    let direction = (end.0.wrapping_sub(start.0), end.1.wrapping_sub(start.1));
    let from_start = (point.0.wrapping_sub(start.0), point.1.wrapping_sub(start.1));
    let from_end = (point.0.wrapping_sub(end.0), point.1.wrapping_sub(end.1));
    let angle = angle_rad(from_start, direction);
    if !fpoint_less_or_equal(angle, RIGHT_ANGLE)
        || !fpoint_less_or_equal(
            angle_rad(
                from_end,
                (direction.0.wrapping_neg(), direction.1.wrapping_neg()),
            ),
            RIGHT_ANGLE,
        )
    {
        return false;
    }
    let across = q32_mul(
        native_q32_magnitude(from_start.0, from_start.1),
        math::q32_sin(angle),
    );
    fpoint_less_or_equal(across, width)
}

/// Angle in Q32.32 radians between two 2D vectors, with overflow-safe norm product.
fn angle_rad(from: (i64, i64), to: (i64, i64)) -> i64 {
    let square = |v: (i64, i64)| q32_mul(v.0, v.0).wrapping_add(q32_mul(v.1, v.1));
    let (first, second) = (square(from), square(to));
    let denominator = if first.wrapping_add(second) < 0x1_6A09_0000_0001 {
        math::q32_sqrt(q32_mul(first, second))
    } else {
        q32_mul(math::q32_sqrt(first), math::q32_sqrt(second))
    };
    if denominator <= 4 {
        return 0;
    }
    let dot = q32_mul(from.0, to.0).wrapping_add(q32_mul(from.1, to.1));
    math::q32_acos(q32_div(dot, denominator).clamp(-Q32_ONE, Q32_ONE))
}

/// 3D Q32.32 cross product.
fn cross(left: Vector, right: Vector) -> Vector {
    (
        q32_mul(left.1, right.2).wrapping_sub(q32_mul(left.2, right.1)),
        q32_mul(left.2, right.0).wrapping_sub(q32_mul(left.0, right.2)),
        q32_mul(left.0, right.1).wrapping_sub(q32_mul(left.1, right.0)),
    )
}

/// 3D Q32.32 dot product.
fn dot(left: Vector, right: Vector) -> i64 {
    q32_mul(left.0, right.0)
        .wrapping_add(q32_mul(left.1, right.1))
        .wrapping_add(q32_mul(left.2, right.2))
}
