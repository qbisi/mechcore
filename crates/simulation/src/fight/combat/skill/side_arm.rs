//! Side-arm extra weapon skills alternating fire turns with the unit's main skill.
//!
//! When the main skill starts a blow, it yields the firing turn to the side arm
//! after `side_arm.fire_delay` ticks. Neither weapon starts a blow out of turn;
//! if the side arm cannot fire (disabled, locked, cooling, reloading, or target
//! out of area), it immediately yields the turn back to the main skill. Side
//! arms search for secondary targets within their configured search radius
//! around the main skill's locked target.

use super::*;
use crate::fight::search::{Scoring, TargetScorer, target_edge_distance_q32};
use crate::rules::AttackTargets;

impl Simulation {
    /// Returns whether `skill_ref` is scheduled as a side arm.
    pub(in crate::fight) fn is_side_arm(&self, skill_ref: SkillRef) -> bool {
        self.skill_rules(skill_ref).weapons.is_side_arm
    }

    /// Returns the unit's side-arm extra skill, if it has one.
    fn side_arm(&self, owner: FightActorRef) -> Option<SkillRef> {
        let actor_id = owner.unit_id()?;
        self.extra_skills
            .get(&actor_id)?
            .iter()
            .position(|extra| extra.attack.weapons.is_side_arm)
            .map(|index| SkillRef {
                owner,
                slot: SkillSlot::Extra(index),
            })
    }

    /// Decrements the side-arm fire delay on a main skill before updating its state.
    pub(in crate::fight) fn count_side_arm_fire_delay(&mut self, owner: FightActorRef) {
        if self.side_arm(owner).is_none() {
            return;
        }
        let main = self.skill_mut(SkillRef::main(owner));
        main.side_arm_fire_delay = main.side_arm_fire_delay.saturating_sub(1);
    }

    /// Returns whether `skill_ref` is currently permitted to start a blow under
    /// main/side-arm turn alternation.
    pub(in crate::fight) fn can_fire_by_take_turns(&self, skill_ref: SkillRef) -> bool {
        let main = self.skill(SkillRef::main(skill_ref.owner));
        if self.is_side_arm(skill_ref) {
            return main.side_arm_fires && main.side_arm_fire_delay == 0;
        }
        !(skill_ref.slot == SkillSlot::Main
            && self.side_arm(skill_ref.owner).is_some()
            && main.side_arm_fires)
    }

    /// Hands off the firing turn when the main skill or side arm begins a blow.
    pub(in crate::fight) fn set_fire_turns_mark(&mut self, skill_ref: SkillRef) {
        if self.is_side_arm(skill_ref) {
            self.end_side_arm_turn(skill_ref.owner);
            return;
        }
        if skill_ref.slot != SkillSlot::Main {
            return;
        }
        let Some(side_arm) = self.side_arm(skill_ref.owner) else {
            return;
        };
        let delay = self.skill_rules(side_arm).side_arm.map_or(0, |side_arm| {
            native_time_units_to_steps(side_arm.fire_delay_time_units())
        });
        let main = self.skill_mut(skill_ref);
        main.side_arm_fires = true;
        main.side_arm_fire_delay = delay;
    }

    /// Unconditionally yields the side arm's firing turn back to the main skill.
    pub(in crate::fight) fn force_side_arm_end_fire_turn(&mut self, skill_ref: SkillRef) {
        if self.is_side_arm(skill_ref) {
            self.end_side_arm_turn(skill_ref.owner);
        }
    }

    fn end_side_arm_turn(&mut self, owner: FightActorRef) {
        if self.side_arm(owner).is_none() {
            return;
        }
        let main = self.skill_mut(SkillRef::main(owner));
        main.side_arm_fires = false;
        main.side_arm_fire_delay = 0;
    }

    /// Releases the side arm's firing turn back to the main skill if the side
    /// arm is unable to fire on its current lock.
    pub(in crate::fight) fn try_side_arm_reset_fire_mark(&mut self, skill_ref: SkillRef) {
        if !self.is_side_arm(skill_ref)
            || !self.skill(SkillRef::main(skill_ref.owner)).side_arm_fires
        {
            return;
        }
        let skill = self.skill(skill_ref);
        let lock = skill
            .lock_target
            .filter(|&lock| self.fight_actor_is_alive(lock));
        let able = !skill.disabled
            && !matches!(
                skill.state,
                SkillState::Cooling { .. } | SkillState::Reloading { .. } | SkillState::Lock
            );
        if able && let Some(lock) = lock {
            if self
                .skill(SkillRef::main(skill_ref.owner))
                .side_arm_fire_delay
                > 0
            {
                return;
            }
            if self.actor_in_attack_area(skill_ref, lock) {
                let skill = self.skill(skill_ref);
                if skill.active_shield_target().is_some() {
                    if self.target_in_attack_range(skill_ref, lock) {
                        return;
                    }
                } else {
                    match skill.attack_target() {
                        None => return,
                        Some(target) if self.target_in_attack_area(skill_ref, target) => return,
                        Some(_) => {}
                    }
                }
            }
        }
        self.end_side_arm_turn(skill_ref.owner);
    }

    /// Runs a side arm's idle-state lock refresh, turn-reset check, and attack
    /// target refresh.
    pub(in crate::fight) fn update_side_arm_idle_search(
        &mut self,
        skill_ref: SkillRef,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<()> {
        if self.skill(skill_ref).phase() != FightSkillPhase::Idle {
            return Ok(());
        }
        let searched = self.need_refresh_side_arm_target(skill_ref);
        if searched {
            self.skill_mut(skill_ref).searched_this_tick = true;
            self.search_skill_lock_target(skill_ref, target_search_order)?;
            self.skill_mut(skill_ref).search_target_time = SEARCH_TARGET_RESET_TICKS;
        } else {
            self.skill_mut(skill_ref).refresh_search_target_time();
        }
        self.try_side_arm_reset_fire_mark(skill_ref);
        let skill = self.skill(skill_ref);
        if !skill.idle && skill.lock_target.is_some() {
            self.search_attack_target(skill_ref);
        }
        Ok(())
    }

    /// Allows a main skill whose own lock died to inherit its side arm's live
    /// lock directly instead of searching.
    pub(in crate::fight) fn side_arm_lock_for_main(
        &self,
        skill_ref: SkillRef,
    ) -> Option<FightActorRef> {
        if skill_ref.slot != SkillSlot::Main {
            return None;
        }
        let side_arm = self.side_arm(skill_ref.owner)?;
        let lock = self.skill(skill_ref).lock_target;
        if lock.is_some_and(|lock| self.fight_actor_is_alive(lock)) {
            return None;
        }
        self.skill(side_arm)
            .lock_target
            .filter(|&side| self.fight_actor_is_alive(side) && Some(side) != lock)
    }

    /// Returns whether the side arm must re-search: main lock gone while side
    /// arm holds one, side-arm lock dead or outside attack area, or a distinct
    /// side-arm lock beyond `side_arm.search_range` of the main lock.
    pub(in crate::fight) fn need_refresh_side_arm_target(&self, skill_ref: SkillRef) -> bool {
        let lock = self.skill(skill_ref).lock_target;
        let anchor = self
            .skill(SkillRef::main(skill_ref.owner))
            .lock_target
            .filter(|&anchor| self.fight_actor_is_alive(anchor));
        let Some(anchor) = anchor else {
            return lock.is_some();
        };
        let Some(lock) = lock.filter(|&lock| self.fight_actor_is_alive(lock)) else {
            return true;
        };
        if !self.actor_in_attack_area(skill_ref, lock) {
            return true;
        }
        let range = self.side_arm_search_range(skill_ref);
        lock != anchor && (range <= 0 || !self.within_of(lock, anchor, range))
    }

    /// Selects a side-arm target anchored around the main skill's lock: keeps
    /// an existing distinct live lock within range and attack area, else scores
    /// nearby enemy actors of the anchor's domain (including towers, excluding
    /// constructions), falling back to the anchor if alive.
    pub(in crate::fight) fn select_side_arm_target(
        &self,
        skill_ref: SkillRef,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Option<FightActorRef> {
        let main = self.skill(SkillRef::main(skill_ref.owner));
        let anchor = main.lock_target.or(main.prev_lock_for_side_arm)?;
        let anchor_view = self.fight_actor(anchor)?;
        let anchor_alive = self.fight_actor_is_alive(anchor);
        let range = self.side_arm_search_range(skill_ref);
        let in_area = |target: FightActorRef| self.actor_in_attack_area(skill_ref, target);
        if let Some(lock) = self.skill(skill_ref).lock_target
            && lock != anchor
            && self.fight_actor_is_alive(lock)
            && range > 0
            && self.within_of(lock, anchor, range)
            && in_area(lock)
        {
            return Some(lock);
        }
        if range <= 0 {
            return anchor_alive.then_some(anchor);
        }
        let source = self.skill_attacker(skill_ref)?;
        let fly = anchor_view.domain == crate::rules::UnitDomain::Air;
        let domains = AttackTargets {
            ground: !fly,
            air: fly,
        };
        let candidates = self
            .actors_in_range(
                (anchor_view.x_q32, anchor_view.z_q32),
                space_to_q32(range),
                (domains, true),
                target_search_order,
            )
            .into_iter()
            .filter(|&candidate| {
                candidate != anchor
                    && !matches!(candidate, FightActorRef::Building(id)
                        if self.constructions.unsearchable.contains(&id))
                    && self
                        .fight_actor(candidate)
                        .is_some_and(|view| view.team != source.team && view.searchable(false))
                    && in_area(candidate)
            });
        let scorer = TargetScorer::new(
            source.query_x_q32,
            source.query_z_q32,
            source.radius,
            source.query_rotation_q32,
            source.min_range,
            source.attack_range,
            source.rotation_window_q32,
        );
        let mut scoring = Scoring::default();
        for candidate in candidates {
            let target = self.fight_actor(candidate)?;
            scoring.consider_target(&scorer, candidate, target, true);
        }
        scoring
            .chosen(|next| self.target_in_attack_range(skill_ref, next))
            .filter(|&chosen| self.fight_actor_is_alive(chosen))
            .or(anchor_alive.then_some(anchor))
    }

    /// Side-arm search radius around the main lock, in space units.
    fn side_arm_search_range(&self, skill_ref: SkillRef) -> i64 {
        self.skill_rules(skill_ref)
            .side_arm
            .map_or(0, crate::rules::SideArmConfig::search_range_units)
    }

    /// Returns whether the 2D edge distance between `left` and `right` is at
    /// most `range` using tolerant Q32.32 comparison.
    fn within_of(&self, left: FightActorRef, right: FightActorRef, range: i64) -> bool {
        let (Some(left), Some(right)) = (self.fight_actor(left), self.fight_actor(right)) else {
            return false;
        };
        fpoint_less_or_equal(
            target_edge_distance_q32(
                left.x_q32,
                left.z_q32,
                left.radius,
                right.x_q32,
                right.z_q32,
                right.radius,
            ),
            space_to_q32(range),
        )
    }
}
