//! Waypoint movement commands issued by path-based battlefield tactics.
//!
//! Stored in a sparse side-table (`WaypointSystem`) on [`PowerSystem`] so
//! [`Actor`] carries zero waypoint bloat when no path power is active. At
//! fight start, each waypoint release selects allied units overlapping its
//! starting circle and assigns them a multi-segment path preserving their
//! initial offset. While active, the unit steers toward the current segment's
//! projected waypoint instead of its combat lock and may attack-move along the
//! path until reaching the final waypoint.

use std::collections::BTreeMap;

use mechcore_frame::QVec3;

use mechcore_modpack::fixed::clamp_magnitude_q32_raw;

use super::{Q32_ONE, Simulation};
use crate::fight::kernel::{
    math::{
        direction_degrees_q32_raw, fpoint_less_or_equal, fpoint_less_than, native_q32_magnitude,
        q32_div, q32_raw_mul, space_to_q32,
    },
    motion::{MIN_MOVE_DISTANCE_Q32, normalized_velocity_q32_raw},
};

/// Waypoint lead/arrival reach in Q32.32 metres: targets project this far past
/// each segment end, and arrival triggers within this distance.
const REACH_Q32: i64 = 20 * Q32_ONE;
/// Normalization epsilon below which a 2D vector normalizes to zero.
const NORMALIZE_EPSILON: i64 = 0xA7C5;
/// Maximum distance (in space units) checked for enemies blocking attack-move.
const ATTACK_MOVE_REACH: i64 = 140_000;

/// Active multi-segment movement command for one unit.
#[derive(Debug, Clone)]
pub(in crate::fight) struct MoveCommand {
    /// Segment `(start, end)` endpoints in Q32.32 metres.
    segments: Vec<((i64, i64), (i64, i64))>,
    /// Corridor width in Q32.32 metres.
    width_q32: i64,
    /// Unit's initial offset from the path's first point.
    offset: (i64, i64),
    /// Current segment index.
    index: usize,
    /// Projected target point for the current segment.
    point: (i64, i64),
}

impl MoveCommand {
    fn new(segments: Vec<((i64, i64), (i64, i64))>, width_q32: i64, offset: (i64, i64)) -> Self {
        let mut command = Self {
            segments,
            width_q32,
            offset,
            index: 0,
            point: (0, 0),
        };
        command.refresh_point();
        command
    }

    /// Recomputes the projected target point along the current segment, shifted
    /// by the unit's offset and extended by `REACH_Q32`.
    fn refresh_point(&mut self) {
        let ((start_x, start_z), (end_x, end_z)) = self.segments[self.index];
        let (from_x, from_z) = (
            start_x.saturating_add(self.offset.0),
            start_z.saturating_add(self.offset.1),
        );
        let (along_x, along_z) = (
            end_x.saturating_add(self.offset.0).saturating_sub(from_x),
            end_z.saturating_add(self.offset.1).saturating_sub(from_z),
        );
        let length = native_q32_magnitude(along_x, along_z);
        let (unit_x, unit_z) = if length < NORMALIZE_EPSILON {
            (0, 0)
        } else {
            let inverse = q32_div(Q32_ONE, length);
            (q32(along_x, inverse), q32(along_z, inverse))
        };
        let reach = length.saturating_add(REACH_Q32);
        self.point = (
            from_x.saturating_add(q32(unit_x, reach)),
            from_z.saturating_add(q32(unit_z, reach)),
        );
    }

    /// Projects `(x, z)` onto the current segment and returns the remaining
    /// sub-segment to the endpoint (or the endpoint itself if already past it).
    fn remaining_segment(&self, x: i64, z: i64) -> ((i64, i64), (i64, i64)) {
        let (start, end) = self.segments[self.index];
        let along = (start.0.saturating_sub(end.0), start.1.saturating_sub(end.1));
        let from_end = (x.saturating_sub(end.0), z.saturating_sub(end.1));
        let dot = q32(along.0, from_end.0).saturating_add(q32(along.1, from_end.1));
        if dot <= 0 {
            return (end, end);
        }
        let length_squared = q32(along.0, along.0).saturating_add(q32(along.1, along.1));
        if length_squared <= 0 {
            return (end, end);
        }
        let share = q32_div(dot, length_squared);
        (
            (
                end.0.saturating_add(q32(along.0, share)),
                end.1.saturating_add(q32(along.1, share)),
            ),
            end,
        )
    }
}

/// Sparse side-table holding active waypoint commands keyed by `unit_id`.
#[derive(Debug, Default)]
pub(in crate::fight) struct WaypointSystem {
    commands: BTreeMap<u64, MoveCommand>,
}

impl WaypointSystem {
    #[inline]
    pub(in crate::fight) fn has_command(&self, unit_id: u64) -> bool {
        !self.commands.is_empty() && self.commands.contains_key(&unit_id)
    }

    #[inline]
    pub(in crate::fight) fn clear(&mut self, unit_id: u64) {
        if !self.commands.is_empty() {
            self.commands.remove(&unit_id);
        }
    }

    #[inline]
    pub(in crate::fight) fn clear_all(&mut self) {
        self.commands.clear();
    }
}

impl Simulation {
    /// Returns whether `unit_id` currently follows an active waypoint command.
    #[inline]
    pub(in crate::fight) fn has_waypoint_command(&self, unit_id: u64) -> bool {
        self.tactics.waypoints.has_command(unit_id)
    }

    /// Cancels any active waypoint command on `unit_id`, restoring automatic movement.
    #[inline]
    pub(in crate::fight) fn clear_waypoint_command(&mut self, unit_id: u64) {
        self.tactics.waypoints.clear(unit_id);
    }

    /// Assigns a waypoint path release to all allied units overlapping its
    /// starting circle that are not already walking an earlier path.
    pub(in crate::fight) fn assign_waypoint_path(
        &mut self,
        team: u32,
        positions: &[QVec3],
        width_q32: i64,
    ) {
        if positions.len() < 2 {
            return;
        }
        let segments: Vec<((i64, i64), (i64, i64))> = positions
            .windows(2)
            .map(|pair| ((pair[0].x, pair[0].z), (pair[1].x, pair[1].z)))
            .collect();
        let (first_x, first_z) = (positions[0].x, positions[0].z);
        let ((start_x, start_z), (end_x, end_z)) = segments[0];
        let facing =
            direction_degrees_q32_raw(end_x.saturating_sub(start_x), end_z.saturating_sub(start_z));
        for actor in self.actors.values_mut() {
            let unit_id = actor.placement.unit_id;
            // A unit already walking a path of its own side keeps it.
            if actor.placement.team != team
                || !actor.alive()
                || self.tactics.waypoints.has_command(unit_id)
            {
                continue;
            }
            let (offset_x, offset_z) = (
                actor.x_q32.saturating_sub(first_x),
                actor.z_q32.saturating_sub(first_z),
            );
            let reach = width_q32.saturating_add(space_to_q32(actor.rules.collision_radius()));
            if !fpoint_less_or_equal(native_q32_magnitude(offset_x, offset_z), reach) {
                continue;
            }
            let command = MoveCommand::new(segments.clone(), width_q32, (offset_x, offset_z));
            // The unit enters the fight facing along the first segment, and
            // presearch scores from there.
            actor.set_body_rotation(facing);
            actor.aim_rotation = actor.body_rotation;
            actor.set_weapon_rotation(facing);
            actor.target_query_source_rotation_q32 = facing;
            self.tactics.waypoints.commands.insert(unit_id, command);
        }
    }

    /// Computes the movement destination for a unit following a waypoint command,
    /// stopping `REACH_Q32` short of the projected target point.
    pub(in crate::fight) fn command_move_point(&self, actor_id: u64) -> Option<(i64, i64)> {
        let command = self.tactics.waypoints.commands.get(&actor_id)?;
        let actor = &self.actors[&actor_id];
        let delta_x = command.point.0.saturating_sub(actor.x_q32);
        let delta_z = command.point.1.saturating_sub(actor.z_q32);
        let distance = native_q32_magnitude(delta_x, delta_z).saturating_sub(REACH_Q32);
        let (step_x, step_z) = if distance > MIN_MOVE_DISTANCE_Q32 {
            clamp_magnitude_q32_raw(delta_x, delta_z, distance)
        } else {
            normalized_velocity_q32_raw(delta_x, delta_z, MIN_MOVE_DISTANCE_Q32)
        };
        Some((
            actor.x_q32.saturating_add(step_x),
            actor.z_q32.saturating_add(step_z),
        ))
    }

    /// Returns whether a unit following a waypoint command continues moving
    /// while attacking. Melee units stop; ranged units stop only when an enemy
    /// lies near the remaining segment within their reach.
    pub(in crate::fight) fn command_attack_moves(&self, actor_id: u64) -> bool {
        let Some(command) = self.tactics.waypoints.commands.get(&actor_id) else {
            return false;
        };
        let actor = &self.actors[&actor_id];
        if actor.rules.attack.melee {
            return false;
        }
        let team = actor.placement.team;
        let actor_x = actor.x_q32;
        let actor_z = actor.z_q32;
        let actor_radius = space_to_q32(actor.rules.collision_radius());
        let reach = space_to_q32(self.main_attack_range(actor_id).min(ATTACK_MOVE_REACH));
        let (start, end) = command.remaining_segment(actor_x, actor_z);
        let width_q32 = command.width_q32;

        let blocks = |x_q32: i64, z_q32: i64, radius_space: i64| -> bool {
            let radius = space_to_q32(radius_space);
            // Reject out-of-reach opponents before running corridor geometry.
            let distance =
                native_q32_magnitude(x_q32.saturating_sub(actor_x), z_q32.saturating_sub(actor_z))
                    .saturating_sub(actor_radius)
                    .saturating_sub(radius)
                    .max(0);
            if !fpoint_less_than(distance, reach) {
                return false;
            }
            // Corridor overlap tests half the corridor width along the segment;
            // the endpoint circle extends out to the full corridor width.
            (start != end
                && corridor_overlaps_circle_q32(start, end, width_q32, (x_q32, z_q32), radius))
                || fpoint_less_than(
                    native_q32_magnitude(x_q32.saturating_sub(end.0), z_q32.saturating_sub(end.1)),
                    radius.saturating_add(width_q32),
                )
        };

        let unit_blocks = self.actors.iter().any(|(_, other)| {
            other.placement.team != team
                && other.alive()
                && blocks(other.x_q32, other.z_q32, other.rules.collision_radius())
        });
        if unit_blocks {
            return false;
        }
        !self.buildings.iter().any(|building| {
            building.team_id != team
                && super::super::super::building_alive(building)
                && blocks(
                    building.position.x,
                    building.position.z,
                    super::super::super::building_radius(building),
                )
        })
    }

    /// Advances or completes the unit's waypoint command once it comes within
    /// `REACH_Q32` of its current target point. Returns `true` when the command
    /// completed on this call.
    pub(in crate::fight) fn perform_command(&mut self, actor_id: u64) -> bool {
        if self.tactics.waypoints.commands.is_empty() {
            return false;
        }
        let Some(actor) = self.actors.get(&actor_id) else {
            return false;
        };
        if !actor.alive() {
            return false;
        }
        let (x, z, radius) = (
            actor.x_q32,
            actor.z_q32,
            space_to_q32(actor.rules.collision_radius()),
        );
        let Some(command) = self.tactics.waypoints.commands.get_mut(&actor_id) else {
            return false;
        };
        let distance = native_q32_magnitude(
            command.point.0.saturating_sub(x),
            command.point.1.saturating_sub(z),
        )
        .saturating_sub(radius);
        if !fpoint_less_or_equal(distance, REACH_Q32) {
            return false;
        }
        command.index += 1;
        if command.index < command.segments.len() {
            command.refresh_point();
            false
        } else {
            self.tactics.waypoints.commands.remove(&actor_id);
            true
        }
    }
}

/// Overflow-safe Q32.32 segment-corridor vs circle overlap test using widened
/// `i128` intermediates so arbitrarily long custom-pack waypoint segments never
/// wrap the squared cross product negative.
fn corridor_overlaps_circle_q32(
    start: (i64, i64),
    end: (i64, i64),
    width_q32: i64,
    center: (i64, i64),
    radius_q32: i64,
) -> bool {
    if center == start || center == end {
        return true;
    }
    let from_start_x = i128::from(center.0) - i128::from(start.0);
    let from_start_z = i128::from(center.1) - i128::from(start.1);
    let along_x = i128::from(end.0) - i128::from(start.0);
    let along_z = i128::from(end.1) - i128::from(start.1);
    let length_sq_q32 = (along_x * along_x + along_z * along_z) >> 32;
    let distance_sq_q32 = if length_sq_q32 <= 0 {
        (from_start_x * from_start_x + from_start_z * from_start_z) >> 32
    } else {
        let dot_q32 = (from_start_x * along_x + from_start_z * along_z) >> 32;
        if dot_q32 < 1 {
            (from_start_x * from_start_x + from_start_z * from_start_z) >> 32
        } else if dot_q32 < length_sq_q32 {
            let cross_q32 = (along_x * from_start_z - along_z * from_start_x) >> 32;
            let cross_sq_q64 = cross_q32.saturating_mul(cross_q32);
            (cross_sq_q64 + (length_sq_q32 >> 1)) / length_sq_q32
        } else {
            let from_end_x = i128::from(center.0) - i128::from(end.0);
            let from_end_z = i128::from(center.1) - i128::from(end.1);
            (from_end_x * from_end_x + from_end_z * from_end_z) >> 32
        }
    };
    let reach = i128::from(radius_q32.saturating_add(width_q32 / 2));
    let reach_sq_q32 = (reach * reach) >> 32;
    match (i64::try_from(distance_sq_q32), i64::try_from(reach_sq_q32)) {
        (Ok(dist), Ok(limit)) => fpoint_less_than(dist, limit),
        _ => distance_sq_q32 < reach_sq_q32,
    }
}

fn q32(left: i64, right: i64) -> i64 {
    q32_raw_mul(left, right)
}
