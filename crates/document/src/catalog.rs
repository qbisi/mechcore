//! Build-pinned tables: which native ID a public type name denotes, and back.
//!
//! Every entry here is a fact about one game build. A document names types in
//! public words, and everything that has to reach the game resolves them here.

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

pub(crate) const fn formation_spec(
    native: NativeFormation,
    footprint: Option<(i64, i64)>,
) -> FormationSpec {
    FormationSpec { native, footprint }
}

pub(crate) const fn unit_spec(id: i32, width: i64, height: i64) -> FormationSpec {
    formation_spec(NativeFormation::Unit(id), Some((width, height)))
}

pub(crate) const fn construction_spec(id: i32, width: i64, height: i64) -> FormationSpec {
    formation_spec(NativeFormation::Construction(id), Some((width, height)))
}

const fn bootstrap_resolve_unit_type(type_name: &str) -> Option<FormationSpec> {
    match type_name.as_bytes() {
        b"fortress" => Some(unit_spec(1, 40, 40)),
        b"marksman" => Some(unit_spec(2, 20, 20)),
        b"vulcan" => Some(unit_spec(3, 40, 40)),
        b"melting_point" => Some(unit_spec(4, 40, 40)),
        b"rhino" => Some(unit_spec(5, 30, 30)),
        b"wasp" => Some(unit_spec(6, 50, 20)),
        b"mustang" => Some(unit_spec(7, 50, 20)),
        b"steel_ball" => Some(unit_spec(8, 50, 20)),
        b"fang" => Some(unit_spec(9, 50, 20)),
        b"crawler" => Some(unit_spec(10, 50, 20)),
        b"overlord" => Some(unit_spec(11, 50, 50)),
        b"stormcaller" => Some(unit_spec(12, 50, 20)),
        b"sledgehammer" => Some(unit_spec(13, 50, 20)),
        b"hacker" => Some(unit_spec(14, 30, 30)),
        b"arclight" => Some(unit_spec(15, 20, 20)),
        b"phoenix" => Some(unit_spec(16, 40, 20)),
        b"war_factory" => Some(unit_spec(17, 70, 70)),
        b"wraith" => Some(unit_spec(18, 30, 30)),
        b"scorpion" => Some(unit_spec(19, 30, 30)),
        b"fire_badger" => Some(unit_spec(20, 50, 20)),
        b"sabertooth" => Some(unit_spec(21, 30, 30)),
        b"typhoon" => Some(unit_spec(22, 40, 20)),
        b"sandworm" => Some(unit_spec(23, 40, 40)),
        b"tarantula" => Some(unit_spec(24, 30, 30)),
        b"phantom_ray" => Some(unit_spec(25, 50, 20)),
        b"farseer" => Some(unit_spec(26, 30, 30)),
        b"raiden" => Some(unit_spec(27, 40, 40)),
        b"hound" => Some(unit_spec(28, 40, 20)),
        b"abyss" => Some(unit_spec(29, 70, 70)),
        b"void_eye" => Some(unit_spec(30, 40, 20)),
        b"vortex" => Some(unit_spec(31, 20, 20)),
        b"centurion" => Some(unit_spec(32, 30, 30)),
        b"mountain" => Some(unit_spec(2002, 70, 70)),
        _ => None,
    }
}

pub(crate) const fn resolve_construction_type(type_name: &str) -> Option<FormationSpec> {
    match type_name.as_bytes() {
        b"defensive_wall" => Some(construction_spec(1, 60, 10)),
        b"anti_armor_turret" => Some(construction_spec(2, 20, 20)),
        b"rapid_fire_turret" => Some(construction_spec(3, 20, 20)),
        _ => None,
    }
}

const fn bootstrap_resolve_contraption_type(type_name: &str) -> Option<FormationSpec> {
    match type_name.as_bytes() {
        b"shield" => Some(formation_spec(NativeFormation::Contraption(10001), None)),
        b"missile" => Some(formation_spec(NativeFormation::Contraption(20001), None)),
        b"interceptor" => Some(formation_spec(
            NativeFormation::Contraption(30001),
            Some((30, 30)),
        )),
        _ => None,
    }
}

/// Resolves a build-pinned native unit type ID to the public layout name and footprint.
#[must_use]
pub const fn unit_type_from_id(id: i32) -> Option<(&'static str, (i64, i64))> {
    match id {
        1 => Some(("fortress", (40, 40))),
        2 => Some(("marksman", (20, 20))),
        3 => Some(("vulcan", (40, 40))),
        4 => Some(("melting_point", (40, 40))),
        5 => Some(("rhino", (30, 30))),
        6 => Some(("wasp", (50, 20))),
        7 => Some(("mustang", (50, 20))),
        8 => Some(("steel_ball", (50, 20))),
        9 => Some(("fang", (50, 20))),
        10 => Some(("crawler", (50, 20))),
        11 => Some(("overlord", (50, 50))),
        12 => Some(("stormcaller", (50, 20))),
        13 => Some(("sledgehammer", (50, 20))),
        14 => Some(("hacker", (30, 30))),
        15 => Some(("arclight", (20, 20))),
        16 => Some(("phoenix", (40, 20))),
        17 => Some(("war_factory", (70, 70))),
        18 => Some(("wraith", (30, 30))),
        19 => Some(("scorpion", (30, 30))),
        20 => Some(("fire_badger", (50, 20))),
        21 => Some(("sabertooth", (30, 30))),
        22 => Some(("typhoon", (40, 20))),
        23 => Some(("sandworm", (40, 40))),
        24 => Some(("tarantula", (30, 30))),
        25 => Some(("phantom_ray", (50, 20))),
        26 => Some(("farseer", (30, 30))),
        27 => Some(("raiden", (40, 40))),
        28 => Some(("hound", (40, 20))),
        29 => Some(("abyss", (70, 70))),
        30 => Some(("void_eye", (40, 20))),
        31 => Some(("vortex", (20, 20))),
        32 => Some(("centurion", (30, 30))),
        2002 => Some(("mountain", (70, 70))),
        _ => None,
    }
}

/// Resolves a native construction type ID to the public layout name and footprint.
#[must_use]
pub const fn construction_type_from_id(id: i32) -> Option<(&'static str, (i64, i64))> {
    match id {
        1 => Some(("defensive_wall", (60, 10))),
        2 => Some(("anti_armor_turret", (20, 20))),
        3 => Some(("rapid_fire_turret", (20, 20))),
        _ => None,
    }
}

/// Resolves a build-pinned native contraption type ID to the public layout name.
#[must_use]
pub const fn contraption_type_from_id(id: i32) -> Option<&'static str> {
    match id {
        10_001 => Some("shield"),
        20_001 => Some("missile"),
        30_001 => Some("interceptor"),
        _ => None,
    }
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
pub const fn tower_footprint() -> (i64, i64) {
    (crate::board::TOWER_FOOTPRINT, crate::board::TOWER_FOOTPRINT)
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
#[must_use]
pub const fn battle_skill_type_from_id(id: i32) -> Option<&'static str> {
    match id {
        100_002 => Some("incendiary_bomb"),
        200_001 => Some("electromagnetic_impact"),
        200_002 => Some("electromagnetic_blast"),
        200_003 => Some("photon_emission"),
        300_001 => Some("missile_strike"),
        300_003 => Some("orbital_bombardment"),
        300_004 => Some("nuke"),
        300_005 => Some("lightning_storm"),
        300_006 => Some("ion_blast"),
        300_007 => Some("orbital_javelin"),
        300_016 => Some("heavy_missile_strike"),
        400_002 => Some("sticky_oil_bomb"),
        500_002 => Some("acid_blast"),
        600_002 => Some("smoke_bomb"),
        800_001 => Some("shield_airdrop"),
        1_200_001 => Some("underground_threat"),
        1_200_002 => Some("rhino_assault"),
        1_200_003 => Some("wasp_swarm"),
        1_200_004 => Some("mobilize_battleship"),
        1_200_005 => Some("vulcans_descent"),
        1_500_001 => Some("mobile_beacon"),
        1_500_002 => Some("mobile_beacon_card"),
        _ => None,
    }
}

#[allow(clippy::too_many_lines)] // Keep the build-pinned public catalog one-to-one and auditable.
const fn bootstrap_resolve_battle_skill_type(type_name: &str) -> Option<BattleSkillSpec> {
    let spec = match type_name.as_bytes() {
        b"incendiary_bomb" => battle_skill_spec(
            100_002,
            2,
            BattleSkillShape::Line { width: 40 },
            BattleSkillMapRule::Overlap,
            None,
        ),
        b"electromagnetic_impact" => battle_skill_spec(
            200_001,
            1,
            BattleSkillShape::Circle { radius: 60 },
            BattleSkillMapRule::Overlap,
            None,
        ),
        b"electromagnetic_blast" => battle_skill_spec(
            200_002,
            1,
            BattleSkillShape::Circle { radius: 130 },
            BattleSkillMapRule::Overlap,
            None,
        ),
        b"photon_emission" => battle_skill_spec(
            200_003,
            1,
            BattleSkillShape::Circle { radius: 110 },
            BattleSkillMapRule::Overlap,
            None,
        ),
        b"missile_strike" => battle_skill_spec(
            300_001,
            1,
            BattleSkillShape::Circle { radius: 40 },
            BattleSkillMapRule::Overlap,
            None,
        ),
        b"heavy_missile_strike" => battle_skill_spec(
            300_016,
            1,
            BattleSkillShape::Circle { radius: 40 },
            BattleSkillMapRule::Overlap,
            None,
        ),
        b"orbital_bombardment" => battle_skill_spec(
            300_003,
            1,
            BattleSkillShape::RandomCircle {
                outer_radius: 130,
                radius: 30,
            },
            BattleSkillMapRule::Overlap,
            None,
        ),
        b"nuke" => battle_skill_spec(
            300_004,
            1,
            BattleSkillShape::Circle { radius: 100 },
            BattleSkillMapRule::Overlap,
            None,
        ),
        b"lightning_storm" => battle_skill_spec(
            300_005,
            1,
            BattleSkillShape::RandomCircle {
                outer_radius: 130,
                radius: 30,
            },
            BattleSkillMapRule::Overlap,
            None,
        ),
        b"ion_blast" => battle_skill_spec(
            300_006,
            2,
            BattleSkillShape::Line { width: 20 },
            BattleSkillMapRule::Overlap,
            None,
        ),
        b"orbital_javelin" => battle_skill_spec(
            300_007,
            1,
            BattleSkillShape::Circle { radius: 30 },
            BattleSkillMapRule::Overlap,
            None,
        ),
        b"sticky_oil_bomb" => battle_skill_spec(
            400_002,
            2,
            BattleSkillShape::Line { width: 30 },
            BattleSkillMapRule::Overlap,
            None,
        ),
        b"acid_blast" => battle_skill_spec(
            500_002,
            2,
            BattleSkillShape::Line { width: 40 },
            BattleSkillMapRule::Overlap,
            None,
        ),
        b"smoke_bomb" => battle_skill_spec(
            600_002,
            2,
            BattleSkillShape::Line { width: 50 },
            BattleSkillMapRule::Overlap,
            None,
        ),
        b"shield_airdrop" => battle_skill_spec(
            800_001,
            1,
            BattleSkillShape::Circle { radius: 70 },
            BattleSkillMapRule::Center,
            Some(70),
        ),
        b"underground_threat" => battle_skill_spec(
            1_200_001,
            1,
            BattleSkillShape::Circle { radius: 32 },
            BattleSkillMapRule::Contained,
            Some(32),
        ),
        b"rhino_assault" => battle_skill_spec(
            1_200_002,
            1,
            BattleSkillShape::Circle { radius: 20 },
            BattleSkillMapRule::Contained,
            Some(20),
        ),
        b"wasp_swarm" => battle_skill_spec(
            1_200_003,
            1,
            BattleSkillShape::Circle { radius: 25 },
            BattleSkillMapRule::Contained,
            Some(25),
        ),
        b"mobilize_battleship" => battle_skill_spec(
            1_200_004,
            1,
            BattleSkillShape::Circle { radius: 25 },
            BattleSkillMapRule::Contained,
            Some(25),
        ),
        b"vulcans_descent" => battle_skill_spec(
            1_200_005,
            1,
            BattleSkillShape::Circle { radius: 25 },
            BattleSkillMapRule::Contained,
            Some(25),
        ),
        // The blueprint's Mobile Beacon and the card's are two skills with one
        // path, named apart as `config/names.yaml` names them.
        b"mobile_beacon" => battle_skill_spec(
            1_500_001,
            3,
            BattleSkillShape::Path {
                width: 40,
                max_segment: 200,
            },
            BattleSkillMapRule::Contained,
            None,
        ),
        b"mobile_beacon_card" => battle_skill_spec(
            1_500_002,
            3,
            BattleSkillShape::Path {
                width: 40,
                max_segment: 200,
            },
            BattleSkillMapRule::Contained,
            None,
        ),
        _ => return None,
    };
    Some(spec)
}

pub(crate) const fn battle_skill_spec(
    commander_skill_id: i32,
    positions: usize,
    shape: BattleSkillShape,
    map_rule: BattleSkillMapRule,
    tower_exclusion_radius: Option<i64>,
) -> BattleSkillSpec {
    BattleSkillSpec {
        commander_skill_id,
        positions,
        shape,
        map_rule,
        tower_exclusion_radius,
    }
}

/// The native unit ID a public type name denotes.
/// The Research Center's two enhancement chains: each blueprint and the officer
/// it hands out, as `config/economy.yaml` states them. A blueprint that grants
/// a commander skill is not here: a fight sees it only as the skill.
pub const CHAIN_BLUEPRINTS: [(i32, i32); 4] =
    [(4, 20_310), (401, 20_311), (5, 20_300), (501, 20_301)];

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

pub(crate) fn resolve_contraption_type(type_name: &str) -> Option<FormationSpec> {
    crate::CompiledCatalog::with_current(|catalog| catalog.resolve_contraption_type(type_name))
}

pub(crate) fn resolve_battle_skill_type(type_name: &str) -> Option<BattleSkillSpec> {
    crate::CompiledCatalog::with_current(|catalog| catalog.resolve_battle_skill_type(type_name))
}

/// Stage-1 bootstrap entries for deployable units (used only by [`crate::CompiledCatalog::load_embedded`]).
pub(crate) fn bootstrap_unit_entries() -> Vec<(&'static str, FormationSpec)> {
    const NAMES: [&str; 33] = [
        "fortress",
        "marksman",
        "vulcan",
        "melting_point",
        "rhino",
        "wasp",
        "mustang",
        "steel_ball",
        "fang",
        "crawler",
        "overlord",
        "stormcaller",
        "sledgehammer",
        "hacker",
        "arclight",
        "phoenix",
        "war_factory",
        "wraith",
        "scorpion",
        "fire_badger",
        "sabertooth",
        "typhoon",
        "sandworm",
        "tarantula",
        "phantom_ray",
        "farseer",
        "raiden",
        "hound",
        "abyss",
        "void_eye",
        "vortex",
        "centurion",
        "mountain",
    ];
    NAMES
        .into_iter()
        .map(|name| {
            (
                name,
                bootstrap_resolve_unit_type(name).expect("bootstrap unit exists"),
            )
        })
        .collect()
}

/// Stage-1 bootstrap entries for constructions (used only by [`crate::CompiledCatalog::load_embedded`]).
pub(crate) fn bootstrap_construction_entries() -> Vec<(&'static str, FormationSpec, &'static [i64])>
{
    static SINGLE: [i64; 1] = [0];
    static WALL: [i64; 5] = [-24, -12, 0, 12, 24];
    [
        ("defensive_wall", WALL.as_slice()),
        ("anti_armor_turret", SINGLE.as_slice()),
        ("rapid_fire_turret", SINGLE.as_slice()),
    ]
    .into_iter()
    .map(|(name, offsets)| {
        (
            name,
            resolve_construction_type(name).expect("bootstrap construction exists"),
            offsets,
        )
    })
    .collect()
}

/// Stage-1 bootstrap entries for contraptions (used only by [`crate::CompiledCatalog::load_embedded`]).
pub(crate) fn bootstrap_contraption_entries() -> Vec<(&'static str, FormationSpec)> {
    ["shield", "missile", "interceptor"]
        .into_iter()
        .map(|name| {
            (
                name,
                bootstrap_resolve_contraption_type(name).expect("bootstrap contraption exists"),
            )
        })
        .collect()
}

/// Stage-1 bootstrap entries for battle skills (used only by [`crate::CompiledCatalog::load_embedded`]).
pub(crate) fn bootstrap_battle_skill_entries() -> Vec<(&'static str, BattleSkillSpec)> {
    const NAMES: [&str; 22] = [
        "incendiary_bomb",
        "electromagnetic_impact",
        "electromagnetic_blast",
        "photon_emission",
        "missile_strike",
        "heavy_missile_strike",
        "orbital_bombardment",
        "nuke",
        "lightning_storm",
        "ion_blast",
        "orbital_javelin",
        "sticky_oil_bomb",
        "acid_blast",
        "smoke_bomb",
        "shield_airdrop",
        "underground_threat",
        "rhino_assault",
        "wasp_swarm",
        "mobilize_battleship",
        "vulcans_descent",
        "mobile_beacon",
        "mobile_beacon_card",
    ];
    NAMES
        .into_iter()
        .map(|name| {
            (
                name,
                bootstrap_resolve_battle_skill_type(name).expect("bootstrap battle skill exists"),
            )
        })
        .collect()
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

/// Every unit type's `config/units` file: what the simulator builds a unit
/// from, and what a layout reads a unit's category from.
pub const UNIT_CONFIGS: [&str; 35] = [
    include_str!("../../../config/units/marksman.yaml"),
    include_str!("../../../config/units/rhino.yaml"),
    include_str!("../../../config/units/wasp.yaml"),
    include_str!("../../../config/units/mustang.yaml"),
    include_str!("../../../config/units/steel_ball.yaml"),
    include_str!("../../../config/units/fang.yaml"),
    include_str!("../../../config/units/crawler.yaml"),
    include_str!("../../../config/units/stormcaller.yaml"),
    include_str!("../../../config/units/sledgehammer.yaml"),
    include_str!("../../../config/units/hacker.yaml"),
    include_str!("../../../config/units/arclight.yaml"),
    include_str!("../../../config/units/phoenix.yaml"),
    include_str!("../../../config/units/wraith.yaml"),
    include_str!("../../../config/units/scorpion.yaml"),
    include_str!("../../../config/units/fire_badger.yaml"),
    include_str!("../../../config/units/sabertooth.yaml"),
    include_str!("../../../config/units/typhoon.yaml"),
    include_str!("../../../config/units/tarantula.yaml"),
    include_str!("../../../config/units/phantom_ray.yaml"),
    include_str!("../../../config/units/farseer.yaml"),
    include_str!("../../../config/units/hound.yaml"),
    include_str!("../../../config/units/void_eye.yaml"),
    include_str!("../../../config/units/vortex.yaml"),
    include_str!("../../../config/units/fortress.yaml"),
    include_str!("../../../config/units/vulcan.yaml"),
    include_str!("../../../config/units/melting_point.yaml"),
    include_str!("../../../config/units/overlord.yaml"),
    include_str!("../../../config/units/raiden.yaml"),
    include_str!("../../../config/units/centurion.yaml"),
    include_str!("../../../config/units/sandworm.yaml"),
    include_str!("../../../config/units/mountain.yaml"),
    include_str!("../../../config/units/war_factory.yaml"),
    include_str!("../../../config/units/abyss.yaml"),
    include_str!("../../../config/units/spider_mine.yaml"),
    include_str!("../../../config/units/larva.yaml"),
];
