//! Pack-driven tables: which native ID a public type name denotes, and back.
//!
//! Every entry here is loaded from the active [`mechcore_modpack::CompiledRules`]. A
//! document names types in public words, and everything that reaches execution
//! resolves them here.

use crate::compiled_catalog::with_active_rules;
use mechcore_modpack::CompiledRules;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeFormation {
    Unit(i32),
    Construction(i32),
    Contraption(i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FormationSpec {
    pub native: NativeFormation,
    pub footprint: Option<(i64, i64)>,
}

pub use mechcore_modpack::tactics::{BattleSkillMapRule, BattleSkillShape, BattleSkillSpec};

#[must_use]
pub fn resolve_unit_type_in(rules: &CompiledRules, type_name: &str) -> Option<FormationSpec> {
    let entry = rules.units.get(type_name)?;
    entry.deployable.then_some(FormationSpec {
        native: NativeFormation::Unit(entry.id),
        footprint: entry.footprint,
    })
}

#[must_use]
pub fn resolve_construction_type_in(
    rules: &CompiledRules,
    type_name: &str,
) -> Option<FormationSpec> {
    let entry = rules.constructions.get(type_name)?;
    Some(FormationSpec {
        native: NativeFormation::Construction(entry.id),
        footprint: entry.footprint,
    })
}

#[must_use]
pub fn resolve_contraption_type_in(
    rules: &CompiledRules,
    type_name: &str,
) -> Option<FormationSpec> {
    let entry = rules.contraptions.get(type_name)?;
    Some(FormationSpec {
        native: NativeFormation::Contraption(entry.id),
        footprint: entry.footprint,
    })
}

/// Resolves a build-pinned native unit type ID to the public layout name and footprint.
#[must_use]
pub fn unit_type_from_id(id: i32) -> Option<(String, (i64, i64))> {
    with_active_rules(|rules| {
        rules
            .unit_type_from_id(id)
            .map(|(name, footprint)| (name.to_owned(), footprint))
    })
}

/// Resolves a native construction type ID to the public layout name and footprint.
#[must_use]
pub fn construction_type_from_id(id: i32) -> Option<(String, (i64, i64))> {
    with_active_rules(|rules| {
        rules
            .construction_type_from_id(id)
            .map(|(name, footprint)| (name.to_owned(), footprint))
    })
}

/// Resolves a native contraption type ID to its public layout name.
#[must_use]
pub fn contraption_type_from_id(id: i32) -> Option<String> {
    with_active_rules(|rules| rules.contraption_type_from_id(id).map(str::to_owned))
}

/// Resolves a contraption type name to its semantic [`mechcore_modpack::ContraptionKind`].
#[must_use]
pub fn contraption_kind(type_name: &str) -> Option<mechcore_modpack::ContraptionKind> {
    with_active_rules(|rules| rules.contraption_kind(type_name))
}

/// Resolves a native contraption type ID to its semantic [`mechcore_modpack::ContraptionKind`].
#[must_use]
pub fn contraption_kind_from_id(id: i32) -> Option<mechcore_modpack::ContraptionKind> {
    with_active_rules(|rules| rules.contraption_kind_from_id(id))
}

/// Resolves a build-pinned native commander-skill ID to the public layout name.
#[must_use]
pub fn battle_skill_type_from_id(id: i32) -> Option<String> {
    with_active_rules(|rules| rules.battle_skill_type_from_id(id).map(str::to_owned))
}

/// The officer a chain blueprint hands out.
#[must_use]
pub fn chain_officer(blueprint: i32) -> Option<i32> {
    with_active_rules(|rules| rules.chain_officer(blueprint))
}

/// The chain blueprint that hands out an officer.
#[must_use]
pub fn chain_blueprint(officer: i32) -> Option<i32> {
    with_active_rules(|rules| rules.chain_blueprint(officer))
}

#[must_use]
pub fn unit_id_from_type(type_name: &str) -> Option<i32> {
    with_active_rules(|rules| rules.unit_id_from_type(type_name))
}

#[must_use]
pub fn resolve_unit_type(type_name: &str) -> Option<FormationSpec> {
    with_active_rules(|rules| resolve_unit_type_in(rules, type_name))
}

#[must_use]
pub fn resolve_construction_type(type_name: &str) -> Option<FormationSpec> {
    with_active_rules(|rules| resolve_construction_type_in(rules, type_name))
}

#[must_use]
pub fn resolve_contraption_type(type_name: &str) -> Option<FormationSpec> {
    with_active_rules(|rules| resolve_contraption_type_in(rules, type_name))
}

#[must_use]
pub fn resolve_battle_skill_type(type_name: &str) -> Option<BattleSkillSpec> {
    with_active_rules(|rules| rules.battle_skill_spec(type_name))
}

/// Static member count per deployment placement for a known deployable unit type.
#[must_use]
pub fn unit_member_count(type_name: &str) -> Option<u32> {
    with_active_rules(|rules| rules.unit_member_count(type_name))
}

/// Returns the canonical snake-case unit name for any pinned unit type ID (including spawned-only units).
#[must_use]
pub fn any_unit_name_from_id(id: u32) -> Option<String> {
    with_active_rules(|rules| rules.any_unit_name_from_id(id).map(str::to_owned))
}

/// Returns whether `name` identifies any unit type in the pinned build (deployable or spawned).
#[must_use]
pub fn is_known_unit_name(name: &str) -> bool {
    with_active_rules(|rules| rules.is_known_unit_name(name))
}

/// Static segment count per placement for a known layout construction type.
#[must_use]
pub fn construction_segment_count(type_name: &str) -> Option<u32> {
    with_active_rules(|rules| rules.construction_segment_count(type_name))
}

/// Returns the native `commander_skill_id` for a battle skill `type_name`.
#[must_use]
pub fn battle_skill_id(type_name: &str) -> Option<i32> {
    with_active_rules(|rules| rules.battle_skill_id(type_name))
}
