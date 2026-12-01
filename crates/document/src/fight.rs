//! A fight keeps the starting layout beside an independent root `outcome`.
//!
//! `docs/spec/document/fight.md` defines the separated layout sides (`blue`,
//! `red`), the root `outcome`, optional assertions (`asserts`), and optional
//! trajectory pins (`ticks`, `hash`). [`project`] extracts the pure layout;
//! [`parse_yaml`] validates that layout, the outcome invariants, and trajectory.

use crate::compile::compile_layout;
use crate::layout::{
    BattleSkillEntry, Layout, SHIELD_AIRDROP_SKILL, STICKY_OIL_BOMB_SKILL, Side, Standing,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const FIGHT_KIND: &str = "fight";

/// A fight document: the layout it starts from (`blue`, `red`), what the
/// fight decided (`outcome`), optional SQL assertions, and optional trajectory
/// hash.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(try_from = "WrittenFight", into = "WrittenFight")]
pub struct Fight {
    pub kind: FightKind,
    /// The build whose tables this document is written against, which a
    /// document stating nothing inherits from the binary that reads it.
    pub game_build: String,
    pub map_id: Option<i32>,
    /// The match seed the fight was fought with: a result is one seed's.
    pub seed: i32,
    pub round: i32,
    /// Who fought it, and so what it may be checked against.
    pub source: Source,
    pub blue: Side,
    pub red: Side,
    /// What the fight decided for both sides.
    pub outcome: FightOutcome,
    /// What the fixture claims about how the fight went, each a query of its
    /// recording and the rows the game's recording answered.
    pub asserts: Vec<Assert>,
    /// The fight's ticks and trajectory hash, which a document states
    /// together or not at all.
    pub trajectory: Option<Trajectory>,
}

/// Complete outcome for both sides of a fight.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FightOutcome {
    pub blue: OutcomeSide,
    pub red: OutcomeSide,
}

/// Outcome of one side in a fight, keyed cleanly back to the layout entries.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OutcomeSide {
    /// Core damage taken by this side's reactor core (`>= 0`).
    pub core_damage: i32,
    /// Post-fight final experience for units whose `exp` changed from start.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub units: Vec<UnitOutcome>,
    /// Shield retention entries (both contraption shields and shield airdrops).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shields: Vec<ShieldOutcome>,
    /// Interceptor retention entries (by contraption `index`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interceptors: Vec<InterceptorOutcome>,
    /// Missile retention entries (by contraption `index`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missiles: Vec<MissileOutcome>,
    /// Post-fight oil area retention/clipping for this round's released `sticky_oil_bomb`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub oils: Vec<OilOutcome>,
}

/// Post-fight experience for one unit placement.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UnitOutcome {
    pub index: i32,
    pub exp: i32,
}

/// Origin of a battlefield shield referenced in `shields`.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum ShieldSource {
    Contraption,
    BattleSkill,
}

/// Retention result for one shield contraption or `shield_airdrop` skill.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ShieldOutcome {
    pub source: ShieldSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ordinal: Option<usize>,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub retained: bool,
}

/// Retention result for one `interceptor` contraption.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct InterceptorOutcome {
    pub index: i32,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub retained: bool,
}

/// Retention result for one `missile` contraption.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MissileOutcome {
    pub index: i32,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub retained: bool,
}

/// Post-fight remaining oil grid for one released `sticky_oil_bomb`.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OilOutcome {
    pub ordinal: usize,
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "crate::layout::deserialize_grid_rows"
    )]
    pub grid_rows: BTreeMap<u32, Vec<u32>>,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub retained: bool,
}

/// One claim about a fight's recording: a query, as `mechcore query` reads
/// one, and the rows the game's recording of the fight answered it with.
///
/// The rows are the game's, recorded by `verify --backend game --update`,
/// and an assert whose rows nobody recorded states none. Whether the claim
/// is bound to a tick or only to the order of what happened is the query's
/// to say, by what it selects and orders by.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Assert {
    /// The SQL the recording is asked.
    pub sql: String,
    /// What the game's recording answered, row by row, each cell as the
    /// query answers it; absent until it is recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<Vec<Vec<serde_json::Value>>>,
}

impl Eq for Assert {}

/// A fight's logical ticks, the recording's `tick_count`, and its trajectory
/// hash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trajectory {
    pub ticks: u32,
    pub hash: FightHash,
}

/// Wire representation enforcing canonical root key order.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct WrittenFight {
    kind: FightKind,
    source: Source,
    #[serde(
        default = "crate::economy::this_build",
        skip_serializing_if = "crate::economy::is_this_build"
    )]
    game_build: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    map_id: Option<i32>,
    seed: i32,
    round: i32,
    blue: Side,
    red: Side,
    outcome: FightOutcome,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    asserts: Vec<Assert>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ticks: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hash: Option<FightHash>,
}

impl TryFrom<WrittenFight> for Fight {
    type Error = String;

    fn try_from(written: WrittenFight) -> Result<Self, String> {
        let trajectory = match (written.ticks, written.hash) {
            (Some(ticks), Some(hash)) => Some(Trajectory { ticks, hash }),
            (None, None) => None,
            _ => return Err("a fight states ticks and hash together, or neither".to_owned()),
        };
        Ok(Self {
            kind: written.kind,
            game_build: written.game_build,
            map_id: written.map_id,
            seed: written.seed,
            round: written.round,
            source: written.source,
            blue: written.blue,
            red: written.red,
            outcome: written.outcome,
            asserts: written.asserts,
            trajectory,
        })
    }
}

impl From<Fight> for WrittenFight {
    fn from(fight: Fight) -> Self {
        let (ticks, hash) = fight.trajectory.map_or((None, None), |trajectory| {
            (Some(trajectory.ticks), Some(trajectory.hash))
        });
        Self {
            kind: fight.kind,
            source: fight.source,
            game_build: fight.game_build,
            map_id: fight.map_id,
            seed: fight.seed,
            round: fight.round,
            blue: fight.blue,
            red: fight.red,
            outcome: fight.outcome,
            asserts: fight.asserts,
            ticks,
            hash,
        }
    }
}

/// A fight document names itself `fight`, and nothing else.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FightKind {
    Fight,
}

/// Who fought the fight whose result a document states: the recording's
/// `producer`. The game fights a layout and a native replay's round the same
/// way, and the two agree tick for tick, so both are `game`.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// The game, through the Adapter: evidence of what the game does.
    Game,
    /// The simulator's own run: a valid document, never evidence.
    Simulator,
}

impl Source {
    /// The name the document writes.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Game => "game",
            Self::Simulator => "simulator",
        }
    }
}

/// A trajectory hash and the profile that defines it,
/// `docs/spec/mcfr/mcfr.md`'s `hash_profile` and `result_hash`, written as
/// one string: the profile's number, a colon, and 64 lowercase hex digits
/// (`23:e4ed…`).
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(try_from = "String", into = "String")]
pub struct FightHash {
    pub profile: String,
    /// 64 lowercase hex digits.
    pub result: String,
}

impl TryFrom<String> for FightHash {
    type Error = String;

    fn try_from(written: String) -> Result<Self, String> {
        let (profile, result) = written
            .split_once(':')
            .ok_or_else(|| format!("fight hash {written:?} is not <profile>:<hex>"))?;
        Ok(Self {
            profile: profile.to_owned(),
            result: result.to_owned(),
        })
    }
}

impl From<FightHash> for String {
    fn from(hash: FightHash) -> Self {
        format!("{}:{}", hash.profile, hash.result)
    }
}

const fn default_true() -> bool {
    true
}

#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_true(value: &bool) -> bool {
    *value
}

/// Extracts the pure starting layout from a fight by dropping `source`,
/// `outcome`, `asserts`, and trajectory fields.
///
/// The projection of a fight in normal form is a layout in normal form.
#[must_use]
pub fn project(fight: &Fight) -> Layout {
    Layout {
        kind: crate::DocumentKind::Layout,
        game_build: fight.game_build.clone(),
        map_id: fight.map_id,
        seed: Some(fight.seed),
        round: fight.round,
        blue: fight.blue.clone(),
        red: fight.red.clone(),
    }
}

impl Fight {
    /// Rewrites a fight into its canonical normal form.
    ///
    /// Both layout sides take the layout's normal form, remapping any
    /// battle-skill ordinals referenced by `outcome`, and each `outcome` list
    /// applies sparse omission and deterministic sorting.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        for (side, outcome) in [
            (&mut self.blue, &mut self.outcome.blue),
            (&mut self.red, &mut self.outcome.red),
        ] {
            let old_to_new = crate::layout::normalize_side(side);
            normalize_outcome_side(side, outcome, &old_to_new);
        }
        self
    }
}

fn normalize_outcome_side(side: &Side, outcome: &mut OutcomeSide, old_to_new: &[usize]) {
    let before_map: BTreeMap<i32, i32> = side
        .units
        .iter()
        .map(|u| (u.index, u.exp.map_or(0, |e| e.current)))
        .collect();
    outcome.units.retain(|u| {
        before_map
            .get(&u.index)
            .is_none_or(|&before| u.exp != before)
    });
    outcome.units.sort_by_key(|u| u.index);

    for shield in &mut outcome.shields {
        if shield.source == ShieldSource::BattleSkill
            && let Some(ordinal) = &mut shield.ordinal
        {
            *ordinal = old_to_new.get(*ordinal).copied().unwrap_or(*ordinal);
        }
    }
    outcome.shields.retain(|s| !s.retained);
    outcome
        .shields
        .sort_by_key(|s| (s.source, s.index, s.ordinal));

    outcome.interceptors.retain(|i| !i.retained);
    outcome.interceptors.sort_by_key(|i| i.index);

    outcome.missiles.retain(|m| !m.retained);
    outcome.missiles.sort_by_key(|m| m.index);

    for oil in &mut outcome.oils {
        oil.ordinal = old_to_new.get(oil.ordinal).copied().unwrap_or(oil.ordinal);
        crate::layout::normalize_grid_rows(&mut oil.grid_rows);
    }
    outcome
        .oils
        .retain(|o| !o.retained || !o.grid_rows.is_empty());
    outcome.oils.sort_by_key(|o| o.ordinal);
}

/// Parses and validates one fight YAML document.
///
/// The document has to name itself `fight`, be written against this build,
/// project onto a layout that compiles, and hold an `outcome` matching its
/// layout: see [`validate`].
///
/// # Errors
///
/// Returns an error when the YAML, its projection or its outcome is invalid.
pub fn parse_yaml(bytes: &[u8]) -> Result<Fight, String> {
    if let Ok(header) = serde_yaml::from_slice::<Header>(bytes) {
        require_fight_kind(header.kind.as_deref())?;
    }
    let fight: Fight = if bytes
        .windows(b"sub_effects".len())
        .any(|w| w == b"sub_effects")
    {
        let mut value: serde_yaml::Value = serde_yaml::from_slice(bytes)
            .map_err(|error| format!("invalid fight YAML: {error}"))?;
        crate::board::normalize_expanded_layout_doc(&mut value)?;
        serde_yaml::from_value(value).map_err(|error| format!("invalid fight YAML: {error}"))?
    } else {
        serde_yaml::from_slice(bytes).map_err(|error| format!("invalid fight YAML: {error}"))?
    };
    validate(&fight)?;
    Ok(fight)
}

/// Checks a fight: its build, its projection, its trajectory, and its outcome.
///
/// # Errors
///
/// Names the first rule the fight breaks.
pub fn validate(fight: &Fight) -> Result<(), String> {
    crate::economy::require_this_build(&fight.game_build)?;
    compile_layout(project(fight))?;
    validate_trajectory(fight)?;
    for (side_name, layout_side, outcome_side) in [
        ("blue", &fight.blue, &fight.outcome.blue),
        ("red", &fight.red, &fight.outcome.red),
    ] {
        validate_outcome_side(side_name, layout_side, outcome_side)?;
    }
    Ok(())
}

/// Serializes a fight in normal form.
///
/// # Errors
///
/// Returns an error when the fight is invalid or cannot be serialized.
pub fn canonical_yaml(fight: Fight) -> Result<String, String> {
    canonical_yaml_with(fight, crate::r#match::MatchFormat::Compact)
}

/// Serializes a fight in canonical compact or expanded YAML.
///
/// [`MatchFormat::Expanded`](crate::r#match::MatchFormat::Expanded) expands
/// deterministic `battle_skills` `sub_effects` onto `blue` and `red` entries
/// while keeping `outcome` in its current canonical form.
///
/// # Errors
///
/// Returns an error when the fight is invalid, expansion fails, or the
/// document cannot be serialized.
pub fn canonical_yaml_with(
    fight: Fight,
    format: crate::r#match::MatchFormat,
) -> Result<String, String> {
    validate(&fight)?;
    let fight = fight.normalized();
    let mut value = serde_yaml::to_value(&fight)
        .map_err(|error| format!("cannot serialize fight YAML: {error}"))?;
    if format == crate::r#match::MatchFormat::Expanded
        && let Some(root) = value.as_mapping_mut()
    {
        for (team, (side_name, side)) in [("blue", &fight.blue), ("red", &fight.red)]
            .into_iter()
            .enumerate()
        {
            if let Some(side_map) = root
                .get_mut(serde_yaml::Value::String(side_name.into()))
                .and_then(serde_yaml::Value::as_mapping_mut)
            {
                crate::board::expand_layout_side_yaml(
                    side_map,
                    side,
                    fight.round,
                    u32::try_from(team).unwrap_or(0),
                )?;
            }
        }
    }
    crate::spelling::fight(&value)
}

#[derive(Deserialize)]
struct Header {
    #[serde(default)]
    kind: Option<String>,
}

fn require_fight_kind(kind: Option<&str>) -> Result<(), String> {
    match kind {
        Some(FIGHT_KIND) => Ok(()),
        Some(other) => Err(format!(
            "expected a {FIGHT_KIND} document, found kind {other:?}"
        )),
        None => Err(format!(
            "document does not name its kind: a fight starts with `kind: {FIGHT_KIND}`"
        )),
    }
}

/// A fight's `ticks` and `hash` in form.
fn validate_trajectory(fight: &Fight) -> Result<(), String> {
    let Some(Trajectory { ticks, hash }) = &fight.trajectory else {
        return Ok(());
    };
    if *ticks == 0 {
        return Err("fight ticks must be at least 1".to_owned());
    }
    if hash.profile.is_empty() || !hash.profile.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!(
            "fight hash profile {:?} is not a profile number",
            hash.profile
        ));
    }
    if hash.result.len() != 64
        || !hash
            .result
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(format!(
            "fight hash result {:?} is not 64 lowercase hex digits",
            hash.result
        ));
    }
    Ok(())
}

fn validate_outcome_side(
    side_name: &str,
    layout_side: &Side,
    outcome_side: &OutcomeSide,
) -> Result<(), String> {
    if outcome_side.core_damage < 0 {
        return Err(format!(
            "outcome.{side_name} core_damage must be non-negative"
        ));
    }
    validate_outcome_units(side_name, layout_side, &outcome_side.units)?;
    validate_outcome_shields(side_name, layout_side, &outcome_side.shields)?;
    validate_outcome_contraption_kind(
        side_name,
        layout_side,
        "interceptors",
        "interceptor",
        outcome_side.interceptors.iter().map(|i| i.index),
    )?;
    validate_outcome_contraption_kind(
        side_name,
        layout_side,
        "missiles",
        "missile",
        outcome_side.missiles.iter().map(|m| m.index),
    )?;
    validate_outcome_oils(side_name, layout_side, &outcome_side.oils)?;
    Ok(())
}

fn validate_outcome_units(
    side_name: &str,
    layout_side: &Side,
    units: &[UnitOutcome],
) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for unit_out in units {
        if !seen.insert(unit_out.index) {
            return Err(format!(
                "outcome.{side_name}.units duplicates index {}",
                unit_out.index
            ));
        }
        let unit = layout_side
            .units
            .iter()
            .find(|u| u.index == unit_out.index)
            .ok_or_else(|| {
                format!(
                    "outcome.{side_name}.units references unknown unit index {}",
                    unit_out.index
                )
            })?;
        let at = format!(
            "outcome.{side_name}.units {:?} index {}",
            unit.type_name, unit.index
        );
        let before = unit.exp.map_or(0, |exp| exp.current);
        let level = unit.level.unwrap_or(1);
        let bar = crate::experience::full(&unit.type_name, level)
            .ok_or_else(|| format!("{at} level {level} has no experience bar in table"))?;
        if unit_out.exp < before {
            return Err(format!(
                "{at} exp {} is below before {before}: a fight only adds experience",
                unit_out.exp
            ));
        }
        if unit_out.exp > bar {
            return Err(format!(
                "{at} exp {} passes its full bar {bar}: a full bar takes no further share",
                unit_out.exp
            ));
        }
    }
    Ok(())
}

fn validate_outcome_shields(
    side_name: &str,
    layout_side: &Side,
    shields: &[ShieldOutcome],
) -> Result<(), String> {
    let mut seen_contraptions = BTreeSet::new();
    let mut seen_skills = BTreeSet::new();
    for shield in shields {
        match shield.source {
            ShieldSource::Contraption => {
                let (Some(index), None) = (shield.index, shield.ordinal) else {
                    return Err(format!(
                        "outcome.{side_name}.shields source contraption requires index and forbids ordinal"
                    ));
                };
                if !seen_contraptions.insert(index) {
                    return Err(format!(
                        "outcome.{side_name}.shields duplicates contraption index {index}"
                    ));
                }
                let valid = layout_side
                    .contraptions
                    .iter()
                    .any(|c| c.index == index && c.type_name == "shield");
                if !valid {
                    return Err(format!(
                        "outcome.{side_name}.shields contraption index {index} is not a shield"
                    ));
                }
            }
            ShieldSource::BattleSkill => {
                let (None, Some(ordinal)) = (shield.index, shield.ordinal) else {
                    return Err(format!(
                        "outcome.{side_name}.shields source battle_skill requires ordinal and forbids index"
                    ));
                };
                if !seen_skills.insert(ordinal) {
                    return Err(format!(
                        "outcome.{side_name}.shields duplicates battle_skill ordinal {ordinal}"
                    ));
                }
                let valid = layout_side.battle_skills.get(ordinal).is_some_and(|entry| {
                    matches!(
                        entry,
                        BattleSkillEntry::Standing(Standing::Shield { .. })
                    ) || matches!(
                        entry,
                        BattleSkillEntry::Release(r)
                            if crate::catalog::resolve_battle_skill_type(&r.type_name)
                                .is_some_and(|spec| spec.commander_skill_id == SHIELD_AIRDROP_SKILL)
                    )
                });
                if !valid {
                    return Err(format!(
                        "outcome.{side_name}.shields battle_skill ordinal {ordinal} is not a shield_airdrop"
                    ));
                }
            }
        }
    }
    Ok(())
}

fn validate_outcome_contraption_kind(
    side_name: &str,
    layout_side: &Side,
    field: &str,
    expected_type: &str,
    indices: impl Iterator<Item = i32>,
) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for index in indices {
        if !seen.insert(index) {
            return Err(format!(
                "outcome.{side_name}.{field} duplicates index {index}"
            ));
        }
        let valid = layout_side
            .contraptions
            .iter()
            .any(|c| c.index == index && c.type_name == expected_type);
        if !valid {
            return Err(format!(
                "outcome.{side_name}.{field} index {index} is not a {expected_type}"
            ));
        }
    }
    Ok(())
}

fn validate_outcome_oils(
    side_name: &str,
    layout_side: &Side,
    oils: &[OilOutcome],
) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for oil in oils {
        if !seen.insert(oil.ordinal) {
            return Err(format!(
                "outcome.{side_name}.oils duplicates ordinal {}",
                oil.ordinal
            ));
        }
        let valid = layout_side
            .battle_skills
            .get(oil.ordinal)
            .is_some_and(|entry| {
                matches!(
                    entry,
                    BattleSkillEntry::Release(r)
                        if crate::catalog::resolve_battle_skill_type(&r.type_name)
                            .is_some_and(|spec| spec.commander_skill_id == STICKY_OIL_BOMB_SKILL)
                )
            });
        if !valid {
            return Err(format!(
                "outcome.{side_name}.oils ordinal {} is not a sticky_oil_bomb release",
                oil.ordinal
            ));
        }
        if !oil.retained && !oil.grid_rows.is_empty() {
            return Err(format!(
                "outcome.{side_name}.oils ordinal {} states both grid_rows and retained: false",
                oil.ordinal
            ));
        }
        crate::compile::validate_grid_rows(
            &format!("outcome.{side_name}.oils[{}]", oil.ordinal),
            &oil.grid_rows,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Experience;

    const EXAMPLE: &str = r"kind: fight
source: game
seed: 4242
round: 3
blue:
  officers: [extended_range_marksman]
  units:
  - {name: marksman, index: 0, position: {x: 0, y: -50}, exp: 12/650}
  contraptions:
  - {name: interceptor, index: 0, position: {x: 5, y: -95}}
  battle_skills:
  - {name: shield_airdrop, standing: {position: {x: -150, y: -150}}}
red:
  units:
  - {name: arclight, index: 0, position: {x: 0, y: -100}}
  battle_skills:
  - {name: sticky_oil_bomb, positions: [{x: -30, y: 150}, {x: 60, y: 150}]}
outcome:
  blue:
    core_damage: 0
    units:
    - {index: 0, exp: 170}
    shields:
    - {source: battle_skill, ordinal: 0, retained: false}
    interceptors:
    - {index: 0, retained: false}
  red:
    core_damage: 37
    units:
    - {index: 0, exp: 40}
    oils:
    - {ordinal: 0, grid_rows: {2: [], 3: [], 4: []}}
ticks: 870
hash: 23:380d721bf2aa581622f521e4386160a0b5eedfb16ffed7b477b7e288c31534ef
";

    fn example() -> Fight {
        parse_yaml(EXAMPLE.as_bytes()).unwrap()
    }

    fn edited(from: &str, to: &str) -> Result<Fight, String> {
        assert!(EXAMPLE.contains(from), "{from}");
        parse_yaml(EXAMPLE.replacen(from, to, 1).as_bytes())
    }

    #[test]
    fn the_worked_example_is_in_normal_form() {
        let fight = example();
        assert_eq!(fight.source, Source::Game);
        assert_eq!(fight.outcome.blue.core_damage, 0);
        assert_eq!(fight.outcome.red.core_damage, 37);
        assert_eq!(
            fight.outcome.blue.units[0],
            UnitOutcome { index: 0, exp: 170 }
        );
        assert_eq!(
            fight.outcome.red.units[0],
            UnitOutcome { index: 0, exp: 40 }
        );
        assert!(!fight.outcome.blue.interceptors[0].retained);
        assert_eq!(canonical_yaml(fight.clone()).unwrap(), EXAMPLE);
        assert_eq!(
            parse_yaml(canonical_yaml(fight.clone()).unwrap().as_bytes()).unwrap(),
            fight
        );
    }

    #[test]
    fn projection_keeps_only_the_starting_layout() {
        let projected = project(&example());
        assert_eq!(
            projected.blue.units[0].exp,
            Some(Experience {
                current: 12,
                maximum: 650,
            })
        );
        let text = crate::layout::canonical_yaml(projected).unwrap();
        assert!(!text.contains("outcome"));
        assert!(!text.contains("retained"));
        assert!(!text.contains("core_damage"));
        assert!(!text.contains("170"));
        assert!(crate::layout::parse_yaml(text.as_bytes()).is_ok());
    }

    #[test]
    fn historical_rotation_survives_fight_normalization_and_projection() {
        let mut fight = example();
        fight.blue.units[0].rotated = Some(true);
        fight.blue.units[0].record_rotated = Some(false);
        let text = canonical_yaml(fight).unwrap();
        assert!(text.contains("recordRotated: false"));
        let fight = parse_yaml(text.as_bytes()).unwrap();
        assert_eq!(project(&fight).blue.units[0].record_rotated, Some(false));
        let mut redundant = fight;
        redundant.blue.units[0].record_rotated = Some(true);
        assert!(!canonical_yaml(redundant).unwrap().contains("recordRotated"));
    }

    #[test]
    fn normalization_remaps_battle_skill_ordinals_and_drops_defaults() {
        let text = "\
kind: fight
source: game
seed: 4242
round: 3
blue:
  units:
  - {name: marksman, index: 0, position: {x: 0, y: -50}, exp: 12/650}
  battle_skills:
  - {name: shield_airdrop, standing: {position: {x: 150, y: -150}}}
  - {name: shield_airdrop, positions: [{x: 0, y: -150}]}
  - {name: shield_airdrop, standing: {position: {x: -150, y: -150}}}
  - {name: sticky_oil_bomb, positions: [{x: -30, y: 150}, {x: 60, y: 150}]}
red:
  units:
  - {name: arclight, index: 0, position: {x: 0, y: -100}}
outcome:
  blue:
    core_damage: 0
    units:
    - {index: 0, exp: 12}
    shields:
    - {source: battle_skill, ordinal: 1, retained: false}
    - {source: battle_skill, ordinal: 2, retained: true}
    oils:
    - {ordinal: 3, grid_rows: {2: []}}
  red:
    core_damage: 0
";
        let fight = parse_yaml(text.as_bytes()).unwrap();
        let written = canonical_yaml(fight.clone()).unwrap();
        // `standing (-150)` moves to ordinal 0, `standing (150)` to 1,
        // `release shield_airdrop` from ordinal 1 -> 2, and `sticky_oil_bomb`
        // from ordinal 3 -> 3. Unchanged `exp: 12` and `retained: true` are
        // omitted, and red folds onto one line.
        assert!(!written.contains("index: 0, exp: 12"));
        assert!(written.contains("source: battle_skill, ordinal: 2, retained: false"));
        assert!(written.contains("ordinal: 3, grid_rows: {2: []}"));
        assert!(written.contains("  red: {core_damage: 0}\n"));
        let reparsed = parse_yaml(written.as_bytes()).unwrap();
        assert_eq!(reparsed, fight.normalized());
    }

    #[test]
    fn outcome_validation_enforces_invariants_and_layout_references() {
        assert!(edited("core_damage: 37", "core_damage: 0").is_ok());
        assert!(
            edited("core_damage: 37", "core_damage: -1")
                .unwrap_err()
                .contains("non-negative")
        );
        for (to, message) in [("651", "full bar"), ("11", "only adds")] {
            let err = edited(
                "    - {index: 0, exp: 170}",
                &format!("    - {{index: 0, exp: {to}}}"),
            )
            .unwrap_err();
            assert!(err.contains(message), "{err}");
        }
        assert!(
            edited("    - {index: 0, exp: 170}", "    - {index: 9, exp: 170}",)
                .unwrap_err()
                .contains("unknown unit index 9")
        );
        assert!(
            edited(
                "    - {source: battle_skill, ordinal: 0, retained: false}",
                "    - {source: contraption, ordinal: 0, retained: false}",
            )
            .is_err()
        );
        assert!(
            edited(
                "    - {source: battle_skill, ordinal: 0, retained: false}",
                "    - {source: contraption, index: 0, retained: false}",
            )
            .unwrap_err()
            .contains("not a shield")
        );
        assert!(
            edited(
                "    - {ordinal: 0, grid_rows: {2: [], 3: [], 4: []}}",
                "    - {ordinal: 0, grid_rows: {2: []}, retained: false}",
            )
            .unwrap_err()
            .contains("both grid_rows and retained")
        );
        assert!(
            edited(
                "    - {ordinal: 0, grid_rows: {2: [], 3: [], 4: []}}",
                "    - {ordinal: 0, retained: false}",
            )
            .is_ok()
        );
    }

    #[test]
    fn seed_kind_and_trajectory_are_validated() {
        assert!(edited("seed: 4242\n", "").unwrap_err().contains("seed"));
        assert!(edited("seed: 4242", "seed: 0").is_err());
        assert!(
            edited("kind: fight", "kind: layout")
                .unwrap_err()
                .contains("expected a fight")
        );
        assert!(edited("source: game", "source: replay").is_err());
        assert!(edited("source: game", "source: simulator").is_ok());
        assert!(edited("ticks: 870\n", "").unwrap_err().contains("together"));
        assert!(
            edited("ticks: 870", "ticks: 0")
                .unwrap_err()
                .contains("at least 1")
        );
        assert!(
            edited("23:380d", "23:380D")
                .unwrap_err()
                .contains("64 lowercase")
        );
        assert!(
            edited("hash: 23:", "hash: mcfr-23:")
                .unwrap_err()
                .contains("profile number")
        );
    }

    #[test]
    fn assertions_and_spelling_preserve_sql_and_rows() {
        let mut fight = example();
        fight.asserts.push(Assert {
            sql: "SELECT tick\nFROM events\nWHERE type = 'damage'\nORDER BY tick;\n".into(),
            rows: Some(vec![vec![63.into()], vec![64.into()]]),
        });
        let written = canonical_yaml(fight.clone()).unwrap();
        assert!(written.contains("- sql: |\n    SELECT tick\n    FROM events\n"));
        assert!(written.contains("  rows:\n  - [63]\n  - [64]\n"));
        assert_eq!(parse_yaml(written.as_bytes()).unwrap(), fight);
    }

    fn expanded_sub_effects_fixture_yaml() -> &'static str {
        r"
kind: fight
source: simulator
seed: 4242
round: 3
blue:
  units:
  - {name: marksman, index: 0, position: {x: 0, y: -50}}
  battle_skills:
  - {name: orbital_bombardment, positions: [{x: -10, y: 120}]}
  - {name: lightning_storm, positions: [{x: 20, y: 140}]}
  - {name: sticky_oil_bomb, positions: [{x: -30, y: 150}, {x: 60, y: 150}]}
  - {name: wasp_swarm, positions: [{x: 0, y: 80}]}
  - {name: mobile_beacon, positions: [{x: 0, y: -50}, {x: 0, y: 0}, {x: 0, y: 50}]}
red:
  units:
  - {name: arclight, index: 0, position: {x: 0, y: -100}}
  battle_skills:
  - {name: shield_airdrop, standing: {position: {x: -150, y: -150}}}
  - name: sticky_oil_bomb
    standing:
      control_points: [{x: -24, y: 11}, {x: 80, y: 1}]
      grid_rows:
        0: []
        2: [240, 1020, 2046, 2046, 4095, 4095, 1023, 511, 254, 126, 60, 48]
outcome:
  blue:
    core_damage: 0
  red:
    core_damage: 0
"
    }

    #[test]
    fn expanded_layout_and_fight_round_trip_sub_effects() {
        let fight = parse_yaml(expanded_sub_effects_fixture_yaml().as_bytes()).unwrap();
        let expanded_fight =
            canonical_yaml_with(fight.clone(), crate::r#match::MatchFormat::Expanded).unwrap();
        assert_eq!(expanded_fight.matches("sub_effects:").count(), 2);
        assert_eq!(
            parse_yaml(expanded_fight.as_bytes()).unwrap(),
            fight.clone().normalized()
        );

        let layout = project(&fight);
        let expanded_layout = crate::layout::canonical_yaml_with(
            layout.clone(),
            crate::r#match::MatchFormat::Expanded,
        )
        .unwrap();
        assert_eq!(expanded_layout.matches("sub_effects:").count(), 2);
        assert_eq!(
            crate::parse_yaml(expanded_layout.as_bytes()).unwrap(),
            layout.normalized()
        );
        let parsed_val: serde_yaml::Value = serde_yaml::from_str(&expanded_layout).unwrap();
        assert_eq!(
            parsed_val["blue"]["battle_skills"][0]["sub_effects"]
                .as_sequence()
                .unwrap()
                .len(),
            15
        );
        assert_eq!(
            parsed_val["blue"]["battle_skills"][1]["sub_effects"]
                .as_sequence()
                .unwrap()
                .len(),
            30
        );
        assert!(
            parsed_val["blue"]["battle_skills"][2]
                .get("sub_effects")
                .is_none()
        );
        assert!(
            parsed_val["red"]["battle_skills"][1]["standing"]
                .get("sub_effects")
                .is_none()
        );
    }

    #[test]
    fn expanded_layout_and_fight_reject_invalid_sub_effects() {
        let fight = parse_yaml(expanded_sub_effects_fixture_yaml().as_bytes()).unwrap();
        let expanded_fight =
            canonical_yaml_with(fight.clone(), crate::r#match::MatchFormat::Expanded).unwrap();
        let expanded_layout = crate::layout::canonical_yaml_with(
            project(&fight),
            crate::r#match::MatchFormat::Expanded,
        )
        .unwrap();

        let tampered_tick = expanded_fight.replacen("tick: ", "tick: 999", 1);
        assert!(parse_yaml(tampered_tick.as_bytes()).is_err());
        assert!(
            crate::parse_yaml(
                expanded_layout
                    .replacen("tick: ", "tick: 999", 1)
                    .as_bytes()
            )
            .is_err()
        );

        for non_expandable in [
            expanded_layout.replace(
                "{name: sticky_oil_bomb, positions: [{x: -30, y: 150}, {x: 60, y: 150}]}",
                "{name: sticky_oil_bomb, positions: [{x: -30, y: 150}, {x: 60, y: 150}], sub_effects: []}",
            ),
            expanded_layout.replace(
                "control_points: [{x: -24, y: 11}, {x: 80, y: 1}]",
                "control_points: [{x: -24, y: 11}, {x: 80, y: 1}]\n      sub_effects: []",
            ),
            expanded_layout.replace(
                "{name: wasp_swarm, positions: [{x: 0, y: 80}]}",
                "{name: wasp_swarm, positions: [{x: 0, y: 80}], sub_effects: []}",
            ),
            expanded_layout.replace(
                "shield_airdrop, standing: {position: {x: -150, y: -150}}",
                "shield_airdrop, standing: {position: {x: -150, y: -150}, sub_effects: []}",
            ),
            expanded_layout.replace(
                "{name: mobile_beacon, positions: [{x: 0, y: -50}, {x: 0, y: 0}, {x: 0, y: 50}]}",
                "{name: mobile_beacon, positions: [{x: 0, y: -50}, {x: 0, y: 0}, {x: 0, y: 50}], sub_effects: []}",
            ),
        ] {
            assert!(
                crate::parse_yaml(non_expandable.as_bytes()).is_err(),
                "{non_expandable}"
            );
        }
    }
}
