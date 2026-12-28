//! Clean-room placeholder for declarative combat behaviors.
//!
//! Legacy v1-derived `behaviors_v2` templates were stripped ahead of Phase 4 so
//! the clean-room simulation can grow an orthogonal reactive rules engine
//! alongside implemented combat primitives.

use crate::pack_rules::PackRules;

/// Placeholder behavior set attached to a loaded [`crate::ModPack`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BehaviorSet;

impl BehaviorSet {
    /// Constructs an empty behavior set from validated pack rules.
    ///
    /// # Errors
    ///
    /// Never fails for the clean-room placeholder.
    pub const fn from_rules(_rules: &PackRules) -> Result<Self, String> {
        Ok(Self)
    }

    /// Returns `true` when no declarative behaviors are registered.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        true
    }

    /// Compiles behaviors against `rules`.
    ///
    /// # Errors
    ///
    /// Never fails for the clean-room placeholder.
    pub fn compile_for_rules(&self, _rules: &PackRules) -> Result<CompiledBehaviorSet, String> {
        Ok(CompiledBehaviorSet::default())
    }
}

/// Compiled declarative behavior registry stored inside [`crate::CompiledCatalog`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompiledBehaviorSet {
    machine_ids: Vec<String>,
}

impl CompiledBehaviorSet {
    /// Canonical identifiers of all compiled behavior machines in this pack.
    #[must_use]
    pub fn machine_ids(&self) -> &[String] {
        &self.machine_ids
    }

    /// Permanent preemption delay (Q32.32 seconds) for a unit skill slot, if any.
    #[must_use]
    pub const fn slot_permanent_preemption(&self, _unit_slug: &str, _slot_id: &str) -> Option<i64> {
        None
    }
}
