//! What a side's decisions cost and what a round pays it.
//!
//! `Purse` prices a decision at the prices the side's officers make, and
//! [`round_income`] is the income a round opens with. The transition applies
//! both: [`super::transition::step`] charges each decision as it is taken, and
//! [`super::transition::open_round`] pays the income. Whether a match's supply
//! adds up is then one of the leaves match coverage compares.

use super::economy::{Economy, Officer, RoundSupply};
use mechcore_document::r#match::SideState;

/// Commander skills that take one of the side's own formations away and pay
/// back what it cost.
#[cfg(all(test, feature = "mechabellum-tests"))]
pub(crate) const RECOVERY_SKILLS: [i32; 4] = [900_001, 900_002, 900_003, 900_004];

/// The income a round grants, which arrives before any of its decisions.
///
/// The map's row sets the base, and the officers the side holds at the round's
/// start add to it. An officer taken later in the round cannot have raised an
/// income that was already granted.
#[must_use]
pub fn round_income(
    economy: &Economy,
    round: i32,
    perks: &[i32],
    variants: &[i32],
    map: RoundSupply,
) -> i32 {
    if round < 1 {
        return 0;
    }
    let base = map
        .first
        .saturating_add((round - 1).saturating_mul(map.increase))
        .min(map.max);
    let extra: i32 = perks
        .iter()
        .chain(variants)
        .filter_map(|id| economy.officer(*id))
        .map(|row| {
            row.round_supply
                + if round == 1 {
                    row.first_round_supply
                } else {
                    0
                }
        })
        .sum();
    base + extra
}

/// A side's prices, as the officers it holds change them.
pub(crate) struct Purse<'a> {
    economy: &'a Economy,
    officers: Vec<Officer>,
    /// What Elite Recruitment has added to the shop's level this round.
    pub(crate) raised: i32,
}

impl<'a> Purse<'a> {
    pub(crate) fn new(economy: &'a Economy, perks: &[i32], variants: &[i32]) -> Self {
        Self {
            economy,
            officers: perks
                .iter()
                .chain(variants)
                .filter_map(|id| economy.officer(*id).cloned())
                .collect(),
            raised: 0,
        }
    }

    /// Builds a [`Purse`] for `state`, including any round-scoped shop level
    /// raises from active energy tower skills (such as Elite Recruitment).
    pub(crate) fn for_side(economy: &'a Economy, state: &SideState) -> Self {
        let mut purse = Self::new(economy, &state.perks, &state.variants);
        purse.raised = state
            .energy_tower_skills
            .iter()
            .filter_map(|skill| economy.energy_tower_skill(*skill))
            .map(|skill| skill.shop_unit_level)
            .sum();
        purse
    }

    pub(crate) fn tech_modifier(&self, unit: i32) -> i32 {
        self.modifier(|officer| officer.technology_supply, Some(unit))
    }

    fn modifier(&self, field: fn(&Officer) -> i32, unit: Option<i32>) -> i32 {
        self.officers
            .iter()
            .filter(|officer| match unit {
                None => true,
                Some(unit) => officer.units.is_empty() || officer.units.contains(&unit),
            })
            .map(field)
            .sum()
    }

    /// Base level-1 supply price after officer discounts, retained as a
    /// formation's recovery value.
    pub(crate) fn buy(&self, unit: i32) -> Option<i32> {
        let price = self.economy.unit(unit)?.supply;
        Some((price + self.modifier(|officer| officer.unit_supply, Some(unit))).max(0))
    }

    /// Actual shop purchase price at `level`: adds unmodified level costs
    /// before the purchase discount and single zero floor. Upgrade discounts
    /// apply to formation upgrades, not shop purchases.
    pub(crate) fn buy_at_level(&self, unit: i32, level: i32) -> Option<i32> {
        let row = self.economy.unit(unit)?;
        Some(
            (row.supply
                + (level - 1) * row.upgrade_supply
                + self.modifier(|officer| officer.unit_supply, Some(unit)))
            .max(0),
        )
    }

    /// The level a bought unit arrives at, which an officer can raise.
    ///
    /// Multiple officers covering the same unit take the highest recruiting
    /// level rather than summing their levels.
    pub(crate) fn shop_level(&self, unit: i32) -> i32 {
        let officers = self
            .officers
            .iter()
            .filter(|officer| officer.units.is_empty() || officer.units.contains(&unit))
            .map(|officer| officer.shop_unit_level)
            .max()
            .unwrap_or(1)
            .max(1);
        officers.saturating_add(self.raised)
    }

    pub(crate) fn unlock(&self, unit: i32) -> Option<i32> {
        let price = self.economy.unit(unit)?.unlock_supply;
        Some((price + self.modifier(|officer| officer.unlock_supply, Some(unit))).max(0))
    }

    pub(crate) fn upgrade(&self, unit: i32) -> Option<i32> {
        self.upgrade_wearing(unit, 0)
    }

    /// Level upgrade cost: base upgrade supply plus active officer modifiers
    /// and each equipped item's upgrade discount (`worn`), summed and floored
    /// at zero once.
    pub(crate) fn upgrade_wearing(&self, unit: i32, worn: i32) -> Option<i32> {
        let price = self.economy.unit(unit)?.upgrade_supply;
        Some((price + self.modifier(|officer| officer.upgrade_supply, Some(unit)) + worn).max(0))
    }

    /// What researching a technology costs, given how many the unit already has.
    ///
    /// Each researched technology adds `technology_repeat_step` to subsequent
    /// technologies on the same unit. Officer technology discounts apply only
    /// when the officer covers the technology's owning unit.
    pub(crate) fn technology(&self, technology: i32, unit: i32, researched: i32) -> Option<i32> {
        let price = self.economy.technology(technology)?
            + researched * self.economy.technology_repeat_step();
        Some((price + self.modifier(|officer| officer.technology_supply, Some(unit))).max(0))
    }
}
