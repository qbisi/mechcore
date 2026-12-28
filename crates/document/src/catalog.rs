//! Pack-driven tables: which native ID a public type name denotes, and back.
//!
//! Every entry here is loaded from the active [`crate::CompiledCatalog`]. A
//! document names types in public words, and everything that reaches execution
//! resolves them here.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeFormation {
    Unit(i32),
    Construction(i32),
    Contraption(i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FormationSpec {
    pub(crate) native: NativeFormation,
    pub(crate) footprint: Option<(i64, i64)>,
}

#[derive(Clone, Copy)]
pub(crate) enum BattleSkillShape {
    Circle { radius: i64 },
    RandomCircle { outer_radius: i64, radius: i64 },
    Line { width: i64, length: i64 },
    Path { width: i64, max_segment: i64 },
}

#[derive(Clone, Copy)]
pub(crate) enum BattleSkillMapRule {
    Overlap,
    Center,
    Contained,
}

#[derive(Clone, Copy)]
pub(crate) struct BattleSkillSpec {
    pub(crate) commander_skill_id: i32,
    pub(crate) positions: usize,
    pub(crate) shape: BattleSkillShape,
    pub(crate) map_rule: BattleSkillMapRule,
    pub(crate) tower_exclusion_radius: Option<i64>,
}

/// Resolves a build-pinned native unit type ID to the public layout name and footprint.
#[must_use]
pub fn unit_type_from_id(id: i32) -> Option<(String, (i64, i64))> {
    crate::CompiledCatalog::with_current(|catalog| {
        catalog
            .unit_type_from_id(id)
            .map(|(name, footprint)| (name.to_owned(), footprint))
    })
}

/// Resolves a native construction type ID to the public layout name and footprint.
#[must_use]
pub fn construction_type_from_id(id: i32) -> Option<(String, (i64, i64))> {
    crate::CompiledCatalog::with_current(|catalog| {
        catalog
            .construction_type_from_id(id)
            .map(|(name, footprint)| (name.to_owned(), footprint))
    })
}

/// Resolves a native contraption type ID to its public layout name.
#[must_use]
pub fn contraption_type_from_id(id: i32) -> Option<String> {
    crate::CompiledCatalog::with_current(|catalog| {
        catalog.contraption_type_from_id(id).map(str::to_owned)
    })
}

/// Resolves a contraption type name to its semantic [`mechcore_modpack::ContraptionKind`].
#[must_use]
pub fn contraption_kind(type_name: &str) -> Option<mechcore_modpack::ContraptionKind> {
    crate::CompiledCatalog::with_current(|catalog| catalog.contraption_kind(type_name))
}

/// Resolves a native contraption type ID to its semantic [`mechcore_modpack::ContraptionKind`].
#[must_use]
pub fn contraption_kind_from_id(id: i32) -> Option<mechcore_modpack::ContraptionKind> {
    crate::CompiledCatalog::with_current(|catalog| catalog.contraption_kind_from_id(id))
}

/// Resolves a build-pinned native commander-skill ID to the public layout name.
#[must_use]
pub fn battle_skill_type_from_id(id: i32) -> Option<String> {
    crate::CompiledCatalog::with_current(|catalog| {
        catalog.battle_skill_type_from_id(id).map(str::to_owned)
    })
}

/// The officer a chain blueprint hands out.
#[must_use]
pub fn chain_officer(blueprint: i32) -> Option<i32> {
    crate::CompiledCatalog::with_current(|catalog| catalog.chain_officer(blueprint))
}

/// The chain blueprint that hands out an officer.
#[must_use]
pub fn chain_blueprint(officer: i32) -> Option<i32> {
    crate::CompiledCatalog::with_current(|catalog| catalog.chain_blueprint(officer))
}

pub(crate) fn unit_id_from_type(type_name: &str) -> Option<i32> {
    crate::CompiledCatalog::with_current(|catalog| catalog.unit_id_from_type(type_name))
}

pub(crate) fn resolve_unit_type(type_name: &str) -> Option<FormationSpec> {
    crate::CompiledCatalog::with_current(|catalog| catalog.resolve_unit_type(type_name))
}

pub(crate) fn resolve_construction_type(type_name: &str) -> Option<FormationSpec> {
    crate::CompiledCatalog::with_current(|catalog| catalog.resolve_construction_type(type_name))
}

pub(crate) fn resolve_contraption_type(type_name: &str) -> Option<FormationSpec> {
    crate::CompiledCatalog::with_current(|catalog| catalog.resolve_contraption_type(type_name))
}

pub(crate) fn resolve_battle_skill_type(type_name: &str) -> Option<BattleSkillSpec> {
    crate::CompiledCatalog::with_current(|catalog| catalog.resolve_battle_skill_type(type_name))
}

/// Static member count per deployment placement for a known deployable unit type.
#[must_use]
pub fn unit_member_count(type_name: &str) -> Option<u32> {
    crate::CompiledCatalog::with_current(|catalog| catalog.unit_member_count(type_name))
}

/// Returns the canonical snake-case unit name for any pinned unit type ID (including spawned-only units).
#[must_use]
pub fn any_unit_name_from_id(id: u32) -> Option<String> {
    crate::CompiledCatalog::with_current(|catalog| {
        catalog.any_unit_name_from_id(id).map(str::to_owned)
    })
}

/// Returns whether `name` identifies any unit type in the pinned build (deployable or spawned).
#[must_use]
pub fn is_known_unit_name(name: &str) -> bool {
    crate::CompiledCatalog::with_current(|catalog| catalog.is_known_unit_name(name))
}

/// Static segment count per placement for a known layout construction type.
#[must_use]
pub fn construction_segment_count(type_name: &str) -> Option<u32> {
    crate::CompiledCatalog::with_current(|catalog| catalog.construction_segment_count(type_name))
}

/// Returns the native `commander_skill_id` for a battle skill `type_name`.
#[must_use]
pub fn battle_skill_id(type_name: &str) -> Option<i32> {
    crate::CompiledCatalog::with_current(|catalog| catalog.battle_skill_id(type_name))
}
