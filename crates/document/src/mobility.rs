//! Which formations a side may move during deployment.
//!
//! A formation may move in the round it arrives, and in no later round unless
//! something frees it: mobility-granting equipment or technologies configured
//! in [`crate::build_catalog::SemanticBindings`], or a redeploy skill release
//! remembered in the skill panel. The formation's source states whether it
//! arrived this round.

use crate::CompiledCatalog;
use crate::r#match::{SideState, StateUnit};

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
pub(crate) fn free(formation: &StateUnit, side: &SideState) -> bool {
    CompiledCatalog::with_current(|catalog| {
        formation
            .equipments
            .iter()
            .any(|&eq| catalog.is_mobility_equipment(eq))
            || side
                .techs
                .iter()
                .any(|&tech| catalog.is_mobility_tech_for(tech, &formation.type_name))
    })
}
