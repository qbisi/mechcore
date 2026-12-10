//! Build-pinned tables: which native ID a public type name denotes, and back.
//!
//! Every entry here is loaded from the active [`crate::CompiledCatalog`]
//! (built from `catalogs/<build>.json`). A document names types in public
//! words, and everything that has to reach the game resolves them here.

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
    Line { width: i64 },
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
///
/// # Panics
///
/// Panics if the embedded catalog fails to load.
#[must_use]
pub fn unit_type_from_id(id: i32) -> Option<(&'static str, (i64, i64))> {
    crate::CompiledCatalog::embedded()
        .expect("embedded catalog loads")
        .unit_type_from_id(id)
}

/// Resolves a native construction type ID to the public layout name and footprint.
///
/// # Panics
///
/// Panics if the embedded catalog fails to load.
#[must_use]
pub fn construction_type_from_id(id: i32) -> Option<(&'static str, (i64, i64))> {
    crate::CompiledCatalog::embedded()
        .expect("embedded catalog loads")
        .construction_type_from_id(id)
}

/// Resolves a build-pinned native contraption type ID to the public layout name.
///
/// # Panics
///
/// Panics if the embedded catalog fails to load.
#[must_use]
pub fn contraption_type_from_id(id: i32) -> Option<&'static str> {
    crate::CompiledCatalog::embedded()
        .expect("embedded catalog loads")
        .contraption_type_from_id(id)
}

/// Static unrotated deployment footprint `(width, depth)` in metres for a construction type.
#[must_use]
pub fn construction_footprint(type_name: &str) -> Option<(i64, i64)> {
    crate::CompiledCatalog::with_current(|catalog| catalog.construction_footprint(type_name))
}

/// Static unrotated deployment footprint `(width, depth)` in metres for a contraption type,
/// when that contraption occupies deployment space.
#[must_use]
pub fn contraption_footprint(type_name: &str) -> Option<(i64, i64)> {
    crate::CompiledCatalog::with_current(|catalog| catalog.contraption_footprint(type_name))
}

/// Static deployment footprint `(width, depth)` in metres shared by both fixed side towers.
#[must_use]
pub fn tower_footprint() -> (i64, i64) {
    crate::CompiledCatalog::with_current(|catalog| catalog.towers.footprint)
}

/// Fixed side towers `(name, index, local_position)` in canonical document order.
#[must_use]
pub const fn tower_local_positions() -> [(&'static str, i32, crate::layout::Position); 2] {
    [
        (
            crate::board::TOWER_NAMES[0],
            0,
            crate::layout::Position { x: -140, y: -170 },
        ),
        (
            crate::board::TOWER_NAMES[1],
            1,
            crate::layout::Position { x: 140, y: -170 },
        ),
    ]
}

/// Resolves a build-pinned native commander-skill ID to the public layout name.
///
/// # Panics
///
/// Panics if the embedded catalog fails to load.
#[must_use]
pub fn battle_skill_type_from_id(id: i32) -> Option<&'static str> {
    crate::CompiledCatalog::embedded()
        .expect("embedded catalog loads")
        .battle_skill_type_from_id(id)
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
///
/// # Panics
///
/// Panics if the embedded catalog fails to load.
#[must_use]
pub fn any_unit_name_from_id(id: u32) -> Option<&'static str> {
    crate::CompiledCatalog::embedded()
        .expect("embedded catalog loads")
        .any_unit_name_from_id(id)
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

/// Measured world-x offsets in metres relative to the construction center for each segment.
///
/// # Panics
///
/// Panics if the embedded catalog fails to load.
#[must_use]
pub fn construction_segment_offsets(type_name: &str) -> Option<&'static [i64]> {
    crate::CompiledCatalog::embedded()
        .expect("embedded catalog loads")
        .construction_segment_offsets(type_name)
}
