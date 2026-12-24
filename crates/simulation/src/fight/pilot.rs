//! Waypoint movement commands issued by path-based battle skills.
//!
//! At fight start, each waypoint release selects allied units overlapping its
//! starting circle and assigns them a multi-segment path preserving their
//! initial offset. While active, the unit steers toward the current segment's
//! projected waypoint instead of its combat lock and may attack-move along the
//! path until reaching the final waypoint.

use super::{
    FightActorRef, Q32_ONE, Simulation,
    math::{
        direction_degrees_q32_raw, fpoint_less_or_equal, fpoint_less_than,
        line_overlaps_circle_q32, native_q32_magnitude, q32_div, q32_raw_mul, space_to_q32,
    },
    motion::{MIN_MOVE_DISTANCE_Q32, clamp_magnitude_q32_raw, normalized_velocity_q32_raw},
    rvo::FixedVec2,
};
use crate::layout::{SkillEffect, SkillRelease};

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
}

impl Simulation {
    /// Assigns waypoint commands for all path releases at fight start and
    /// returns the remaining non-path releases to be scheduled during combat.
    pub(in crate::fight) fn start_paths(
        &mut self,
        releases: Vec<SkillRelease>,
    ) -> Vec<SkillRelease> {
        let mut landing = Vec::new();
        for release in releases {
            let SkillEffect::Path { points, width_q32 } = &release.effect else {
                landing.push(release);
                continue;
            };
            let points = points
                .iter()
                .map(|&(x, z)| (space_to_q32(x), space_to_q32(z)))
                .collect::<Vec<_>>();
            let segments = points
                .windows(2)
                .map(|pair| (pair[0], pair[1]))
                .collect::<Vec<_>>();
            let (first_x, first_z) = points[0];
            for actor in self.actors.values_mut() {
                // A unit already walking a path of its own side keeps it.
                if actor.placement.team != release.team || !actor.alive() || actor.command.is_some()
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
                let command = MoveCommand::new(segments.clone(), *width_q32, (offset_x, offset_z));
                // The unit enters the fight facing along the first segment,
                // and the presearch scores from there.
                let ((start_x, start_z), (end_x, end_z)) = segments[0];
                let facing = direction_degrees_q32_raw(
                    end_x.saturating_sub(start_x),
                    end_z.saturating_sub(start_z),
                );
                actor.set_body_rotation(facing);
                actor.aim_rotation = actor.body_rotation;
                actor.set_weapon_rotation(facing);
                actor.target_query_source_rotation_q32 = facing;
                actor.command = Some(command);
            }
        }
        landing
    }

    /// Computes the movement destination for a unit following a waypoint command,
    /// stopping `REACH_Q32` short of the projected target point.
    pub(in crate::fight) fn command_move_point(&self, actor_id: u64) -> Option<(i64, i64)> {
        let actor = &self.actors[&actor_id];
        let command = actor.command.as_ref()?;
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
        let actor = &self.actors[&actor_id];
        let Some(command) = actor.command.as_ref() else {
            return false;
        };
        if actor.rules.attack.melee {
            return false;
        }
        let reach = space_to_q32(self.main_attack_range(actor_id).min(ATTACK_MOVE_REACH));
        let (start, end) = command.remaining_segment(actor.x_q32, actor.z_q32);
        !self
            .opponents_of(actor.placement.team)
            .into_iter()
            .filter_map(|opponent| self.fight_actor(opponent))
            .filter(|view| view.alive)
            .any(|view| {
                let radius = space_to_q32(view.radius);
                // Line overlap tests half the corridor width along the segment;
                // the endpoint circle extends out to the full corridor width.
                let near_line = (start != end
                    && line_overlaps_circle_q32(
                        FixedVec2 {
                            x: start.0,
                            y: start.1,
                        },
                        FixedVec2 { x: end.0, y: end.1 },
                        command.width_q32,
                        FixedVec2 {
                            x: view.x_q32,
                            y: view.z_q32,
                        },
                        radius,
                    ))
                    || fpoint_less_than(
                        native_q32_magnitude(
                            view.x_q32.saturating_sub(end.0),
                            view.z_q32.saturating_sub(end.1),
                        ),
                        radius.saturating_add(command.width_q32),
                    );
                // Edge-to-edge 2D distance, clamped at zero.
                let distance = native_q32_magnitude(
                    view.x_q32.saturating_sub(actor.x_q32),
                    view.z_q32.saturating_sub(actor.z_q32),
                )
                .saturating_sub(space_to_q32(actor.rules.collision_radius()))
                .saturating_sub(radius)
                .max(0);
                near_line && fpoint_less_than(distance, reach)
            })
    }

    /// Advances or completes the unit's waypoint command once it comes within
    /// `REACH_Q32` of its current target point.
    pub(in crate::fight) fn perform_command(&mut self, actor_id: u64) {
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        if !actor.alive() {
            return;
        }
        let (x, z, radius) = (
            actor.x_q32,
            actor.z_q32,
            space_to_q32(actor.rules.collision_radius()),
        );
        let Some(command) = actor.command.as_mut() else {
            return;
        };
        let distance = native_q32_magnitude(
            command.point.0.saturating_sub(x),
            command.point.1.saturating_sub(z),
        )
        .saturating_sub(radius);
        if !fpoint_less_or_equal(distance, REACH_Q32) {
            return;
        }
        command.index += 1;
        if command.index < command.segments.len() {
            command.refresh_point();
        } else {
            actor.command = None;
        }
    }

    fn opponents_of(&self, team: u32) -> Vec<FightActorRef> {
        self.actors
            .iter()
            .filter(|(_, actor)| actor.placement.team != team)
            .map(|(&id, _)| FightActorRef::Unit(id))
            .chain(
                self.buildings
                    .iter()
                    .filter(|building| building.team_id != team)
                    .map(|building| FightActorRef::Building(building.building_id)),
            )
            .collect()
    }
}

impl MoveCommand {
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

fn q32(left: i64, right: i64) -> i64 {
    q32_raw_mul(left, right)
}
