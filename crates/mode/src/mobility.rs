//! Which formations a side may move during deployment.
//!
//! A formation may move in the round it arrives, and in no later round unless
//! something frees it: mobility-granting equipment or technologies configured
//! in [`mechcore_modpack::SemanticBindings`], or a redeploy skill release
//! remembered in the skill panel. The formation's source states whether it
//! arrived this round.

use mechcore_document::layout::UnitSource;
use mechcore_document::r#match::{SideState, SkillTarget, StateUnit};
use mechcore_modpack::CompiledRules;

/// Equipment `13040001`, Deployment Module: the formation wearing it
/// moves freely in every round.
#[cfg(all(test, feature = "mechabellum-tests"))]
pub(crate) const DEPLOYMENT_MODULE: i32 = 13_040_001;

/// Commander skills that free one formation to move for the rest of the round:
/// `1000001`, Redeploy.
#[cfg(all(test, feature = "mechabellum-tests"))]
pub(crate) const REDEPLOY_SKILLS: [i32; 1] = [1_000_001];

/// Whether a formation moves freely in every round, whatever round it arrived
/// in, given the side's researched technologies.
#[must_use]
pub(crate) fn free(rules: &CompiledRules, formation: &StateUnit, side: &SideState) -> bool {
    formation
        .equipments
        .iter()
        .any(|&eq| rules.is_mobility_equipment(eq))
        || side
            .techs
            .iter()
            .any(|&tech| rules.is_mobility_tech_for(tech, &formation.type_name))
        || side
            .variants
            .iter()
            .any(|&variant| rules.is_mobility_variant_for(variant, &formation.type_name))
}

/// Deployment movement follows the source, persistent mobility modifiers,
/// and any Redeploy action already taken in this round.
#[must_use]
pub fn is_unit_movable(rules: &CompiledRules, formation: &StateUnit, side: &SideState) -> bool {
    !formation.recovered
        && (formation.source != UnitSource::Legacy
            || free(rules, formation, side)
            || side.battle_skills.iter().any(|slot| {
                rules.is_redeploy_skill(slot.id)
                    && slot
                        .release
                        .as_ref()
                        .is_some_and(|release| release.target == SkillTarget::Unit(formation.index))
            }))
}
