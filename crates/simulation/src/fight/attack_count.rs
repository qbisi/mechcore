//! Attack-count-bounded intensification on a unit's main skill while a
//! movement-ability condition holds.
//!
//! For units with an underground movement ability, finishing surfacing enters
//! the condition and starting a burrow leaves it. Changing the condition resets
//! the attack counter to zero and, when leaving the condition, withdraws any
//! active skill overlay. At the start of each main-skill attack, the linker
//! increments its attack counter; while enabled and in condition, it writes a
//! damage-rate multiplier and a splash-range bonus (in metres) onto the main
//! skill's overlay for the first `trigger_count` attacks and withdraws them
//! once the count exceeds `trigger_count`, so the current attack reads the
//! updated values immediately.

use super::*;
use crate::data::{Channel, Correction, Entry, Index};
use crate::modifier::MoveAbilityAttack;

/// Overlay source key under which the linker writes and withdraws its entries.
const SOURCE: &str = "AttackCountEffectLinker";

/// Main-skill attack-count effect state.
#[derive(Debug, Clone, Copy)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is a field of `AttackCountEffectLinker`"
)]
pub(in crate::fight) struct AttackCountLinker {
    source: MoveAbilityAttack,
    /// Cleared while the owning technology is disabled.
    enabled: bool,
    /// Whether the movement-ability condition currently holds (false at battle start).
    condition: bool,
    /// Whether the overlay entries are currently applied.
    has_effect: bool,
    /// Attacks performed since the condition last changed.
    attack_count: i32,
}

impl AttackCountLinker {
    /// Constructs the linker for a unit if it carries the modifier and has an
    /// underground movement ability.
    pub(in crate::fight) fn of(
        rules: &crate::rules::UnitConfig,
        placement: &crate::layout::Placement,
    ) -> Option<Self> {
        let source = placement.effects.move_ability_attack?;
        rules.underground.as_ref()?;
        Some(Self {
            source,
            enabled: true,
            condition: false,
            has_effect: false,
            attack_count: 0,
        })
    }
}

impl Actor {
    /// Resets the attack-count linker when the unit exits combat.
    pub(in crate::fight) fn reset_attack_count(&mut self) {
        if let Some(linker) = self.skills.main.attack_count_linker.as_mut() {
            linker.enabled = true;
        }
        self.attack_count_condition(false);
    }

    /// Updates whether the movement-ability condition holds, resetting the
    /// attack count and withdrawing the effect when leaving the condition.
    pub(in crate::fight) fn attack_count_condition(&mut self, condition: bool) {
        let Some(linker) = self.skills.main.attack_count_linker.as_mut() else {
            return;
        };
        let remove = !condition && linker.has_effect;
        linker.attack_count = 0;
        linker.condition = condition;
        if remove {
            self.remove_attack_count_effect();
        }
    }

    /// Evaluates and updates the attack-count overlay at the start of a main
    /// skill attack.
    pub(in crate::fight) fn try_attack_count_effect(&mut self) {
        let Some(linker) = self.skills.main.attack_count_linker.as_mut() else {
            return;
        };
        linker.attack_count += 1;
        if !(linker.enabled && linker.condition) {
            return;
        }
        if linker.source.trigger_count < linker.attack_count {
            if linker.has_effect {
                self.remove_attack_count_effect();
            }
            return;
        }
        if linker.has_effect {
            return;
        }
        linker.has_effect = true;
        let source = linker.source;
        let splash = q32_mul(
            source.splash_range_q32,
            crate::rules::SPACE_UNITS_PER_METER_SCALE << 32,
        ) >> 32;
        let skill = self.stats.overlays.channel(Channel::Skill);
        skill.write(Entry {
            index: Index::AttackDamage,
            source: SOURCE.into(),
            correction: super::tower::rate(source.damage_rate_q32),
        });
        skill.write(Entry {
            index: Index::SplashRange,
            source: SOURCE.into(),
            correction: Correction::Value(splash),
        });
        self.stats
            .refresh(&self.rules)
            .expect("a rate on damage and metres on splash resolve");
    }

    /// Enables or disables the attack-count effect. Disabling withdraws any
    /// active overlay; the attack counter still increments on subsequent
    /// attacks while disabled.
    pub(in crate::fight) fn switch_attack_count(&mut self, on: bool) {
        let Some(linker) = self.skills.main.attack_count_linker.as_mut() else {
            return;
        };
        let remove = !on && linker.has_effect;
        linker.enabled = on;
        if remove {
            self.remove_attack_count_effect();
        }
    }

    /// Withdraws the attack-count overlay entries from the main skill.
    fn remove_attack_count_effect(&mut self) {
        if let Some(linker) = self.skills.main.attack_count_linker.as_mut() {
            linker.has_effect = false;
        }
        self.stats.overlays.channel(Channel::Skill).withdraw(SOURCE);
        self.stats
            .refresh(&self.rules)
            .expect("the numbers resolved before the effect was written");
    }
}
