//! The layout document: the projection of a state onto what a fight simulates.
//!
//! `docs/spec/document/layout.md` defines it. This module owns the document's shapes, its
//! parsing, and its normal form. [`crate::compile()`] builds an execution plan.
//! Both modules consult [`crate::catalog`].

use crate::DocumentKind;
use crate::catalog::{resolve_construction_type, resolve_contraption_type, resolve_unit_type};
use crate::compile::compile_layout;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(crate) const LAYOUT_KIND: &str = "layout";
pub(crate) const OIL_TERRAIN_POINT_COUNT: u32 = 7;

/// Rotates a standing oil point's recorded grid rows (`rows[x]` holding bits
/// `0..grid_size_y`) by 180 degrees between world space and red's local frame.
#[must_use]
pub fn rotate_oil_grid_rows_sized(rows: &[u32], grid_size_y: u32) -> Vec<u32> {
    if grid_size_y == 0 {
        return vec![0; rows.len()];
    }
    let width = grid_size_y.min(32);
    let mask = if width == 32 {
        u32::MAX
    } else {
        (1_u32 << width) - 1
    };
    let shift = 32 - width;
    rows.iter()
        .rev()
        .map(|row| (row & mask).reverse_bits() >> shift)
        .collect()
}

/// How many fixed towers a side's building list holds.
///
/// A 1v1 side holds exactly this many fixed towers, which `docs/spec/document/state.md`
/// states.
///
/// A position in that list is a key, not a name: in documents (`state`,
/// `layout`, `fight`), `0` is always the Energy Tower and `1` is always the
/// Research Center on both sides. Native building lists and MCFR order the two
/// towers oppositely on red (`[ResearchCenter, EnergyTower]`), so conversion,
/// replay export, compilation, and capture translate between document order and
/// native order using each map's per-seat tower list.
///
/// [`crate::territory::doc_tower_levels`] and [`crate::territory::native_tower_levels`]
/// translate between these orders using the map's tower list for each side.
pub const TOWER_COUNT: usize = 2;

/// The highest level a tower can be strengthened to.
///
/// The build catalog prices levels 1 through 4 in `tower.levels`.
pub const MAX_TOWER_STRENGTHEN_LEVEL: i32 = 4;

/// Combat faction allegiance assigned to a map slot in a [`Layout`] or [`Fight`].
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Team {
    Blue,
    Red,
}

impl Team {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Blue => "blue",
            Self::Red => "red",
        }
    }

    #[must_use]
    pub const fn is_red(self) -> bool {
        matches!(self, Self::Red)
    }

    #[must_use]
    pub const fn id(self) -> u32 {
        match self {
            Self::Blue => 0,
            Self::Red => 1,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    pub kind: DocumentKind,
    /// The build whose tables this document is written against, which a
    /// document stating nothing inherits from the binary that reads it.
    #[serde(
        default = "crate::economy::this_build",
        skip_serializing_if = "crate::economy::is_this_build"
    )]
    pub game_build: String,
    /// Physical map slug in `rules/maps/` (defaults to the active pack's
    /// default physical map when omitted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<i32>,
    pub round: i32,
    /// Per-slot combat sides keyed by map slot slug (e.g. `"south"`, `"north"`).
    pub sides: BTreeMap<String, Side>,
    /// Non-zero map tower strengthen levels keyed by unique structure instance ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub structure_levels: BTreeMap<String, i32>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Side {
    /// Team allegiance governing friend-or-foe combat relationships.
    pub team: Team,
    /// Combat side modifiers (combat specialists, facility upgrades, and
    /// facility actions auto-derived from pack rules), preserving stacking counts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modifiers: Vec<String>,
    /// Unit technologies, written grouped by the unit type they belong to.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        with = "crate::names::technologies"
    )]
    pub techs: Vec<i32>,
    pub units: Vec<UnitPlacement>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub constructions: Vec<StaticPlacement>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contraptions: Vec<ContraptionPlacement>,
    /// The side's battlefield tactics: what earlier releases left standing, then
    /// this round's releases in release order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tactics: Vec<BattleSkillEntry>,
}

/// A compiled side holds every officer, including those granted by chain
/// blueprints, and every unit technology.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Techs {
    pub officers: Vec<i32>,
    pub units: Vec<i32>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UnitPlacement {
    #[serde(rename = "name")]
    pub type_name: String,
    pub index: i32,
    pub position: Position,
    /// The legacy formation's round-opening position, defaulting to `position`.
    #[serde(
        default,
        rename = "recordPosition",
        skip_serializing_if = "Option::is_none"
    )]
    pub record_position: Option<Position>,
    /// The legacy formation's round-opening rotation, defaulting to `rotated`.
    #[serde(
        default,
        rename = "recordRotated",
        skip_serializing_if = "Option::is_none"
    )]
    pub record_rotated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exp: Option<Experience>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rotated: Option<bool>,
    /// What the formation wears, in the order it was fitted. Build 2.0 lets a
    /// formation wear more than one when its side's officers add slots.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        with = "crate::names::equipment::many"
    )]
    pub equipments: Vec<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub travelling: Option<bool>,
    /// How the unit came to its side; `legacy`, the default, is not written.
    #[serde(default, skip_serializing_if = "UnitSource::is_legacy")]
    pub source: UnitSource,
}

/// How a unit came to its side, which a fight tells apart as it starts.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum UnitSource {
    /// The side carried it from an earlier round. The round's snapshot holds it.
    /// A layout may model them in any round; a match's advance team is joined.
    #[default]
    Legacy,
    /// A squad an officer delivered as the round opened.
    Delivered,
    /// It arrived this round: the first round's advance team, bought, taken
    /// as a reinforcement or added.
    Joined,
}

impl UnitSource {
    #[allow(clippy::trivially_copy_pass_by_ref)]
    pub(crate) fn is_legacy(source: &Self) -> bool {
        *source == Self::Legacy
    }
}

/// A formation's experience within its level, as a gauge written
/// `current/maximum`, such as `124/450`.
///
/// `maximum` is the level's full bar, which `experience::full` reads
/// out of the build's table. It is there to be read: a document shows how far
/// the bar has to go without sending its reader to the table. The bar is full
/// when `current` reaches `maximum`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Experience {
    pub current: i32,
    pub maximum: i32,
}

impl std::fmt::Display for Experience {
    fn fmt(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(formatter, "{}/{}", self.current, self.maximum)
    }
}

impl std::str::FromStr for Experience {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let malformed = || format!("experience {text:?} is not current/maximum");
        let (current, maximum) = text.split_once('/').ok_or_else(malformed)?;
        Ok(Self {
            current: current.trim().parse().map_err(|_| malformed())?,
            maximum: maximum.trim().parse().map_err(|_| malformed())?,
        })
    }
}

impl Serialize for Experience {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Experience {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

impl Experience {
    /// Experience at a specific rank, including a rank that starts at zero.
    #[must_use]
    pub fn at_level(current: i32, type_name: &str, level: i32) -> Option<Self> {
        let maximum = crate::experience::full(type_name, level)?;
        Some(Self { current, maximum })
    }

    #[allow(clippy::ref_option)] // Serde borrows the field for skip_serializing_if.
    pub(crate) fn omitted(exp: &Option<Self>) -> bool {
        exp.is_none_or(|bar| bar.current == 0)
    }

    /// The gauge of a formation of this type and level holding `current`, or
    /// nothing when it holds none.
    ///
    /// # Errors
    ///
    /// Returns an error when the experience table has no bar for the type and
    /// level.
    pub fn of(current: i32, type_name: &str, level: i32) -> Result<Option<Self>, String> {
        if current == 0 {
            return Ok(None);
        }
        let bar = Self::at_level(current, type_name, level).ok_or_else(|| {
            format!("the experience table has no level {level} bar for {type_name:?}")
        })?;
        Ok(Some(bar))
    }

    /// Whether the bar is full.
    #[must_use]
    pub fn is_full(self) -> bool {
        self.current >= self.maximum
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct StaticPlacement {
    #[serde(rename = "name")]
    pub type_name: String,
    pub index: i32,
    pub position: Position,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ContraptionPlacement {
    #[serde(rename = "name")]
    pub type_name: String,
    pub index: i32,
    pub position: Position,
}

/// One `battle_skills` entry: a release this round, or an object an earlier
/// round's release left standing.
///
/// The two are told apart by which field the entry carries, `positions` or
/// `standing`, and an entry carrying both or neither is refused. A standing
/// entry preserves the actual skill `type_name` that created it so multiple
/// shield or oil tactics can coexist unambiguously.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(try_from = "BattleSkillFields", into = "BattleSkillFields")]
pub enum BattleSkillEntry {
    Release(BattleSkillRelease),
    Standing(StandingBattleSkill),
}

/// A battle skill released this round.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BattleSkillRelease {
    pub type_name: String,
    pub positions: Vec<Position>,
}

/// A standing battlefield object carried from an earlier round together with
/// the canonical power slug (`type_name`) that produced it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StandingBattleSkill {
    pub type_name: String,
    pub standing: Standing,
}

impl StandingBattleSkill {
    /// Normal-form ordering key: by skill name, then by position/control points.
    pub(crate) fn sort_key(&self) -> (String, Vec<(i32, i32)>) {
        (self.type_name.clone(), self.standing.sort_points())
    }
}

/// An object an earlier round's release of a battle skill left standing.
///
/// Standing shields (any power in
/// [`mechcore_modpack::SemanticBindings::standing_shield_skills`]) are not
/// time-limited and stand until destroyed; standing oil areas (any recoverable
/// line-oil power in
/// [`mechcore_modpack::SemanticBindings::standing_oil_skills`]) persist into
/// the following round.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(try_from = "StandingFields", into = "StandingFields")]
pub enum Standing {
    /// A standing shield, at its centre.
    Shield { position: Position },
    /// What is left of a standing oil area.
    Oil(OilArea),
}

/// A standing oil area: the release's two control points, which of the
/// generated points survive, and each clipped point's cell bitmask.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OilArea {
    pub control_points: Vec<Position>,
    pub grid_rows: BTreeMap<u32, Vec<u32>>,
}

impl OilArea {
    /// Drops a `grid_rows` that says every point (`0..point_count`) survives
    /// whole, which is what an absent one says.
    pub fn normalize_grid_rows_for(&mut self, point_count: u32) {
        normalize_grid_rows_for(&mut self.grid_rows, point_count);
    }

    /// Drops a `grid_rows` that says all default points survive whole.
    pub fn normalize_grid_rows(&mut self) {
        normalize_grid_rows_for(&mut self.grid_rows, OIL_TERRAIN_POINT_COUNT);
    }
}

/// Drops a standing oil area's `grid_rows` that says every point
/// (`0..point_count`) survives whole, which is what an absent one says.
pub(crate) fn normalize_grid_rows_for(grid_rows: &mut BTreeMap<u32, Vec<u32>>, point_count: u32) {
    if point_count > 0
        && grid_rows.len() == point_count as usize
        && (0..point_count).all(|index| grid_rows.get(&index).is_some_and(Vec::is_empty))
    {
        grid_rows.clear();
    }
}

impl Standing {
    /// Refuses a standing object on a skill it does not belong to.
    ///
    /// # Errors
    ///
    /// Names the skill, and says which skills leave a standing object.
    pub fn require_skill(&self, skill: i32) -> Result<(), String> {
        let (is_shield, is_oil, skill_name, own_label, standing_names) =
            crate::CompiledCatalog::with_current(|catalog| {
                let is_shield = catalog.is_standing_shield_skill(skill);
                let is_oil = catalog.is_standing_oil_skill(skill);
                let skill_name = catalog
                    .battle_skill_type_from_id(skill)
                    .map_or_else(|| skill.to_string(), str::to_owned);
                let own_ids = match self {
                    Self::Shield { .. } => catalog.standing_shield_skills(),
                    Self::Oil(_) => catalog.standing_oil_skills(),
                };
                let own_names: Vec<_> = own_ids
                    .iter()
                    .filter_map(|&id| catalog.battle_skill_type_from_id(id))
                    .collect();
                let own_label = if own_names.len() == 1 {
                    own_names[0].to_owned()
                } else {
                    match self {
                        Self::Shield { .. } => "standing shield".to_owned(),
                        Self::Oil(_) => "standing oil".to_owned(),
                    }
                };
                let all_names: Vec<_> = catalog
                    .standing_shield_skills()
                    .iter()
                    .chain(catalog.standing_oil_skills().iter())
                    .filter_map(|&id| catalog.battle_skill_type_from_id(id))
                    .map(str::to_owned)
                    .collect();
                (is_shield, is_oil, skill_name, own_label, all_names)
            });
        let matches_own = match self {
            Self::Shield { .. } => is_shield,
            Self::Oil(_) => is_oil,
        };
        if matches_own {
            return Ok(());
        }
        if is_shield || is_oil {
            Err(format!(
                "battle skill {skill_name} carries a {own_label}'s standing object"
            ))
        } else {
            let allowed = if standing_names.is_empty() {
                "no configured skills".to_owned()
            } else {
                standing_names.join(", ")
            };
            Err(format!(
                "battle skill {skill_name} leaves nothing standing: only {allowed} \
                 leave an object that outlives its round"
            ))
        }
    }

    /// The coordinate key used to order standing objects belonging to the same
    /// skill in normal form.
    pub(crate) fn sort_points(&self) -> Vec<(i32, i32)> {
        match self {
            Self::Shield { position } => vec![(position.x, position.y)],
            Self::Oil(area) => area
                .control_points
                .iter()
                .map(|position| (position.x, position.y))
                .collect(),
        }
    }

    /// The order standing entries take in normal form within a single panel
    /// skill slot.
    pub(crate) fn sort_key(&self) -> (u8, Vec<(i32, i32)>) {
        let rank = match self {
            Self::Shield { .. } => 0,
            Self::Oil(_) => 1,
        };
        (rank, self.sort_points())
    }
}

/// How a `battle_skills` entry is written.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BattleSkillFields {
    pub(crate) name: String,
    /// This round's release, at these positions in order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) positions: Option<Vec<Position>>,
    /// What an earlier round's release left standing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) standing: Option<Standing>,
}

impl TryFrom<BattleSkillFields> for BattleSkillEntry {
    type Error = String;

    fn try_from(fields: BattleSkillFields) -> Result<Self, String> {
        let BattleSkillFields {
            name,
            positions,
            standing,
        } = fields;
        match (positions, standing) {
            (Some(positions), None) => Ok(Self::Release(BattleSkillRelease {
                type_name: name,
                positions,
            })),
            (None, Some(standing)) => {
                let skill = crate::catalog::resolve_battle_skill_type(&name)
                    .ok_or_else(|| format!("battle skill type {name:?} is unknown"))?
                    .commander_skill_id;
                standing.require_skill(skill)?;
                Ok(Self::Standing(StandingBattleSkill {
                    type_name: name,
                    standing,
                }))
            }
            (Some(_), Some(_)) => Err(format!(
                "battle skill {name} states both positions and standing: an entry is either \
                 this round's release or an object an earlier release left standing"
            )),
            (None, None) => Err(format!(
                "battle skill {name} states neither positions nor standing"
            )),
        }
    }
}

impl From<BattleSkillEntry> for BattleSkillFields {
    fn from(entry: BattleSkillEntry) -> Self {
        match entry {
            BattleSkillEntry::Release(release) => Self {
                name: release.type_name,
                positions: Some(release.positions),
                standing: None,
            },
            BattleSkillEntry::Standing(standing) => Self {
                name: standing.type_name,
                positions: None,
                standing: Some(standing.standing),
            },
        }
    }
}

/// How a standing object is written: a shield's `position`, or an oil
/// area's `control_points` and `grid_rows`.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct StandingFields {
    /// A standing shield's centre.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    position: Option<Position>,
    /// A standing oil area's two control points.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    control_points: Option<Vec<Position>>,
    /// A standing oil area's surviving points, keyed by generated-point index.
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "deserialize_grid_rows"
    )]
    grid_rows: BTreeMap<u32, Vec<u32>>,
}

/// Deserializes `grid_rows` accepting both YAML integer keys (`0`) and JSON
/// canonical decimal string keys (`"0"`), while rejecting duplicate or malformed keys.
pub(crate) fn deserialize_grid_rows<'de, D>(
    deserializer: D,
) -> Result<BTreeMap<u32, Vec<u32>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct GridRowKey(u32);

    impl<'de> serde::Deserialize<'de> for GridRowKey {
        fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
        where
            D: serde::Deserializer<'de>,
        {
            struct Visitor;

            impl serde::de::Visitor<'_> for Visitor {
                type Value = GridRowKey;

                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("a u32 integer or canonical decimal string key")
                }

                fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
                    u32::try_from(v)
                        .map(GridRowKey)
                        .map_err(|_| E::custom(format!("grid_rows key {v} out of u32 range")))
                }

                fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
                    u32::try_from(v)
                        .map(GridRowKey)
                        .map_err(|_| E::custom(format!("grid_rows key {v} out of u32 range")))
                }

                fn visit_str<E: serde::de::Error>(self, s: &str) -> Result<Self::Value, E> {
                    let canonical = s == "0"
                        || (!s.is_empty()
                            && !s.starts_with('0')
                            && s.bytes().all(|b| b.is_ascii_digit()));
                    if !canonical {
                        return Err(E::custom(format!(
                            "invalid grid_rows key {s:?}: expected u32 or canonical decimal string"
                        )));
                    }
                    s.parse::<u32>()
                        .map(GridRowKey)
                        .map_err(|_| E::custom(format!("grid_rows key {s:?} out of u32 range")))
                }
            }

            deserializer.deserialize_any(Visitor)
        }
    }

    struct MapVisitor;

    impl<'de> serde::de::Visitor<'de> for MapVisitor {
        type Value = BTreeMap<u32, Vec<u32>>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a grid_rows mapping keyed by u32")
        }

        fn visit_map<A>(self, mut access: A) -> Result<Self::Value, A::Error>
        where
            A: serde::de::MapAccess<'de>,
        {
            let mut map = BTreeMap::new();
            while let Some((key, value)) = access.next_entry::<GridRowKey, Vec<u32>>()? {
                if map.insert(key.0, value).is_some() {
                    return Err(serde::de::Error::custom(format!(
                        "duplicate grid_rows key {}",
                        key.0
                    )));
                }
            }
            Ok(map)
        }
    }

    deserializer.deserialize_map(MapVisitor)
}

impl TryFrom<StandingFields> for Standing {
    type Error = String;

    fn try_from(fields: StandingFields) -> Result<Self, String> {
        match fields {
            StandingFields {
                position: Some(position),
                control_points: None,
                grid_rows,
            } if grid_rows.is_empty() => Ok(Self::Shield { position }),
            StandingFields {
                position: None,
                control_points: Some(control_points),
                grid_rows,
            } => Ok(Self::Oil(OilArea {
                control_points,
                grid_rows,
            })),
            _ => Err(
                "a standing object is a shield's {position} or an oil area's \
                 {control_points, grid_rows}"
                    .to_owned(),
            ),
        }
    }
}

impl From<Standing> for StandingFields {
    fn from(standing: Standing) -> Self {
        match standing {
            Standing::Shield { position } => Self {
                position: Some(position),
                control_points: None,
                grid_rows: BTreeMap::new(),
            },
            Standing::Oil(area) => Self {
                position: None,
                control_points: Some(area.control_points),
                grid_rows: area.grid_rows,
            },
        }
    }
}

pub use mechcore_modpack::Position;

/// The two flank rectangles, in the side's own local frame.
///
/// They share their `y` span and differ only in `x`, and each is a deployment
/// region of its own rather than two halves of one ambush zone. [`Region`] is
/// what reads them.
/// Which of a side's three deployment regions a position lies in.
///
/// The game does not read a coordinate where it decides a flank deployment. It
/// asks its territory which region holds a position, and the main deployment
/// half and the two flank rectangles are three separate regions. That is the
/// distinction [`crate::transition::step`] turns on when it moves a formation, and it is why the
/// two flanks are told apart here rather than lumped together as "ambush":
/// crossing from one flank to the other is a change of region like any other.
///
/// The three regions do not cover the plane. A position outside all of them is
/// refused by [`crate::compile()`] before it can reach a plan, so this
/// classification is defined over positions a layout may state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Region {
    /// The side's own deployment half, `x=[-300,300], y=[-310,-10]`.
    Main,
    /// `x=[-360,-300], y=[10,310]`.
    LeftFlank,
    /// `x=[300,360], y=[10,310]`.
    RightFlank,
}

impl Region {
    /// A side's three regions, its main half first.
    pub const ALL: [Self; 3] = [Self::Main, Self::LeftFlank, Self::RightFlank];

    /// Which region holds a position, using `flank_min_y` from a [`crate::CompiledCatalog`]'s territory.
    #[must_use]
    pub const fn of_with_flank_min_y(position: Position, flank_min_y: i64) -> Self {
        if (position.y as i64) < flank_min_y {
            Self::Main
        } else if position.x < 0 {
            Self::LeftFlank
        } else {
            Self::RightFlank
        }
    }

    /// Which region holds a position on the default 1v1 map.
    #[must_use]
    pub fn of(position: Position) -> Self {
        crate::territory::territory().region_of(position)
    }

    /// Whether this region is one of the two flanks.
    ///
    /// Arriving in one is what puts a formation in the travelling set; the
    /// main half is where a formation is when it is not. The game reaches the
    /// same answer by asking whether the region is the side's own main one,
    /// and the two agree because a side's territory holds no other region.
    #[must_use]
    pub fn is_flank(self) -> bool {
        !matches!(self, Self::Main)
    }
}

impl Layout {
    /// Returns the sole `(slot, side)` assigned to `team` if unambiguous.
    #[must_use]
    pub fn side_for_team(&self, team: Team) -> Option<(&str, &Side)> {
        let mut matches = self
            .sides
            .iter()
            .filter(|(_, side)| side.team == team)
            .map(|(slot, side)| (slot.as_str(), side));
        let first = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        Some(first)
    }

    /// Returns a mutable reference to the sole `(slot, side)` assigned to `team`.
    #[must_use]
    pub fn side_for_team_mut(&mut self, team: Team) -> Option<(&str, &mut Side)> {
        let count = self.sides.values().filter(|s| s.team == team).count();
        if count != 1 {
            return None;
        }
        self.sides
            .iter_mut()
            .find(|(_, side)| side.team == team)
            .map(|(slot, side)| (slot.as_str(), side))
    }

    /// Extracts the standard 1v1 `((blue_slot, blue), (red_slot, red))` pair,
    /// failing closed when `sides` does not contain exactly one `blue` side
    /// and one `red` side.
    ///
    /// # Errors
    ///
    /// Returns a descriptive error if `sides.len() != 2` or either team is
    /// missing or duplicated.
    pub fn blue_red_slots(&self) -> Result<SidePair<'_>, String> {
        resolve_blue_red_sides(&self.sides)
    }

    /// Returns `[blue_slot, red_slot]` for a valid 1v1 layout.
    ///
    /// # Errors
    ///
    /// Returns the same error as [`Self::blue_red_slots`].
    pub fn team_slots(&self) -> Result<[String; 2], String> {
        let ((blue_slot, _), (red_slot, _)) = self.blue_red_slots()?;
        Ok([blue_slot.to_owned(), red_slot.to_owned()])
    }

    /// Returns the sole `blue` side of a standard 1v1 layout.
    ///
    /// # Errors
    ///
    /// Returns an error if the layout does not declare exactly one `blue` and
    /// one `red` side.
    pub fn blue(&self) -> Result<&Side, String> {
        Ok(self.blue_red_slots()?.0.1)
    }

    /// Returns the sole `red` side of a standard 1v1 layout.
    ///
    /// # Errors
    ///
    /// Returns an error if the layout does not declare exactly one `blue` and
    /// one `red` side.
    pub fn red(&self) -> Result<&Side, String> {
        Ok(self.blue_red_slots()?.1.1)
    }

    /// Returns a mutable reference to the sole `blue` side.
    ///
    /// # Errors
    ///
    /// Returns an error if the layout does not declare a unique `blue` side.
    pub fn blue_mut(&mut self) -> Result<&mut Side, String> {
        self.side_for_team_mut(Team::Blue)
            .map(|(_, side)| side)
            .ok_or_else(|| "layout must declare exactly one blue side".to_owned())
    }

    /// Returns a mutable reference to the sole `red` side.
    ///
    /// # Errors
    ///
    /// Returns an error if the layout does not declare a unique `red` side.
    pub fn red_mut(&mut self) -> Result<&mut Side, String> {
        self.side_for_team_mut(Team::Red)
            .map(|(_, side)| side)
            .ok_or_else(|| "layout must declare exactly one red side".to_owned())
    }

    /// Rewrites a layout into the one document that denotes its state.
    ///
    /// Applying this twice changes nothing the first pass did not already do.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.structure_levels.retain(|_, level| *level != 0);
        for side in self.sides.values_mut() {
            let _ = normalize_side(side);
        }
        self
    }
}

/// Standard 1v1 `((blue_slot, blue_side), (red_slot, red_side))` pair.
pub type SidePair<'a> = ((&'a str, &'a Side), (&'a str, &'a Side));

/// Validates and extracts `((blue_slot, blue_side), (red_slot, red_side))` from
/// a `sides` mapping for standard 2-side 1v1 execution.
///
/// # Errors
///
/// Fails closed if `sides.len() != 2` or teams are not `{blue, red}`.
pub(crate) fn resolve_blue_red_sides(
    sides: &BTreeMap<String, Side>,
) -> Result<SidePair<'_>, String> {
    if sides.len() != 2 {
        let names: Vec<&str> = sides.keys().map(String::as_str).collect();
        return Err(format!(
            "standard 1v1 layout requires exactly 2 sides, got {} ({})",
            sides.len(),
            names.join(", ")
        ));
    }
    let mut blue = None;
    let mut red = None;
    for (slot, side) in sides {
        match side.team {
            Team::Blue => {
                if blue.replace((slot.as_str(), side)).is_some() {
                    return Err("standard 1v1 layout assigns team `blue` to multiple sides".into());
                }
            }
            Team::Red => {
                if red.replace((slot.as_str(), side)).is_some() {
                    return Err("standard 1v1 layout assigns team `red` to multiple sides".into());
                }
            }
        }
    }
    match (blue, red) {
        (Some(b), Some(r)) => Ok((b, r)),
        _ => Err("standard 1v1 layout requires one `blue` side and one `red` side".into()),
    }
}

/// Normalizes one side of a layout in place, returning the mapping from old to
/// new `tactics` ordinals.
pub(crate) fn normalize_side(side: &mut Side) -> Vec<usize> {
    side.modifiers.sort();
    side.techs.sort_unstable();
    side.units.sort_by_key(|formation| formation.index);
    side.constructions
        .sort_by_key(|construction| construction.index);
    side.contraptions
        .sort_by_key(|contraption| contraption.index);
    // Standing entries come first, in their defined order; the
    // releases follow in the order written, which is release order.
    let raw_skills = std::mem::take(&mut side.tactics);
    let mut old_to_new = vec![0; raw_skills.len()];
    let (mut standing, releases): (Vec<_>, Vec<_>) = raw_skills
        .into_iter()
        .enumerate()
        .partition(|(_, entry)| matches!(entry, BattleSkillEntry::Standing(_)));
    standing.sort_by_cached_key(|(_, entry)| match entry {
        BattleSkillEntry::Standing(standing) => standing.sort_key(),
        BattleSkillEntry::Release(_) => unreachable!("partitioned out"),
    });
    side.tactics = standing
        .into_iter()
        .chain(releases)
        .enumerate()
        .map(|(new_idx, (old_idx, entry))| {
            old_to_new[old_idx] = new_idx;
            entry
        })
        .collect();
    for formation in &mut side.units {
        if formation.record_position == Some(formation.position) {
            formation.record_position = None;
        }
        if formation.record_rotated == Some(formation.rotated.unwrap_or(false)) {
            formation.record_rotated = None;
        }
        if formation.level == Some(1) {
            formation.level = None;
        }
        if formation.exp.is_some_and(|exp| exp.current == 0) {
            formation.exp = None;
        }
        if formation.rotated == Some(false) {
            formation.rotated = None;
        }
        if formation.travelling == Some(false) {
            formation.travelling = None;
        }
    }
    for entry in &mut side.tactics {
        if let BattleSkillEntry::Standing(standing_entry) = entry
            && let Standing::Oil(area) = &mut standing_entry.standing
        {
            let count = crate::CompiledCatalog::active()
                .ok()
                .and_then(|c| c.oil_power_spec(&standing_entry.type_name).ok().flatten())
                .map_or(OIL_TERRAIN_POINT_COUNT, |spec| spec.count);
            area.normalize_grid_rows_for(count);
        }
    }
    old_to_new
}

const MAX_EMBEDDED_BYTES: usize = 1 << 20;

/// Writes the complete, compact MCFR layout with the resolved seed, map, and build.
///
/// # Errors
///
/// Rejects an illegal layout, an unresolved seed or an oversized member.
pub fn canonical_json(layout: &Layout) -> Result<String, String> {
    crate::economy::require_current_build(Some(&layout.game_build))?;
    if layout.kind != DocumentKind::Layout || layout.seed.is_none_or(|seed| seed == 0) {
        return Err("layout.json requires kind layout and a resolved nonzero seed".into());
    }
    validate_embedded_categories(layout)?;
    let plan = compile_layout(layout.clone())?;
    let mut normalized = layout.clone().normalized();
    normalized.map = Some(plan.map);
    let mut value = serde_json::to_value(normalized)
        .map_err(|error| format!("cannot serialize layout.json: {error}"))?;
    // Public documents omit the current build. A recording must be self-contained.
    value["game_build"] = serde_json::Value::String(layout.game_build.clone());
    // All layout keys are ASCII field names, catalog names or grid indices.
    // For this vocabulary byte order is also UTF-16 code unit order.
    value.sort_all_objects();
    let json = serde_json::to_string(&value).map_err(|error| error.to_string())?;
    if json.len() > MAX_EMBEDDED_BYTES {
        return Err("layout.json exceeds 1 MiB".into());
    }
    Ok(json)
}

/// Reads the exact MCFR layout representation, including its explicit build.
///
/// # Errors
///
/// Rejects invalid, noncanonical or expanded documents.
pub fn parse_json(bytes: &[u8]) -> Result<Layout, String> {
    if !(1..=MAX_EMBEDDED_BYTES).contains(&bytes.len()) {
        return Err("layout.json must contain 1 byte to 1 MiB".into());
    }
    let header: DocumentHeader = serde_json::from_slice(bytes)
        .map_err(|error| format!("invalid layout.json header: {error}"))?;
    require_layout_kind(header.kind.as_deref())?;
    let build = header
        .game_build
        .as_deref()
        .ok_or("layout.json lacks game_build")?;
    crate::economy::require_current_build(Some(build))?;
    let layout: Layout =
        serde_json::from_slice(bytes).map_err(|error| format!("invalid layout.json: {error}"))?;
    if canonical_json(&layout)?.as_bytes() != bytes {
        return Err("layout.json is not canonical".into());
    }
    Ok(layout)
}

/// Reads an embedded MCFR `layout.json` without consulting any active
/// [`crate::CompiledCatalog`], enabling pack-free inspection of self-contained
/// MCFR archives (`diff`, `query`).
///
/// # Errors
///
/// Rejects malformed, oversized, non-layout, missing-build/seed, or
/// non-canonical JSON payloads.
pub fn parse_json_self_contained(bytes: &[u8]) -> Result<Layout, String> {
    if !(1..=MAX_EMBEDDED_BYTES).contains(&bytes.len()) {
        return Err("layout.json must contain 1 byte to 1 MiB".into());
    }
    let header: DocumentHeader = serde_json::from_slice(bytes)
        .map_err(|error| format!("invalid layout.json header: {error}"))?;
    require_layout_kind(header.kind.as_deref())?;
    let _build = header
        .game_build
        .as_deref()
        .filter(|b| !b.is_empty())
        .ok_or("layout.json lacks game_build")?;
    let mut value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|error| format!("invalid layout.json: {error}"))?;
    value.sort_all_objects();
    if serde_json::to_string(&value)
        .map_err(|error| error.to_string())?
        .as_bytes()
        != bytes
    {
        return Err("layout.json is not canonical".into());
    }
    // Strip catalog-ID-mapped fields (`techs`, `units[].equipments`) and
    // standing tactic entries (which validate against catalog standing skills)
    // before deserializing the structural `Layout` so pack-free MCFR readers
    // (`diff`, `query`) never query an active catalog.
    if let Some(sides) = value
        .get_mut("sides")
        .and_then(serde_json::Value::as_object_mut)
    {
        for side in sides.values_mut() {
            if let Some(side_obj) = side.as_object_mut() {
                side_obj.remove("techs");
                if let Some(units) = side_obj
                    .get_mut("units")
                    .and_then(serde_json::Value::as_array_mut)
                {
                    for unit in units {
                        if let Some(unit_obj) = unit.as_object_mut() {
                            unit_obj.remove("equipments");
                        }
                    }
                }
            }
        }
    }
    let layout: Layout =
        serde_json::from_value(value).map_err(|error| format!("invalid layout.json: {error}"))?;
    if layout.kind != DocumentKind::Layout || layout.seed.is_none_or(|seed| seed == 0) {
        return Err("layout.json requires kind layout and a resolved nonzero seed".into());
    }
    if layout.map.as_deref().is_none_or(str::is_empty) {
        return Err("layout.json lacks map".into());
    }
    let _ = layout.blue_red_slots()?;
    Ok(layout)
}

/// Parses and validates one public layout YAML document.
///
/// # Errors
///
/// Returns an error when the YAML or shared layout contract is invalid.
pub fn parse_yaml(bytes: &[u8]) -> Result<Layout, String> {
    let layout = parse_embedded_yaml(bytes)?;
    compile_layout(layout.clone())?;
    Ok(layout)
}

/// Parses the shared layout structure before gameplay validation.
///
/// This level permits partial deployment observations. Consumers that execute the
/// layout call [`parse_yaml`] to additionally apply the complete gameplay legality rules.
///
/// # Errors
///
/// Returns an error when the YAML does not match the shared layout structure.
pub fn parse_embedded_yaml(bytes: &[u8]) -> Result<Layout, String> {
    let stated_build = peek_build(bytes)?;
    crate::economy::require_current_build(stated_build.as_deref())?;
    parse_embedded_yaml_in_scope(bytes)
}

fn parse_embedded_yaml_in_scope(bytes: &[u8]) -> Result<Layout, String> {
    if let Ok(header) = yaml_serde::from_slice::<DocumentHeader>(bytes) {
        require_layout_kind(header.kind.as_deref())?;
    }
    let layout: Layout = if bytes
        .windows(b"sub_effects".len())
        .any(|w| w == b"sub_effects")
    {
        let mut value: yaml_serde::Value = yaml_serde::from_slice(bytes)
            .map_err(|error| format!("invalid layout YAML: {error}"))?;
        crate::board::normalize_expanded_layout_doc(&mut value)?;
        yaml_serde::from_value(value).map_err(|error| format!("invalid layout YAML: {error}"))?
    } else {
        yaml_serde::from_slice(bytes).map_err(|error| format!("invalid layout YAML: {error}"))?
    };
    validate_embedded_categories(&layout)?;
    Ok(layout)
}

/// Validates a layout document's `kind` header when readable and extracts any explicit
/// `game_build`.
///
/// # Errors
///
/// Returns an error if the header parses with an unexpected or missing `kind`.
pub fn peek_build(bytes: &[u8]) -> Result<Option<String>, String> {
    match yaml_serde::from_slice::<DocumentHeader>(bytes) {
        Ok(header) => {
            require_layout_kind(header.kind.as_deref())?;
            Ok(header.game_build)
        }
        Err(_) => Ok(None),
    }
}

/// Reads only the header discriminator and optional `game_build` before full parsing.
///
/// Unknown fields are accepted here on purpose. Every document kind carries
/// fields a layout does not, and rejecting them at this level would answer
/// "which document is this?" with a complaint about one of its fields.
#[derive(Deserialize)]
struct DocumentHeader {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    game_build: Option<String>,
}

/// Rejects a document that does not announce itself as a layout.
///
/// This runs before the document is deserialized, so a `turn` reaches the
/// reader as the wrong kind of document rather than as a layout with a strange
/// field. Without it the first difference in shape would be reported instead,
/// which says nothing about what the file actually is.
pub(crate) fn require_layout_kind(kind: Option<&str>) -> Result<(), String> {
    match kind {
        Some(LAYOUT_KIND) => Ok(()),
        Some(other) => Err(format!(
            "expected a {LAYOUT_KIND} document, found kind {other:?}"
        )),
        None => Err(format!(
            "document does not name its kind: a layout starts with `kind: {LAYOUT_KIND}`"
        )),
    }
}

fn validate_embedded_categories(layout: &Layout) -> Result<(), String> {
    for (slot_name, side) in &layout.sides {
        for formation in &side.units {
            if resolve_unit_type(&formation.type_name).is_none() {
                let destination = if resolve_construction_type(&formation.type_name).is_some() {
                    "constructions"
                } else if resolve_contraption_type(&formation.type_name).is_some() {
                    "contraptions"
                } else {
                    return Err(format!(
                        "side {slot_name} unit type {:?} is unknown",
                        formation.type_name
                    ));
                };
                return Err(format!(
                    "side {slot_name} unit type {:?} belongs in {destination}",
                    formation.type_name,
                ));
            }
        }
        for construction in &side.constructions {
            if resolve_construction_type(&construction.type_name).is_none() {
                return Err(format!(
                    "side {slot_name} construction type {:?} is unknown",
                    construction.type_name
                ));
            }
        }
        for contraption in &side.contraptions {
            if resolve_contraption_type(&contraption.type_name).is_none() {
                return Err(format!(
                    "side {slot_name} contraption type {:?} is unknown",
                    contraption.type_name
                ));
            }
        }
    }
    Ok(())
}

/// Serializes a validated layout into the canonical YAML representation.
///
/// Canonical layout YAML omits an unspecified `seed`, omits default-valued
/// optional syntax, puts every collection in the order [`Layout::normalized`]
/// defines, and ends with one newline. It does not preserve declaration order:
/// only the `battle_skills` releases, whose order is their content, survive as
/// written.
///
/// # Errors
///
/// Returns an error when the layout is invalid or cannot be serialized.
pub fn canonical_yaml(layout: Layout) -> Result<String, String> {
    canonical_yaml_with(layout, crate::r#match::MatchFormat::Compact)
}

fn normalize_for_output(layout: Layout) -> Result<Layout, String> {
    crate::economy::require_current_build(Some(&layout.game_build))?;
    compile_layout(layout.clone())?;
    validate_embedded_categories(&layout)?;
    Ok(layout.normalized())
}

/// Serializes a validated layout into canonical compact or expanded YAML.
///
/// [`MatchFormat::Expanded`](crate::match::MatchFormat::Expanded) additionally
/// expands deterministic `battle_skills` `sub_effects` onto expandable release
/// entries and standing `sticky_oil_bomb` entries.
///
/// # Errors
///
/// Returns an error when the layout is invalid, expansion fails, or the
/// document cannot be serialized.
pub fn canonical_yaml_with(
    layout: Layout,
    format: crate::r#match::MatchFormat,
) -> Result<String, String> {
    crate::economy::require_current_build(Some(&layout.game_build))?;
    compile_layout(layout.clone())?;
    if format == crate::r#match::MatchFormat::Compact {
        return canonical_embedded_yaml(layout);
    }
    let layout = normalize_for_output(layout)?;
    let mut value = yaml_serde::to_value(&layout)
        .map_err(|error| format!("cannot serialize layout YAML: {error}"))?;
    if let Some(sides_map) = value
        .as_mapping_mut()
        .and_then(|root| root.get_mut(yaml_serde::Value::String("sides".into())))
        .and_then(yaml_serde::Value::as_mapping_mut)
    {
        for (slot_name, side) in &layout.sides {
            if let Some(side_map) = sides_map
                .get_mut(yaml_serde::Value::String(slot_name.clone()))
                .and_then(yaml_serde::Value::as_mapping_mut)
            {
                crate::board::expand_layout_side_yaml(
                    side_map,
                    side,
                    layout.round,
                    side.team.id(),
                )?;
            }
        }
    }
    crate::spelling::document(&value)
}

/// Serializes a validated layout into canonical compact or expanded JSON.
///
/// # Errors
///
/// Returns an error when the layout is invalid, expansion fails, or the
/// document cannot be serialized.
pub fn to_json_value(
    layout: Layout,
    format: crate::r#match::MatchFormat,
) -> Result<serde_json::Value, String> {
    let layout = normalize_for_output(layout)?;
    let mut value = serde_json::to_value(&layout)
        .map_err(|error| format!("cannot serialize layout JSON: {error}"))?;
    if format == crate::r#match::MatchFormat::Expanded
        && let Some(sides_map) = value
            .as_object_mut()
            .and_then(|root| root.get_mut("sides"))
            .and_then(serde_json::Value::as_object_mut)
    {
        for (slot_name, side) in &layout.sides {
            if let Some(side_map) = sides_map
                .get_mut(slot_name)
                .and_then(serde_json::Value::as_object_mut)
            {
                crate::board::expand_layout_side_json(
                    side_map,
                    side,
                    layout.round,
                    side.team.id(),
                )?;
            }
        }
    }
    Ok(value)
}

/// Serializes the compact layout syntax while preserving optional-field gaps.
///
/// # Errors
///
/// Returns an error when the layout cannot be serialized.
pub fn canonical_embedded_yaml(layout: Layout) -> Result<String, String> {
    crate::economy::require_current_build(Some(&layout.game_build))?;
    validate_embedded_categories(&layout)?;
    let layout = layout.normalized();
    let value = yaml_serde::to_value(&layout)
        .map_err(|error| format!("cannot serialize layout YAML: {error}"))?;
    crate::spelling::document(&value)
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod recording_json {
    use super::*;

    fn layout() -> Layout {
        parse_yaml(
            br"kind: layout
seed: -42
round: 1
sides:
  south:
    team: blue
    units:
    - {name: marksman, index: 9, position: {x: 0, y: -250}, level: 1}
    tactics:
    - {name: missile_strike, positions: [{x: 25, y: 100}]}
    - {name: missile_strike, positions: [{x: -25, y: 100}]}
  north:
    team: red
    units:
    - {name: marksman, index: 4, position: {x: 150, y: -230}}
",
        )
        .unwrap()
    }

    #[test]
    fn compact_explicit_build_and_signed_seed_preserve_release_order() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let input = layout();
        let json = canonical_json(&input).unwrap();
        assert!(json.contains(&format!(
            r#""game_build":"{}","kind":"layout","map":"training_base","round":1,"seed":-42"#,
            input.game_build
        )));
        assert!(json.contains(
            r#""tactics":[{"name":"missile_strike","positions":[{"x":25,"y":100}]},{"name":"missile_strike","positions":[{"x":-25,"y":100}]}]"#
        ));
        assert!(!json.contains("level"));
        let mut expected = input.normalized();
        expected.map = Some("training_base".to_owned());
        assert_eq!(parse_json(json.as_bytes()).unwrap(), expected);
    }

    #[test]
    fn only_canonical_executable_documents_are_admitted() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let mut input = layout();
        let json = canonical_json(&input).unwrap();
        for invalid in [
            format!("\u{feff}{json}"),
            format!("{json}\r"),
            format!("{json} "),
            json.replace(r#""round":1"#, r#""round":1,"round":1"#),
            json.replace(r#""round":1,"seed":-42"#, r#""seed":-42,"round":1"#),
            json.replace(r#","seed":-42"#, ""),
            json.replace("-42", "0"),
            json.replace(&format!(r#""game_build":"{}","#, input.game_build), ""),
            json.replace(r#""kind":"layout""#, r#""kind":"match""#),
            json.replace(r#""index":9"#, r#""index":9,"level":1"#),
            json.replace(r#""y":-250"#, r#""y":-9999"#),
            json.replace(r#""positions":["#, r#""sub_effects":[],"positions":["#),
            " ".repeat(MAX_EMBEDDED_BYTES + 1),
        ] {
            assert!(
                parse_json(invalid.as_bytes()).is_err(),
                "accepted {invalid}"
            );
        }
        for seed in [None, Some(0)] {
            input.seed = seed;
            assert!(canonical_json(&input).is_err());
        }
    }
}
