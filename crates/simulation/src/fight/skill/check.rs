use super::*;

/// Combined half-width and block radius of the line/circle blocking-wall check,
/// in space units. Uses finite Q32.32 squared cross-product arithmetic.
pub(in crate::fight) const WALL_IN_THE_WAY_WIDTH: i64 = 11_500;

impl Simulation {
    /// Refreshes which enemy construction block, if any, obstructs this
    /// skill's line of fire without modifying its lock target.
    pub(in crate::fight) fn search_attack_target(&mut self, skill_ref: SkillRef) {
        // `SearchTargetShield` first: a lock its side's shield covers makes
        // the shield what the skill fires at.
        let lock = self.skill(skill_ref).lock_target;
        let range = self.skill_shield_range(skill_ref);
        let shield = lock.and_then(|target| self.search_target_shield_in(skill_ref, target, range));
        // Check obstructing walls regardless of lock type: toward the lock, or
        // toward the shield's centre when targeting a shield, skipping blocks
        // inside that shield.
        let found = lock.and_then(|target| {
            let wall = if let Some(wall) = self.skill(skill_ref).nearest_wall {
                Some(wall)
            } else {
                let point = if let Some(shield) = shield {
                    let (x, z, _) = self.shield_transform(shield)?;
                    (x, z)
                } else {
                    let aimed = self.fight_actor(target)?;
                    (aimed.x_q32, aimed.z_q32)
                };
                let wall = self.wall_in_the_way_at(skill_ref, None, point);
                self.skill_mut(skill_ref).nearest_wall = wall;
                wall
            };
            wall.filter(|&wall| {
                shield
                    .is_none_or(|shield| !self.shield_holds(shield, FightActorRef::Building(wall)))
            })
            .map(|building| (building, target))
        });
        let search_shield = shield.zip(lock);
        let shield = if found.is_none() { search_shield } else { None };
        self.skill_mut(skill_ref).in_the_way = found;
        self.skill_mut(skill_ref).target_shield = shield;
        self.skill_mut(skill_ref).kept_attack_target = None;
        // Non-grouped skills also replace their lock with the blocking wall
        // when owner target search is enabled.
        if let Some((wall, _)) = found
            && self.skill_owner_mech_search_enabled(skill_ref)
            && (!self.skill(skill_ref).is_grouped() || self.skill(skill_ref).standalone())
        {
            self.skill_mut(skill_ref)
                .write_lock(Some(FightActorRef::Building(wall)));
        }
        // Only a fusillade's SearchAttackTarget writes other skills' targets.
        // Every other skill keeps its own target until its own check runs.
        if let Some((wall, _)) = found
            && self.skill(skill_ref).fusillade()
        {
            self.hand_fusillade_wall(skill_ref, wall, search_shield);
        }
    }

    pub(in crate::fight) fn skill_owner_mech_search_enabled(&self, skill_ref: SkillRef) -> bool {
        skill_ref
            .owner
            .unit_id()
            .is_some_and(|id| self.actors[&id].rules.mech_search)
    }

    /// `SearchAttackTarget` of a fusillade group's core that found a block:
    /// each other skill of the group is handed
    /// `CheckWallConstructionForGroupedSkill` of a list holding the core's
    /// block alone, as both the walls in range and the walls taken. A group
    /// whose skills may share a target (`CanAttackSameTarget`) takes the
    /// core's block. When no block is allocated, `SearchAttackTarget` skips
    /// `ChangeLockTarget` and `ChangeAttackTarget`, retaining the sibling's own
    /// lock and attack target until its checker refreshes them.
    fn hand_fusillade_wall(
        &mut self,
        skill_ref: SkillRef,
        wall: u64,
        search_shield: Option<(u64, FightActorRef)>,
    ) {
        let shares = self
            .skill_attack_rules(skill_ref)
            .is_some_and(|attack| attack.weapons.allow_same_target.unwrap_or(false));
        if !shares {
            return;
        }
        for sibling in self.skill_mut(skill_ref).siblings_mut() {
            sibling.lock_target = Some(FightActorRef::Building(wall));
            sibling.in_the_way = None;
            sibling.target_shield = search_shield;
            sibling.attack_target_left = None;
        }
    }

    /// Checks whether a skill can continue attacking, re-evaluating its lock
    /// and blocking targets as needed.
    ///
    /// A live lock is retained while attack targets refresh; a dead lock
    /// triggers a replacement search (failing if the skill cannot quick-switch
    /// and its actor target changes). Targets closer than minimum range
    /// trigger a re-search; targets beyond maximum range fail the check even
    /// for quick-switching skills.
    pub(in crate::fight) fn check_attackable(
        &mut self,
        skill_ref: SkillRef,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<bool> {
        // A grouped core searches as its group's slot 0, around what its
        // siblings hold.
        let slot = self.skill(skill_ref).is_grouped().then_some(0);
        self.check_attackable_slot(skill_ref, slot, true, target_search_order)
    }

    pub(in crate::fight) fn check_attackable_slot(
        &mut self,
        skill_ref: SkillRef,
        slot: Option<usize>,
        attacking_check: bool,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<bool> {
        let lock = self.slot_lock_target(skill_ref, slot);
        // Support skills stay attackable as long as their lock is alive.
        if self.skill(skill_ref).kind == SkillKind::Support {
            return Ok(lock.is_some_and(|lock| self.fight_actor_is_alive(lock)));
        }
        // Quick-switch compares the raw actor attack target (which is cleared
        // when firing at a shield, so switching locks behind a shield keeps it null).
        let actor_target = |simulation: &Self| {
            let skill = simulation.skill(skill_ref).group_skill(slot.unwrap_or(0));
            skill.checked_actor_target()
        };
        let before = actor_target(self);
        // The native checker asks IsAirAttack/IsGroundAttack before keeping
        // a live lock; technology removal may have changed those flags.
        if lock.is_some_and(|lock| {
            self.fight_actor(lock).is_some_and(|target| {
                target.alive
                    && self
                        .skill_targets(skill_ref)
                        .is_some_and(|targets| targets.accepts(target.domain))
            })
        }) {
            // Every skill of a group checks whether it gives its lock up but
            // the main skill's own first, which no `ParentSkill` parents: an
            // extra skill's group's first does.
            if let Some(slot) = slot.filter(|&slot| slot > 0 || skill_ref.slot != SkillSlot::Main)
                && attacking_check
                && !self.skill(skill_ref).standalone()
                && self.sibling_yields(skill_ref, slot, target_search_order)?
            {
                return Ok(false);
            }
            self.search_slot_attack_target(skill_ref, slot);
        } else {
            if !self.search_lock_target(skill_ref, slot, target_search_order)? {
                return Ok(false);
            }
            if !self.quick_switch_target(skill_ref) && actor_target(self) != before {
                return Ok(false);
            }
        }
        let Some(target) = self.slot_attack_target(skill_ref, slot) else {
            return Ok(false);
        };
        if self.slot_target_in_attack_area(skill_ref, slot, target) {
            return Ok(true);
        }
        if self.slot_target_in_attack_range(skill_ref, slot, target) {
            // A weapon clamped at the edge of its firing arc re-searches once
            // its search cooldown expires.
            if !(self.weapon_at_arc_edge(skill_ref, slot)
                && self
                    .skill(skill_ref)
                    .group_skill(slot.unwrap_or(0))
                    .search_target_time
                    < 1)
            {
                return Ok(false);
            }
        } else if !self.target_inside_min_range(skill_ref, target) {
            return Ok(false);
        }
        // CheckWhenLoseTarget returns before ResetAttackData when its
        // search finds no lock; the interrupted wind-up keeps elapsed time.
        if !self.search_lock_target(skill_ref, slot, target_search_order)? {
            return Ok(false);
        }
        let attackable = self
            .skill(skill_ref)
            .group_skill(slot.unwrap_or(0))
            .checked_attack_target()
            .is_some_and(|target| self.slot_target_in_attack_area(skill_ref, slot, target));
        if attacking_check && slot.is_none_or(|slot| slot == 0) {
            self.reset_attack_data_on_losing_target(skill_ref, attackable)?;
        }
        Ok(attackable && !self.skill(skill_ref).group_skill(slot.unwrap_or(0)).idle)
    }

    /// Resets the main searcher's attack interval when losing a target during
    /// an active blow, restoring the full wait if no blow in this attack cycle
    /// has completed (unless still winding up on an attackable target).
    fn reset_attack_data_on_losing_target(
        &mut self,
        skill_ref: SkillRef,
        attackable: bool,
    ) -> Result<()> {
        let skill = self.skill(skill_ref);
        let SkillState::Attack(blow) = skill.state else {
            return Ok(());
        };
        // An attacking controller remains current while its performer is
        // releasing a burst or sweep, even with no wind-up or backswing.
        if blow == Blow::Waiting && skill.performer.done() {
            return Ok(());
        }
        let winding_up = matches!(blow, Blow::Before(pending) if self.step_now < pending.step);
        let refresh = skill.performed_count(self.step_now) == 0 && !(winding_up && attackable);
        let started = skill
            .next_attack_step
            .saturating_sub(skill.current_attack_interval);
        let interval = self.draw_attack_interval(skill_ref)?;
        let now = i64::try_from(self.step_now).unwrap_or(i64::MAX);
        let skill = self.skill_mut(skill_ref);
        skill.current_attack_interval = interval;
        // `RefreshAttackInterval(true, refresh)`: a refreshed clock reads the
        // new interval, ready to attack.
        if refresh {
            skill.attack_time_anchor = now - i64::try_from(interval).unwrap_or(i64::MAX);
        }
        skill.next_attack_step = if refresh {
            0
        } else {
            started.saturating_add(interval)
        };
        Ok(())
    }

    /// Effective attack range for a skill slot: non-standalone main-skill
    /// sibling slots add their configured child range bonus (10 m by default)
    /// over the parent skill's range.
    pub(in crate::fight) fn slot_attack_range(
        &self,
        skill_ref: SkillRef,
        slot: Option<usize>,
    ) -> i64 {
        let range = self
            .skill_attack_range(skill_ref)
            .expect("skill owner identity is stable");
        // Main sibling slots extend beyond the parent range by their slot bonus.
        range.saturating_add(match (slot, skill_ref.slot) {
            (Some(slot), SkillSlot::Main) if slot > 0 && !self.skill(skill_ref).standalone() => {
                self.skill(skill_ref)
                    .joined(slot)
                    .map_or(super::MAIN_SLOT_RANGE_ADDEND, |joined| joined.range)
            }
            _ => 0,
        })
    }

    pub(in crate::fight) fn slot_target_in_attack_range(
        &self,
        skill_ref: SkillRef,
        slot: Option<usize>,
        target: FightActorRef,
    ) -> bool {
        if slot.is_none_or(|slot| slot == 0) {
            return self.target_in_attack_range(skill_ref, target);
        }
        let actor_id = skill_ref
            .owner
            .unit_id()
            .expect("only a unit's skill is grouped");
        let source = &self.actors[&actor_id];
        let min_range = self.skill_rules(skill_ref).min_range();
        // A slot firing at a shield checks range to the shield's surface along
        // the line to its lock, as the core does; any other target is measured
        // directly.
        let sibling = self.skill(skill_ref).sibling(slot.unwrap_or(0));
        if let Some(shield) = sibling.shield_target()
            && Some(target) == sibling.lock_target
        {
            return self
                .shield_attack_point(shield, skill_ref, Some(target))
                .is_some_and(|(x_q32, z_q32)| {
                    let distance = native_q32_magnitude(x_q32 - source.x_q32, z_q32 - source.z_q32)
                        .saturating_sub(space_to_q32(source.rules.collision_radius()))
                        .max(0);
                    distance >= space_to_q32(min_range)
                        && distance
                            <= space_to_q32(
                                self.slot_attack_range(skill_ref, slot).saturating_add(
                                    self.skill_rules(skill_ref).extra_shield_range(),
                                ),
                            )
                });
        }
        self.slot_actor_in_attack_range(skill_ref, slot, target)
    }

    /// `IsActorInAttackRange` measures the candidate itself. Unlike
    /// `IsAttackTargetInAttackRange`, a current shield target cannot shorten
    /// that distance while a group allocates its locks.
    pub(in crate::fight) fn slot_actor_in_attack_range(
        &self,
        skill_ref: SkillRef,
        slot: Option<usize>,
        target: FightActorRef,
    ) -> bool {
        let (Some(source), Some(target)) =
            (self.skill_attacker(skill_ref), self.fight_actor(target))
        else {
            return false;
        };
        let distance =
            native_q32_magnitude(target.x_q32 - source.x_q32, target.z_q32 - source.z_q32)
                .saturating_sub(space_to_q32(source.radius))
                .saturating_sub(space_to_q32(target.radius))
                .max(0);
        // Range check tests visibility and bounds only (dead targets are
        // filtered by selection and attackability checks).
        self.skill_reaches_hidden(skill_ref, target.visibility)
            && distance >= space_to_q32(source.min_range)
            && distance <= space_to_q32(self.slot_attack_range(skill_ref, slot))
    }

    /// `IsInAttackRange`'s `isMissing`: the target stands nearer than the
    /// skill's minimum range, the only miss of distance
    /// `CheckWhenLoseTarget` searches again for.
    fn target_inside_min_range(&self, skill_ref: SkillRef, target: FightActorRef) -> bool {
        let (Some(source), Some(target)) =
            (self.skill_attacker(skill_ref), self.fight_actor(target))
        else {
            return false;
        };
        let distance =
            native_q32_magnitude(target.x_q32 - source.x_q32, target.z_q32 - source.z_q32)
                .saturating_sub(space_to_q32(source.radius))
                .saturating_sub(space_to_q32(target.radius))
                .max(0);
        distance < space_to_q32(source.min_range)
    }

    pub(in crate::fight) fn slot_target_in_attack_area(
        &self,
        skill_ref: SkillRef,
        slot: Option<usize>,
        target: FightActorRef,
    ) -> bool {
        if slot.is_none_or(|slot| slot == 0) {
            return self.target_in_attack_area(skill_ref, target);
        }
        let actor_id = skill_ref
            .owner
            .unit_id()
            .expect("only a unit's skill is grouped");
        let actor = &self.actors[&actor_id];
        let skill = self.skill(skill_ref);
        let attack = self.skill_rules(skill_ref);
        let slot = slot.unwrap_or(0);
        // Joined extra-row slots use their own attack half-angle.
        let half_angle = skill
            .joined(slot)
            .map_or(attack.attack_half_angle_mdeg(), |joined| {
                joined.half_angle_mdeg
            });
        // A standalone weapon's skill measures its angle from its own weapon.
        let rotation = if skill.standalone() {
            skill.weapon_rotations_q32[slot]
        } else {
            actor.slot_main_rotation_q32(attack, skill, slot)
        };
        self.slot_target_in_attack_range(skill_ref, Some(slot), target)
            && self.fight_actor(target).is_some_and(|view| {
                view.alive
                    && calculate_angle_q32(
                        rotation,
                        view.x_q32.saturating_sub(actor.x_q32),
                        view.z_q32.saturating_sub(actor.z_q32),
                    )
                    .0 <= mdeg_to_degrees_q32(half_angle)
            })
    }

    fn slot_lock_target(&self, skill_ref: SkillRef, slot: Option<usize>) -> Option<FightActorRef> {
        self.skill(skill_ref).slot_lock(slot.unwrap_or(0))
    }

    fn slot_attack_target(
        &self,
        skill_ref: SkillRef,
        slot: Option<usize>,
    ) -> Option<FightActorRef> {
        self.skill(skill_ref).group_attack_target(slot.unwrap_or(0))
    }

    fn search_slot_attack_target(&mut self, skill_ref: SkillRef, slot: Option<usize>) {
        if let Some(slot) = slot.filter(|&slot| slot > 0) {
            self.refresh_group_walls(skill_ref, slot);
        } else {
            self.search_attack_target(skill_ref);
        }
    }

    fn search_lock_target(
        &mut self,
        skill_ref: SkillRef,
        slot: Option<usize>,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<bool> {
        let Some(slot) = slot else {
            return self.search_normal_lock_target(skill_ref, target_search_order);
        };
        let selected = self.select_group_lock_replacement(skill_ref, slot, target_search_order)?;
        if slot == 0 {
            self.take_from_siblings(skill_ref, selected);
        }
        let idle = selected.is_none();
        let selected = if idle {
            self.select_alive_target(skill_ref, Some(slot))?
        } else {
            selected
        };
        if slot == 0 {
            let skill = self.skill_mut(skill_ref);
            skill.idle = idle;
            skill.write_lock(selected);
            // SearchLockTarget calls ChangeAttackTarget(null) when IsIdle
            // is true, even when ChangeLockTarget(null) changed nothing.
            // This replaces what StopAttack retained after a team change.
            if idle {
                skill.attack_target_left = None;
            }
            self.search_attack_target(skill_ref);
            self.hand_motion_after_lock_search(skill_ref);
        } else {
            let sibling = self.skill_mut(skill_ref).sibling_mut(slot);
            sibling.idle = idle;
            sibling.lock_target = selected;
            sibling.attack_target_left = None;
            self.refresh_group_walls(skill_ref, slot);
            self.hand_standalone_motion(skill_ref, slot);
        }
        Ok(selected.is_some())
    }

    /// Returns whether attack state runs an attackability check on this tick:
    /// true between blows, during attack-point windup, and on the landing tick
    /// before release; false mid-burst or during backswing.
    pub(in crate::fight) fn between_blows(
        &self,
        skill_ref: SkillRef,
        slot: Option<usize>,
        step: u64,
    ) -> bool {
        let skill = self.skill(skill_ref).group_skill(slot.unwrap_or(0));
        let waiting = skill.pending().is_none()
            && skill.performer.pending().is_empty()
            && !skill.performer.sweeping()
            && skill
                .backswing_finish_step()
                .is_none_or(|finish| finish < step);
        let winding_up = skill.pending().is_some_and(|pending| step <= pending.step)
            && self.skill_rules(skill_ref).impact.windup_interrupt
                != mechcore_document::skills::WindupInterrupt::Uninterruptible;
        skill.phase() == FightSkillPhase::Attack && (waiting || winding_up)
    }

    /// Returns whether an uninterruptible-windup skill is currently winding up
    /// its blow (uninterruptible windups skip target checks until release).
    pub(in crate::fight) fn self_splash_winding_up(&self, skill_ref: SkillRef, step: u64) -> bool {
        self.skill_attack_rules(skill_ref).is_some_and(|attack| {
            attack.impact.windup_interrupt
                == mechcore_document::skills::WindupInterrupt::Uninterruptible
        }) && self
            .skill(skill_ref)
            .pending()
            .is_some_and(|pending| step <= pending.step)
    }

    /// Returns whether the first perform of a blow is interrupted because the
    /// lock is no longer normally visible (even when aiming at a live wall).
    /// Projectiles and pre-burst launches interrupt on non-Normal visibility;
    /// direct performers only interrupt on `Hide` (never for uninterruptible
    /// windups); sweeps never interrupt; active target shields allow performing.
    pub(in crate::fight) fn attack_start_interrupted(
        &self,
        skill_ref: SkillRef,
        slot: Option<usize>,
    ) -> bool {
        let skill = self.skill(skill_ref).group_skill(slot.unwrap_or(0));
        skill.kind != SkillKind::Sweep
            && (skill.kind == SkillKind::Projectile
                || self.skill_rules(skill_ref).impact.windup_interrupt
                    != mechcore_document::skills::WindupInterrupt::Uninterruptible)
            && skill.shield_target().is_none()
            && if skill.kind == SkillKind::Projectile {
                skill.lock_target.is_none_or(|lock| {
                    self.fight_actor(lock).is_none_or(|target| {
                        !target.alive || target.visibility != Visibility::Normal
                    })
                })
            } else {
                skill.lock_target.is_some_and(|lock| {
                    self.fight_actor(lock)
                        .is_some_and(|target| target.visibility == Visibility::Hide)
                })
            }
    }

    /// Attack-state attackability check: ends immediately if attacking a
    /// fallen construction block, if a preemptive skill already fired once, or
    /// if [`Self::check_attackable_slot`] returns false. Dead units, towers,
    /// and interceptors proceed to replacement checking.
    pub(in crate::fight) fn attack_state_check_attackable(
        &mut self,
        skill_ref: SkillRef,
        slot: Option<usize>,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<bool> {
        // `between_blows` also includes the wind-up. The native enable check
        // only runs with the attack controller idle, so a pending blow keeps
        // its effect and finishes before a disabled skill ends its attack.
        let skill = self.skill(skill_ref).group_skill(slot.unwrap_or(0));
        if skill.disabled && skill.pending().is_none() {
            return Ok(false);
        }
        // Preemptive skills attack once and fail the check after performing.
        if self.skill_is_preemptive(skill_ref) && skill.performed() {
            return Ok(false);
        }
        if self.attacks_fallen_construction(skill_ref, slot) {
            return Ok(false);
        }
        match slot {
            Some(slot) => {
                self.check_attackable_slot(skill_ref, Some(slot), true, target_search_order)
            }
            None => self.check_attackable(skill_ref, target_search_order),
        }
    }

    /// Returns whether the skill slot's raw actor target is a fallen
    /// construction block.
    pub(in crate::fight) fn attacks_fallen_construction(
        &self,
        skill_ref: SkillRef,
        slot: Option<usize>,
    ) -> bool {
        let target = match slot {
            Some(slot) => self.slot_attack_target(skill_ref, Some(slot)),
            None => self.skill(skill_ref).attack_target(),
        };
        // Read the raw actor target field; shield targets leave it empty so
        // dead locks reach the normal replacement check.
        let skill = self.skill(skill_ref).group_skill(slot.unwrap_or(0));
        target
            .filter(|_| skill.shield_target().is_none())
            .is_some_and(|target| {
                self.is_construction(target) && !self.fight_actor_is_alive(target)
            })
    }

    /// Returns whether an arc-constrained weapon is currently clamped at
    /// either boundary of its firing arc.
    fn weapon_at_arc_edge(&self, skill_ref: SkillRef, slot: Option<usize>) -> bool {
        let FightActorRef::Unit(actor_id) = skill_ref.owner else {
            return false;
        };
        let actor = &self.actors[&actor_id];
        let slot = slot.unwrap_or(0);
        let (arc, rotation, mount) = match skill_ref.slot {
            SkillSlot::Main => (
                actor
                    .rules
                    .attack
                    .weapons
                    .arcs
                    .as_ref()
                    .and_then(|arcs| arcs.get(slot)),
                actor.skills.main.weapon_rotations_q32.get(slot),
                actor.rules.attack.weapons.mount,
            ),
            SkillSlot::Extra(index) => {
                let extra = &actor.skills.extras[index];
                (
                    extra.arc(slot),
                    extra.skill.weapon_rotations_q32.get(slot),
                    extra.rules.attack.weapons.mount,
                )
            }
        };
        let (Some(arc), Some(&rotation)) = (arc, rotation) else {
            return false;
        };
        let (Some(left), Some(right)) = (arc.left, arc.right) else {
            return false;
        };
        let parent = match (mount, actor.turret_rotation()) {
            (crate::rules::WeaponMount::MechBody, Some(turret)) => turret,
            _ => actor.body_rotation_q32,
        };
        let rest = parent.saturating_add(i64::from(arc.default) << 32);
        let min = clamp_rotation(rest.saturating_sub(i64::from(left) << 32));
        let max = clamp_rotation(rest.saturating_add(i64::from(right) << 32));
        !fpoint_equal(min, 0)
            && !fpoint_equal(max, 360_i64 << 32)
            && (fpoint_equal(rotation, min) || fpoint_equal(rotation, max))
    }

    /// Ends an active attack: drops the lock while preserving cooling aim,
    /// then enters cooling (or idle immediately when cooling duration is zero).
    pub(in crate::fight) fn finish_attack(
        &mut self,
        skill_ref: SkillRef,
        step: u64,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<()> {
        // A side arm whose turn it is, with no blow under way, gives the turn
        // back.
        let skill = self.skill(skill_ref);
        if skill.pending().is_none()
            && skill
                .backswing_finish_step()
                .is_none_or(|finish| finish < step)
            && self.can_fire_by_take_turns(skill_ref)
        {
            self.force_side_arm_end_fire_turn(skill_ref);
        }
        let cooling_steps = native_time_units_to_steps(
            self.skill_attack_rules(skill_ref)
                .expect("skill owner identity is stable")
                .cooling_time_units(),
        );
        if cooling_steps == 0 {
            return self.enter_idle_clearing_targets(skill_ref, target_search_order);
        }
        let skill = self.skill_mut(skill_ref);
        // A skill firing at a shield has no attack target to go on naming.
        let fired_at = skill.checked_actor_target();
        skill.drop_lock();
        skill.set_phase(FightSkillPhase::Idle);
        skill.set_backswing_finish_step(None);
        skill.set_pending(None);
        if cooling_steps > 0 {
            skill.set_cooling(Some((step, fired_at)));
        }
        // A standalone weapon's skill leaves the motion to the batch.
        if skill.standalone() {
            return Ok(());
        }
        self.cool_motion(skill_ref);
        Ok(())
    }

    /// Transitions unit motion to idle when a skill cools without a lock,
    /// leaving units with an active waypoint command to update in motion.
    pub(in crate::fight) fn cool_motion(&mut self, skill_ref: SkillRef) {
        if let Some(actor) = self.moving_mut(skill_ref) {
            // TransitionState updates its ability and enters the queued state;
            // it does not ask whether the motion's skill became idle meanwhile.
            if actor.motion.state == MotionState::Transitioning {
                return;
            }
            // Waypoint commands manage their own motion transitions.
            if actor.command.is_some() {
                return;
            }
            let entered_idle = actor.motion.state != MotionState::Idle;
            actor.lose_target_motion(entered_idle);
        }
    }

    /// Resolves a mid-tick lock replacement search: reuses pre-calculated
    /// tick-start scores when prepared for this skill (falling back to a live
    /// full search via [`Simulation::select_normal_target_with_order`] if the
    /// prepared candidate died), or scores live positions otherwise.
    pub(in crate::fight) fn select_lock_replacement(
        &mut self,
        skill_ref: SkillRef,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<Option<FightActorRef>> {
        let prepared = self.prepared_at_tick_start(skill_ref);
        self.select_normal_target_with_order(skill_ref, target_search_order, !prepared)
    }

    /// `SearchLockTarget` followed by `SearchAttackTarget`, as the checker
    /// runs them; no lock found clears the targets.
    pub(in crate::fight) fn search_normal_lock_target(
        &mut self,
        skill_ref: SkillRef,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<bool> {
        if !self.search_skill_lock_target(skill_ref, target_search_order)? {
            return Ok(false);
        }
        self.search_attack_target(skill_ref);
        Ok(true)
    }

    /// Updates a skill's lock target and forwards it to unit motion while
    /// preserving the existing attack target unless no lock is found.
    pub(in crate::fight) fn search_skill_lock_target(
        &mut self,
        skill_ref: SkillRef,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<bool> {
        let selected = match self.side_arm_lock_for_main(skill_ref) {
            Some(side_arm_lock) => Some(side_arm_lock),
            None => self.select_lock_replacement(skill_ref, target_search_order)?,
        };
        let idle = selected.is_none();
        let selected = if idle {
            self.select_alive_target(skill_ref, None)?
        } else {
            selected
        };
        let firing_at = self.skill(skill_ref).checked_actor_target();
        let skill = self.skill_mut(skill_ref);
        skill.idle = idle;
        let Some(selected) = selected else {
            skill.drop_lock();
            self.hand_motion_after_lock_search(skill_ref);
            return Ok(false);
        };
        skill.write_lock(Some(selected));
        // `ChangeLockTarget` alone: the cached actor target stays, including
        // null when SearchAttackTarget replaced it with a shield. Retaining
        // the unit behind that shield instead stops a preemptive skill's
        // motion in range of the old unit (corpus 506/r6).
        skill.kept_attack_target =
            (!idle && firing_at != Some(selected)).then_some((firing_at, selected));
        self.hand_motion_after_lock_search(skill_ref);
        Ok(true)
    }

    /// Enters idle state clearing all actor and shield targets; if the unit
    /// has an underground move ability with an active move behaviour and no
    /// live lock, performs an immediate re-search and resets the search timer.
    pub(in crate::fight) fn enter_idle_clearing_targets(
        &mut self,
        skill_ref: SkillRef,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<()> {
        let skill = self.skill_mut(skill_ref);
        skill.drop_lock();
        // Clear any retained shield target alongside actor targets.
        skill.target_shield = None;
        skill.set_phase(FightSkillPhase::Idle);
        skill.search_target_time = 0;
        skill.set_backswing_finish_step(None);
        skill.set_pending(None);
        let command_active = skill_ref.owner.unit_id().is_some_and(|actor_id| {
            let actor = &self.actors[&actor_id];
            actor.underground.is_some() && actor.command.is_some()
        });
        if command_active {
            self.search_skill_lock_target(skill_ref, target_search_order)?;
            // Reset search timer after immediate search to hold the new lock while turning.
            self.skill_mut(skill_ref).search_target_time = SEARCH_TARGET_RESET_TICKS;
            if self.skill(skill_ref).lock_target.is_some() {
                self.search_attack_target(skill_ref);
            }
        }
        let skill = self.skill(skill_ref);
        if skill.standalone() {
            return Ok(());
        }
        self.cool_motion(skill_ref);
        Ok(())
    }

    /// Returns the nearest enemy construction block obstructing the line of
    /// fire between the attacker and `target` within the slot's range (and
    /// beyond minimum range), skipping skills that cannot attack buildings.
    pub(in crate::fight) fn wall_in_the_way(
        &self,
        skill_ref: SkillRef,
        slot: Option<usize>,
        target: FightActorRef,
        shield: Option<u64>,
    ) -> Option<u64> {
        let point = if let Some(shield) = shield {
            let (x, z, _) = self.shield_transform(shield)?;
            (x, z)
        } else {
            let aimed = self.fight_actor(target)?;
            (aimed.x_q32, aimed.z_q32)
        };
        self.wall_in_the_way_at(skill_ref, slot, point)
            .filter(|&wall| {
                shield
                    .is_none_or(|shield| !self.shield_holds(shield, FightActorRef::Building(wall)))
            })
    }

    /// [`Self::wall_in_the_way`] of the line to a point.
    pub(in crate::fight) fn wall_in_the_way_at(
        &self,
        skill_ref: SkillRef,
        slot: Option<usize>,
        (aimed_x_q32, aimed_z_q32): (i64, i64),
    ) -> Option<u64> {
        // Evaluated against the calling skill's own reach (which may differ
        // from the unit's main weapon).
        let actor = self.skill_attacker(skill_ref)?;
        // Only ground-targeting skills are obstructed by wall constructions.
        if !actor.targets.ground {
            return None;
        }
        let range = self.slot_attack_range(skill_ref, slot);
        // A wall is considered when within edge-to-edge reach: the attacker's
        // range plus its own radius and the block's radius.
        let reach = space_to_q32(range.saturating_add(actor.radius));
        let width = space_to_q32(WALL_IN_THE_WAY_WIDTH);
        let min_range = space_to_q32(actor.min_range);
        let mut nearest: Option<(i64, u64)> = None;
        for building in &self.buildings {
            // `PrepareWalls` takes a construction that answers
            // `IsEnableBlock`: a turret is not in the way.
            if building.building_type_id != CONSTRUCTION_BUILDING_TYPE
                || !self
                    .rvo
                    .passable_constructions
                    .contains(&building.building_id)
                || building.team_id == actor.team
                || !building_alive(building)
                || !building.targetable
            {
                continue;
            }
            let distance = native_q32_magnitude(
                building.position.x.saturating_sub(actor.x_q32),
                building.position.z.saturating_sub(actor.z_q32),
            );
            if distance > reach.saturating_add(building.bounds_width / 2) {
                continue;
            }
            // Skip blocks whose centre lies closer than the skill's minimum
            // range when one is configured.
            if min_range > 0 && distance < min_range {
                continue;
            }
            if !line_overlaps_circle_q32(
                super::super::rvo::FixedVec2 {
                    x: actor.x_q32,
                    y: actor.z_q32,
                },
                super::super::rvo::FixedVec2 {
                    x: aimed_x_q32,
                    y: aimed_z_q32,
                },
                width.saturating_mul(2),
                super::super::rvo::FixedVec2 {
                    x: building.position.x,
                    y: building.position.z,
                },
                0,
            ) {
                continue;
            }
            // Skip only strictly farther blocks; ties under tolerant Q32.32
            // comparison replace the previous candidate.
            if nearest.is_none_or(|(best, _)| !fpoint_less_than(best, distance)) {
                nearest = Some((distance, building.building_id));
            }
        }
        nearest
            .map(|(_, building_id)| building_id)
            .filter(|&id| self.tower_attackable(skill_ref, FightActorRef::Building(id)))
    }
}
