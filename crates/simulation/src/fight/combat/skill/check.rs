//! Skill attackability checks, slot range/angle tests, lock replacement, and
//! attack exit / cooling transitions.

use super::*;
use crate::rules::CONSTRUCTION_BUILDING_TYPE;

/// Half-width plus block radius for the line/circle blocking-wall check, in
/// space units (millimetres).
pub(in crate::fight) const WALL_IN_THE_WAY_WIDTH: i64 = 11_500;

impl Simulation {
    /// Refreshes which enemy blocking construction, if any, obstructs
    /// `skill_ref`'s line of fire toward its lock without altering the lock
    /// (except on non-grouped/standalone skills whose owner uses `mech_search`,
    /// or fusillade groups that share targets).
    pub(in crate::fight) fn search_attack_target(&mut self, skill_ref: SkillRef) {
        let lock = self.skill(skill_ref).lock_target;
        let lock_shield = lock.and_then(|target| {
            self.blocking_shield_for_skill(skill_ref, None, target)
                .map(|shield_id| (shield_id, target))
        });
        let found = lock.and_then(|target| {
            let wall = if let Some(wall) = self.skill(skill_ref).nearest_wall {
                Some(wall)
            } else {
                let aimed_pos = if let Some((shield_id, _)) = lock_shield {
                    let s = self.shields.get(shield_id)?;
                    (s.x_q32, s.z_q32)
                } else {
                    let aimed = self.fight_actor(target)?;
                    (aimed.x_q32, aimed.z_q32)
                };
                let wall = self.wall_in_the_way_at(skill_ref, None, aimed_pos);
                self.skill_mut(skill_ref).nearest_wall = wall;
                wall
            };
            wall.map(|building| (building, target))
        });
        let found = found.filter(|&(wall, _)| {
            lock_shield.is_none_or(|(shield_id, _)| {
                let Some(shield) = self.shields.get(shield_id) else {
                    return true;
                };
                let Some(actor) = self.fight_actor(FightActorRef::Building(wall)) else {
                    return true;
                };
                !shield.contains_3d(actor.x_q32, 0, actor.z_q32)
            })
        });
        let (in_the_way, shield_target) = if found.is_some() {
            (found, None)
        } else {
            (None, lock_shield)
        };
        self.skill_mut(skill_ref).in_the_way = in_the_way;
        self.skill_mut(skill_ref).shield_target = shield_target;
        self.skill_mut(skill_ref).kept_attack_target = None;
        if let Some((wall, _)) = in_the_way
            && self.skill_owner_mech_search_enabled(skill_ref)
            && (!self.skill(skill_ref).is_multi_target_group()
                || self.skill(skill_ref).standalone())
        {
            self.skill_mut(skill_ref)
                .write_lock(Some(FightActorRef::Building(wall)));
        }
        if let Some((wall, _)) = in_the_way
            && self.skill(skill_ref).fusillade()
        {
            self.hand_fusillade_wall(skill_ref, wall);
        }
    }

    pub(in crate::fight) fn skill_owner_mech_search_enabled(&self, skill_ref: SkillRef) -> bool {
        skill_ref
            .owner
            .unit_id()
            .is_some_and(|id| self.actors[&id].rules.mech_search)
    }

    /// Propagates the core slot's obstructing wall to sibling slots in a
    /// fusillade group that permits sharing targets.
    fn hand_fusillade_wall(&mut self, skill_ref: SkillRef, wall: u64) {
        let shares = self
            .skill_attack_rules(skill_ref)
            .is_some_and(|attack| attack.weapons.allow_same_target.unwrap_or(false));
        if !shares {
            return;
        }
        for sibling in self.skill_mut(skill_ref).siblings_mut() {
            sibling.lock_target = Some(FightActorRef::Building(wall));
            sibling.in_the_way = None;
            sibling.attack_target_left = None;
        }
    }

    fn search_slot_attack_target(&mut self, skill_ref: SkillRef, slot: Option<usize>) {
        if let Some(slot) = slot.filter(|&slot| slot > 0) {
            if self.skill(skill_ref).is_alternating() {
                self.refresh_alternating_walls(skill_ref);
            } else {
                self.refresh_group_walls(skill_ref, slot);
            }
        } else {
            self.search_attack_target(skill_ref);
        }
    }

    /// Checks whether a skill can continue attacking, re-evaluating its lock
    /// and obstructing walls as needed.
    ///
    /// A live lock is retained while attack targets refresh; a dead lock
    /// triggers a replacement search (failing if the skill cannot quick-switch
    /// and its target changes). Targets closer than minimum range trigger a
    /// re-search; targets beyond maximum range fail the check even for
    /// quick-switching skills.
    pub(in crate::fight) fn check_attackable(
        &mut self,
        skill_ref: SkillRef,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<bool> {
        let slot = self.skill(skill_ref).is_multi_target_group().then_some(0);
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
        let actor_target = |simulation: &Self| {
            simulation
                .skill(skill_ref)
                .group_skill(slot.unwrap_or(0))
                .checked_actor_target()
        };
        let before = actor_target(self);
        if lock.is_some_and(|lock| {
            self.fight_actor(lock).is_some_and(|target| {
                target.alive
                    && self
                        .skill_targets(skill_ref)
                        .is_some_and(|targets| targets.accepts(target.domain))
            })
        }) {
            if let Some(slot) = slot.filter(|&slot| slot > 0 || skill_ref.slot != SkillSlot::Main)
                && attacking_check
                && self.skill(skill_ref).is_multi_target_group()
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
    /// sibling slots add their joined range offset or [`MAIN_SLOT_RANGE_ADDEND`]
    /// (10 m) over slot 0's range.
    pub(in crate::fight) fn slot_attack_range(
        &self,
        skill_ref: SkillRef,
        slot: Option<usize>,
    ) -> i64 {
        let range = self
            .skill_attack_range(skill_ref)
            .expect("skill owner identity is stable");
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
        let s = slot.unwrap_or(0);
        if let Some((shield_id, _)) = self.skill(skill_ref).sibling(s).active_shield_target() {
            return self.skill_shield_in_attack_range(skill_ref, Some(s), shield_id, Some(target));
        }
        self.slot_actor_in_attack_range(skill_ref, slot, target)
    }

    /// Edge-to-edge range and visibility test for `slot` against `target`.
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
        self.skill_reaches_hidden(skill_ref, target.visibility)
            && distance >= space_to_q32(source.min_range)
            && distance <= space_to_q32(self.slot_attack_range(skill_ref, slot))
    }

    /// Returns whether `target` stands strictly closer than `skill_ref`'s minimum range.
    fn target_inside_min_range(&self, skill_ref: SkillRef, target: FightActorRef) -> bool {
        let Some(source) = self.skill_attacker(skill_ref) else {
            return false;
        };
        let aim = self
            .skill(skill_ref)
            .active_shield_target()
            .filter(|&(id, _)| self.shields.is_active(id))
            .and_then(|(id, _)| self.shield_range_target(skill_ref, id, Some(target)))
            .or_else(|| {
                self.fight_actor(target)
                    .map(|v| (v.x_q32, v.z_q32, v.radius))
            });
        aim.is_some_and(|(x, z, radius)| {
            native_q32_magnitude(
                x.saturating_sub(source.x_q32),
                z.saturating_sub(source.z_q32),
            )
            .saturating_sub(space_to_q32(source.radius))
            .saturating_sub(space_to_q32(radius))
            .max(0)
                < space_to_q32(source.min_range)
        })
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
        let s = slot.unwrap_or(0);
        if let Some((shield_id, _)) = self.skill(skill_ref).sibling(s).active_shield_target() {
            return self.skill_shield_in_attack_range(skill_ref, Some(s), shield_id, Some(target))
                && self.skill_shield_in_attack_angle(skill_ref, Some(s), shield_id, Some(target));
        }
        let actor_id = skill_ref
            .owner
            .unit_id()
            .expect("only a unit's skill is grouped");
        let actor = &self.actors[&actor_id];
        let skill = self.skill(skill_ref);
        let attack = self.skill_rules(skill_ref);
        let slot = slot.unwrap_or(0);
        let half_angle = skill
            .joined(slot)
            .map_or(attack.attack_half_angle_mdeg(), |joined| {
                joined.half_angle_mdeg
            });
        let rotation = if skill.standalone() || skill.joined(slot).is_some_and(|j| j.own_transform)
        {
            skill.weapon_rotations_q32[attack.weapons.first_weapon_for_member(slot)]
        } else {
            actor.slot_main_rotation_q32(attack, skill, slot)
        };
        self.slot_actor_in_attack_range(skill_ref, Some(slot), target)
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

    /// Checks whether `target` is inside member `slot`'s attack range and angle
    /// directly against the actor (ignoring any active shield target override).
    pub(in crate::fight) fn slot_actor_in_attack_area(
        &self,
        skill_ref: SkillRef,
        slot: usize,
        target: FightActorRef,
    ) -> bool {
        if slot == 0 {
            return self.actor_in_attack_area(skill_ref, target);
        }
        let Some(actor_id) = skill_ref.owner.unit_id() else {
            return false;
        };
        let actor = &self.actors[&actor_id];
        let skill = self.skill(skill_ref);
        let attack = self.skill_rules(skill_ref);
        let half_angle = skill
            .joined(slot)
            .map_or(attack.attack_half_angle_mdeg(), |joined| {
                joined.half_angle_mdeg
            });
        let rotation = if skill.standalone() || skill.joined(slot).is_some_and(|j| j.own_transform)
        {
            skill.weapon_rotations_q32[attack.weapons.first_weapon_for_member(slot)]
        } else {
            actor.slot_main_rotation_q32(attack, skill, slot)
        };
        self.slot_actor_in_attack_range(skill_ref, Some(slot), target)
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

    fn search_lock_target(
        &mut self,
        skill_ref: SkillRef,
        slot: Option<usize>,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<bool> {
        let Some(slot) = slot else {
            return self.search_normal_lock_target(skill_ref, target_search_order);
        };
        if slot > 0 && self.skill(skill_ref).is_alternating() {
            let found = self.search_alternating_lock(skill_ref, target_search_order)?;
            if found {
                self.refresh_alternating_walls(skill_ref);
            }
            return Ok(found);
        }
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
            && skill.performer.pending_empty()
            && !skill.performer.sweeping()
            && skill
                .backswing_finish_step()
                .is_none_or(|finish| finish < step);
        let winding_up = skill.pending().is_some_and(|pending| step <= pending.step)
            && self.skill_rules(skill_ref).impact.windup_interrupt
                != mechcore_modpack::skills::WindupInterrupt::Uninterruptible;
        skill.phase() == FightSkillPhase::Attack && (waiting || winding_up)
    }

    /// Returns whether an uninterruptible-windup skill is currently winding up its blow.
    pub(in crate::fight) fn self_splash_winding_up(&self, skill_ref: SkillRef, step: u64) -> bool {
        self.skill_attack_rules(skill_ref).is_some_and(|attack| {
            attack.impact.windup_interrupt
                == mechcore_modpack::skills::WindupInterrupt::Uninterruptible
        }) && self
            .skill(skill_ref)
            .pending()
            .is_some_and(|pending| step <= pending.step)
    }

    /// Returns whether the first perform of a blow is interrupted because the
    /// lock is no longer normally visible (projectiles interrupt on non-Normal
    /// visibility; direct skills interrupt on `Hide`; sweeps never interrupt).
    pub(in crate::fight) fn attack_start_interrupted(
        &self,
        skill_ref: SkillRef,
        slot: Option<usize>,
    ) -> bool {
        let skill = self.skill(skill_ref).group_skill(slot.unwrap_or(0));
        skill.kind != SkillKind::Sweep
            && (skill.kind == SkillKind::Projectile
                || self.skill_rules(skill_ref).impact.windup_interrupt
                    != mechcore_modpack::skills::WindupInterrupt::Uninterruptible)
            && skill.active_shield_target().is_none()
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

    /// Returns whether `skill_ref` (or grouped `slot`) is currently targeting
    /// a fortification construction that has already been destroyed.
    pub(in crate::fight) fn attacks_fallen_construction(
        &self,
        skill_ref: SkillRef,
        slot: Option<usize>,
    ) -> bool {
        let target = match slot {
            Some(slot) => self.slot_attack_target(skill_ref, Some(slot)),
            None => self.skill(skill_ref).attack_target(),
        };
        let skill = self.skill(skill_ref).group_skill(slot.unwrap_or(0));
        target
            .filter(|_| skill.active_shield_target().is_none())
            .is_some_and(|target| {
                self.is_construction(target) && !self.fight_actor_is_alive(target)
            })
    }

    /// Attack-state attackability check: fails immediately when attacking a
    /// fallen construction before delegating to [`Self::check_attackable_slot`].
    pub(in crate::fight) fn attack_state_check_attackable(
        &mut self,
        skill_ref: SkillRef,
        slot: Option<usize>,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<bool> {
        // An EMP-disabled skill finishes an already-pending blow before ending its attack.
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

    /// Returns whether an arc-constrained weapon is currently clamped at
    /// either boundary of its firing arc.
    fn weapon_at_arc_edge(&self, skill_ref: SkillRef, slot: Option<usize>) -> bool {
        let FightActorRef::Unit(actor_id) = skill_ref.owner else {
            return false;
        };
        let actor = &self.actors[&actor_id];
        let slot = slot.unwrap_or(0);
        let (arc, rotation, mount) = match skill_ref.slot {
            SkillSlot::Main => {
                let weapon_idx = actor.rules.attack.weapons.first_weapon_for_member(slot);
                (
                    actor
                        .rules
                        .attack
                        .weapons
                        .arcs
                        .as_ref()
                        .and_then(|arcs| arcs.get(weapon_idx)),
                    actor.skills.main.weapon_rotations_q32.get(weapon_idx),
                    actor.rules.attack.weapons.mount,
                )
            }
            SkillSlot::Extra(index) => {
                let Some(extra) = self.extra_skills.get(&actor_id).and_then(|v| v.get(index))
                else {
                    return false;
                };
                let weapon_idx = extra.attack.weapons.first_weapon_for_member(slot);
                (
                    extra.arc(weapon_idx),
                    actor.skills.extras[index]
                        .weapon_rotations_q32
                        .get(weapon_idx),
                    extra.attack.weapons.mount,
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
        let cooling_steps = native_time_units_to_steps(
            self.skill_attack_rules(skill_ref)
                .expect("skill owner identity is stable")
                .cooling_time_units(),
        );
        if cooling_steps == 0 {
            self.enter_idle_clearing_targets(skill_ref, target_search_order)?;
            return Ok(());
        }
        let skill = self.skill_mut(skill_ref);
        let fired_at = if skill.active_shield_target().is_some() {
            None
        } else {
            skill.checked_attack_target()
        };
        skill.drop_lock();
        skill.set_phase(FightSkillPhase::Idle);
        skill.set_backswing_finish_step(None);
        skill.set_pending(None);
        skill.set_cooling(Some((step, fired_at)));
        if skill.standalone() {
            return Ok(());
        }
        self.cool_motion(skill_ref);
        Ok(())
    }

    /// Records that the main skill cooled without a lock so `step_motion`
    /// transitions unit motion to idle unless an extra skill claims
    /// `motion_attacker` on the same tick, leaving units with an active
    /// waypoint command to update in motion.
    pub(in crate::fight) fn cool_motion(&mut self, skill_ref: SkillRef) {
        if skill_ref
            .owner
            .unit_id()
            .is_some_and(|id| self.has_waypoint_command(id))
        {
            return;
        }
        if let Some(actor) = self.moving_mut(skill_ref) {
            if actor.motion.state == MotionState::Transitioning {
                return;
            }
            actor.skills.main_cooled_motion = true;
        }
    }

    /// Applies a deferred main-skill cool-motion transition to idle.
    pub(in crate::fight) fn apply_cool_motion(&mut self, actor_id: u64) {
        if self.has_waypoint_command(actor_id) {
            return;
        }
        let Some(actor) = self.actors.get_mut(&actor_id) else {
            return;
        };
        if actor.motion.state == MotionState::Transitioning {
            return;
        }
        let entered_idle = actor.motion.state != MotionState::Idle;
        actor.lose_target_motion(entered_idle, false);
    }

    /// Resolves a mid-tick lock replacement search using prepared tick-start
    /// scores when eligible, or live positions otherwise.
    pub(in crate::fight) fn select_lock_replacement(
        &mut self,
        skill_ref: SkillRef,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<Option<FightActorRef>> {
        let prepared = self.prepared_at_tick_start(skill_ref);
        self.select_normal_target_with_order(skill_ref, target_search_order, !prepared)
    }

    /// Updates a skill's lock target without refreshing line-of-fire walls.
    pub(in crate::fight) fn search_skill_lock_target(
        &mut self,
        skill_ref: SkillRef,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<bool> {
        let selected = match self.alternating_lock_for_main(skill_ref) {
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
        skill.kept_attack_target =
            (!idle && firing_at != Some(selected)).then_some((firing_at, selected));
        self.hand_motion_after_lock_search(skill_ref);
        Ok(true)
    }

    /// Updates a skill's lock target, refreshes blocking walls, and forwards
    /// the lock to unit motion.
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

    /// Finds the nearest enemy blocking wall obstructing `skill_ref`'s line of
    /// fire toward `target`.
    pub(in crate::fight) fn wall_in_the_way(
        &self,
        skill_ref: SkillRef,
        slot: Option<usize>,
        target: FightActorRef,
    ) -> Option<u64> {
        let aimed = self.fight_actor(target)?;
        self.wall_in_the_way_at(skill_ref, slot, (aimed.x_q32, aimed.z_q32))
    }

    /// Finds the nearest enemy blocking wall within reach whose centre lies
    /// within [`WALL_IN_THE_WAY_WIDTH`] of the segment from the attacker to
    /// `(aimed_x_q32, aimed_z_q32)`.
    pub(in crate::fight) fn wall_in_the_way_at(
        &self,
        skill_ref: SkillRef,
        slot: Option<usize>,
        (aimed_x_q32, aimed_z_q32): (i64, i64),
    ) -> Option<u64> {
        let actor = self.skill_attacker(skill_ref)?;
        // Only ground-targeting skills are obstructed by wall constructions.
        if !actor.targets.ground {
            return None;
        }
        let range = self.slot_attack_range(skill_ref, slot);
        let reach = space_to_q32(range.saturating_add(actor.radius));
        let width = space_to_q32(WALL_IN_THE_WAY_WIDTH);
        let min_range = space_to_q32(actor.min_range);
        let mut nearest: Option<(i64, u64)> = None;
        for building in &self.buildings {
            // Only blocking fortifications (walls, not turrets) obstruct line of fire.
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
            // Ties under tolerant Q32.32 comparison replace the previous candidate.
            if nearest.is_none_or(|(best, _)| !fpoint_less_than(best, distance)) {
                nearest = Some((distance, building.building_id));
            }
        }
        nearest
            .map(|(_, building_id)| building_id)
            .filter(|&id| self.tower_attackable(skill_ref, FightActorRef::Building(id)))
    }

    /// Enters idle state clearing targets and cooling motion. If the owner's
    /// movement policy requests immediate re-search on waypoint target loss,
    /// performs an immediate re-search and resets the search timer.
    pub(in crate::fight) fn enter_idle_clearing_targets(
        &mut self,
        skill_ref: SkillRef,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<()> {
        let skill = self.skill_mut(skill_ref);
        skill.drop_lock();
        skill.shield_target = None;
        skill.set_phase(FightSkillPhase::Idle);
        skill.search_target_time = 0;
        skill.set_backswing_finish_step(None);
        skill.set_pending(None);
        let command_active = skill_ref.owner.unit_id().is_some_and(|actor_id| {
            self.actors[&actor_id].movement_researches_on_waypoint_target_loss()
                && self.has_waypoint_command(actor_id)
        });
        if command_active {
            self.search_skill_lock_target(skill_ref, target_search_order)?;
            self.skill_mut(skill_ref).search_target_time = SEARCH_TARGET_RESET_TICKS;
            if self.skill(skill_ref).lock_target.is_some() {
                self.search_attack_target(skill_ref);
            }
        }
        if self.skill(skill_ref).standalone() {
            return Ok(());
        }
        self.cool_motion(skill_ref);
        Ok(())
    }
}
