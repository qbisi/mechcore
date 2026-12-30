//! Sweeping strip attack performer: sweeps a segmented corridor across a
//! target over multiple ticks, capping hits per target by collision radius.

use std::collections::VecDeque;

use super::rvo::FixedVec2;
use super::skill::Performer;
use super::*;

/// One segment of a sweep corridor from `start` to `end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) struct SweepStretch {
    start: FixedVec2,
    end: FixedVec2,
}

/// Active sweep attack state across its ticks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::fight) struct Sweep {
    /// Remaining segments to strike, initialized on the first update.
    stretches: VecDeque<SweepStretch>,
    prepared: bool,
    /// Previous segment struck, merged with the current segment for overlap.
    previous: Option<SweepStretch>,
    /// Per-target hit counts in first-hit order.
    struck: Vec<(FightActorRef, u32)>,
    delay_q32: i64,
    delta_frame: u32,
    damage_frame: u32,
    /// Target aimed at when the sweep started (determines struck domain).
    aimed: Option<FightActorRef>,
    targets_air: bool,
    attack_count: i32,
    /// Step on which this sweep last updated to avoid double-stepping on entry.
    updated_step: Option<u64>,
}

/// Resolved sweep geometry derived from the unit's attack rules and optional
/// side-table [`crate::modifier::SweepOverrideSpec`].
struct SweepShape {
    perpendicular: bool,
    reverse: bool,
    disable_direction_change: bool,
    length_q32: i64,
    width_q32: i64,
    damage_times: u32,
    damage_interval_q32: i64,
    damage_delay_q32: i64,
    hit_caps: Vec<(i64, u32)>,
}

/// Truncates a catalog decimal directly to Q32.32.
#[allow(
    clippy::cast_possible_truncation,
    reason = "catalog decimals truncate directly to exact Q32.32 values"
)]
fn truncated_q32(value: f64) -> i64 {
    (value * 4_294_967_296.0) as i64
}

/// Resolves effective sweep geometry from base attack parameters and optional
/// active sweep override.
fn shape_of(
    attack: &AttackConfig,
    override_spec: Option<&crate::modifier::SweepOverrideSpec>,
) -> Option<SweepShape> {
    let AttackPath::Sweep {
        perpendicular,
        length,
        width,
        damage_times,
        damage_interval,
        damage_delay,
        hit_caps,
        ..
    } = &attack.path
    else {
        return None;
    };
    let (perpendicular, reverse, disable_direction_change, length_add_q32, width_add_q32) =
        match override_spec {
            Some(spec) => (
                spec.perpendicular.unwrap_or(*perpendicular),
                spec.reverse,
                spec.disable_direction_change,
                spec.length_add_q32,
                spec.width_add_q32,
            ),
            None => (*perpendicular, false, false, 0, 0),
        };
    Some(SweepShape {
        perpendicular,
        reverse,
        disable_direction_change,
        length_q32: (i64::from(*length) << 32).saturating_add(length_add_q32),
        width_q32: (i64::from(*width) << 32).saturating_add(width_add_q32),
        damage_times: (*damage_times).max(1),
        damage_interval_q32: truncated_q32(*damage_interval),
        damage_delay_q32: truncated_q32(*damage_delay),
        hit_caps: hit_caps
            .iter()
            .map(|cap| (truncated_q32(cap.radius), cap.hits))
            .collect(),
    })
}

/// Returns the per-target hit cap for `radius_q32` (first matching threshold,
/// or effectively uncapped if past the table).
fn hit_cap(hit_caps: &[(i64, u32)], radius_q32: i64) -> u32 {
    hit_caps
        .iter()
        .find(|(radius, _)| radius_q32 <= *radius)
        .map_or(9999, |(_, hits)| *hits)
}

impl Sweep {
    /// Increments hit counts for each target in `targets`.
    fn count_struck(&mut self, targets: &[FightActorRef]) {
        for &target in targets {
            match self.struck.iter_mut().find(|(struck, _)| *struck == target) {
                Some((_, count)) => *count += 1,
                None => self.struck.push((target, 1)),
            }
        }
    }

    /// Whether every segment has been struck.
    pub(in crate::fight) fn over(&self) -> bool {
        self.prepared && self.stretches.is_empty()
    }

    /// Starts a new sweep performer for `attack`.
    pub(in crate::fight) fn starting(
        attack: &AttackConfig,
        override_spec: Option<&crate::modifier::SweepOverrideSpec>,
        aimed: Option<FightActorRef>,
        attack_count: i32,
    ) -> Option<Self> {
        let shape = shape_of(attack, override_spec)?;
        let damage_frame = q32_div(shape.damage_interval_q32, NATIVE_LOGIC_DELTA_Q32) >> 32;
        Some(Self {
            stretches: VecDeque::new(),
            prepared: false,
            previous: None,
            struck: Vec::new(),
            delay_q32: shape.damage_delay_q32,
            delta_frame: 0,
            damage_frame: u32::try_from(damage_frame).unwrap_or(1),
            aimed,
            targets_air: false,
            attack_count,
            updated_step: None,
        })
    }
}

impl Simulation {
    fn sweep_point(&self, target: FightActorRef) -> Option<FixedVec2> {
        let view = self.fight_actor(target)?;
        Some(FixedVec2 {
            x: view.x_q32,
            y: view.z_q32,
        })
    }

    /// Lays out `damage_times` sweep segments of total `length` across the
    /// target, flipping direction on even attacks.
    fn sweep_stretches(
        &self,
        actor_id: u64,
        shape: &SweepShape,
        attack_count: i32,
    ) -> VecDeque<SweepStretch> {
        let actor = &self.actors[&actor_id];
        let skill = &actor.skills.main;
        let center_of = skill
            .attack_target()
            .filter(|target| matches!(target, FightActorRef::Building(_)))
            .or(skill.lock_target)
            .or_else(|| skill.attack_target());
        let Some(mut center) = center_of.and_then(|target| self.sweep_point(target)) else {
            return VecDeque::new();
        };
        let owner = FixedVec2 {
            x: actor.x_q32,
            y: actor.z_q32,
        };
        let mut direction = owner.sub(center);
        // Fall back to the negated look direction when target and owner coincide,
        // before perpendicular and alternating-sweep flips.
        if center == owner {
            let (x, z) =
                math::turn_about_vertical(actor.body_rotation_q32, 1_i64 << 32, 0, 1_i64 << 32);
            direction = FixedVec2 { x: -x, y: -z };
        }
        if !actor.rules.attack.crosses_shields
            && self.shields.has_battle_shields()
            && let Some(target_pos) = center_of.and_then(|t| self.fight_actor_3d_pos(t))
        {
            let attacker_pos = (
                actor.x_q32,
                space_to_q32(unit_height(actor.domain)),
                actor.z_q32,
            );
            if let Some((sx, sz)) = self.shields.find_sweep_recenter_shield(
                actor.placement.team,
                attacker_pos,
                target_pos,
                (center.x, center.y),
            ) {
                center = FixedVec2 { x: sx, y: sz };
            }
        }
        if shape.perpendicular {
            direction = FixedVec2 {
                x: direction.y,
                y: direction.x.saturating_neg(),
            };
        }
        if shape.reverse {
            direction = FixedVec2::ZERO.sub(direction);
        }
        if !shape.disable_direction_change && attack_count.rem_euclid(2) == 0 {
            direction = FixedVec2::ZERO.sub(direction);
        }
        let span = direction.normalized().mul(shape.length_q32);
        let half = span.div(2_i64 << 32);
        let start = center.add(half);
        let end = center.sub(half);
        let step = FixedVec2::ZERO
            .sub(span)
            .div(i64::from(shape.damage_times) << 32);
        let mut stretches = VecDeque::new();
        let mut from = start;
        for _ in 1..shape.damage_times {
            let to = from.add(step);
            stretches.push_back(SweepStretch {
                start: from,
                end: to,
            });
            from = to;
        }
        stretches.push_back(SweepStretch { start: from, end });
        stretches
    }

    /// Steps an active sweep once per tick: prepares segments on first tick,
    /// then strikes one segment every `damage_frame` ticks after the initial
    /// delay. Returns whether the sweep has completed.
    pub(in crate::fight) fn update_sweep(
        &mut self,
        actor_id: u64,
        events: &mut Vec<Event>,
    ) -> Result<bool> {
        let actor = &self.actors[&actor_id];
        let override_spec = self.effective_sweep_override(actor_id);
        let Some(shape) = shape_of(&actor.rules.attack, override_spec) else {
            return Ok(true);
        };
        let Performer::Sweep(sweep) = &self.actors[&actor_id].skills.main.performer else {
            return Ok(true);
        };
        if sweep.updated_step == Some(self.step_now) || sweep.over() {
            return Ok(sweep.over());
        }
        let mut sweep = (**sweep).clone();
        sweep.updated_step = Some(self.step_now);
        if !sweep.prepared {
            sweep.stretches = self.sweep_stretches(actor_id, &shape, sweep.attack_count);
            sweep.previous = None;
            sweep.targets_air = sweep
                .aimed
                .and_then(|aimed| self.fight_actor(aimed))
                .is_some_and(|view| view.domain == UnitDomain::Air);
            sweep.prepared = true;
            if self.tick_annotations.is_some()
                && let (Some(first), Some(last)) = (sweep.stretches.front(), sweep.stretches.back())
            {
                let actor = &self.actors[&actor_id];
                let slot =
                    u16::try_from(actor.skills.flat_slot_of(SkillSlot::Main, 0)).unwrap_or(0);
                let duration_ticks = sweep
                    .damage_frame
                    .max(1)
                    .saturating_mul(shape.damage_times)
                    .max(1);
                let crosses_shields = actor.rules.attack.crosses_shields;
                if let Some(ann) = self.tick_annotations.as_mut() {
                    ann.sweeps
                        .push(mechcore_frame::annotations::SweepAnnotation {
                            unit_id: actor_id,
                            slot,
                            start: [
                                q32_to_centimetres(first.start.x),
                                q32_to_centimetres(first.start.y),
                            ],
                            end: [
                                q32_to_centimetres(last.end.x),
                                q32_to_centimetres(last.end.y),
                            ],
                            width: q32_to_centimetres(shape.width_q32),
                            duration_ticks,
                            targets_air: sweep.targets_air,
                            crosses_shields,
                        });
                }
            }
        }
        if fpoint_less_than(0, sweep.delay_q32) {
            sweep.delay_q32 = sweep.delay_q32.saturating_sub(NATIVE_LOGIC_DELTA_Q32);
        } else {
            sweep.delta_frame += 1;
            if sweep.delta_frame >= sweep.damage_frame
                && let Some(stretch) = sweep.stretches.pop_front()
            {
                self.strike_stretch(actor_id, &shape, &mut sweep, stretch, events)?;
                sweep.delta_frame = 0;
            }
        }
        let over = sweep.stretches.is_empty();
        self.actors
            .get_mut(&actor_id)
            .expect("actor identity is stable")
            .skills
            .main
            .performer = Performer::Sweep(Box::new(sweep));
        if over {
            self.perform_skill_attack(SkillRef::main(FightActorRef::Unit(actor_id)), 0)?;
        }
        Ok(over)
    }

    /// Strikes enemies in the aimed domain overlapped by the combined previous
    /// and current sweep segments, respecting per-radius hit caps.
    #[allow(clippy::too_many_lines)]
    fn strike_stretch(
        &mut self,
        actor_id: u64,
        shape: &SweepShape,
        sweep: &mut Sweep,
        stretch: SweepStretch,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let area = sweep.previous.map_or(stretch, |previous| SweepStretch {
            start: previous.start,
            end: stretch.end,
        });
        let circle = |simulation: &Self, target: FightActorRef| {
            let view = simulation.fight_actor(target)?;
            Some((
                FixedVec2 {
                    x: view.x_q32,
                    y: view.z_q32,
                },
                space_to_q32(view.radius),
            ))
        };
        let excluded = sweep
            .struck
            .iter()
            .filter(|(target, count)| {
                !circle(self, *target).is_some_and(|(center, radius)| {
                    *count < hit_cap(&shape.hit_caps, radius)
                        && line_overlaps_circle_q32(
                            stretch.start,
                            stretch.end,
                            shape.width_q32,
                            center,
                            radius,
                        )
                })
            })
            .map(|(target, _)| *target)
            .collect::<Vec<_>>();
        let team = self.actors[&actor_id].placement.team;
        let domain = if sweep.targets_air {
            UnitDomain::Air
        } else {
            UnitDomain::Ground
        };
        let crosses = self.actors[&actor_id].rules.attack.crosses_shields;
        let y_q32 = space_to_q32(unit_height(domain));
        if !crosses && self.shields.has_battle_shields() {
            let attacker = &self.actors[&actor_id];
            let attacker_pos = (
                attacker.x_q32,
                space_to_q32(unit_height(attacker.domain)),
                attacker.z_q32,
            );
            let middle = area.start.add(area.end).div(2_i64 << 32);
            let blocked = [
                (area.end.x, y_q32, area.end.y),
                (middle.x, y_q32, middle.y),
                (area.start.x, y_q32, area.start.y),
            ]
            .into_iter()
            .find_map(|pt| {
                self.shields
                    .first_blocking_enemy_shield(team, attacker_pos, pt)
            });
            if let Some(shield_id) = blocked {
                let skill_ref = SkillRef::main(FightActorRef::Unit(actor_id));
                let amount = self.skill_damage_against(skill_ref, domain)?;
                let attacker_ref = self.actors[&actor_id].object_ref();
                let actual = self.damage_battle_shield(
                    shield_id,
                    None,
                    Some(attacker_ref),
                    team,
                    Some(0),
                    amount,
                    events,
                )?;
                if actual > 0 {
                    let hit = DamageHit {
                        center_q32: (stretch.end.x, stretch.end.y),
                        splash_radius: 0,
                        ..DamageHit::of_skill(
                            &self.actors[&actor_id],
                            0,
                            (FightActorRef::Unit(actor_id), domain),
                            amount,
                        )
                    };
                    let mut struck = Struck::default();
                    self.dispatch_post_hit_rules(&hit, &mut struck, actual, events)?;
                    self.on_behaviors_primary_hit(actor_id)?;
                    self.record_ends(struck.ends, events);
                }
                sweep.previous = Some(stretch);
                sweep.count_struck(&excluded);
                return Ok(());
            }
        }
        let range = line_range::LineRange::new(area.start, area.end, shape.width_q32);
        let hits = self
            .target_quadtrees
            .iter()
            .filter(|(candidate_team, _)| **candidate_team != team)
            .flat_map(|(_, tree)| tree.query(|rect| range.overlaps_rect(rect)))
            .filter(|candidate| {
                !excluded.contains(candidate)
                    && self.fight_actor(*candidate).is_some_and(|view| {
                        view.alive
                            && view.visibility != Visibility::Hide
                            && view.team != team
                            && view.domain == domain
                    })
                    && circle(self, *candidate).is_some_and(|(center, radius)| {
                        line_overlaps_circle_q32(
                            area.start,
                            area.end,
                            shape.width_q32,
                            center,
                            radius,
                        )
                    })
                    && (crosses
                        || self.fight_actor_3d_pos(*candidate).is_none_or(|pos| {
                            self.blocking_shield_for_hit(actor_id, team, pos).is_none()
                        }))
            })
            .collect::<Vec<_>>();
        for target in &hits {
            if self.fight_actor_is_alive(*target) {
                self.direct_effect(actor_id, *target, 0, events)?;
            }
        }
        sweep.previous = Some(stretch);
        let mut counted = excluded;
        counted.extend(hits);
        sweep.count_struck(&counted);
        Ok(())
    }
}
