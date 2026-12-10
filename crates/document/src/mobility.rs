//! Which formations a side may move during deployment.
//!
//! `docs/rules/mobility.md` states the rule and its evidence. A formation may
//! move in the round it arrives, and in no later round unless something frees
//! it: the Deployment Module, a Jump Drive technology, or a Redeploy release.
//! The formation's source states whether it arrived this round; equipment
//! and technologies supply persistent freedom, and Redeploy is remembered
//! in the skill panel.

use crate::CompiledCatalog;
use crate::r#match::{SideState, StateUnit};

/// Equipment `13040001`, Deployment Module: the formation wearing it
/// moves freely in every round.
pub const DEPLOYMENT_MODULE: i32 = 13_040_001;

/// Commander skills that free one formation to move for the rest of the round:
/// `1000001`, Redeploy.
pub const REDEPLOY_SKILLS: [i32; 1] = [1_000_001];

/// The Jump Drive technologies, each with the unit type it frees to
/// move in every round.
pub const JUMP_DRIVES: [(i32, &str); 3] = [(1606, "wasp"), (1611, "overlord"), (1616, "phoenix")];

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
