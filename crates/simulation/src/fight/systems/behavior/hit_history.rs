//! Rolling unit-on-unit hit credit history for `OnHitTargetDied` behaviors.

use mechcore_frame::ObjectKind;

use crate::fight::math::fpoint_less_or_equal;

use super::{
    DamageHit, FightActorRef, HOOK_HIT_DEATH, HOOK_HIT_KILLED, HitKind, NATIVE_LOGIC_DELTA_Q32,
    Simulation,
};

/// Rolling hit credit recorded per `(target_unit_id, attacker_unit_id)` when at
/// least one behavior subscribes to `OnHitTargetKilled` / `OnHitTargetDied`.
///
/// Tracks the most recent hit age independently per `(skill_kind, hit_kind)`
/// combination so a fresh non-qualifying hit (e.g. secondary splash or extra
/// skill) never refreshes the rolling window of a stale qualifying hit:
/// - `0`: `(main_skill, primary)`
/// - `1`: `(main_skill, secondary)`
/// - `2`: `(extra_skill, primary)`
/// - `3`: `(extra_skill, secondary)`
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct HitRecord {
    bucket_ages_q32: [Option<i64>; 4],
}

impl HitRecord {
    const fn bucket_index(is_main_skill: bool, is_secondary: bool) -> usize {
        (if is_main_skill { 0 } else { 2 }) | (if is_secondary { 1 } else { 0 })
    }

    pub(super) fn record(&mut self, is_main_skill: bool, is_secondary: bool) {
        self.bucket_ages_q32[Self::bucket_index(is_main_skill, is_secondary)] = Some(0);
    }

    pub(super) fn advance_and_prune(
        &mut self,
        delta_q32: i64,
        max_window_q32: Option<i64>,
    ) -> bool {
        let mut any_live = false;
        for slot in &mut self.bucket_ages_q32 {
            if let Some(age) = *slot {
                let next = age.saturating_add(delta_q32);
                if max_window_q32.is_none_or(|limit| fpoint_less_or_equal(next, limit)) {
                    *slot = Some(next);
                    any_live = true;
                } else {
                    *slot = None;
                }
            }
        }
        any_live
    }

    pub(super) fn matches(
        self,
        main_skill: bool,
        extra_skill: bool,
        allow_secondary: bool,
        max_window_q32: Option<i64>,
    ) -> bool {
        for (idx, age) in self.bucket_ages_q32.into_iter().enumerate() {
            let Some(age_q32) = age else {
                continue;
            };
            let is_main = idx < 2;
            let is_secondary = (idx & 1) != 0;
            let skill_ok = (main_skill && is_main) || (extra_skill && !is_main);
            if !skill_ok || (!allow_secondary && is_secondary) {
                continue;
            }
            if max_window_q32.is_none_or(|limit| fpoint_less_or_equal(age_q32, limit)) {
                return true;
            }
        }
        false
    }
}

impl Simulation {
    /// Records a hit into rolling behavior hit history when any active
    /// behavior in the fight subscribes to `OnHitTargetKilled` or
    /// `OnHitTargetDied`.
    pub(in crate::fight) fn record_behavior_hit(&mut self, hit: &DamageHit, target: FightActorRef) {
        if !self.behaviors.has_hook(HOOK_HIT_DEATH | HOOK_HIT_KILLED) {
            return;
        }
        let Some(attacker_id) = hit
            .source
            .filter(|source| source.kind == ObjectKind::Unit)
            .map(|source| source.id)
        else {
            return;
        };
        if target == FightActorRef::Unit(attacker_id) || !self.behaviors.has_unit(attacker_id) {
            return;
        }
        let is_main_skill = self.actors.get(&attacker_id).is_none_or(|attacker| {
            hit.skill_slot.is_none_or(|slot| {
                attacker.skills.at_slot(usize::from(slot)).0 == crate::fight::SkillSlot::Main
            })
        });
        let is_secondary = hit.kind == HitKind::SecondarySplash;
        self.behaviors
            .hit_history
            .entry(target)
            .or_default()
            .entry(attacker_id)
            .or_default()
            .record(is_main_skill, is_secondary);
    }

    /// Post-death tick hook: advances rolling hit-history ages by one logic
    /// step and drops entries expired past the maximum rolling window when no
    /// unbounded `OnHitTargetKilled` / `OnHitTargetDied` subscriber is active.
    pub(in crate::fight) fn step_behavior_hit_history(&mut self) {
        if !self.behaviors.has_hook(HOOK_HIT_DEATH | HOOK_HIT_KILLED)
            || self.behaviors.hit_history.is_empty()
        {
            return;
        }
        let max_window = self.behaviors.hit_history_max_window_q32;
        self.behaviors.hit_history.retain(|_, hitters| {
            hitters
                .retain(|_, record| record.advance_and_prune(NATIVE_LOGIC_DELTA_Q32, max_window));
            !hitters.is_empty()
        });
    }
}
