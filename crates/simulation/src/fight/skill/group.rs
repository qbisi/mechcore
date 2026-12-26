use super::*;

/// Returns whether an idle sibling slot may start attacking: standalone slots
/// start independently, fusillade slots start while the core prepares or
/// attacks, and standard groups start while any slot is attacking.
fn may_start_group_slot(fusillade: bool, skill: &Skill) -> bool {
    if skill.standalone() {
        return true;
    }
    if fusillade {
        matches!(
            skill.phase(),
            FightSkillPhase::Prepare { .. } | FightSkillPhase::Attack
        )
    } else {
        skill.phase() == FightSkillPhase::Attack
            || skill
                .siblings()
                .iter()
                .any(|slot| matches!(slot.state, SkillState::Attack(_)))
    }
}

impl Simulation {
    /// Refreshes a sibling slot's shield and blocking-wall targets.
    /// Non-fusillade cores do not refresh sibling targets; each slot retains
    /// its wall until its own check observes the destruction.
    pub(in crate::fight) fn refresh_group_walls(&mut self, skill_ref: SkillRef, slot: usize) {
        let lock = self.skill(skill_ref).sibling(slot).lock_target;
        let shield = lock.and_then(|lock| {
            self.search_target_shield_in(
                skill_ref,
                lock,
                self.slot_attack_range(skill_ref, Some(slot))
                    .saturating_add(self.skill_rules(skill_ref).extra_shield_range()),
            )
        });
        let wall = lock.and_then(|lock| {
            self.wall_in_the_way(skill_ref, Some(slot), lock, shield)
                .map(|building| (building, lock))
        });
        let replace_lock =
            self.skill(skill_ref).standalone() && self.skill_owner_mech_search_enabled(skill_ref);
        let sibling = self.skill_mut(skill_ref).sibling_mut(slot);
        sibling.in_the_way = wall;
        sibling.target_shield = if wall.is_none() {
            shield.zip(lock)
        } else {
            None
        };
        if replace_lock && let Some((wall, _)) = wall {
            sibling.lock_target = Some(FightActorRef::Building(wall));
            sibling.attack_target_left = None;
        }
    }

    /// Checks whether an attacking sibling slot should yield a target shared
    /// with another slot in its group so it returns to idle and acquires a
    /// distinct target on the next tick.
    ///
    /// Requires all slots to hold locks, at least two slots sharing a lock,
    /// this slot sharing its lock, every other slot sharing a lock (excluding
    /// the main skill's core slot) having started strictly more blows, the
    /// search timer expired, and a replacement target found outside the
    /// group's currently held locks.
    pub(in crate::fight) fn sibling_yields(
        &mut self,
        skill_ref: SkillRef,
        slot: usize,
        order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<bool> {
        let skill = self.skill(skill_ref);
        let Some(locks) = skill.slot_locks().into_iter().collect::<Option<Vec<_>>>() else {
            return Ok(false);
        };
        // Group lock holders in first-seen order.
        let mut holders: Vec<(FightActorRef, Vec<usize>)> = Vec::new();
        for (index, &lock) in locks.iter().enumerate() {
            match holders.iter_mut().find(|(held, _)| *held == lock) {
                Some((_, skills)) => skills.push(index),
                None => holders.push((lock, vec![index])),
            }
        }
        if holders.len() == locks.len()
            || holders
                .iter()
                .any(|(held, skills)| *held == locks[slot] && skills.len() == 1)
        {
            return Ok(false);
        }
        let others = holders
            .iter()
            .filter(|(_, skills)| skills.len() >= 2)
            .flat_map(|(_, skills)| skills.iter().copied())
            .filter(|&other| other != slot && (other != 0 || skill_ref.slot != SkillSlot::Main))
            .collect::<Vec<_>>();
        let own = skill.group_skill(slot).started_attack_count();
        let blows = |other: usize| skill.group_skill(other).started_attack_count();
        if others.iter().any(|&other| blows(other) <= own)
            || skill.group_skill(slot).search_target_time > 0
        {
            return Ok(false);
        }
        let found = self.select_group_lock_replacement(skill_ref, slot, order)?;
        self.skill_mut(skill_ref)
            .group_skill_mut(slot)
            .search_target_time = SEARCH_TARGET_RESET_TICKS;
        Ok(found.is_some_and(|found| holders.iter().all(|(held, _)| *held != found)))
    }

    /// Updates all sibling slots of a grouped skill after the core slot.
    ///
    /// Standard group siblings start while any slot in the group is attacking
    /// and run independent prepare/attack/cooling state machines. Fusillade
    /// siblings start while the core prepares or attacks, synchronize their
    /// attack schedules when the core enters attack, and fire in lockstep with
    /// the core's blow ticks.
    pub(in crate::fight) fn update_group_slots(
        &mut self,
        main: SkillRef,
        step: u64,
        core_entered_attack: bool,
        body_rotation_q32: i64,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        // After fight end is decided, only clear locks on slots still holding one.
        if self.ending.stop_step.is_some() {
            for sibling in self.skill_mut(main).siblings_mut() {
                if sibling.lock_target.is_some() {
                    sibling.drop_lock();
                    sibling.attack_target_left = None;
                    sibling.enter(SkillState::Idle { ready_step: None });
                    sibling.performer.stop();
                }
            }
            return Ok(());
        }
        let prepare_steps = native_time_units_to_steps(self.skill_rules(main).prepare_time_units());
        let fusillade = self.skill(main).fusillade();
        let cooling_steps = native_time_units_to_steps(self.skill_rules(main).cooling_time_units());
        let core_blew = self
            .skill(main)
            .group
            .as_ref()
            .is_some_and(|group| group.core_blow_step == Some(step));
        if fusillade && core_entered_attack {
            self.skill_mut(main).align_slots_to_core(true);
        }
        for slot in 1..self.skill(main).group_size() {
            self.skill_mut(main).sibling_mut(slot).attack_time_step =
                i64::try_from(step).unwrap_or(i64::MAX);
            let before = self.skill(main).sibling(slot).lock_target;
            let state = self.skill(main).sibling(slot).state;
            match state {
                // Disabled slots stay idle without searching or starting.
                SkillState::Idle { .. } => {
                    if !self.skill(main).sibling(slot).disabled
                        && may_start_group_slot(fusillade, self.skill(main))
                    {
                        self.start_group_slot(
                            main,
                            slot,
                            step,
                            prepare_steps,
                            target_search_order,
                        )?;
                    }
                }
                SkillState::Prepare { finish_step } => {
                    if !self.check_attackable_slot(main, Some(slot), false, target_search_order)? {
                        self.idle_group_slot(main, slot);
                    } else if step >= finish_step {
                        let sibling = self.skill_mut(main).sibling_mut(slot);
                        sibling.enter(SkillState::Attack(Blow::Waiting));
                        sibling.next_attack_step =
                            sibling.next_attack_step.max(step.saturating_add(1));
                    }
                }
                SkillState::Attack(_)
                    if self.group_slot_burst_lost_target(main, slot, step, events)? => {}
                // Every slot checks attackability between blows once idle.
                SkillState::Attack(blow) => {
                    if self.between_blows(main, Some(slot), step)
                        && !self.attack_state_check_attackable(
                            main,
                            Some(slot),
                            target_search_order,
                        )?
                    {
                        self.finish_group_slot(main, slot, step, cooling_steps);
                    } else if let Blow::Before(pending) = blow {
                        if step >= pending.step {
                            self.land_group_slot(main, slot, events)?;
                        }
                    } else if (!fusillade || core_blew)
                        && step >= self.skill(main).sibling(slot).next_attack_step
                        && let Some(target) = self.skill(main).group_attack_target(slot)
                    {
                        self.release_group_slot(main, slot, target, step, events)?;
                    }
                    // Continue releasing remaining projectiles of an active burst.
                    if let SkillState::Attack(_) = self.skill(main).sibling(slot).state {
                        self.perform_projectile_burst(main, slot, step, events)?;
                        self.finish_group_slot_attacking(main, slot);
                    }
                    // Decrement the slot's search timer after resolving the tick's blow.
                    if let SkillState::Attack(_) = self.skill(main).sibling(slot).state {
                        let sibling = self.skill_mut(main).sibling_mut(slot);
                        sibling.refresh_search_target_time();
                    }
                }
                // Cooling retains the last weapon aim until cooling finishes.
                SkillState::Cooling { started, .. } => {
                    if step >= started.saturating_add(cooling_steps) {
                        self.skill_mut(main)
                            .sibling_mut(slot)
                            .enter(SkillState::Idle { ready_step: None });
                    }
                }
                SkillState::Reloading { .. } | SkillState::Locked => {}
            }
            self.settle_group_slot(main, slot, before, step, body_rotation_q32);
        }
        if fusillade && core_blew {
            self.skill_mut(main).align_slots_to_core(false);
        }
        Ok(())
    }

    /// Handles a sibling burst whose target died mid-burst: stops if no living
    /// enemy remains, otherwise finishes firing the remaining projectiles at
    /// the original aim point.
    fn group_slot_burst_lost_target(
        &mut self,
        main: SkillRef,
        slot: usize,
        step: u64,
        events: &mut Vec<Event>,
    ) -> Result<bool> {
        let sibling = self.skill(main).sibling(slot);
        let lost = !sibling.performer.pending().is_empty()
            && sibling
                .attack_target()
                .is_some_and(|target| !self.fight_actor_is_alive(target));
        if !lost {
            return Ok(false);
        }
        let team = self
            .skill_attacker(main)
            .expect("skill owner identity is stable")
            .team;
        let has_alive_enemy = self.enemy_left(team);
        if !has_alive_enemy {
            self.skill_mut(main).sibling_mut(slot).performer.stop();
            return Ok(true);
        }
        self.perform_projectile_burst(main, slot, step, events)?;
        self.finish_group_slot_attacking(main, slot);
        Ok(true)
    }

    /// [`Self::finish_attacking`] for a slot: once its performer's work is
    /// done, its blow has run its cycle out and `performCount` counts it.
    fn finish_group_slot_attacking(&mut self, main: SkillRef, slot: usize) {
        let sibling = self.skill_mut(main).sibling_mut(slot);
        if sibling.attacking_unfinished && sibling.performer.done() {
            sibling.attacking_unfinished = false;
            sibling.perform_count += 1;
        }
    }

    /// Propagates lock changes from main-searcher slots to the unit and syncs
    /// body-fixed weapon rotations.
    fn settle_group_slot(
        &mut self,
        skill_ref: SkillRef,
        slot: usize,
        before: Option<FightActorRef>,
        step: u64,
        body_rotation_q32: i64,
    ) {
        let fixed_to_body = self.skill_rules(skill_ref).weapons.fixed_to_body;
        let stopping = self.ending.stop_step == Some(step);
        // Joined extra-row slots are not main searchers and do not propagate
        // their locks to the owning unit.
        let main_searcher =
            skill_ref.slot == SkillSlot::Main && self.skill(skill_ref).joined(slot).is_none();
        let skill = self.skill_mut(skill_ref);
        let after = skill.sibling(slot).lock_target;
        if after != before && main_searcher {
            skill.set_mech_lock(after);
        }
        // Body-fixed weapons track the pre-motion body rotation while locked.
        if fixed_to_body
            && after.is_some()
            && !stopping
            && let Some(group) = &mut skill.group
        {
            group.sibling_weapon_rotations_q32[slot - 1] = body_rotation_q32;
        }
    }

    /// Ends a sibling slot's attack after its attackable check fails, dropping
    /// its lock and entering cooling (or idle immediately when cooling is zero).
    fn finish_group_slot(
        &mut self,
        skill_ref: SkillRef,
        slot: usize,
        step: u64,
        cooling_steps: u64,
    ) {
        let skill = self.skill(skill_ref);
        let sibling = skill.group_skill(slot);
        let held_lock = sibling.lock_target.is_some();
        let candidate = sibling
            .checked_actor_target()
            .or(sibling.attack_target_left);
        self.idle_group_slot(skill_ref, slot);
        // Propagate cleared lock to the owner for main-searcher slots.
        if held_lock
            && skill_ref.slot == SkillSlot::Main
            && self.skill(skill_ref).joined(slot).is_none()
        {
            self.skill_mut(skill_ref).set_mech_lock(None);
        }
        if cooling_steps > 0 {
            self.skill_mut(skill_ref)
                .sibling_mut(slot)
                .enter(SkillState::Cooling {
                    started: step,
                    candidate,
                });
        }
    }

    /// Runs an idle sibling slot's lock search, wall/shield check, and attack
    /// start check.
    fn start_group_slot(
        &mut self,
        skill_ref: SkillRef,
        slot: usize,
        step: u64,
        prepare_steps: u64,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<()> {
        // Keep a live lock while the search cooldown timer is non-zero.
        let held_alive = self
            .skill(skill_ref)
            .sibling(slot)
            .lock_target
            .is_some_and(|lock| self.fight_actor_is_alive(lock));
        let sibling = self.skill_mut(skill_ref).sibling_mut(slot);
        if held_alive && sibling.search_target_time > 0 {
            sibling.refresh_search_target_time();
        } else {
            let selected =
                self.select_group_lock_replacement(skill_ref, slot, target_search_order)?;
            let idle = selected.is_none();
            let selected = if idle {
                self.select_alive_target(skill_ref, Some(slot))?
            } else {
                selected
            };
            let sibling = self.skill_mut(skill_ref).sibling_mut(slot);
            sibling.idle = idle;
            sibling.lock_target = selected;
            sibling.attack_target_left = None;
            sibling.search_target_time = SEARCH_TARGET_RESET_TICKS;
            self.hand_standalone_motion(skill_ref, slot);
        }
        // An alive-only fallback lock is only for movement, not starting attacks.
        if self.skill(skill_ref).sibling(slot).idle {
            return Ok(());
        }
        // Refresh shield/wall obstructions on every idle tick.
        self.refresh_group_walls(skill_ref, slot);
        self.try_start_group_slot(skill_ref, slot, step, prepare_steps);
        Ok(())
    }

    /// Starts preparing (or directly attacking if prepare is zero) when the
    /// sibling's target lies within its attack area.
    fn try_start_group_slot(
        &mut self,
        skill_ref: SkillRef,
        slot: usize,
        step: u64,
        prepare_steps: u64,
    ) {
        if let Some(target) = self.skill(skill_ref).group_attack_target(slot)
            && self.slot_target_in_attack_area(skill_ref, Some(slot), target)
        {
            let sibling = self.skill_mut(skill_ref).sibling_mut(slot);
            // Reset search timer when leaving idle.
            sibling.search_target_time = SEARCH_TARGET_RESET_TICKS;
            let state = if prepare_steps == 0 {
                sibling.next_attack_step = sibling.next_attack_step.max(step.saturating_add(1));
                SkillState::Attack(Blow::Waiting)
            } else {
                SkillState::Prepare {
                    finish_step: step.saturating_add(prepare_steps),
                }
            };
            sibling.enter(state);
        }
    }

    /// The standalone weapons' skills starting with the unit's main skill, as
    /// its motion comes into its attack: each is a main skill of its own,
    /// and starts in the same update.
    pub(in crate::fight) fn start_standalone_slots(&mut self, actor_id: u64, step: u64) {
        if !self.actors[&actor_id].skills.main.standalone() {
            return;
        }
        let prepare_steps =
            native_time_units_to_steps(self.actors[&actor_id].rules.attack.prepare_time_units());
        for slot in 1..self.actors[&actor_id].skills.main.group_size() {
            if matches!(
                self.actors[&actor_id].skills.main.sibling(slot).state,
                SkillState::Idle { .. }
            ) {
                self.try_start_group_slot(
                    SkillRef::main(FightActorRef::Unit(actor_id)),
                    slot,
                    step,
                    prepare_steps,
                );
            }
        }
    }

    /// Resets a sibling slot to idle while preserving its interval clock,
    /// disabled state, and beam ramp state.
    fn idle_group_slot(&mut self, skill_ref: SkillRef, slot: usize) {
        let sibling = self.skill_mut(skill_ref).sibling_mut(slot);
        *sibling = Skill {
            disabled: sibling.disabled,
            next_attack_step: sibling.next_attack_step,
            current_attack_interval: sibling.current_attack_interval,
            attack_time_anchor: sibling.attack_time_anchor,
            attack_time_step: sibling.attack_time_step,
            beam: sibling.beam,
            ..Skill::sibling_entering(sibling.kind)
        };
    }

    pub(in crate::fight) fn refresh_group_skill_attack_interval(
        &mut self,
        skill_ref: SkillRef,
        skill_index: usize,
        step: u64,
    ) -> Result<()> {
        // The sibling draws its own interval, and its clock starts again.
        let sampled = self.draw_attack_interval(skill_ref)?;
        let sibling = self.skill_mut(skill_ref).sibling_mut(skill_index);
        sibling.current_attack_interval = sampled;
        sibling.attack_time_anchor = i64::try_from(step).unwrap_or(i64::MAX);
        sibling.next_attack_step = step.saturating_add(sampled);
        Ok(())
    }

    /// A grouped skill's core's blow, once its interval is up; never on the
    /// update its attack state was entered.
    pub(in crate::fight) fn perform_group_blows(
        &mut self,
        actor_id: u64,
        step: u64,
        entered_attack: bool,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let group_core_target = {
            let actor = &self.actors[&actor_id];
            (actor.skills.main.is_grouped()
                && !entered_attack
                && actor.motion.state == MotionState::Attacking
                && !actor.motion.attack_hold_fire
                && actor.skills.main.pending().is_none()
                && actor.skills.main.backswing_finish_step().is_none()
                && actor.skills.main.phase() == FightSkillPhase::Attack
                && step >= actor.skills.main.next_attack_step)
                .then(|| actor.skills.main.attack_target())
                .flatten()
        };
        if let Some(target_id) = group_core_target
            && self.target_in_attack_area(SkillRef::main(FightActorRef::Unit(actor_id)), target_id)
        {
            let next_attack_step =
                self.sample_attack_interval(SkillRef::main(FightActorRef::Unit(actor_id)), step)?;
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            actor.skills.main.next_attack_step = next_attack_step;
            if let Some(group) = &mut actor.skills.main.group {
                group.core_blow_step = Some(step);
            }
            actor.skills.main.set_pending(Some(PendingRelease {
                step,
                target: target_id,
                backswing_steps: native_time_units_to_steps(
                    actor.rules.attack.backswing_time_units(),
                )
                .min(actor.skills.main.current_attack_interval),
            }));
            let _attack_point_rejected =
                self.release(SkillRef::main(FightActorRef::Unit(actor_id)), events)?;
        }
        Ok(())
    }

    /// A sibling's blow at what it fires at now: the unit it holds, or a
    /// construction in its way.
    #[allow(
        clippy::too_many_lines,
        reason = "one slot's native attack release dispatches every supported performer"
    )]
    fn release_group_slot(
        &mut self,
        skill_ref: SkillRef,
        skill_index: usize,
        target: FightActorRef,
        step: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let actor_id = skill_ref
            .owner
            .unit_id()
            .expect("only a unit's skill is grouped");
        if self.skill_rules(skill_ref).attack_point_time_units() > 0 {
            return self.wind_up_group_slot(skill_ref, skill_index, target, step);
        }
        if self.attack_start_interrupted(skill_ref, Some(skill_index)) {
            self.refresh_group_skill_attack_interval(skill_ref, skill_index, step)?;
            let sibling = self.skill_mut(skill_ref).sibling_mut(skill_index);
            sibling.attack_count += 1;
            sibling.perform_count += 1;
            return Ok(());
        }
        // Laser beams ramp per slot attack count.
        if self.skill(skill_ref).kind == SkillKind::Laser {
            if !self.fight_actor_is_alive(target) {
                return Ok(());
            }
            self.refresh_group_skill_attack_interval(skill_ref, skill_index, step)?;
            let sibling = self.skill_mut(skill_ref).sibling_mut(skill_index);
            sibling.attack_count += 1;
            sibling.perform_count += 1;
            let blow = usize::try_from(sibling.attack_count).unwrap_or(0);
            self.laser_effect(skill_ref, skill_index, blow, target, events)?;
            self.perform_skill_attack(skill_ref, skill_index)?;
            return Ok(());
        }
        match target {
            FightActorRef::Unit(target_id)
                if self.actors.get(&target_id).is_some_and(Actor::alive) =>
            {
                self.refresh_group_skill_attack_interval(skill_ref, skill_index, step)?;
                if self.skill(skill_ref).kind == SkillKind::Strike {
                    self.direct_effect(actor_id, target, skill_index, events)?;
                } else if self.skill(skill_ref).standalone() {
                    self.release_standalone_projectile(
                        actor_id,
                        skill_index,
                        target,
                        step,
                        events,
                    )?;
                } else {
                    self.release_projectile(
                        skill_ref,
                        target_id,
                        skill_index,
                        skill_index,
                        events,
                    )?;
                    self.climb_joined_slot_projectile(skill_ref, skill_index)?;
                }
            }
            // A slot whose line of fire a construction stands in fires at
            // the construction, as the core does.
            FightActorRef::Building(building_id) => {
                let Some(radius) = self
                    .buildings
                    .iter()
                    .find(|building| {
                        building.building_id == building_id && building_alive(building)
                    })
                    .map(building_radius)
                else {
                    return Ok(());
                };
                self.refresh_group_skill_attack_interval(skill_ref, skill_index, step)?;
                // A direct-strike slot hits the block and increments its
                // performed-blow count just as when striking a unit.
                if self.skill(skill_ref).kind == SkillKind::Strike {
                    self.direct_effect(actor_id, target, skill_index, events)?;
                } else if self.skill(skill_ref).standalone() {
                    // A standalone weapon fires its burst at a block with per-
                    // projectile scatter offsets around the block's centre.
                    self.release_standalone_projectile(
                        actor_id,
                        skill_index,
                        target,
                        step,
                        events,
                    )?;
                } else {
                    let aimed = self.attack_position(
                        skill_ref.owner,
                        skill_index,
                        FightActorRef::Building(building_id),
                        0,
                        true,
                    )?;
                    self.release_projectile_to(
                        skill_ref,
                        ObjectKind::Building,
                        building_id,
                        aimed,
                        radius,
                        skill_index,
                        skill_index,
                        events,
                    )?;
                    self.climb_joined_slot_projectile(skill_ref, skill_index)?;
                }
            }
            FightActorRef::Unit(_) => return Ok(()),
        }
        // Count the blow and mark completion immediately for single-tick performers.
        let sibling = self.skill_mut(skill_ref).sibling_mut(skill_index);
        sibling.attack_count += 1;
        sibling.attacking_unfinished = true;
        self.finish_group_slot_attacking(skill_ref, skill_index);
        if self.skill(skill_ref).kind != SkillKind::Projectile
            || !self.skill(skill_ref).standalone()
        {
            self.perform_skill_attack(skill_ref, skill_index)?;
        }
        Ok(())
    }

    /// Winds up a sibling slot's blow with a non-zero attack point.
    fn wind_up_group_slot(
        &mut self,
        skill_ref: SkillRef,
        skill_index: usize,
        target: FightActorRef,
        step: u64,
    ) -> Result<()> {
        if !self.fight_actor_is_alive(target) {
            return Ok(());
        }
        self.refresh_group_skill_attack_interval(skill_ref, skill_index, step)?;
        let attack_point_steps =
            native_time_units_to_steps(self.skill_rules(skill_ref).attack_point_time_units());
        self.skill_mut(skill_ref)
            .sibling_mut(skill_index)
            .set_pending(Some(PendingRelease {
                step: step.saturating_add(attack_point_steps),
                target,
                // land_group_slot refuses grouped backswings.
                backswing_steps: 0,
            }));
        Ok(())
    }

    /// Resolves a wound-up sibling blow at its attack point (currently control beam).
    fn land_group_slot(
        &mut self,
        skill_ref: SkillRef,
        skill_index: usize,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if self.skill(skill_ref).kind != SkillKind::ControlBeam
            || self.skill_rules(skill_ref).backswing_time_units() > 0
        {
            return Err(Error::new(format!(
                "a grouped {:?} skill's slot with an attack point or a backswing is not \
                 measured",
                self.skill(skill_ref).kind
            )));
        }
        let sibling = self.skill_mut(skill_ref).sibling_mut(skill_index);
        sibling.set_pending(None);
        sibling.attack_count += 1;
        if !self.attack_start_interrupted(skill_ref, Some(skill_index)) {
            self.control_effect(skill_ref, skill_index, events)?;
        }
        self.skill_mut(skill_ref)
            .sibling_mut(skill_index)
            .perform_count += 1;
        Ok(())
    }

    /// Rotates arc-limited weapon mounts toward each slot's lock, clamped
    /// relative to the pre-motion turret rotation plus each weapon's rest angle.
    pub(in crate::fight) fn turn_arc_weapons(&mut self, actor_id: u64, turret: Option<i64>) {
        let actor = &self.actors[&actor_id];
        let (Some(arcs), Some(turret)) = (actor.rules.attack.weapons.arcs.clone(), turret) else {
            return;
        };
        // No skill updates once the fight is decided.
        if self.ending.stop_step.is_some() {
            return;
        }
        let turn = actor.arc_weapon_turn_q32();
        let is_side_arm = actor.rules.attack.weapons.is_side_arm;
        let (x, z) = (actor.x_q32, actor.z_q32);
        for (slot, arc) in arcs.iter().enumerate() {
            // Slots without a lock retain their current weapon heading.
            let Some(target) = self.actors[&actor_id].skills.main.slot_lock(slot) else {
                continue;
            };
            let Some(view) = self.fight_actor(target) else {
                continue;
            };
            let bearing =
                turn_direction_q32(view.x_q32.saturating_sub(x), view.z_q32.saturating_sub(z));
            let skill = &mut self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable")
                .skills
                .main;
            let current = skill.weapon_rotations_q32[slot];
            let turned = bearing.map_or(current, |bearing| {
                rotate_towards_q32(current, bearing, turn)
            });
            skill.weapon_rotations_q32[slot] = held_within_arc(turned, turret, arc, is_side_arm);
        }
    }

    /// Updates turret aim for standalone weapon groups from the primary active
    /// target direction.
    pub(in crate::fight) fn aim_standalone_turret(&mut self, actor_id: u64) {
        let actor = &self.actors[&actor_id];
        if !actor.skills.main.standalone() || actor.turret_q32.is_none() {
            return;
        }
        let (dx, dz) = self.calculate_target_direction(actor_id);
        let aim = turn_direction_q32(dx, dz);
        self.actors
            .get_mut(&actor_id)
            .expect("actor identity is stable")
            .turret_aim_q32 = aim;
    }
}

/// Clamps `turned` within the weapon's left/right arc limits relative to
/// `parent + arc.default`; unconstrained mounts rotate freely.
pub(in crate::fight) fn held_within_arc(
    turned: i64,
    parent: i64,
    arc: &WeaponArc,
    is_side_arm: bool,
) -> i64 {
    match (arc.left, arc.right) {
        (Some(left), Some(right)) => {
            let full = 360_i64 << 32;
            let rest = clamp_rotation(parent.saturating_add(i64::from(arc.default) << 32));
            // Zero-width non-side-arm mounts remain fixed at their rest heading.
            if left + right == 0 && !is_side_arm {
                return rest;
            }
            if left + right == 0 || left + right >= 360 {
                return turned;
            }
            let min = clamp_rotation(rest.saturating_sub(i64::from(left) << 32));
            let max = clamp_rotation(rest.saturating_add(i64::from(right) << 32));
            if is_in_range_rotation(turned, min, max) {
                return turned;
            }
            // Clamp to whichever boundary is closer across the excluded gap (ties pick min).
            let to_min = (min - turned).rem_euclid(full);
            let from_max = (turned - max).rem_euclid(full);
            if fpoint_less_than(from_max, to_min) {
                max
            } else {
                min
            }
        }
        _ => turned,
    }
}
