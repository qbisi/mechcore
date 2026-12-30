//! Ten-stage deterministic tick pipeline (`Simulation::step`), tick event
//! ordering, fight-ending drain logic, and battle settlement.

use super::*;

impl Simulation {
    /// Resets attack intervals to their un-staggered composed values once no
    /// opposing living units remain.
    ///
    /// When `every_unit` is false, resets only skills still holding a lock;
    /// when `every_unit` is true (on the battle's final tick), resets every
    /// unit's skills.
    pub(in crate::fight) fn settle_intervals(&mut self, every_unit: bool, step: u64) {
        let alive_teams = self
            .actors
            .values()
            .filter(|actor| actor.alive() || self.is_rebirthing(actor.placement.unit_id))
            .map(|actor| actor.placement.team)
            .collect::<BTreeSet<_>>();
        let mut settled = self
            .actors
            .values()
            .filter(|actor| {
                actor.alive()
                    && (every_unit
                        || (actor.skills_active
                            && !self.is_travelling(actor.placement.unit_id)
                            && !actor.movement_defers_fight_end_drain()))
                    && alive_teams
                        .iter()
                        .all(|&other| other == actor.placement.team)
            })
            .map(|actor| {
                (
                    FightActorRef::Unit(actor.placement.unit_id),
                    seconds_q32_to_steps(actor.stats.attack_interval_q32()),
                )
            })
            .collect::<Vec<_>>();
        if alive_teams.len() < 2 {
            settled.extend(self.constructions.active.keys().filter_map(|&id| {
                let owner = FightActorRef::Building(id);
                self.fight_actor_is_alive(owner).then(|| {
                    let interval = self.attacker(owner).unwrap().attack_interval_q32;
                    (owner, seconds_q32_to_steps(interval))
                })
            }));
        }
        let refresh = |skill: &mut Skill, interval: u64| {
            let anchor = i64::try_from(step).unwrap_or(i64::MAX)
                - i64::try_from(interval).unwrap_or(i64::MAX);
            let held = skill.lock_target.is_some();
            if every_unit || held {
                skill.current_attack_interval = interval;
                skill.attack_time_anchor = anchor;
                skill.attack_time_step = i64::try_from(step).unwrap_or(i64::MAX);
                skill.next_attack_step = step;
            }
            for sibling in skill.siblings_mut() {
                if every_unit || sibling.lock_target.is_some() {
                    sibling.current_attack_interval = interval;
                    sibling.attack_time_anchor = anchor;
                    sibling.attack_time_step = i64::try_from(step).unwrap_or(i64::MAX);
                    sibling.next_attack_step = step;
                }
            }
        };
        for (owner, main) in settled {
            refresh(self.skill_mut(SkillRef::main(owner)), main);
            if let FightActorRef::Unit(unit_id) = owner
                && let Some(extras) = self.extra_skills.get(&unit_id)
            {
                let actor = &self.actors[&unit_id];
                let extra_intervals: Vec<u64> = extras
                    .iter()
                    .map(|extra| {
                        let own = (extra.policy.modifiers.group
                            != mechcore_modpack::skills::ModifierGroup::Main)
                            .then_some(extra.skill_corrections.as_slice());
                        let interval_q32 = actor
                            .stats
                            .interval_of(extra.attack.interval_time_units(), own)
                            .unwrap_or_else(|_| {
                                crate::data::attack_interval_property(time_units_to_seconds_q32(
                                    extra.attack.interval_time_units(),
                                ))
                            });
                        seconds_q32_to_steps(interval_q32)
                    })
                    .collect();
                for (extra_idx, interval) in extra_intervals.into_iter().enumerate() {
                    refresh(self.skill_mut(SkillRef::extra(owner, extra_idx)), interval);
                }
            }
        }
    }

    /// Resets every surviving unit's interval on the fight's final tick before
    /// its snapshot is written.
    fn settle_intervals_if_finishing(&mut self) {
        if self.ready_to_finish() {
            self.settle_intervals(true, self.step_now);
        }
    }

    #[allow(clippy::too_many_lines)]
    pub(in crate::fight) fn step(&mut self, step: u64) -> Result<TransitionEvents> {
        if self.core_step_finished() {
            // Once core combat finishes, pause attack clocks on active,
            // non-travelling, non-burrowed units (burrowed units holding fire
            // continue updating their main skill until final exit).
            let super_deployment = &self.super_deployment;
            for actor in self.actors.values_mut() {
                if actor.skills_active
                    && !super_deployment.is_travelling(actor.placement.unit_id)
                    && !actor.movement_defers_fight_end_drain()
                {
                    actor.skills.hold_attack_clocks();
                }
            }
        }
        self.settle_intervals(false, step);
        let publish_late_building_events = self.ending.late_building_events_pending;
        self.ending.late_building_events_pending = false;
        if self.ending.terminal_drain_pending {
            self.ending.terminal_drain_pending = false;
        }
        self.has_stepped = true;
        self.step_now = step;
        let fight_was_finished = self.naturally_finished();
        let winner_was_decided = self.winner().is_some();
        let core_step_was_finished = self.core_step_finished();
        self.ending.stop_step = core_step_was_finished.then_some(step);
        self.refresh_target_query_snapshot();
        let mut events = Vec::new();
        let mut torn_down = Vec::new();
        if publish_late_building_events {
            // Emit destruction events for buildings torn down on team defeat
            // on the preceding tick.
            for building_id in std::mem::take(&mut self.ending.torn_down_buildings) {
                let position = self
                    .buildings
                    .iter()
                    .find(|building| building.building_id == building_id)
                    .map(|building| building.position)
                    .ok_or_else(|| Error::new("a torn-down building is absent"))?;
                torn_down.push(event(
                    Some(ObjectRef::new(ObjectKind::Building, building_id)),
                    None,
                    None,
                    None,
                    EventPayload::BuildingDestroyed {
                        position,
                        reason: mechcore_frame::BuildingDestroyedReason::TeamDefeated,
                    },
                ));
            }
        }
        // Step registered timers before any combat module in registration order.
        self.update_timers(step, &mut events)?;
        self.refresh_opponent_actor_lists();
        // Capture tick-start target-quadtree snapshots for prepared searches.
        let target_search_order = self.target_search_order();
        self.prepared_team_change_epoch = self.team_change_epoch;
        self.prepared_target_quadtrees
            .retain(|team, _| self.target_quadtrees.contains_key(team));
        for (&team, tree) in &self.target_quadtrees {
            self.prepared_target_quadtrees
                .entry(team)
                .and_modify(|prepared| prepared.copy_for_query_from(tree))
                .or_insert_with(|| {
                    let mut prepared = TargetActorQuadtree::with_max_depth(tree.max_depth());
                    prepared.copy_for_query_from(tree);
                    prepared
                });
        }
        // Pre-core subsystems in deterministic tick order:
        self.step_pre_step_behaviors()?;
        self.step_periodic_buff_sources(&mut events)?;
        self.step_powers(step, &mut events)?;
        self.step_missiles(&mut events)?;
        self.update_translations(step, &mut events)?;
        self.update_shield_recovery(step);
        self.update_squad_links()?;
        self.step_terrains(&mut events)?;
        #[cfg(feature = "parallel")]
        self.precompute_prepared_searches(&target_search_order);
        // Count every side that deployed units even if every unit was converted,
        // so its towers tear down when wiped out.
        let team_ids = self
            .actors
            .values()
            .flat_map(|actor| [actor.placement.team, actor.original_team])
            .collect::<BTreeSet<_>>();
        let mut team_alive_counts = BTreeMap::new();
        let mut inactive_skill_managers = BTreeSet::new();
        let mut completed_commands = BTreeSet::new();
        for team_id in team_ids {
            team_alive_counts.insert(
                team_id,
                self.actors
                    .values()
                    .filter(|actor| actor.placement.team == team_id && actor.alive())
                    .count(),
            );
            let actor_ids = self
                .units_in_update_order()
                .into_iter()
                .filter(|actor_id| self.actors[actor_id].placement.team == team_id)
                .collect::<Vec<_>>();
            for actor_id in actor_ids {
                if self.is_travelling(actor_id) {
                    // A travelling unit updates no skill or motion until arrival.
                    self.actors
                        .get_mut(&actor_id)
                        .expect("actor identity is stable")
                        .skills
                        .hold_attack_clocks();
                    continue;
                }
                self.actors
                    .get_mut(&actor_id)
                    .expect("actor identity is stable")
                    .searched_attack = true;
                if !self.actors[&actor_id].skills_active {
                    inactive_skill_managers.insert(actor_id);
                }
                let buffs_due = self.step_actor_before_buffs(
                    actor_id,
                    step,
                    &target_search_order,
                    &mut events,
                )?;
                self.step_post_move_behaviors(actor_id)?;
                self.step_actor_rvo_position(actor_id);
                if buffs_due {
                    self.step_actor_buffs(actor_id, &mut events)?;
                }
                if self.perform_command(actor_id) {
                    completed_commands.insert(actor_id);
                }
            }
            // Step armed structures and structure buffs in ascending building ID order.
            let building_ids = self
                .buildings
                .iter()
                .filter(|building| {
                    building.team_id == team_id
                        && (self
                            .constructions
                            .active
                            .contains_key(&building.building_id)
                            || self
                                .buffs
                                .building_buffs
                                .contains_key(&building.building_id))
                })
                .map(|building| building.building_id)
                .collect::<BTreeSet<_>>();
            for building_id in building_ids {
                if self.constructions.active.contains_key(&building_id) {
                    self.step_construction(building_id, step, &target_search_order, &mut events)?;
                }
                if self.ending.stop_step.is_none() {
                    self.update_construction_buffs(building_id, &mut events)?;
                }
            }
        }
        let naturally_finished_before_projectiles = self.naturally_finished();
        self.step_projectiles(&mut events)?;
        // Post-projectile interceptions, pre-repair behaviors, arrivals,
        // post-deployment behaviors, support production, deferred deaths,
        // technology death splits, rebirths, siege updates, and crystal cleanup:
        self.step_interceptors(&mut events)?;
        self.step_before_repair_behaviors()?;
        self.step_super_deployment()?;
        self.step_post_deployment_behaviors(&mut events)?;
        self.step_support_units(step, &mut events)?;
        self.step_deferred_death_behaviors(&mut events)?;
        let dead_units: Vec<u64> = self
            .dead_actors
            .iter()
            .filter_map(|actor| actor.unit_id())
            .collect();
        self.step_technology_dead_summons(&dead_units)?;
        self.step_rebirths(&dead_units)?;
        self.step_post_terrain_behaviors()?;
        self.finish_crystal_deaths();
        // Run per-actor death cleanup in shared death order (including towers).
        let mut dead_index = 0;
        while dead_index < self.dead_actors.len() {
            let dead_actor = self.dead_actors[dead_index];
            dead_index += 1;
            if let Some(team) = self.fight_actor(dead_actor).map(|actor| actor.team) {
                for trees in [&mut self.target_quadtrees, &mut self.mech_quadtrees] {
                    if let Some(tree) = trees.get_mut(&team) {
                        tree.remove(dead_actor);
                    }
                }
            }
            match dead_actor {
                FightActorRef::Building(building_id) => {
                    self.lose_tower(building_id)?;
                    self.on_interceptor_building_dead(building_id);
                }
                FightActorRef::Unit(unit_id) => {
                    let actor = &self.actors[&unit_id];
                    for event in events.iter_mut().chain(self.fallen_buildings.iter_mut()) {
                        if event.subject == Some(actor.object_ref())
                            && let EventPayload::UnitDied { position, .. } = &mut event.payload
                        {
                            *position = actor.recorded_position();
                        }
                    }
                    // On-death buff summons run before dropping buffs and
                    // exiting combat so living source buffs are observed.
                    self.summon_from_the_dead(unit_id)?;
                    self.drop_buffs_of_the_dead(unit_id)?;
                    self.on_buff_unit_dead(unit_id);
                    if self.actors[&unit_id].motion.state == MotionState::Transitioning {
                        self.exit_transition(unit_id, &mut events)?;
                    }
                    self.actors
                        .get_mut(&unit_id)
                        .expect("actor identity is stable")
                        .exit_fight_on_death();
                    self.clear_waypoint_command(unit_id);
                    self.on_damage_rules_unit_dead(unit_id);
                    self.on_squad_link_unit_dead(unit_id)?;
                    self.on_interceptor_unit_dead(unit_id);
                    self.on_shield_unit_dead(unit_id);
                    self.on_terrain_unit_dead(unit_id);
                    self.super_deployment_on_dead(unit_id);
                    self.remove_produced_mech(unit_id);
                    // Clear dead summon modifier overlays before death
                    // listeners read its max life (e.g. wreckage recycling).
                    self.clear_dead_summon(unit_id)?;
                    self.on_behaviors_unit_dead(unit_id)?;
                    // Stop control beams owned by the dead unit so targets
                    // release their translation entries on this tick.
                    self.sync_beam(unit_id);
                }
            }
        }
        self.dead_actors.clear();
        // Publish technology-driven on-death summons in callback order;
        // buff-driven summons remain attached to their individual death events.
        for unit_id in &dead_units {
            if let Some((before, _)) = self.spawner.summoned_events.get_mut(unit_id) {
                events.append(before);
            }
        }
        for unit_id in std::mem::take(&mut self.turned_fallen) {
            self.turned_unit_died(unit_id);
        }
        self.drop_dead_owners_lines();
        // Post-death subsystems: hit-history expiry, post-hit-expiry behaviors
        // (e.g. subterranean approach), neutral crystal collisions,
        // post-collision behaviors (e.g. terrain clearing), and late-healing
        // behaviors.
        self.step_behavior_hit_history();
        self.step_post_hit_expiry_behaviors()?;
        self.step_building_collisions();
        self.step_post_collision_behaviors()?;
        let mut late_events = Vec::new();
        self.step_late_healing_behaviors(&mut late_events)?;
        // Tear down the defeated team's towers when its last standing unit dies
        // or converts this tick (skipped during pure projectile drain).
        let unit_died_this_tick = events
            .iter()
            .any(|event| matches!(&event.payload, EventPayload::UnitDied { .. }));
        let projectile_finished_fight = !naturally_finished_before_projectiles
            && core_step_was_finished
            && !unit_died_this_tick
            && self.naturally_finished();
        // Mutual elimination with no remaining projectiles tears down both sides' towers.
        let wiped_out = [0_u32, 1].into_iter().all(|team| {
            team_alive_counts.get(&team).is_none_or(|alive| *alive == 0)
                && !self.appearing_on(team)
                && !self.rebirthing_on(team)
        }) && !team_alive_counts.is_empty()
            && self.projectiles.is_empty();
        let towers_fall = !fight_was_finished
            && !winner_was_decided
            && !projectile_finished_fight
            && (self.winner().is_some() || wiped_out);
        let mut queued_late_building_events = false;
        let pending_teams: BTreeSet<u32> = [0_u32, 1]
            .into_iter()
            .filter(|&team| self.appearing_on(team) || self.rebirthing_on(team))
            .collect();
        for building in self.buildings.iter_mut().filter(|building| {
            towers_fall
                && building_alive(building)
                && !self
                    .interceptors
                    .is_interceptor_building(building.building_id)
                && team_alive_counts
                    .get(&building.team_id)
                    .is_some_and(|alive_count| *alive_count == 0)
                && !pending_teams.contains(&building.team_id)
        }) {
            building.life.current = 0;
            building.targetable = false;
            queued_late_building_events = true;
            self.ending.torn_down_buildings.push(building.building_id);
        }
        // Order torn-down buildings per team: towers first (`None`), then
        // deployed structures in `active_actors` spatial order.
        let order = |building_id: u64| {
            self.active_actors
                .iter()
                .position(|&actor| actor == FightActorRef::Building(building_id))
        };
        let mut falling = std::mem::take(&mut self.ending.torn_down_buildings);
        falling.sort_by_key(|&building_id| {
            let team = self
                .buildings
                .iter()
                .find(|building| building.building_id == building_id)
                .map_or(0, |building| building.team_id);
            (team, order(building_id))
        });
        self.ending.torn_down_buildings = falling;
        if queued_late_building_events {
            self.ending.terminal_drain_pending = true;
            self.ending.late_building_events_pending = true;
        }
        let ready_to_finish = self.ready_to_finish();
        let stop_fight = ready_to_finish || core_step_was_finished;
        if stop_fight {
            let mut drain_vis_sync = Vec::new();
            let mut interrupted_locomotion = Vec::new();
            let super_deployment = &self.super_deployment;
            let waypoints = &self.tactics.waypoints;
            for actor in self.actors.values_mut() {
                // While draining, skip travelling units and units whose skills
                // were inactive at tick start; final exit cleans up all units.
                if !ready_to_finish
                    && (super_deployment.is_travelling(actor.placement.unit_id)
                        || inactive_skill_managers.contains(&actor.placement.unit_id))
                {
                    continue;
                }
                let entered_idle = actor.motion.state != MotionState::Idle;
                // Units deferring fight-end drain keep updating their main skill
                // and lock until final exit.
                let holding_fire = !ready_to_finish && actor.movement_defers_fight_end_drain();
                if ready_to_finish {
                    if actor.exit_fight() {
                        interrupted_locomotion.push(actor.placement.unit_id);
                    }
                    if let Some(group) = &mut actor.skills.main.group {
                        group.mech_lock = None;
                    }
                } else if !holding_fire
                    && entered_idle
                    && !completed_commands.contains(&actor.placement.unit_id)
                {
                    let has_command = waypoints.has_command(actor.placement.unit_id);
                    let was_moving = actor.motion.state == MotionState::Moving;
                    actor.lose_target_motion(entered_idle, has_command);
                    if was_moving
                        && actor.motion.state == MotionState::Idle
                        && actor.movement_ability_is_active()
                    {
                        if actor.clear_movement_ability_on_fight_exit() {
                            interrupted_locomotion.push(actor.placement.unit_id);
                        }
                        drain_vis_sync.push(actor.placement.unit_id);
                    }
                }
                actor.skills.main.clear_slots_cooling_before(
                    (!ready_to_finish).then_some(step),
                    core_step_was_finished,
                );
                // Return motion ownership to the main skill on fight end.
                actor.skills.motion_attacker = SkillSlot::Main;
                if !holding_fire {
                    let skill = &mut actor.skills.main;
                    skill.drop_lock();
                    if ready_to_finish || !matches!(skill.state, skill::SkillState::Idle { .. }) {
                        skill.attack_target_left = None;
                    }
                    let cooling_before = skill
                        .cooling()
                        .is_some_and(|(started, _)| core_step_was_finished || started < step);
                    let locked = skill.state == skill::SkillState::Lock;
                    if ready_to_finish || (!cooling_before && !locked) {
                        skill.set_cooling(None);
                        skill.set_phase(FightSkillPhase::Idle);
                    }
                }
                // Extra skills clear during drain only if they hold a lock;
                // lockless extra skills keep their state until final exit.
                for extra in &mut actor.skills.extras {
                    if ready_to_finish || extra.lock_target.is_some() {
                        extra.drop_lock();
                        extra.attack_target_left = None;
                        extra.set_cooling(None);
                        extra.set_phase(FightSkillPhase::Idle);
                        extra.clear_slots_cooling_before(
                            (!ready_to_finish).then_some(step),
                            core_step_was_finished,
                        );
                    }
                }
            }
            for construction in self.constructions.active.values_mut() {
                construction.skills.main.drop_lock();
                construction.skills.main.set_phase(FightSkillPhase::Idle);
            }
            if ready_to_finish {
                self.tactics.waypoints.clear_all();
            }
            for unit_id in drain_vis_sync {
                self.sync_actor_visibility(unit_id);
            }
            if let Some(ann) = self.tick_annotations.as_mut() {
                for unit_id in interrupted_locomotion {
                    ann.locomotion
                        .push(mechcore_frame::annotations::LocomotionAnnotation::Ended {
                            unit_id,
                            reason: mechcore_frame::annotations::LocomotionEndReason::Interrupted,
                        });
                }
            }
        }
        if !ready_to_finish {
            self.step_rvo();
        }
        // Order tick events so unit deaths and building destructions follow
        // non-death events (torn-down buildings from the prior tick first,
        // then combat deaths, then projectile-caused building destructions),
        // each wrapped with its associated buff events.
        let (rest, ends): (Vec<_>, Vec<_>) =
            std::mem::take(&mut events).into_iter().partition(|event| {
                !matches!(
                    &event.payload,
                    EventPayload::UnitDied { .. } | EventPayload::BuildingDestroyed { .. }
                )
            });
        events.extend(rest);
        if publish_late_building_events {
            for end in torn_down {
                let (precedes, follows) = self.around_an_end(&end);
                events.extend(precedes);
                events.push(end);
                events.extend(follows);
            }
        }
        for end in ends {
            let (precedes, follows) = self.around_an_end(&end);
            let death_follow = match (end.subject, &end.payload) {
                (Some(subject), EventPayload::UnitDied { .. })
                    if subject.kind == ObjectKind::Unit =>
                {
                    self.behaviors.take_death_follow_events(subject.id)
                }
                _ => Vec::new(),
            };
            events.extend(precedes);
            events.push(end);
            events.extend(follows);
            events.extend(death_follow);
        }
        for fallen in std::mem::take(&mut self.fallen_buildings) {
            let (precedes, follows) = self.around_an_end(&fallen);
            let death_follow = match (fallen.subject, &fallen.payload) {
                (Some(subject), EventPayload::UnitDied { .. })
                    if subject.kind == ObjectKind::Unit =>
                {
                    self.behaviors.take_death_follow_events(subject.id)
                }
                _ => Vec::new(),
            };
            events.extend(precedes);
            events.push(fallen);
            events.extend(follows);
            events.extend(death_follow);
        }
        events.extend(late_events);
        self.behaviors.clear_death_follow_events();
        self.spawner.summoned_events.clear();
        self.buffs.dropped.clear();
        self.flush_shield_events(&mut events);
        // Run battle-end teardown after all tick death callbacks have emitted.
        if self.ready_to_finish() {
            self.clear_buffs_as_the_fight_ends(&mut events)?;
            self.clear_terrains_as_the_fight_ends();
            self.on_behaviors_fight_ending()?;
            self.flush_shield_events(&mut events);
            self.flush_terrain_events(&mut events);
            self.settle_intervals(true, step);
            self.end_rebirths_as_the_fight_ends();
            self.score_the_fight()?;
        } else {
            self.flush_terrain_events(&mut events);
        }
        if !self.buffs.tower_events.is_empty() {
            return Err(Error::new(
                "a tower's loss wrote its buff on a tick that records no building_destroyed for it",
            ));
        }
        // Remove dead units (except converted units returned on death) from
        // spatial quadtrees so subsequent splits match live membership.
        let dead = self
            .actors
            .iter()
            .filter(|(actor_id, actor)| !actor.alive() && !self.returned_dead.contains(actor_id))
            .map(|(&actor_id, actor)| (actor.placement.team, actor_id))
            .collect::<Vec<_>>();
        for (team, actor_id) in dead {
            if let Some(tree) = self.target_quadtrees.get_mut(&team) {
                tree.remove(FightActorRef::Unit(actor_id));
            }
            if let Some(tree) = self.mech_quadtrees.get_mut(&team) {
                tree.remove(FightActorRef::Unit(actor_id));
            }
        }
        // Remove destroyed buildings from spatial quadtrees as well.
        let fallen = self
            .buildings
            .iter()
            .filter(|building| !building_alive(building))
            .map(|building| (building.team_id, building.building_id))
            .collect::<Vec<_>>();
        for (team, building_id) in fallen {
            if let Some(tree) = self.target_quadtrees.get_mut(&team) {
                tree.remove(FightActorRef::Building(building_id));
            }
        }
        // Update live-snapshot team attribution; dead owners retain their last
        // observed team for projectile events even if death returned them to
        // their original team. Living summoned units clear `initial_max_life`.
        let summoned = &self.spawner.summoned_units;
        for actor in self.actors.values_mut().filter(|actor| actor.alive()) {
            actor.last_snapshot_team = actor.placement.team;
            if !summoned.is_empty() && summoned.contains(&actor.placement.unit_id) {
                let idx = usize::try_from(actor.placement.unit_id - 1).expect("unit index");
                if let Some(entry) = self.manifest.units.get_mut(idx)
                    && entry.unit_id == actor.placement.unit_id
                {
                    entry.initial_max_life = None;
                } else if let Some(entry) = self
                    .manifest
                    .units
                    .iter_mut()
                    .find(|u| u.unit_id == actor.placement.unit_id)
                {
                    entry.initial_max_life = None;
                }
            }
        }
        for event in &mut events {
            if matches!(
                event.payload,
                EventPayload::ProjectileReleased { .. } | EventPayload::ProjectileRemoved { .. }
            ) && let Some(source) = event
                .source
                .filter(|source| source.kind == ObjectKind::Unit)
                && let Some(actor) = self.actors.get(&source.id)
            {
                event.source_team_id = Some(actor.last_snapshot_team);
            }
        }
        Ok(TransitionEvents { events })
    }

    /// Collects events that precede and follow a unit death or tower fall:
    /// a dead unit's cleared buffs follow its death, and a fallen tower's
    /// debuff applications follow its destruction.
    fn around_an_end(&mut self, end: &Event) -> (Vec<Event>, Vec<Event>) {
        match (end.subject, &end.payload) {
            (Some(subject), EventPayload::UnitDied { .. }) if subject.kind == ObjectKind::Unit => {
                let (precedes, mut follows) = self
                    .spawner
                    .summoned_events
                    .remove(&subject.id)
                    .unwrap_or_default();
                follows.extend(self.buffs_cleared_by_death(subject.id));
                (precedes, follows)
            }
            (Some(subject), EventPayload::BuildingDestroyed { .. })
                if subject.kind == ObjectKind::Building =>
            {
                (
                    self.construction_buffs_cleared(subject.id),
                    self.buffs
                        .tower_events
                        .remove(&subject.id)
                        .unwrap_or_default(),
                )
            }
            _ => (Vec::new(), Vec::new()),
        }
    }

    /// Returns whether `team` still has at least one living, appearing, or
    /// in-place rebirthing unit.
    pub(in crate::fight) fn standing(&self, team: u32) -> bool {
        self.actors
            .values()
            .any(|actor| actor.placement.team == team && actor.alive())
            || self.appearing_on(team)
            || self.rebirthing_on(team)
    }

    pub(in crate::fight) fn winner(&self) -> Option<u32> {
        let (blue, red) = (self.standing(0), self.standing(1));
        match (blue, red) {
            (true, false) => Some(0),
            (false, true) => Some(1),
            _ => None,
        }
    }

    /// Returns whether at most one team has any living or in-place rebirthing units.
    pub(in crate::fight) fn core_step_finished(&self) -> bool {
        let mut teams = self
            .actors
            .values()
            .filter(|actor| actor.alive() || self.is_rebirthing(actor.placement.unit_id))
            .map(|actor| actor.placement.team);
        teams
            .next()
            .is_none_or(|first| teams.rev().all(|team| team == first))
    }

    pub(in crate::fight) fn naturally_finished(&self) -> bool {
        self.projectiles.is_empty()
            && !self.spawner.has_active_summons()
            && self.core_step_finished()
    }

    /// Runs end-of-tick finalization before snapshot serialization: settles
    /// intervals, prunes formation experience to integers, and computes final
    /// scores when ready to finish.
    pub(in crate::fight) fn close_tick(&mut self) -> Result<()> {
        if self.ready_to_finish() {
            self.end_super_deployment();
        }
        if !self.ending.scored {
            self.settle_intervals_if_finishing();
        }
        if self.ready_to_finish() {
            self.on_behaviors_fight_end()?;
            self.prune_experience();
            self.score_the_fight()?;
        }
        Ok(())
    }

    /// Computes final reactor-damage scores once per team (blue then red).
    pub(in crate::fight) fn score_the_fight(&mut self) -> Result<()> {
        if self.ending.scored {
            return Ok(());
        }
        for team in [0, 1] {
            self.ending.scores[team as usize] = i32::try_from(self.team_score(team)?)
                .map_err(|_| Error::new("a side's score exceeds i32"))?;
        }
        self.ending.scored = true;
        Ok(())
    }

    /// Forces immediate battle termination on timeout without advancing any
    /// further projectile or logic tick.
    pub(in crate::fight) fn stop_fight(&mut self) -> Result<()> {
        self.projectiles.clear();
        let mut ignored = Vec::new();
        self.clear_buffs_as_the_fight_ends(&mut ignored)?;
        self.clear_terrains_as_the_fight_ends();
        self.flush_terrain_events(&mut ignored);
        self.on_behaviors_fight_ending()?;
        self.on_behaviors_fight_end()?;
        self.end_rebirths_as_the_fight_ends();
        self.prune_experience();
        self.score_the_fight()
    }

    /// Surviving contraption deployment indices retained at battle end
    /// (untriggered sentry missiles, standing interceptor contraptions, and
    /// active battlefield shield contraptions).
    fn retained_contraptions(&self, team: u32) -> Vec<i32> {
        let mut retained = self.missiles.retained_indices(team);
        retained.extend(self.interceptors.retained_indices(team, &self.buildings));
        retained.extend(self.shields.retained_contraptions(team));
        retained.sort_unstable();
        retained
    }

    pub(in crate::fight) fn settlement(&self) -> Result<mechcore_frame::Settlement> {
        if !self.ending.scored {
            return Err(Error::new("fight has not settled"));
        }
        Ok(mechcore_frame::Settlement {
            formations: self.formation_states(),
            teams: self
                .ending
                .scores
                .iter()
                .enumerate()
                .map(|(team, score)| mechcore_frame::TeamSettlement {
                    retained_contraptions: self
                        .retained_contraptions(u32::try_from(team).expect("a fight has two teams")),
                    score: *score,
                    team_id: u32::try_from(team).expect("a fight has two teams"),
                })
                .collect(),
        })
    }

    /// Computes total surviving reactor-damage score for `team`.
    fn team_score(&self, team: u32) -> Result<i64> {
        let mut total = 0;
        for actor in self
            .actors
            .values()
            .filter(|actor| actor.placement.team == team && actor.alive())
        {
            total += self
                .document
                .reactor_damage_score(mechcore_document::reactor_damage::Survivor {
                    unit_type: actor.rules.unit_type_id,
                    level: i32::try_from(actor.placement.level).ok(),
                    support: self.is_created(actor.placement.unit_id),
                    reborn: self.unit_rebirth_count(actor.placement.unit_id) > 0,
                    team_changed: actor.placement.team != actor.original_team,
                })
                .map_err(Error::new)?;
        }
        Ok(total)
    }

    pub(in crate::fight) fn ready_to_finish(&self) -> bool {
        self.naturally_finished()
            && !self.ending.terminal_drain_pending
            && self.dead_actors.is_empty()
            && self.building_collisions.pending.is_empty()
    }
}
