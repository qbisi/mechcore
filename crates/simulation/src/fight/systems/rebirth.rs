//! Delayed unit rebirth side-table (`RebirthSystem`): in-place revival and
//! follow-ally pilot revival without adding fields to [`Actor`].

use std::collections::{BTreeMap, BTreeSet};

use mechcore_document::random::GrRandom;
use mechcore_mcfr::{QVec3, RebirthAction, RebirthState, Visibility};

use crate::{
    Error, Result,
    fight::{
        ActorMap, FightActorRef, NATIVE_LOGIC_DELTA_Q32, Simulation,
        math::{
            fpoint_greater_or_equal, fpoint_greater_than, fpoint_less_or_equal,
            native_q32_magnitude_3d, q32_cos, q32_div, q32_mul, q32_sqrt,
        },
        systems::spawner::turn_about_vertical,
    },
    layout::CompiledLayout,
    modifier::{BoundRebirth, MAKE_SOURCE, RebirthFollow},
};

/// Formation slots per follow row behind a surviving ally.
const COLUMNS: i64 = 5;
/// Spacing between follow slots within a row and between rows (Q32.32 metres).
const ROOM_X_Q32: i64 = 12 << 32;
const ROOM_Z_Q32: i64 = 5 << 32;
/// Follow-slot capacity generated per followed ally.
const POINTS: i64 = 50;
/// Pilot oscillation and transfer constants in Q32.32.
const TIME_MAX_Q32: i64 = 3 << 32;
const TRANSFER_TIME_Q32: i64 = 0xC000_0000;
const FIRST_R_SUM_Q32: i64 = 0x6_4CCC_CCCC;
const FOLLOW_RANGE_Q32: i64 = 0x8000_0000;
/// `2 * pi` in Q32.32 radians.
const PI_TIMES_2_Q32: i64 = 0x6_487E_D511;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    None,
    Following,
    Standing,
    Rebirthing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flight {
    None,
    FollowByLerp,
    EnterTransfer,
    Transfering,
    FollowBySpeed,
}

#[derive(Debug, Clone)]
struct Pilot {
    source: RebirthFollow,
    target: Option<u64>,
    last_target: Option<u64>,
    flight: Flight,
    time_sum_q32: i64,
    transfer_sum_q32: i64,
    end: [i64; 3],
    r_sum_q32: i64,
    offset: [i64; 3],
}

#[derive(Debug, Clone)]
struct Task {
    unit: u64,
    time: i64,
    move_time: i64,
    cost: i64,
    rebirthing: i64,
    action: Action,
    position: [i64; 3],
    pilot: Option<Pilot>,
    rebirth_to: Option<u32>,
}

#[derive(Debug, Clone, Copy)]
struct Point {
    offset_x_q32: i64,
    offset_z_q32: i64,
    world: [i64; 3],
}

#[derive(Debug, Clone)]
struct Manager {
    target: u64,
    source: Option<RebirthFollow>,
    points: Vec<Point>,
    tasks: Vec<u64>,
}

/// Sparse side-table owning all rebirth configurations, pending tasks,
/// follow-slot managers, in-place rebirthing flags, and revival counts.
#[derive(Debug, Clone, Default)]
pub(in crate::fight) struct RebirthSystem {
    configs: BTreeMap<u64, BoundRebirth>,
    left: BTreeMap<u64, i64>,
    tasks: Vec<Task>,
    managers: Vec<Manager>,
    /// Units currently dead and awaiting in-place revival (holds their team standing).
    rebirthing_units: BTreeSet<u64>,
    /// Number of times each unit has revived (for snapshots and settlement scoring).
    rebirth_counts: BTreeMap<u64, u32>,
}

impl RebirthSystem {
    pub(in crate::fight) fn enter(actors: &ActorMap, layout: &CompiledLayout) -> Self {
        let mut system = Self::default();
        if layout.rebirths.is_empty() {
            return system;
        }
        for (&unit_id, actor) in actors {
            let key = (actor.placement.team, actor.placement.formation_index);
            if let Some(&reb) = layout.rebirths.get(&key) {
                system.configs.insert(unit_id, reb);
            }
        }
        system
    }

    pub(in crate::fight) fn register_unit(&mut self, unit_id: u64, rebirth: BoundRebirth) {
        self.configs.insert(unit_id, rebirth);
    }

    #[inline]
    pub(in crate::fight) fn is_rebirthing(&self, unit_id: u64) -> bool {
        !self.rebirthing_units.is_empty() && self.rebirthing_units.contains(&unit_id)
    }

    #[inline]
    pub(in crate::fight) fn rebirth_count(&self, unit_id: u64) -> u32 {
        if self.rebirth_counts.is_empty() {
            return 0;
        }
        self.rebirth_counts.get(&unit_id).copied().unwrap_or(0)
    }
}

impl Simulation {
    #[inline]
    pub(in crate::fight) fn is_rebirthing(&self, unit_id: u64) -> bool {
        self.rebirth.is_rebirthing(unit_id)
    }

    #[inline]
    pub(in crate::fight) fn unit_rebirth_count(&self, unit_id: u64) -> u32 {
        self.rebirth.rebirth_count(unit_id)
    }

    /// Starts rebirth tasks for newly dead eligible units and steps active tasks.
    pub(in crate::fight) fn step_rebirths(&mut self, dead: &[u64]) -> Result<()> {
        if self.rebirth.configs.is_empty() && self.rebirth.tasks.is_empty() {
            return Ok(());
        }
        for &unit in dead {
            self.start_rebirth(unit)?;
        }
        let mut index = 0;
        while index < self.rebirth.tasks.len() {
            let ready = self.ready_rebirth(index);
            let task = &mut self.rebirth.tasks[index];
            if ready {
                update_move_state(task);
                task.time += 1;
                if task.time < task.cost {
                    index += 1;
                    continue;
                }
            }
            let task = self.rebirth.tasks.remove(index);
            if ready {
                match &task.pilot {
                    None => self.rebirth_mech(&task, None)?,
                    Some(_) => {
                        if let Some(follow) = self.nearest_ally(&task) {
                            self.rebirth_mech(&task, Some(follow))?;
                        }
                    }
                }
            }
            if let Some(target) = task.pilot.as_ref().and_then(|pilot| pilot.target) {
                self.leave_follow(target, task.unit);
            }
            // Note: preserves exact index advancement after task removal.
            index += 1;
        }
        for index in 0..self.rebirth.managers.len() {
            self.update_follow_points(index)?;
        }
        Ok(())
    }

    fn start_rebirth(&mut self, unit: u64) -> Result<()> {
        let Some(&source) = self.rebirth.configs.get(&unit) else {
            return Ok(());
        };
        if !self.technology_dead_effect_held(unit, source.emp_immune) {
            return Ok(());
        }
        let actor = &self.actors[&unit];
        let rebirth_to =
            (actor.placement.team != actor.original_team).then_some(actor.placement.team);
        if rebirth_to.is_some() && self.is_summoned(unit) {
            return Err(Error::new(
                "a summon another side turned dies and is brought back, which is not supported",
            ));
        }
        let left = self.rebirth.left.entry(unit).or_insert(source.count);
        if *left < 1 {
            return Ok(());
        }
        *left -= 1;
        let fell = actor.recorded_position();
        self.manager(unit);
        let ticks = |seconds_q32: i64| q32_div(seconds_q32, NATIVE_LOGIC_DELTA_Q32) >> 32;
        let follows = source.follow.is_some();
        let mut task = Task {
            unit,
            time: 0,
            move_time: 0,
            cost: ticks(source.cost_seconds_q32),
            rebirthing: ticks(source.rebirthing_q32),
            action: if follows {
                Action::Following
            } else {
                Action::Standing
            },
            position: [fell.x, fell.y, fell.z],
            pilot: source.follow.map(|source| Pilot {
                source,
                target: None,
                last_target: None,
                flight: Flight::None,
                time_sum_q32: 0,
                transfer_sum_q32: 0,
                end: [0; 3],
                r_sum_q32: FIRST_R_SUM_Q32,
                offset: [0; 3],
            }),
            rebirth_to,
        };
        if follows {
            if let Some(ally) = self.nearest_ally(&task) {
                self.set_follow_target(&mut task, ally);
            }
        } else {
            self.rebirth.rebirthing_units.insert(unit);
        }
        self.rebirth.tasks.push(task);
        Ok(())
    }

    fn ready_rebirth(&mut self, index: usize) -> bool {
        let mut task = self.rebirth.tasks[index].clone();
        let Some(pilot) = &task.pilot else {
            return true;
        };
        let own_team = self.actors[&task.unit].placement.team;
        let team = task.rebirth_to.unwrap_or(own_team);
        let type_id = self.actors[&task.unit].rules.unit_type_id;
        let any_ally = self.actors.values().any(|actor| {
            actor.alive() && actor.placement.team == team && actor.rules.unit_type_id == type_id
        });
        let target = pilot.target;
        let mut ready = false;
        if any_ally {
            if target.is_some_and(|target| {
                let ally = &self.actors[&target];
                ally.alive() && ally.placement.team == own_team
            }) {
                return true;
            }
            if let Some(ally) = self.nearest_ally(&task) {
                self.set_follow_target(&mut task, ally);
                ready = true;
            }
        }
        if !ready {
            if let Some(target) = target {
                self.leave_follow(target, task.unit);
            }
            task.pilot
                .as_mut()
                .expect("a pilot was matched above")
                .target = None;
        }
        self.rebirth.tasks[index] = task;
        ready
    }

    fn nearest_ally(&self, task: &Task) -> Option<u64> {
        let dead = &self.actors[&task.unit];
        let team = task.rebirth_to.unwrap_or(dead.placement.team);
        let type_id = dead.rules.unit_type_id;
        let origin = task
            .pilot
            .as_ref()
            .and_then(|pilot| pilot.target)
            .map_or_else(
                || dead.recorded_position(),
                |target| self.actors[&target].recorded_position(),
            );
        let mut candidates = self
            .units_in_update_order()
            .into_iter()
            .filter(|id| {
                let actor = &self.actors[id];
                actor.alive() && actor.placement.team == team
            })
            .collect::<Vec<_>>();
        candidates.reverse();
        let mut found = candidates
            .into_iter()
            .filter(|&id| id != task.unit && self.actors[&id].rules.unit_type_id == type_id)
            .map(|id| {
                let at = self.actors[&id].recorded_position();
                (
                    id,
                    distance([origin.x, origin.y, origin.z], [at.x, at.y, at.z]),
                )
            })
            .collect::<Vec<_>>();
        list_sort(&mut found, |left, right| {
            if fpoint_greater_than(left.1.saturating_sub(right.1), 0) {
                1
            } else {
                -1
            }
        });
        found.first().map(|&(id, _)| id)
    }

    fn set_follow_target(&mut self, task: &mut Task, ally: u64) {
        let pilot = task.pilot.as_mut().expect("only a pilot follows");
        if pilot.target == Some(ally) {
            return;
        }
        if let Some(old) = pilot.target {
            self.leave_follow(old, task.unit);
        }
        let manager = self.manager(ally);
        if !manager.tasks.contains(&task.unit) {
            manager.tasks.push(task.unit);
        }
        task.pilot.as_mut().expect("only a pilot follows").target = Some(ally);
    }

    fn manager(&mut self, target: u64) -> &mut Manager {
        if let Some(index) = self
            .rebirth
            .managers
            .iter()
            .position(|manager| manager.target == target)
        {
            return &mut self.rebirth.managers[index];
        }
        let source = self
            .rebirth
            .configs
            .get(&target)
            .and_then(|source| source.follow);
        self.rebirth.managers.push(Manager {
            target,
            source,
            points: nearest_points(source.as_ref()),
            tasks: Vec::new(),
        });
        self.rebirth
            .managers
            .last_mut()
            .expect("a manager was just added")
    }

    fn leave_follow(&mut self, target: u64, unit: u64) {
        if let Some(manager) = self
            .rebirth
            .managers
            .iter_mut()
            .find(|manager| manager.target == target)
        {
            manager.tasks.retain(|&held| held != unit);
        }
    }

    fn update_follow_points(&mut self, index: usize) -> Result<()> {
        ensure_follow_points(&mut self.rebirth.managers[index]);
        let target = self.rebirth.managers[index].target;
        let ally = &self.actors[&target];
        let at = ally.recorded_position();
        let rotation = ally.body_rotation_q32;
        let one = 1_i64 << 32;
        let forward = turn_about_vertical(rotation, one, 0, one);
        let right = turn_about_vertical(rotation, one, one, 0);
        for point in &mut self.rebirth.managers[index].points {
            let offset_x =
                q32_mul(forward.0, point.offset_z_q32) + q32_mul(right.0, point.offset_x_q32);
            let offset_z =
                q32_mul(forward.1, point.offset_z_q32) + q32_mul(right.1, point.offset_x_q32);
            point.world = [at.x + offset_x, at.y, at.z + offset_z];
        }
        let units = self.rebirth.managers[index].tasks.clone();
        for (slot, unit) in units.into_iter().enumerate() {
            let point = self.rebirth.managers[index].points[slot];
            let Some(task_index) = self.rebirth.tasks.iter().position(|task| task.unit == unit)
            else {
                continue;
            };
            if self.rebirth.tasks[task_index].action == Action::Rebirthing {
                continue;
            }
            self.do_move_survival(task_index, point.world, target)?;
        }
        Ok(())
    }

    fn do_move_survival(&mut self, index: usize, end: [i64; 3], target: u64) -> Result<()> {
        let team = self.actors[&self.rebirth.tasks[index].unit].original_team;
        let mut task = self.rebirth.tasks[index].clone();
        let distance_to_end = distance(end, task.position);
        let pilot = task.pilot.as_mut().expect("only a pilot follows");
        let source = pilot.source;
        if pilot.last_target == Some(target) {
            if matches!(pilot.flight, Flight::FollowBySpeed | Flight::FollowByLerp) {
                make_random_offset(pilot, self.side_random(team)?);
                pilot.time_sum_q32 = pilot.time_sum_q32.saturating_add(NATIVE_LOGIC_DELTA_Q32);
                let goal = add(end, pilot.offset);
                task.position = if pilot.flight == Flight::FollowBySpeed {
                    move_towards(
                        task.position,
                        goal,
                        q32_mul(source.transfer_speed_q32, NATIVE_LOGIC_DELTA_Q32),
                    )
                } else {
                    lerp(task.position, goal, source.follow_rate_q32)
                };
                if pilot.flight == Flight::FollowBySpeed
                    && fpoint_less_or_equal(distance(goal, task.position), FOLLOW_RANGE_Q32)
                {
                    pilot.flight = Flight::FollowByLerp;
                }
                if fpoint_greater_or_equal(pilot.time_sum_q32, TIME_MAX_Q32) {
                    pilot.time_sum_q32 = 0;
                }
            }
        } else {
            pilot.flight = if fpoint_greater_or_equal(distance_to_end, source.transfer_distance_q32)
            {
                Flight::EnterTransfer
            } else {
                Flight::FollowBySpeed
            };
            let random = self.side_random(team)?;
            let draws = [
                random.next_between_inclusive(-1, 0),
                random.next_between_inclusive(-1, 0),
                random.next_between_inclusive(-1, 0),
            ];
            for axis in 0..3 {
                pilot.end[axis] = end[axis].saturating_add(q32_mul(
                    source.start_offset_q32[axis],
                    i64::from(draws[axis]) << 32,
                ));
            }
        }
        match pilot.flight {
            Flight::EnterTransfer => {
                pilot.transfer_sum_q32 = 0;
                pilot.flight = Flight::Transfering;
            }
            Flight::Transfering => {
                pilot.transfer_sum_q32 = pilot
                    .transfer_sum_q32
                    .saturating_add(NATIVE_LOGIC_DELTA_Q32);
                if fpoint_greater_or_equal(pilot.transfer_sum_q32, TRANSFER_TIME_Q32) {
                    pilot.flight = Flight::FollowByLerp;
                    task.position = pilot.end;
                }
            }
            Flight::None | Flight::FollowByLerp | Flight::FollowBySpeed => {}
        }
        pilot.last_target = Some(target);
        self.rebirth.tasks[index] = task;
        Ok(())
    }

    fn rebirth_mech(&mut self, task: &Task, follow: Option<u64>) -> Result<()> {
        let unit_id = task.unit;
        if let Some(team) = task.rebirth_to {
            self.actor_change_team(unit_id, team);
            self.returned_dead.remove(&unit_id);
            self.actors
                .get_mut(&unit_id)
                .expect("actor identity is stable")
                .placement
                .formation_id = 0;
        }
        let facing = follow.map(|ally| self.actors[&ally].body_rotation_q32);
        let saved = self.spawner.cleared_summon_effects.remove(&unit_id);
        {
            let actor = self
                .actors
                .get_mut(&unit_id)
                .expect("actor identity is stable");
            if let Some(facing) = facing {
                actor.set_position(task.position[0], task.position[2]);
                actor.face(facing);
            }
            if let Some(saved_effects) = saved {
                for &(channel, entry) in &saved_effects.corrections {
                    if entry.source != MAKE_SOURCE {
                        actor.stats.overlays.channel(channel).write(entry);
                    }
                }
                actor.placement.corrections = saved_effects.corrections;
                actor.stats.refresh(&actor.rules)?;
                if !saved_effects.emp_tech_sources.is_empty() {
                    self.buffs
                        .emp_tech_sources
                        .insert(unit_id, saved_effects.emp_tech_sources);
                }
            }
            actor.life = actor.stats.max_life();
            actor.visibility = Visibility::Normal;
            actor.reset_movement_ability_on_death();
            actor.rvo_max_speed_q32 = actor.stats.move_speed_q32();
            actor.motion.next_max_speed_q32 = 0;
        }
        self.rebirth.rebirthing_units.remove(&unit_id);
        *self.rebirth.rebirth_counts.entry(unit_id).or_default() += 1;
        self.rvo.new_agents.insert(unit_id);

        self.draw_owner_first_intervals(FightActorRef::Unit(unit_id))?;
        self.actors
            .get_mut(&unit_id)
            .expect("actor identity is stable")
            .skills
            .ready_attack_clocks(self.step_now);

        self.joins_side_last(unit_id);
        if task.rebirth_to.is_some() {
            let team = self.actors[&unit_id].placement.team;
            let unit = FightActorRef::Unit(unit_id);
            for trees in [&mut self.target_quadtrees, &mut self.mech_quadtrees] {
                if let Some(tree) = trees.get_mut(&team) {
                    tree.remove(unit);
                }
            }
        }
        self.plant(unit_id);
        self.reactivate_reborn_unit(unit_id)?;
        Ok(())
    }

    /// Re-activates side-table combat effects for a revived unit.
    pub(in crate::fight) fn reactivate_reborn_unit(&mut self, unit_id: u64) -> Result<()> {
        self.spawner.dead_effects_active.insert(unit_id);
        self.switch_movement_event_productions(unit_id, false);
        self.on_damage_rules_unit_reborn(unit_id);
        self.on_interceptor_unit_reborn(unit_id);
        self.on_squad_link_arrived(unit_id)?;
        self.on_shield_unit_arrived(unit_id);
        self.on_buff_sources_unit_reborn(unit_id);
        self.on_behaviors_unit_reborn(unit_id)?;
        Ok(())
    }

    /// Whether any unit of `team` is dead and awaiting in-place rebirth.
    pub(in crate::fight) fn rebirthing_on(&self, team: u32) -> bool {
        self.rebirth.tasks.iter().any(|task| {
            self.rebirth.is_rebirthing(task.unit) && self.actors[&task.unit].placement.team == team
        })
    }

    /// Projects all active rebirth tasks into MCFR [`RebirthState`] snapshots.
    pub(in crate::fight) fn rebirth_states(&self) -> Vec<RebirthState> {
        if self.rebirth.tasks.is_empty() {
            return Vec::new();
        }
        let mut states: Vec<RebirthState> = self
            .rebirth
            .tasks
            .iter()
            .map(|task| RebirthState {
                unit_id: task.unit,
                team_id: task
                    .rebirth_to
                    .unwrap_or(self.actors[&task.unit].placement.team),
                action: match task.action {
                    Action::Standing => RebirthAction::Standing,
                    Action::Following => RebirthAction::Following,
                    Action::Rebirthing => RebirthAction::Rebirthing,
                    Action::None => unreachable!("inactive rebirth task at a tick boundary"),
                },
                duration: i32::try_from(task.cost).expect("rebirth cost fits i32"),
                elapsed: i32::try_from(task.time).expect("rebirth elapsed fits i32"),
                follow_target: task.pilot.as_ref().and_then(|pilot| pilot.target),
                position: QVec3 {
                    x: task.position[0],
                    y: task.position[1],
                    z: task.position[2],
                },
            })
            .collect();
        states.sort_by_key(|state| state.unit_id);
        states
    }

    /// Clears all pending rebirth tasks and follow managers at fight end.
    pub(in crate::fight) fn end_rebirths_as_the_fight_ends(&mut self) {
        self.rebirth.tasks.clear();
        self.rebirth.managers.clear();
        self.rebirth.rebirthing_units.clear();
    }
}

fn update_move_state(task: &mut Task) {
    if task.action == Action::None {
        return;
    }
    task.move_time += 1;
    task.action = if task.move_time >= task.cost {
        Action::None
    } else if task.rebirthing < task.cost - task.move_time {
        if task.pilot.is_some() {
            Action::Following
        } else {
            Action::Standing
        }
    } else {
        Action::Rebirthing
    };
}

fn ensure_follow_points(manager: &mut Manager) {
    let needed = manager.tasks.len();
    if needed <= manager.points.len() {
        return;
    }
    let source = manager.source.as_ref();
    let interval_x = source.map_or(0, |source| source.interval_x_q32);
    let interval_z = source.map_or(0, |source| source.interval_z_q32);
    let from_center = source.map_or(0, |source| source.interval_from_center_z_q32);
    let step_x = ROOM_X_Q32 + interval_x;
    let step_z = ROOM_Z_Q32 + interval_z;
    let center_x = 2 * ROOM_X_Q32 + 2 * interval_x;
    for index in manager.points.len()..needed {
        let index = i64::try_from(index).unwrap_or(i64::MAX);
        let (row, column) = (index / COLUMNS, index % COLUMNS);
        manager.points.push(Point {
            offset_x_q32: column * step_x - center_x,
            offset_z_q32: -row * step_z - from_center,
            world: [0; 3],
        });
    }
}

fn nearest_points(source: Option<&RebirthFollow>) -> Vec<Point> {
    let interval_x = source.map_or(0, |source| source.interval_x_q32);
    let interval_z = source.map_or(0, |source| source.interval_z_q32);
    let from_center = source.map_or(0, |source| source.interval_from_center_z_q32);
    let step_x = ROOM_X_Q32 + interval_x;
    let step_z = ROOM_Z_Q32 + interval_z;
    let center_x = 2 * ROOM_X_Q32 + 2 * interval_x;
    let mut points = (0..POINTS)
        .map(|index| {
            let (row, column) = (index / COLUMNS, index % COLUMNS);
            Point {
                offset_x_q32: column * step_x - center_x,
                offset_z_q32: -row * step_z - from_center,
                world: [0; 3],
            }
        })
        .collect::<Vec<_>>();
    let length = |point: &Point| distance([point.offset_x_q32, 0, point.offset_z_q32], [0; 3]);
    list_sort(&mut points, |left, right| {
        if fpoint_greater_than(length(left).saturating_sub(length(right)), 0) {
            1
        } else {
            -1
        }
    });
    points
}

fn make_random_offset(pilot: &mut Pilot, random: &mut GrRandom) {
    pilot.r_sum_q32 = pilot.r_sum_q32.saturating_add(pilot.source.per_r_q32);
    let swing = q32_cos(pilot.r_sum_q32);
    let range = pilot
        .source
        .random_offset_q32
        .map(|axis| q32_mul(swing, axis));
    if fpoint_greater_or_equal(pilot.r_sum_q32, PI_TIMES_2_Q32) {
        pilot.r_sum_q32 = pilot.r_sum_q32.saturating_sub(PI_TIMES_2_Q32);
        for (axis, range) in range.into_iter().enumerate() {
            let draw = random.next_between_inclusive(-1, 0);
            pilot.offset[axis] = q32_mul(range, i64::from(draw) << 32);
        }
    }
}

fn add(left: [i64; 3], right: [i64; 3]) -> [i64; 3] {
    [0, 1, 2].map(|axis| left[axis].saturating_add(right[axis]))
}

fn distance(left: [i64; 3], right: [i64; 3]) -> i64 {
    native_q32_magnitude_3d(
        left[0].saturating_sub(right[0]),
        left[1].saturating_sub(right[1]),
        left[2].saturating_sub(right[2]),
    )
}

fn lerp(start: [i64; 3], end: [i64; 3], amount_q32: i64) -> [i64; 3] {
    let amount = amount_q32.clamp(0, 1 << 32);
    let rest = (1_i64 << 32) - amount;
    [0, 1, 2].map(|axis| q32_mul(start[axis], rest).saturating_add(q32_mul(end[axis], amount)))
}

fn move_towards(current: [i64; 3], target: [i64; 3], maximum_q32: i64) -> [i64; 3] {
    let delta = [0, 1, 2].map(|axis| target[axis].saturating_sub(current[axis]));
    let square = delta
        .iter()
        .fold(0_i64, |sum, &axis| sum.saturating_add(q32_mul(axis, axis)));
    if square.abs() <= 43
        || (maximum_q32 >= 0 && fpoint_less_or_equal(square, q32_mul(maximum_q32, maximum_q32)))
    {
        return target;
    }
    let scale = q32_div(maximum_q32, q32_sqrt(square));
    [0, 1, 2].map(|axis| current[axis].saturating_add(q32_mul(delta[axis], scale)))
}

fn list_sort<T: Copy>(items: &mut [T], compare: impl Fn(&T, &T) -> i32) {
    if items.len() < 2 {
        return;
    }
    let depth = 2 * floor_log2(items.len());
    intro_sort(items, 0, items.len() - 1, depth, &compare);
}

fn floor_log2(mut value: usize) -> usize {
    let mut result = 0;
    while value >= 1 {
        result += 1;
        value /= 2;
    }
    result
}

fn intro_sort<T: Copy>(
    items: &mut [T],
    low: usize,
    mut high: usize,
    mut depth: usize,
    compare: &impl Fn(&T, &T) -> i32,
) {
    while high > low {
        let size = high - low + 1;
        if size <= 16 {
            match size {
                1 => {}
                2 => swap_if_greater(items, compare, low, high),
                3 => {
                    swap_if_greater(items, compare, low, high - 1);
                    swap_if_greater(items, compare, low, high);
                    swap_if_greater(items, compare, high - 1, high);
                }
                _ => insertion_sort(items, low, high, compare),
            }
            return;
        }
        if depth == 0 {
            heap_sort(items, low, high, compare);
            return;
        }
        depth -= 1;
        let pivot = pick_pivot_and_partition(items, low, high, compare);
        intro_sort(items, pivot + 1, high, depth, compare);
        if pivot == 0 {
            return;
        }
        high = pivot - 1;
    }
}

fn swap_if_greater<T: Copy>(
    items: &mut [T],
    compare: &impl Fn(&T, &T) -> i32,
    left: usize,
    right: usize,
) {
    if left != right && compare(&items[left], &items[right]) > 0 {
        items.swap(left, right);
    }
}

fn pick_pivot_and_partition<T: Copy>(
    items: &mut [T],
    low: usize,
    high: usize,
    compare: &impl Fn(&T, &T) -> i32,
) -> usize {
    let middle = low + (high - low) / 2;
    swap_if_greater(items, compare, low, middle);
    swap_if_greater(items, compare, low, high);
    swap_if_greater(items, compare, middle, high);
    let pivot = items[middle];
    items.swap(middle, high - 1);
    let (mut left, mut right) = (low, high - 1);
    while left < right {
        left += 1;
        while left < high - 1 && compare(&items[left], &pivot) < 0 {
            left += 1;
        }
        right -= 1;
        while right > low && compare(&pivot, &items[right]) < 0 {
            right -= 1;
        }
        if left >= right {
            break;
        }
        items.swap(left, right);
    }
    if left != high - 1 {
        items.swap(left, high - 1);
    }
    left
}

fn insertion_sort<T: Copy>(
    items: &mut [T],
    low: usize,
    high: usize,
    compare: &impl Fn(&T, &T) -> i32,
) {
    for index in low..high {
        let mut at = index;
        let item = items[index + 1];
        loop {
            if compare(&item, &items[at]) >= 0 {
                items[at + 1] = item;
                break;
            }
            items[at + 1] = items[at];
            if at == low {
                items[at] = item;
                break;
            }
            at -= 1;
        }
    }
}

fn heap_sort<T: Copy>(items: &mut [T], low: usize, high: usize, compare: &impl Fn(&T, &T) -> i32) {
    let count = high - low + 1;
    for index in (1..=count / 2).rev() {
        down_heap(items, index, count, low, compare);
    }
    for index in (2..=count).rev() {
        items.swap(low, low + index - 1);
        down_heap(items, 1, index - 1, low, compare);
    }
}

fn down_heap<T: Copy>(
    items: &mut [T],
    mut index: usize,
    count: usize,
    low: usize,
    compare: &impl Fn(&T, &T) -> i32,
) {
    let item = items[low + index - 1];
    while index <= count / 2 {
        let mut child = 2 * index;
        if child < count && compare(&items[low + child - 1], &items[low + child]) < 0 {
            child += 1;
        }
        if compare(&item, &items[low + child - 1]) >= 0 {
            break;
        }
        items[low + index - 1] = items[low + child - 1];
        index = child;
    }
    items[low + index - 1] = item;
}

#[cfg(test)]
mod tests {
    use std::{
        path::Path,
        sync::{Arc, OnceLock},
    };

    use mechcore_modpack::ModPack;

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
    fn in_place_rebirth_holds_battle_revives_once_and_respects_emp() {
        let mut pack = reference_pack().clone();
        let rules = Arc::make_mut(&mut pack.rules);
        rules
            .units
            .get_mut("guardian")
            .unwrap()
            .technologies
            .insert(
                "self_rebirth".to_owned(),
                serde_json::from_str(
                    r#"{
                        "supply": 100,
                        "effects": [{
                            "type": "rebirth",
                            "unit": "guardian",
                            "unit_count": 1,
                            "count": 1,
                            "cost_time": 1.0,
                            "rebirthing_time": 0.5
                        }]
                    }"#,
                )
                .unwrap(),
            );
        let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [self_rebirth]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -150}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -150}}]
";
        let mut sim = build_sim(&catalog, yaml);
        let blue_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        // Kill blue guardian directly and step rebirth timer to completion.
        let max_life = sim.actors[&blue_id].stats.max_life();
        sim.actors.get_mut(&blue_id).unwrap().life = 0;
        sim.step_rebirths(&[blue_id]).unwrap();
        assert!(
            sim.is_rebirthing(blue_id),
            "dead unit awaiting in-place rebirth must hold team standing"
        );
        for _ in 0..25 {
            sim.step_rebirths(&[]).unwrap();
            if sim.actors[&blue_id].alive() {
                break;
            }
        }
        assert!(sim.actors[&blue_id].alive());
        assert!(!sim.is_rebirthing(blue_id));
        assert_eq!(sim.actors[&blue_id].life, max_life);
        assert_eq!(sim.unit_rebirth_count(blue_id), 1);

        // Second death exceeds count=1 and does not start another rebirth.
        sim.actors.get_mut(&blue_id).unwrap().life = 0;
        sim.step_rebirths(&[blue_id]).unwrap();
        assert!(!sim.is_rebirthing(blue_id));

        // EMP suppresses rebirth on death when !emp_immune.
        let mut emp_pack = pack.clone();
        Arc::make_mut(&mut emp_pack.rules)
            .units
            .get_mut("guardian")
            .unwrap()
            .technologies
            .insert(
                "emp_aura".to_owned(),
                serde_json::from_str(
                    r#"{
                        "supply": 100,
                        "effects": [{
                            "type": "buff_trigger",
                            "trigger": "on_battle_start",
                            "target": "self",
                            "buff": {
                                "slug": "test_emp_lock",
                                "duration": 10,
                                "debuff": true,
                                "disable_technology": true
                            }
                        }]
                    }"#,
                )
                .unwrap(),
            );
        let emp_catalog = SimulationCatalog::from_pack(&emp_pack).expect("emp pack compiles");
        let emp_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [self_rebirth, emp_aura]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -150}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -150}}]
";
        let mut sim_emp = build_sim(&emp_catalog, emp_yaml);
        let blue_id_emp = sim_emp
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        sim_emp.step(0).unwrap();
        assert!(sim_emp.is_tech_disabled(blue_id_emp));
        sim_emp.actors.get_mut(&blue_id_emp).unwrap().life = 0;
        sim_emp.step_rebirths(&[blue_id_emp]).unwrap();
        assert!(!sim_emp.is_rebirthing(blue_id_emp));
    }

    #[test]
    fn follow_ally_rebirth_tracks_living_same_type_ally_and_aborts_when_alone() {
        let mut pack = reference_pack().clone();
        let rules = Arc::make_mut(&mut pack.rules);
        rules
            .units
            .get_mut("guardian")
            .unwrap()
            .technologies
            .insert(
                "pilot_rebirth".to_owned(),
                serde_json::from_str(
                    r#"{
                        "supply": 100,
                        "effects": [{
                            "type": "rebirth",
                            "unit": "guardian",
                            "unit_count": 1,
                            "count": 1,
                            "cost_time": 1.0,
                            "rebirthing_time": 0.5,
                            "follow": {
                                "interval_x": 5,
                                "interval_z": 5,
                                "interval_from_center_z": 10,
                                "random_offset_range": [5, 5, 5],
                                "follow_start_offset_range": [5, 5, 5],
                                "transfer_distance_min": 50,
                                "speed_in_transfer": 40,
                                "per_r": 0.04,
                                "follow_rate": 0.04,
                                "follow_rotate_rate": 0.1
                            }
                        }]
                    }"#,
                )
                .unwrap(),
            );
        let catalog = SimulationCatalog::from_pack(&pack).expect("pack compiles");

        // With a surviving same-type ally, pilot follows and revives.
        let pair_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [pilot_rebirth]}
  units:
    - {name: guardian, index: 0, position: {x: -30, y: -150}}
    - {name: guardian, index: 1, position: {x: 30, y: -150}}
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -150}}]
";
        let mut sim = build_sim(&catalog, pair_yaml);
        let dead_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0 && a.placement.formation_index == 0)
            .unwrap()
            .placement
            .unit_id;
        sim.actors.get_mut(&dead_id).unwrap().life = 0;
        sim.step_rebirths(&[dead_id]).unwrap();
        assert!(
            !sim.is_rebirthing(dead_id),
            "pilot rebirth does not hold team standing on its own"
        );
        assert_eq!(sim.rebirth_states().len(), 1);
        for _ in 0..25 {
            sim.step_rebirths(&[]).unwrap();
            if sim.actors[&dead_id].alive() {
                break;
            }
        }
        assert!(sim.actors[&dead_id].alive());
        assert_eq!(sim.unit_rebirth_count(dead_id), 1);

        // Alone with no living same-type ally, pilot task aborts without reviving.
        let solo_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [pilot_rebirth]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -150}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -150}}]
";
        let mut solo = build_sim(&catalog, solo_yaml);
        let solo_id = solo
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        solo.actors.get_mut(&solo_id).unwrap().life = 0;
        solo.step_rebirths(&[solo_id]).unwrap();
        assert!(!solo.actors[&solo_id].alive());
        assert_eq!(solo.rebirth_states(), [] as [super::RebirthState; 0]);
    }

    #[test]
    fn review_7b_rebirth_regressions_equal_distance_sort_51_pilots_and_short_cost_time() {
        // P1 #2: Partition sort with >16 equal-distance elements must stay in bounds.
        let mut equidistant: Vec<(u64, i64)> = (1..=24).map(|id| (id, 100 << 32)).collect();
        super::list_sort(&mut equidistant, |left, right| {
            if super::fpoint_greater_than(left.1.saturating_sub(right.1), 0) {
                1
            } else {
                -1
            }
        });
        assert_eq!(equidistant.len(), 24);

        // P1 #3: More than 50 follow-ally pilots targeting one ally extend follow points without panicking.
        let mut manager = super::Manager {
            target: 1,
            source: None,
            points: super::nearest_points(None),
            tasks: (2..=56).collect(),
        };
        assert_eq!(manager.points.len(), 50);
        super::ensure_follow_points(&mut manager);
        assert_eq!(manager.points.len(), 55);

        // P2 #6: Rebirth cost_time < 2 logic ticks fails closed so a unit cannot revive before death cleanup.
        let mut pack = reference_pack().clone();
        Arc::make_mut(&mut pack.rules)
            .units
            .get_mut("guardian")
            .unwrap()
            .technologies
            .insert(
                "instant_rebirth".to_owned(),
                serde_json::from_str(
                    r#"{
                        "supply": 100,
                        "effects": [{
                            "type": "rebirth",
                            "unit": "guardian",
                            "unit_count": 1,
                            "count": 1,
                            "cost_time": 0.05,
                            "rebirthing_time": 0.0
                        }]
                    }"#,
                )
                .unwrap(),
            );
        let bad_catalog = SimulationCatalog::from_pack(&pack).expect("catalog builds with refusal");
        let bad_yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs: {guardian: [instant_rebirth]}
  units: [{name: guardian, index: 0, position: {x: 0, y: -150}}]
red:
  units: [{name: guardian, index: 0, position: {x: 0, y: -150}}]
";
        let err = prepare(
            bad_catalog.document.parse_layout_yaml(bad_yaml).unwrap(),
            &bad_catalog,
        )
        .expect_err("sub-2-tick rebirth must fail closed")
        .to_string();
        assert!(err.contains("at least 2 logic ticks"), "{err}");
    }
}
