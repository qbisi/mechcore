//! The match document and the state and action segments it is made of.
//!
//! `docs/spec/document/match.md` defines a match as a YAML stream. A header
//! precedes the state and action segments, which can start at the opening
//! or a later checkpoint. `docs/spec/document/state.md` and
//! `docs/spec/document/action.md` define the deployment segment shapes.
//! An optional final result closes the score without another round's state.

use crate::layout::{
    ContraptionPlacement, Experience, Position, Standing, StaticPlacement, UnitPlacement,
    UnitSource,
};
pub use crate::names::OfferEntry;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use yaml_serde::Value;

/// One recorded match, as `docs/spec/document/match.md` defines it.
///
/// This is the match held whole. Its document is a stream, and
/// [`canonical_yaml`] writes it as one: the header from `map_id`, `seed` and
/// `sides`, the opening's decisions from each side's [`Opening`], and a state
/// segment and an action segment per turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    /// Whether the stream includes round zero; false for a captured suffix.
    pub has_opening: bool,
    /// The build whose tables this match is written against.
    pub game_build: String,
    pub source: Source,
    pub reinforce: bool,
    pub max_round: i32,
    pub map_id: i32,
    pub seed: i32,
    pub blue: MatchSide,
    pub red: MatchSide,
    /// The contiguous deployment rounds, starting at the first captured one.
    /// The opening is round zero and has its own opening state segment holding
    /// each side's offers and initial constructions.
    pub turns: Vec<Turn>,
    pub result: Option<MatchResult>,
}

/// How compactable fields (`tech_loadout` and `reinforce_pool`) are written in a match.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MatchFormat {
    #[default]
    Compact,
    Expanded,
}

/// Battle backend that produced a match; transcoding preserves it.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Game,
    Simulator,
}

impl Source {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Game => "game",
            Self::Simulator => "simulator",
        }
    }
}

/// Maximum researched technologies for one unit type on one side.
#[must_use]
pub fn research_limit(unit: i32) -> usize {
    crate::compiled_catalog::with_active_rules(|rules| rules.research_limit(unit))
}

/// The final score, independent of any next-round opening.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MatchResult {
    pub round: i32,
    pub winner: Winner,
    pub blue: FinalCore,
    pub red: FinalCore,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Winner {
    Blue,
    Red,
    Draw,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FinalCore {
    pub reactor_core: i32,
}

impl Winner {
    #[must_use]
    pub const fn from_cores(blue: i32, red: i32) -> Option<Self> {
        match (blue <= 0, red <= 0) {
            (false, true) => Some(Self::Blue),
            (true, false) => Some(Self::Red),
            (true, true) => Some(Self::Draw),
            (false, false) => None,
        }
    }
}

/// What a side holds for the whole match rather than for one round.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchSide {
    /// The player or bot display name; the seat remains blue or red.
    pub name: String,
    /// Historical 1v1 matchmaking rating captured in the source replay.
    pub elo_score: Option<i32>,
    /// The opening this side was dealt and the one it took.
    pub opening: Opening,
    /// The construction layout the map dealt this side before the first round.
    ///
    /// A state's own `constructions` is the live list, shortened when a
    /// building is recovered or destroyed. This one is what the side started
    /// with, so a match says where the buildings came from rather than having
    /// them appear in the first round it happens to hold.
    pub constructions: Vec<StaticPlacement>,
    /// Which technologies each unit may research, keyed by unit ID and
    /// written keyed by type name, in ID order. Only units a standard 1v1
    /// match can field have a row.
    pub tech_loadout: BTreeMap<i32, Vec<i32>>,
    /// Round zero's starting reactor core, recorded in `state(0)` before the
    /// opening choice's `core_modify`. Absent in a partial match without opening.
    pub reactor_core: Option<i32>,
    /// The seed of the side's own stream, `PlayerRecord.seed`, recorded in
    /// `state(0)`, which an officer that draws its hand-out draws from. Absent,
    /// such a hand-out cannot be predicted.
    pub seed: Option<i32>,
}

/// The opening a side was dealt, and which of it the side took.
///
/// The round-zero state segment holds the four combinations (`offers`), and the
/// round-zero action segment holds the choice (`choose`). They are kept
/// together here because every reader of one needs the other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opening {
    /// Zero-based index of the combination taken from `offers`, absent while
    /// the side has not taken one.
    ///
    /// A played match always names it. A match in progress may not: a side
    /// deals before either player opens, and one player may open before the
    /// other. The round-zero action segment writes an empty list for a side
    /// that has not.
    pub choose: Option<i32>,
    /// The four combinations this side was dealt, in the order shown.
    ///
    /// Conversion reconstructs it from the replay's random state.
    pub offers: Vec<OpeningOffer>,
}

/// One of the openings a side was dealt: a team of formations, the
/// specialist officer bound to it, and the net `core_modify` applied on pick.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OpeningOffer {
    pub team: i32,
    pub specialist: i32,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct OpeningOfferWire {
    /// Written as the team's name, its two unit types.
    #[serde(with = "crate::names::advance_team::one")]
    team: i32,
    #[serde(with = "crate::names::officer::one")]
    specialist: i32,
    core_modify: i32,
}

impl OpeningOffer {
    /// Reactor core delta from choosing this team and specialist together.
    ///
    /// # Errors
    ///
    /// Returns an error if the team or specialist ID is absent from the passive
    /// mode reference table.
    pub fn core_modify(self) -> Result<i32, String> {
        crate::compiled_catalog::try_with_active_mode_refs(|refs| {
            refs.opening_core_modify(self.team, self.specialist)
        })
    }
}

impl Serialize for OpeningOffer {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::Error;
        let core_modify = self.core_modify().map_err(S::Error::custom)?;
        OpeningOfferWire {
            team: self.team,
            specialist: self.specialist,
            core_modify,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for OpeningOffer {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let wire = OpeningOfferWire::deserialize(deserializer)?;
        let offer = Self {
            team: wire.team,
            specialist: wire.specialist,
        };
        let expected = offer.core_modify().map_err(D::Error::custom)?;
        if wire.core_modify != expected {
            return Err(D::Error::custom(format!(
                "opening offer core_modify is {}, expected {expected}",
                wire.core_modify
            )));
        }
        Ok(offer)
    }
}

impl Opening {
    /// The opening as the decision that took it, which is what the round-zero
    /// action segment holds, or nothing while the side has not taken one.
    ///
    /// # Panics
    ///
    /// Panics if `choose` is not an index into `offers`. Conversion checks this
    /// before constructing the opening, and [`read`] checks it when reading
    /// one back.
    #[must_use]
    pub fn action(&self) -> Option<Action> {
        let choose = self.choose?;
        let taken = usize::try_from(choose)
            .ok()
            .and_then(|at| self.offers.get(at))
            .expect("opening choice must name a dealt combination");
        Some(Action::ChooseAdvanceTeam {
            index: choose,
            id: taken.team,
            specialist: taken.specialist,
        })
    }
}

/// One deployment round: the state it opens with and the decisions taken from
/// it, which the stream writes as a state segment and an action segment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    pub round: i32,
    pub state: State,
    pub actions: TurnActions,
}

/// A match position, which a match writes as a state segment.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct State {
    /// The shared reinforcement stream after this round's deal.
    pub random_state: [u64; 4],
    /// Effective changes to the ordinary pool initialized by the header seed.
    #[serde(default, skip_serializing_if = "PoolDelta::is_empty")]
    pub reinforce_pool: PoolDelta,
    /// Absent in rounds 0 and 1, which are dealt no reinforcement offer.
    /// Written as structured offer entries, ending with the supply decline.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::names::card::offers"
    )]
    pub reinforce_offers: Option<Offers>,
    pub blue: SideState,
    pub red: SideState,
}

impl State {
    /// Installs the round's deal before either side has answered it.
    pub fn set_reinforce_offers(&mut self, offers: Option<Offers>) {
        self.reinforce_offers = offers;
        self.open_reinforcement();
    }

    /// Populates each side's opening reinforcement status from the round's offers.
    pub fn open_reinforcement(&mut self) {
        let choice = self.reinforce_offers.as_ref().map(|_| Offers::UNANSWERED);
        self.blue.reinforce_choice = choice;
        self.red.reinforce_choice = choice;
    }

    /// Checks structural consistency between `reinforce_offers` and each side's
    /// `reinforce_choice`.
    ///
    /// # Errors
    ///
    /// Returns an error if `reinforce_choice` disagrees with the round's offers or phase.
    pub fn check_reinforcement(&self, opening: bool) -> Result<(), String> {
        let offers = self.reinforce_offers.as_ref();
        for (name, side) in [("blue", &self.blue), ("red", &self.red)] {
            let valid = match (offers, side.reinforce_choice) {
                (_, Some(_)) if opening => false,
                (_, None) if opening => true,
                (None, None) | (Some(_), None | Some(Offers::UNANSWERED)) => true,
                (Some(offers), Some(index)) => offers.choice(index).is_some(),
                _ => false,
            };
            if !valid {
                return Err(format!(
                    "{name} reinforce_choice disagrees with the round's offers or phase"
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn check_towers(&self, require_present: bool) -> Result<(), String> {
        self.check_towers_for_map(None, require_present)
    }

    pub(crate) fn check_towers_for_map(
        &self,
        map_id: Option<i32>,
        require_present: bool,
    ) -> Result<(), String> {
        let bound_map =
            crate::CompiledCatalog::try_with_current(|c| c.resolve_1v1_map(map_id)).ok();
        self.check_towers_for_bound_map(bound_map.as_ref(), require_present)
    }

    /// Validates both sides' `tower_strengthen_levels` against an optional bound
    /// 1v1 map without consulting mode state or TLS.
    ///
    /// # Errors
    ///
    /// Returns an error if a side has the wrong tower count or an out-of-range level.
    pub fn check_towers_for_bound_map(
        &self,
        bound_map: Option<&crate::territory::Standard1v1Map>,
        require_present: bool,
    ) -> Result<(), String> {
        for (name, red, side) in [("blue", false, &self.blue), ("red", true, &self.red)] {
            if !require_present && side.tower_strengthen_levels.is_empty() {
                continue;
            }
            let expected_len =
                bound_map.map_or(crate::layout::TOWER_COUNT, |m| m.doc_structures(red).len());
            if side.tower_strengthen_levels.len() != expected_len {
                return Err(format!(
                    "{name} tower_strengthen_levels must hold {expected_len} levels, not {}",
                    side.tower_strengthen_levels.len()
                ));
            }
            for (index, &level) in side.tower_strengthen_levels.iter().enumerate() {
                let max_level = bound_map.map_or(crate::layout::MAX_TOWER_STRENGTHEN_LEVEL, |m| {
                    m.doc_structures(red)[index].max_level
                });
                if !(0..=max_level).contains(&level) {
                    return Err(format!(
                        "{name} tower_strengthen_levels[{index}] must be 0..={max_level}"
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Current membership relative to the seed's initial ordinary reinforcement pool.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PoolDelta {
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        with = "crate::names::card::many"
    )]
    pub removed: Vec<i32>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        with = "crate::names::card::many"
    )]
    pub added: Vec<i32>,
}

impl PoolDelta {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.removed.is_empty() && self.added.is_empty()
    }
}

/// What a round offers both sides: the cards it dealt, in order, and the
/// decline, which it always offers after them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offers {
    pub dealt: Vec<i32>,
    /// What declining pays: the map's figure, or in a unit round the
    /// schedule's for that round.
    pub refund: i32,
}

impl Serialize for Offers {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        crate::names::card::offers::write(self, serializer)
    }
}

impl Offers {
    /// A side has been dealt an offer and has yet to answer it.
    pub const UNANSWERED: i32 = -1;

    /// The decline's position, after every card dealt.
    #[must_use]
    pub fn decline_index(&self) -> i32 {
        i32::try_from(self.dealt.len()).unwrap_or(i32::MAX)
    }

    #[must_use]
    pub fn choice(&self, index: i32) -> Option<ReinforceChoice> {
        if index == self.decline_index() {
            Some(ReinforceChoice::Refund(self.refund))
        } else {
            let index = usize::try_from(index).ok()?;
            self.dealt.get(index).copied().map(ReinforceChoice::Card)
        }
    }
}

/// A reinforcement answer names a catalogue card or the current refund amount.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReinforceChoice {
    Card(i32),
    Refund(i32),
}

impl ReinforceChoice {
    #[must_use]
    pub const fn card(self) -> Option<i32> {
        match self {
            Self::Card(id) => Some(id),
            Self::Refund(_) => None,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SideState {
    /// The player stream after this round's officer deliveries.
    pub random_state: [u64; 4],
    pub reactor_core: i32,
    pub supply: i32,
    /// The round's selected offer, or -1 while the offer is unanswered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reinforce_choice: Option<i32>,
    /// Unit IDs, written as their type names in ID order.
    #[serde(with = "unit_names::units")]
    pub unlocked_units: Vec<i32>,
    /// What the round still allows, which a match does not write: each
    /// opens at a value the round's opening fixes, and only the round's own
    /// decisions spend it.
    #[serde(skip)]
    pub shop: Allowances,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        with = "crate::names::blueprint::many"
    )]
    pub blueprints: Vec<i32>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        with = "crate::names::energy_tower_skill::many"
    )]
    pub energy_tower_skills: Vec<i32>,
    #[serde(default)]
    pub tower_strengthen_levels: Vec<i32>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        with = "crate::names::equipment::many"
    )]
    pub equipments: Vec<i32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub battle_skills: Vec<PanelSkill>,
    pub next_index: NextIndex,
    /// The officers the side holds, a multiset in ascending ID, by name.
    #[serde(default, with = "crate::names::officer::many")]
    pub officers: Vec<i32>,
    /// The unit technologies the side has researched, in ascending ID,
    /// written grouped by the unit they belong to.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        with = "crate::names::technologies"
    )]
    pub techs: Vec<i32>,
    pub units: Vec<StateUnit>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub constructions: Vec<StaticPlacement>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contraptions: Vec<ContraptionPlacement>,
}

/// A round's allowances, as [`crate::transition::open_round`] sets them and
/// its decisions spend them.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Allowances {
    pub buys_remaining: i32,
    pub unlocks_remaining: i32,
    /// What the round still lets the side release of contraptions and
    /// constructions, which spend one allowance between them.
    pub contraptions_remaining: i32,
}

/// A formation, and what recovering it pays back.
///
/// `value` is not a function of the unit's type and level. It is what the side
/// actually paid, at the prices its officers made at the time, so two identical
/// looking formations bought a round apart can be worth different amounts.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct StateUnit {
    #[serde(rename = "name")]
    pub type_name: String,
    pub index: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<i32>,
    #[serde(default, skip_serializing_if = "UnitSource::is_legacy")]
    pub source: UnitSource,
    #[serde(default, skip_serializing_if = "is_false")]
    pub recovered: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<Position>,
    /// Every active formation has a bar. A zero bar is omitted on the wire.
    #[serde(default, skip_serializing_if = "Experience::omitted")]
    pub exp: Option<Experience>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rotated: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        with = "crate::names::equipment::many"
    )]
    pub equipments: Vec<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub travelling: Option<bool>,
    #[serde(rename = "recordPosition", skip_serializing_if = "Option::is_none")]
    pub record_position: Option<Position>,
    #[serde(rename = "recordRotated", skip_serializing_if = "Option::is_none")]
    pub record_rotated: Option<bool>,
}

impl Serialize for StateUnit {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        StateUnit::serialize(self, serializer)
    }
}

impl<'de> Deserialize<'de> for StateUnit {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut unit = StateUnit::deserialize(deserializer)?;
        if !unit.recovered && Experience::omitted(&unit.exp) {
            unit.exp = Experience::at_level(0, &unit.type_name, unit.level.unwrap_or(1));
        }
        Ok(unit)
    }
}

impl StateUnit {
    /// The layout pose and experience of a standing formation, with its fitted items.
    pub(crate) fn placement(&self) -> Result<UnitPlacement, String> {
        Ok(UnitPlacement {
            type_name: self.type_name.clone(),
            index: self.index,
            position: self
                .position
                .ok_or_else(|| format!("formation {} has no position", self.index))?,
            record_position: self.record_position,
            record_rotated: self.record_rotated,
            level: self.level,
            exp: self.exp.filter(|bar| bar.current != 0),
            rotated: self.rotated,
            equipments: self.equipments.clone(),
            travelling: self.travelling,
            source: self.source,
        })
    }

    /// Deployment movement follows the source, persistent mobility modifiers,
    /// and any Redeploy action already taken in this round.
    #[must_use]
    pub fn movable(&self, side: &SideState) -> bool {
        !self.recovered
            && (self.source != UnitSource::Legacy
                || crate::mobility::free(self, side)
                || crate::CompiledCatalog::with_current(|catalog| {
                    side.battle_skills.iter().any(|slot| {
                        catalog.is_redeploy_skill(slot.id)
                            && slot.release.as_ref().is_some_and(|release| {
                                release.target == SkillTarget::Unit(self.index)
                            })
                    })
                }))
    }

    pub(crate) fn mark_recovered(&mut self) {
        self.recovered = true;
        self.position = None;
        self.exp = None;
        self.rotated = None;
        self.equipments.clear();
        self.travelling = None;
        self.record_position = None;
        self.record_rotated = None;
    }
}

impl SideState {
    pub fn active_units(&self) -> impl Iterator<Item = &StateUnit> {
        self.units.iter().filter(|unit| !unit.recovered)
    }

    /// What a formation wears, in fitting order, including duplicate items.
    #[must_use]
    pub fn worn_equipment(&self, index: i32) -> Vec<i32> {
        self.active_units()
            .find(|unit| unit.index == index)
            .map(|unit| unit.equipments.clone())
            .unwrap_or_default()
    }

    pub(crate) fn check_board(&self, opening: bool) -> Result<(), String> {
        let mut indices = BTreeSet::new();
        let spent: BTreeSet<_> = crate::CompiledCatalog::with_current(|catalog| {
            self.battle_skills
                .iter()
                .filter_map(|slot| {
                    if catalog.is_recovery_skill(slot.id)
                        && let SkillTarget::Unit(index) = slot.release.as_ref()?.target
                    {
                        return Some(index);
                    }
                    None
                })
                .collect()
        });
        for unit in &self.units {
            if !indices.insert(unit.index) {
                return Err(format!("formation {} appears twice", unit.index));
            }
            if unit.recovered {
                if opening
                    || !spent.contains(&unit.index)
                    || unit.position.is_some()
                    || unit.rotated.is_some()
                    || unit.exp.is_some()
                    || !unit.equipments.is_empty()
                    || unit.travelling.is_some()
                    || unit.record_position.is_some()
                    || unit.record_rotated.is_some()
                {
                    return Err(format!(
                        "formation {} is an invalid recovery tombstone",
                        unit.index
                    ));
                }
            } else if unit.position.is_none() || spent.contains(&unit.index) {
                return Err(format!(
                    "formation {} has an invalid on-board state",
                    unit.index
                ));
            }
        }
        if let Some(index) = spent.iter().find(|index| !indices.contains(index)) {
            return Err(format!("recovery of formation {index} has no tombstone"));
        }
        self.check_modifiers_and_equipment()?;
        Ok(())
    }

    fn check_modifiers_and_equipment(&self) -> Result<(), String> {
        for (index, &bp) in self.blueprints.iter().enumerate() {
            if self.blueprints[..index].contains(&bp) {
                return Err(format!("blueprints contains duplicate ID {bp}"));
            }
        }
        let holds_superseded = crate::CompiledCatalog::try_with_current(|catalog| {
            Ok(self.blueprints.iter().any(|&bp| {
                catalog
                    .economy
                    .blueprint_has_held_successor(bp, &self.blueprints)
            }))
        })
        .unwrap_or(false);
        if holds_superseded {
            return Err("blueprints holds a superseded upgrade alongside its successor".into());
        }
        crate::CompiledCatalog::try_with_current(|catalog| {
            for (index, &officer) in self.officers.iter().enumerate() {
                if crate::catalog::chain_blueprint(officer).is_some() {
                    return Err(format!(
                        "officers[{index}] is a chain blueprint's officer; name its blueprint in blueprints instead"
                    ));
                }
                if self.officers[..index].contains(&officer)
                    && catalog.mode_ids.is_some()
                    && !crate::reinforcement::repeatable(officer)?
                {
                    let name = catalog.specialist_key(officer).unwrap_or("?");
                    return Err(format!(
                        "side holds officer {name} ({officer}) more than once: the pool deals it once"
                    ));
                }
            }
            let opening_specialists: Vec<i32> = self
                .officers
                .iter()
                .copied()
                .filter(|officer| {
                    catalog
                        .economy
                        .advance_team(*officer)
                        .is_some_and(|team| team.kind == crate::economy::OpeningKind::Officer)
                })
                .collect();
            if let [first, second, ..] = opening_specialists[..] {
                let first_name = catalog.specialist_key(first).unwrap_or("?");
                let second_name = catalog.specialist_key(second).unwrap_or("?");
                return Err(format!(
                    "side holds opening specialists {first_name} ({first}) and {second_name} ({second}): a side picks one opening"
                ));
            }
            let slots = catalog.economy.equipment_slots(&self.officers);
            for unit in self.active_units() {
                if unit.equipments.len() > slots {
                    return Err(format!(
                        "formation {} ({:?}) wears {} equipment, exceeding the side's {slots} slot(s)",
                        unit.index,
                        unit.type_name,
                        unit.equipments.len()
                    ));
                }
            }
            Ok(())
        })
    }

    /// Validates mode-level flank opening round and travelling-history rules
    /// on a deployment round (`round >= 1`).
    pub(crate) fn check_flank_round(
        &self,
        round: i32,
        map: &crate::territory::Standard1v1Map,
        red: bool,
    ) -> Result<(), String> {
        let territory = map.side_territory(red);
        for unit in self.active_units() {
            let Some(position) = unit.position else {
                continue;
            };
            let travelling = unit.travelling.unwrap_or(false);
            let in_ambush = territory.region_of(position).is_flank();
            if travelling && !in_ambush {
                return Err(format!(
                    "unit {:?} at ({}, {}) sets travelling=true outside the ambush zones",
                    unit.type_name, position.x, position.y
                ));
            }
            if !in_ambush {
                continue;
            }
            if round == 1 {
                return Err(format!(
                    "unit {:?} at ({}, {}) cannot occupy an ambush zone in round 1",
                    unit.type_name, position.x, position.y
                ));
            }
            if round == 2 && !travelling {
                return Err(format!(
                    "unit {:?} at ({}, {}) must set travelling=true: a round 2 ambush unit is always a first flank deployment",
                    unit.type_name, position.x, position.y
                ));
            }
            if !travelling && unit.source != UnitSource::Legacy {
                return Err(format!(
                    "unit {} at ({}, {}) stands on a flank without travelling, and is not legacy: a unit that joins during the round reaches a flank by travelling",
                    unit.type_name, position.x, position.y
                ));
            }
        }
        Ok(())
    }
}

/// One commander skill panel slot.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(try_from = "PanelSkillFields")]
pub struct PanelSkill {
    pub index: i32,
    #[serde(rename = "name", with = "crate::names::commander_skill::one")]
    pub id: i32,
    pub cooldown: i32,
    /// What the slot's earlier releases left standing, in the payload the
    /// slot's skill leaves. Only standing shield and standing oil skills
    /// outlive their round.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub standing: Vec<Standing>,
    /// Present on a skill this round released. A state is defined after each
    /// action, so a round's opening position carries none and a deployment's
    /// closing position carries one per release.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release: Option<Release>,
}

/// How a panel slot is read, before its standing objects are checked to be
/// its skill's.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PanelSkillFields {
    index: i32,
    #[serde(rename = "name", with = "crate::names::commander_skill::one")]
    id: i32,
    cooldown: i32,
    #[serde(default)]
    standing: Vec<Standing>,
    #[serde(default)]
    release: Option<Release>,
}

impl TryFrom<PanelSkillFields> for PanelSkill {
    type Error = String;

    fn try_from(fields: PanelSkillFields) -> Result<Self, String> {
        for standing in &fields.standing {
            standing.require_skill(fields.id)?;
        }
        if let Some(release) = &fields.release {
            release.require_skill(fields.id)?;
        }
        Ok(Self {
            index: fields.index,
            id: fields.id,
            cooldown: fields.cooldown,
            standing: fields.standing,
            release: fields.release,
        })
    }
}

/// Where in a round's release sequence a skill went off, and at what.
///
/// `order` is explicit because the panel is sorted by `index`, so array
/// position cannot carry it. A layout is the other way round: it lists only
/// releases, and there the array position is the order.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Release {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<i32>,
    #[serde(with = "yaml_serde::with::singleton_map")]
    pub target: SkillTarget,
}

impl Release {
    #[must_use]
    pub fn is_deployment(skill: i32) -> bool {
        crate::compiled_catalog::with_active_rules(|rules| {
            rules.is_recovery_skill(skill)
                || rules.is_redeploy_skill(skill)
                || rules.is_training_skill(skill)
        })
    }

    fn require_skill(&self, skill: i32) -> Result<(), String> {
        let valid =
            if crate::compiled_catalog::with_active_rules(|rules| rules.is_recovery_skill(skill)) {
                self.order.is_none() && !matches!(self.target, SkillTarget::Area(_))
            } else if Self::is_deployment(skill) {
                self.order.is_none() && matches!(self.target, SkillTarget::Unit(_))
            } else {
                self.order.is_some_and(|order| order >= 0)
            };
        if valid {
            Ok(())
        } else {
            Err(format!(
                "release has an invalid order or target for skill {skill}"
            ))
        }
    }
}

impl PanelSkill {
    pub(crate) fn battle_order(&self) -> Option<i32> {
        self.release.as_ref()?.order
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NextIndex {
    pub unit: i32,
    pub contraption: i32,
}

/// Each side's decisions in one round, which a match writes as an action
/// segment.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TurnActions {
    pub blue: Vec<Action>,
    pub red: Vec<Action>,
}

/// The default runtime deployment limit and standard native replay clock.
///
/// It is the game's own `DeployTime`, which every tracked replay records as
/// 100 seconds. What the game does when it runs out is not established, and
/// what this platform does is `docs/spec/mechcore/cli.md`'s own rule.
pub const DEFAULT_DEPLOY_TIME: i32 = 100;

/// One decision that took effect, in the order the side took it.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    /// The round's reinforcement answer, which declining is one of.
    ///
    /// `index` is the position of what is taken in `reinforce_offers`: a
    /// card dealt, or the decline after them, which the round always offers.
    /// `id` names the card or `refund_<amount>`. A refund must equal the
    /// amount this round offers; it cannot choose how much supply to receive.
    ChooseReinforceItem {
        index: i32,
        #[serde(rename = "name", with = "crate::names::card::choice")]
        id: ReinforceChoice,
    },
    /// The opening, which is one decision with two halves: the team of
    /// formations and the specialist officer bound to it.
    ///
    /// It is the only decision of round zero, and no other round holds one.
    ChooseAdvanceTeam {
        index: i32,
        #[serde(rename = "name", with = "crate::names::advance_team::one")]
        id: i32,
        #[serde(with = "crate::names::officer::one")]
        specialist: i32,
    },
    /// A purchase at the default landing or coupled with its immediate move.
    /// Its level is determined by the current officers and tower skills.
    BuyUnit {
        #[serde(rename = "name", with = "unit_names::unit")]
        unit: i32,
        #[serde(skip_serializing_if = "Option::is_none")]
        position: Option<Position>,
        #[serde(skip_serializing_if = "is_false")]
        rotated: bool,
    },
    UpgradeUnit {
        index: i32,
    },
    UnlockUnit {
        #[serde(rename = "name", with = "unit_names::unit")]
        unit: i32,
    },
    /// `tech` is written by its name, which is only unique within `unit`.
    UpgradeTechnology {
        #[serde(with = "unit_names::unit")]
        unit: i32,
        #[serde(serialize_with = "crate::names::technology::serialize")]
        tech: i32,
    },
    ActiveBlueprint {
        #[serde(rename = "name", with = "crate::names::blueprint::one")]
        id: i32,
    },
    ActiveEnergyTowerSkill {
        #[serde(rename = "name", with = "crate::names::energy_tower_skill::one")]
        skill: i32,
    },
    StrengthenTower {
        tower: i32,
    },
    UseEquipment {
        #[serde(rename = "name", with = "crate::names::equipment::one")]
        equipment: i32,
        index: i32,
    },
    MoveUnit {
        index: i32,
        position: Position,
        #[serde(skip_serializing_if = "is_false")]
        rotated: bool,
    },
    /// `index` is the panel slot released and `id` the skill it holds. The
    /// slot is what the game names; the skill is stated beside it so a
    /// release reads without the panel, and a release whose slot holds
    /// another skill is refused.
    ReleaseCommanderSkill {
        index: i32,
        #[serde(rename = "name", with = "crate::names::commander_skill::one")]
        id: i32,
        #[serde(with = "yaml_serde::with::singleton_map")]
        target: SkillTarget,
    },
    ReleaseContraption {
        #[serde(rename = "name", with = "crate::names::contraption::one")]
        contraption: i32,
        position: Position,
    },
    /// Giving up, which ends the match.
    ///
    /// It is the last decision its side takes: the round is not fought, so no
    /// state follows the segment that holds it.
    Concede,
}

/// A release covers an area or points at one object, never both. A document
/// writes it as a one-key mapping, `{unit: 4}` or `{area: [...]}`, which every
/// YAML and JSON reader takes, rather than `yaml_serde`'s `!unit 4` tag.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SkillTarget {
    Area(Vec<Position>),
    Unit(i32),
    Construction(i32),
}

impl<'de> Deserialize<'de> for Action {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // A technology's name is resolved against the unit beside it, so the
        // value is read first and the name replaced by its ID.
        let value =
            name_technology(Value::deserialize(deserializer)?).map_err(serde::de::Error::custom)?;
        ActionReader::deserialize(value).map_err(serde::de::Error::custom)
    }
}

impl Action {
    /// Reads a decision with the round that gives unit reinforcement cards
    /// their identity, just as an action segment does.
    ///
    /// # Errors
    ///
    /// Refuses malformed decisions and names absent from that round.
    pub fn read_in_round(value: impl Serialize, round: i32) -> Result<Self, String> {
        let mut value = yaml_serde::to_value(value).map_err(|error| error.to_string())?;
        qualify_action(&mut value, i64::from(round));
        yaml_serde::from_value(value).map_err(|error| error.to_string())
    }
}

/// [`Action`]'s reader, which serde derives against the real type: a field
/// missing here or typed differently from there does not compile.
#[derive(Deserialize)]
#[serde(
    remote = "Action",
    tag = "type",
    rename_all = "snake_case",
    deny_unknown_fields
)]
enum ActionReader {
    ChooseReinforceItem {
        index: i32,
        #[serde(rename = "name", with = "crate::names::card::choice")]
        id: ReinforceChoice,
    },
    ChooseAdvanceTeam {
        index: i32,
        #[serde(rename = "name", with = "crate::names::advance_team::one")]
        id: i32,
        #[serde(with = "crate::names::officer::one")]
        specialist: i32,
    },
    BuyUnit {
        #[serde(rename = "name", with = "unit_names::unit")]
        unit: i32,
        #[serde(default)]
        position: Option<Position>,
        #[serde(default)]
        rotated: bool,
    },
    UpgradeUnit {
        index: i32,
    },
    UnlockUnit {
        #[serde(rename = "name", with = "unit_names::unit")]
        unit: i32,
    },
    UpgradeTechnology {
        #[serde(with = "unit_names::unit")]
        unit: i32,
        /// Already an ID: [`name_technology`] resolves it within its unit.
        tech: i32,
    },
    ActiveBlueprint {
        #[serde(rename = "name", with = "crate::names::blueprint::one")]
        id: i32,
    },
    ActiveEnergyTowerSkill {
        #[serde(rename = "name", with = "crate::names::energy_tower_skill::one")]
        skill: i32,
    },
    StrengthenTower {
        tower: i32,
    },
    UseEquipment {
        #[serde(rename = "name", with = "crate::names::equipment::one")]
        equipment: i32,
        index: i32,
    },
    MoveUnit {
        index: i32,
        position: Position,
        #[serde(default)]
        rotated: bool,
    },
    ReleaseCommanderSkill {
        index: i32,
        #[serde(rename = "name", with = "crate::names::commander_skill::one")]
        id: i32,
        #[serde(with = "yaml_serde::with::singleton_map")]
        target: SkillTarget,
    },
    ReleaseContraption {
        #[serde(rename = "name", with = "crate::names::contraption::one")]
        contraption: i32,
        position: Position,
    },
    Concede,
}

/// Resolves an `upgrade_technology`'s `tech` name to its ID, within the unit
/// the same decision names, which a field's own reader cannot see. A number
/// there is refused: a technology is written by name.
fn name_technology(mut value: Value) -> Result<Value, String> {
    let Value::Mapping(fields) = &mut value else {
        return Ok(value);
    };
    if fields.get("type").and_then(Value::as_str) != Some("upgrade_technology") {
        return Ok(value);
    }
    let unit = fields
        .get("unit")
        .and_then(Value::as_str)
        .ok_or("upgrade_technology names no unit type")?;
    let unit = crate::catalog::unit_id_from_type(unit)
        .ok_or_else(|| format!("{unit} is not a unit type of this build"))?;
    let tech = fields
        .get("tech")
        .and_then(Value::as_str)
        .ok_or("upgrade_technology names no technology")?;
    let id = crate::names::technology_id::<yaml_serde::Error>(unit, tech)
        .map_err(|error| error.to_string())?;
    fields.insert("tech".into(), Value::Number(id.into()));
    Ok(value)
}

/// Segment framing has already been checked by `segments`; payload readers
/// reject unknown fields after removing those two framing keys.
///
/// A unit reinforcement card is named without its round, which the segment
/// states, so each such name in a state's offers or a reinforcement choice is
/// read as `name@round` before the fields are.
///
/// # Errors
///
/// Returns a YAML deserialization error if the stripped payload does not match `T`.
pub fn payload<T: serde::de::DeserializeOwned>(mut value: Value) -> Result<T, yaml_serde::Error> {
    if let Value::Mapping(fields) = &mut value {
        fields.remove(Value::String("kind".into()));
        let round = fields
            .remove(Value::String("round".into()))
            .and_then(|round| round.as_i64());
        if let Some(round) = round {
            within_round(fields, round);
        }
    }
    yaml_serde::from_value(value)
}

/// Appends `@round` to every unit card name a segment holds.
fn within_round(fields: &mut yaml_serde::Mapping, round: i64) {
    if let Some(Value::Sequence(offers)) = fields.get_mut("reinforce_offers") {
        for offer in offers {
            if let Some(name) = offer.get_mut("name") {
                qualify_card(name, round);
            }
        }
    }
    for side in ["blue", "red"] {
        let Some(Value::Sequence(actions)) = fields.get_mut(side) else {
            continue;
        };
        for action in actions {
            qualify_action(action, round);
        }
    }
}

fn qualify_action(action: &mut Value, round: i64) {
    if action.get("type").and_then(Value::as_str) == Some("choose_reinforce_item")
        && let Some(name) = action.get_mut("name")
    {
        qualify_card(name, round);
    }
}

fn qualify_card(name: &mut Value, round: i64) {
    if let Value::String(text) = name
        && crate::names::is_unit_card(text)
    {
        *text = format!("{text}@{round}");
    }
}

/// A match names a unit type by the name a layout gives it, never by its ID.
///
/// The document still orders unit types by ID, which is the order the game
/// lists them in, so the fields keep the ID and only their spelling is a name.
/// A name no unit type of this build carries is refused.
pub(crate) mod unit_names {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    fn name<E: serde::ser::Error>(id: i32) -> Result<String, E> {
        crate::catalog::unit_type_from_id(id)
            .map(|(name, _)| name)
            .ok_or_else(|| E::custom(format!("unit ID {id} has no type name in this build")))
    }

    fn id<E: serde::de::Error>(name: &str) -> Result<i32, E> {
        crate::catalog::unit_id_from_type(name)
            .ok_or_else(|| E::custom(format!("{name} is not a unit type of this build")))
    }

    /// One unit type.
    pub(crate) mod unit {
        use super::{Deserialize, Deserializer, Serialize, Serializer};

        #[allow(clippy::trivially_copy_pass_by_ref)] // Required by serde's `with` shape.
        pub(crate) fn serialize<S: Serializer>(
            unit: &i32,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            super::name(*unit)?.serialize(serializer)
        }

        pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<i32, D::Error> {
            super::id(&String::deserialize(deserializer)?)
        }
    }

    /// A list of unit types, kept in the order it holds.
    pub(crate) mod units {
        use super::{Deserialize, Deserializer, Serializer};

        pub(crate) fn serialize<S: Serializer>(
            units: &[i32],
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            serializer.collect_seq(
                units
                    .iter()
                    .map(|unit| super::name(*unit))
                    .collect::<Result<Vec<_>, S::Error>>()?,
            )
        }

        pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Vec<i32>, D::Error> {
            Vec::<String>::deserialize(deserializer)?
                .iter()
                .map(|name| super::id(name))
                .collect()
        }
    }
}

#[allow(clippy::trivially_copy_pass_by_ref)] // Required by serde's predicate shape.
fn is_false(value: &bool) -> bool {
    !*value
}

/// One segment of a match stream, tagged by the `kind` it opens with.
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Segment<'a> {
    Match(Header<'a>),
    State(StateKindSegment<'a>),
    Action(ActionSegment<'a>),
    Result(&'a MatchResult),
}

#[derive(Serialize)]
#[serde(untagged)]
enum StateKindSegment<'a> {
    Opening(OpeningStateSegment<'a>),
    Round(StateSegment<'a>),
}

#[derive(Serialize)]
struct Header<'a> {
    build: &'a str,
    source: Source,
    reinforce: bool,
    max_round: i32,
    map_id: i32,
    seed: i32,
    blue: HeaderSide<'a>,
    red: HeaderSide<'a>,
}

#[derive(Serialize)]
struct HeaderSide<'a> {
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    elo_score: Option<i32>,
    tech_loadout: HeaderLoadout<'a>,
}

enum HeaderLoadout<'a> {
    Compact(&'a BTreeMap<i32, Vec<i32>>),
    Expanded(&'a BTreeMap<i32, Vec<i32>>),
}

impl Serialize for HeaderLoadout<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Compact(map) => crate::names::loadout::serialize_compact(map, serializer),
            Self::Expanded(map) => crate::names::loadout::serialize(map, serializer),
        }
    }
}

impl<'a> HeaderSide<'a> {
    fn of(side: &'a MatchSide, format: MatchFormat) -> Self {
        Self {
            name: &side.name,
            elo_score: side.elo_score,
            tech_loadout: match format {
                MatchFormat::Compact => HeaderLoadout::Compact(&side.tech_loadout),
                MatchFormat::Expanded => HeaderLoadout::Expanded(&side.tech_loadout),
            },
        }
    }
}

#[derive(Serialize)]
struct OpeningStateSegment<'a> {
    round: i32,
    #[serde(
        skip_serializing_if = "Option::is_none",
        with = "crate::names::card::many_opt"
    )]
    reinforce_pool: Option<Vec<i32>>,
    blue: OpeningStateSide<'a>,
    red: OpeningStateSide<'a>,
}

#[derive(Serialize)]
struct OpeningStateSide<'a> {
    reactor_core: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<i32>,
    offers: &'a [OpeningOffer],
    constructions: &'a [StaticPlacement],
}

enum StatePool<'a> {
    Compact(&'a PoolDelta),
    Expanded(Option<Vec<i32>>),
}

impl StatePool<'_> {
    fn is_omitted(&self) -> bool {
        match self {
            Self::Compact(delta) => delta.is_empty(),
            Self::Expanded(members) => members.is_none(),
        }
    }
}

impl Serialize for StatePool<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Compact(delta) => delta.serialize(serializer),
            Self::Expanded(Some(members)) => {
                crate::names::card::many::serialize(members, serializer)
            }
            Self::Expanded(None) => serializer.serialize_none(),
        }
    }
}

struct MatchRoundSide<'a> {
    side: &'a SideState,
    round: i32,
    team: u32,
    format: MatchFormat,
}

#[derive(Serialize)]
struct StateSegment<'a> {
    round: i32,
    random_state: [u64; 4],
    #[serde(skip_serializing_if = "StatePool::is_omitted")]
    reinforce_pool: StatePool<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reinforce_offers: Option<&'a Offers>,
    #[serde(serialize_with = "serialize_opening_side")]
    blue: MatchRoundSide<'a>,
    #[serde(serialize_with = "serialize_opening_side")]
    red: MatchRoundSide<'a>,
}

fn serialize_opening_side<S: serde::Serializer>(
    wrapped: &MatchRoundSide<'_>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let mut opening = wrapped.side.clone();
    opening.reinforce_choice = None;
    match wrapped.format {
        MatchFormat::Compact => opening.serialize(serializer),
        MatchFormat::Expanded => crate::board::serialize_expanded_round_side(
            &opening,
            wrapped.round,
            wrapped.team,
            serializer,
        ),
    }
}

#[derive(Serialize)]
struct ActionSegment<'a> {
    round: i32,
    blue: Cow<'a, [Action]>,
    red: Cow<'a, [Action]>,
}

/// The line that separates two segments of a stream.
const SEPARATOR: &str = "---\n";

/// What a match document says about its two openings and its rounds.
///
/// States and decisions use the complete document types. A seed check may
/// read only part of them, but malformed payloads must never pass unnoticed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stated {
    pub has_opening: bool,
    pub build: String,
    pub source: Source,
    pub reinforce: bool,
    pub max_round: i32,
    pub map_id: i32,
    pub seed: i32,
    pub blue: StatedSide,
    pub red: StatedSide,
    pub turns: Vec<Turn>,
    /// Round zero's decisions, each side's opening, as written.
    pub opening: TurnActions,
    /// Whether the last deployment has decisions and no following position.
    /// An independent final result does not change this deployment boundary.
    pub ends_on_actions: bool,
    pub result: Option<MatchResult>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatedSide {
    /// Player display name, defaulting to the seat when absent.
    pub name: Option<String>,
    pub elo_score: Option<i32>,
    /// The opening this side took, absent while it has not taken one.
    pub opening: Option<StatedOpening>,
    /// Round zero's starting reactor core from `state(0)`, absent without opening.
    pub reactor_core: Option<i32>,
    /// The seed of the side's own stream, when `state(0)` states one.
    pub seed: Option<i32>,
    pub offers: Vec<OpeningOffer>,
    pub constructions: Vec<StaticPlacement>,
    pub tech_loadout: BTreeMap<i32, Vec<i32>>,
}

/// The opening decision one side states in round zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StatedOpening {
    /// The zero-based `index` the decision names.
    pub choose: i32,
    /// The team and specialist the decision says that offer holds.
    pub taken: OpeningOffer,
}

impl StatedOpening {
    /// Reads one side's round-zero decisions, which are its opening or, while
    /// the side has not taken one, nothing.
    ///
    /// # Errors
    ///
    /// Refuses multiple round-0 actions or non-opening actions.
    pub fn from_actions(choices: &[Action], side: &str) -> Result<Option<Self>, String> {
        let [choice] = choices else {
            if choices.is_empty() {
                return Ok(None);
            }
            return Err(format!(
                "{side} takes {} decisions in round 0, and the opening is one",
                choices.len()
            ));
        };
        let Action::ChooseAdvanceTeam {
            index,
            id,
            specialist,
        } = choice
        else {
            return Err(format!("{side} opening is not choose_advance_team"));
        };
        Ok(Some(Self {
            choose: *index,
            taken: OpeningOffer {
                team: *id,
                specialist: *specialist,
            },
        }))
    }
}

/// Raw wire carrier for `reinforce_pool`, preserving the distinction between
/// omitted, compact delta mapping, and expanded full member sequence without
/// running reinforcement policy.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum RawReinforcePool {
    #[default]
    Omitted,
    Delta(PoolDelta),
    Members(Vec<i32>),
}

/// Structurally parsed match header side (preserving omitted optional fields).
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RawHeaderSide {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub elo_score: Option<i32>,
    #[serde(with = "crate::names::loadout")]
    pub tech_loadout: BTreeMap<i32, Vec<i32>>,
}

fn default_reinforce_true() -> bool {
    true
}

/// Structurally parsed match header segment (preserving omitted `max_round`).
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RawMatchHeader {
    #[allow(dead_code)]
    kind: String,
    #[serde(default = "crate::economy::this_build")]
    pub build: String,
    pub source: Source,
    #[serde(default = "default_reinforce_true")]
    pub reinforce: bool,
    #[serde(default)]
    pub max_round: Option<i32>,
    pub map_id: i32,
    pub seed: i32,
    pub blue: RawHeaderSide,
    pub red: RawHeaderSide,
}

/// Structurally parsed round-0 opening state side.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RawOpeningStateSide {
    pub reactor_core: i32,
    #[serde(default)]
    pub seed: Option<i32>,
    pub offers: Vec<OpeningOffer>,
    pub constructions: Vec<StaticPlacement>,
}

/// Structurally parsed round-0 opening state segment (preserving explicit
/// expanded `reinforce_pool` member list if present).
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RawOpeningState {
    #[serde(default, with = "crate::names::card::many_opt")]
    pub reinforce_pool: Option<Vec<i32>>,
    pub blue: RawOpeningStateSide,
    pub red: RawOpeningStateSide,
}

/// Structurally parsed deployment round (`state` + optional `actions`) with
/// its raw `reinforce_pool` carrier preserved untouched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawRoundSegment {
    pub round: i32,
    pub state: State,
    pub raw_reinforce_pool: RawReinforcePool,
    pub actions: Option<TurnActions>,
}

/// Structurally parsed final `result` segment with stream metadata needed to
/// finish `max_round`-dependent winner validation once mode defaults are known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawMatchResultSegment {
    pub result: MatchResult,
    pub last_round: i32,
    pub last_core_destroyed: bool,
    pub last_has_actions: bool,
    pub concession: Option<Winner>,
    pub terminal_cores: Option<(i32, i32)>,
}

/// Complete structurally parsed match stream with zero mode-policy execution.
#[derive(Debug)]
pub struct RawMatchStream {
    pub header: RawMatchHeader,
    pub opening_state: Option<RawOpeningState>,
    pub opening_actions: Option<TurnActions>,
    pub rounds: Vec<RawRoundSegment>,
    pub result: Option<RawMatchResultSegment>,
    pub segments_json: Option<MatchSegmentsJson>,
}

/// Validates a structurally parsed [`RawMatchResultSegment`] once the match's
/// effective `max_round` is known.
///
/// # Errors
///
/// Returns an error if the result round, winner, or terminal reactor cores
/// disagree with the final segment.
pub fn validate_raw_match_result(
    raw: &RawMatchResultSegment,
    max_round: i32,
) -> Result<MatchResult, String> {
    let expected_round = if raw.last_core_destroyed {
        raw.last_round - 1
    } else if raw.last_has_actions {
        raw.last_round
    } else {
        return Err("a result requires the last round's decisions or a terminal state".into());
    };
    if raw.result.round != expected_round {
        return Err(format!(
            "result round {} must be {expected_round}",
            raw.result.round
        ));
    }
    let at_limit = raw.result.round == max_round;
    let winner = raw
        .concession
        .or_else(|| Winner::from_cores(raw.result.blue.reactor_core, raw.result.red.reactor_core))
        .or_else(|| at_limit.then_some(Winner::Draw));
    if winner != Some(raw.result.winner) {
        return Err("result winner disagrees with the final cores or concession".into());
    }
    if let Some((blue_core, red_core)) = raw.terminal_cores
        && (blue_core != raw.result.blue.reactor_core || red_core != raw.result.red.reactor_core)
    {
        return Err("result cores disagree with the terminal state".into());
    }
    Ok(raw.result.clone())
}

/// Parses a match stream structurally without executing any opening,
/// reinforcement, allowance, or deployment policy.
///
/// Returns `Ok(None)` when `bytes` does not start with `kind: match`.
///
/// # Errors
///
/// Returns an error on stream grammar violations, build mismatch, or malformed
/// segment payloads.
pub fn parse_raw_match_stream(
    bytes: &[u8],
    with_segments_json: bool,
) -> Result<Option<RawMatchStream>, String> {
    let Some(stream) = segments(bytes)? else {
        return Ok(None);
    };
    parse_raw_match_stream_from_segments(stream, with_segments_json).map(Some)
}

pub(crate) fn parse_raw_match_stream_from_segments(
    stream: Segments,
    with_segments_json: bool,
) -> Result<RawMatchStream, String> {
    let stated_build = stream.header.get("build").and_then(Value::as_str);
    crate::economy::require_current_build(stated_build)?;
    let segments_json = if with_segments_json {
        Some(segments_to_json(&stream)?)
    } else {
        None
    };
    let header: RawMatchHeader = yaml_serde::from_value(stream.header)
        .map_err(|error| format!("match header is not readable: {error}"))?;
    if let Some(max_round) = header.max_round
        && max_round < 1
    {
        return Err(format!("match max_round must be >= 1, not {max_round}"));
    }
    if stream.opening_state.is_none() && stream.rounds.is_empty() {
        return Err("match states no round 0 opening state or captured state".into());
    }
    let opening_state: Option<RawOpeningState> = stream
        .opening_state
        .map(|value| payload(value).map_err(|error| error.to_string()))
        .transpose()
        .map_err(|error| format!("round 0 state segment is not readable: {error}"))?;
    let opening_actions: Option<TurnActions> = stream
        .opening
        .map(payload)
        .transpose()
        .map_err(|error| format!("round 0 action segment is not readable: {error}"))?;
    let mut rounds = Vec::with_capacity(stream.rounds.len());
    for round in stream.rounds {
        let (state, raw_reinforce_pool) = parse_raw_round_state(round.state, header.reinforce)
            .map_err(|error| format!("round {} state is not readable: {error}", round.round))?;
        let actions = match round.actions {
            Some(actions) => Some(payload(actions).map_err(|error| {
                format!("round {} actions are not readable: {error}", round.round)
            })?),
            None => None,
        };
        rounds.push(RawRoundSegment {
            round: round.round,
            state,
            raw_reinforce_pool,
            actions,
        });
    }
    Ok(RawMatchStream {
        header,
        opening_state,
        opening_actions,
        rounds,
        result: stream.result,
        segments_json,
    })
}

/// Serializes a match as canonical YAML using caller-supplied expanded
/// `reinforce_pool` member lists when `format == MatchFormat::Expanded`
/// (zero reinforcement policy execution inside `document`).
///
/// # Errors
///
/// Returns an error on build mismatch or serialization failure.
pub fn canonical_yaml_with_pools(
    game: &Match,
    format: MatchFormat,
    opening_pool: Option<Vec<i32>>,
    round_pools: &[Option<Vec<i32>>],
) -> Result<String, String> {
    write_values(&segment_values_with_pools(
        game,
        format,
        opening_pool,
        round_pools,
    )?)
}

/// Serializes a match's YAML documents as values using caller-supplied
/// expanded `reinforce_pool` member lists.
///
/// # Errors
///
/// Returns an error on build mismatch or serialization failure.
pub fn segment_values_with_pools(
    game: &Match,
    format: MatchFormat,
    opening_pool: Option<Vec<i32>>,
    round_pools: &[Option<Vec<i32>>],
) -> Result<Vec<Value>, String> {
    crate::economy::require_current_build(Some(&game.game_build))?;
    values_of(&segments_of_with_pools(
        game,
        format,
        opening_pool,
        round_pools,
    )?)
}

/// Formats a sequence of YAML segment values into a canonical `---`-separated stream.
///
/// # Errors
///
/// Returns an error if any value cannot be spelled canonically.
pub fn write_values(values: &[Value]) -> Result<String, String> {
    let mut yaml = String::new();
    for (at, value) in values.iter().enumerate() {
        if at > 0 {
            yaml.push_str(SEPARATOR);
        }
        yaml.push_str(&crate::spelling::document(value)?);
    }
    Ok(yaml)
}

/// Serializes a match as the stream `docs/spec/document/match.md` defines,
/// in the normal form the match, state and action documents define.
///
/// # Errors
///
/// Returns an error when a segment cannot be serialized.
pub fn canonical_yaml(r#match: &Match) -> Result<String, String> {
    canonical_yaml_with(r#match, MatchFormat::Compact)
}

/// Serializes a match with the requested compact or expanded representation.
///
/// # Errors
///
/// Returns an error when a segment cannot be serialized.
pub fn canonical_yaml_with(r#match: &Match, format: MatchFormat) -> Result<String, String> {
    write_values(&segment_values_with(r#match, format)?)
}

/// The match's YAML documents as values, in their written order and shape.
///
/// # Errors
/// Returns an error when a segment cannot be serialized.
pub fn segment_values(game: &Match) -> Result<Vec<Value>, String> {
    segment_values_with(game, MatchFormat::Compact)
}

/// The match's YAML documents as values, with the requested representation.
///
/// # Errors
/// Returns an error when a segment cannot be serialized.
pub fn segment_values_with(game: &Match, format: MatchFormat) -> Result<Vec<Value>, String> {
    let (opening_pool, round_pools) = match format {
        MatchFormat::Expanded if game.reinforce => {
            let opening = if game.has_opening {
                Some(crate::reinforcement::initial_members(game.seed)?)
            } else {
                None
            };
            let rounds = game
                .turns
                .iter()
                .map(|turn| {
                    crate::reinforcement::expand_pool(game.seed, &turn.state.reinforce_pool)
                        .map(Some)
                })
                .collect::<Result<Vec<_>, _>>()?;
            (opening, rounds)
        }
        _ => (None, vec![None; game.turns.len()]),
    };
    segment_values_with_pools(game, format, opening_pool, &round_pools)
}

fn values_of(segments: &[Segment<'_>]) -> Result<Vec<Value>, String> {
    segments
        .iter()
        .map(|segment| {
            yaml_serde::to_value(segment)
                .map_err(|error| format!("cannot serialize match YAML: {error}"))
        })
        .collect()
}

/// The match header in its written shape, without serializing round history.
///
/// # Errors
/// Returns an error when the header cannot be serialized.
pub fn header_value(game: &Match) -> Result<Value, String> {
    crate::economy::require_current_build(Some(&game.game_build))?;
    yaml_serde::to_value(Segment::Match(header_of(game, MatchFormat::Compact)))
        .map_err(|error| format!("cannot serialize match header: {error}"))
}

/// Reads a match document whole, or nothing when the file is not a match.
///
/// This is [`canonical_yaml`]'s other direction: what it writes, this reads
/// back. A match still being played reads too, which is what lets a
/// match keep its ledger on disk rather than in memory — a side that has not
/// taken its opening, and a round whose decisions only one side has written,
/// are both positions a document may be in between two operations.
///
/// # Errors
///
/// Returns an error when the stream's grammar is broken, a segment is not
/// readable, or an opening names an offer its side was not dealt.
pub fn read(bytes: &[u8]) -> Result<Option<Match>, String> {
    let Some(stated) = crate::opening::stated(bytes)? else {
        return Ok(None);
    };
    read_from_stated(stated).map(Some)
}

/// Assembles a [`Match`] from a validated [`Stated`] view.
///
/// # Errors
///
/// Returns an error if a side's opening choice names an out-of-range or
/// mismatched offer.
pub fn read_from_stated(stated: Stated) -> Result<Match, String> {
    let side = |name: &str, side: StatedSide| {
        let choose = match &side.opening {
            None => None,
            Some(opening) => {
                let taken = usize::try_from(opening.choose)
                    .ok()
                    .and_then(|at| side.offers.get(at))
                    .ok_or_else(|| {
                        format!(
                            "{name} opening offer {} is not one of the {} dealt",
                            opening.choose,
                            side.offers.len()
                        )
                    })?;
                if *taken != opening.taken {
                    return Err(format!(
                        "{name} opening offer {} holds {taken:?}, and the decision names {:?}",
                        opening.choose, opening.taken
                    ));
                }
                Some(opening.choose)
            }
        };
        Ok(MatchSide {
            elo_score: side.elo_score,
            name: side.name.unwrap_or_else(|| name.to_owned()),
            opening: Opening {
                choose,
                offers: side.offers,
            },
            constructions: side.constructions,
            tech_loadout: side.tech_loadout,
            reactor_core: side.reactor_core,
            seed: side.seed,
        })
    };
    Ok(Match {
        has_opening: stated.has_opening,
        game_build: stated.build,
        source: stated.source,
        reinforce: stated.reinforce,
        max_round: stated.max_round,
        map_id: stated.map_id,
        seed: stated.seed,
        blue: side("blue", stated.blue)?,
        red: side("red", stated.red)?,
        turns: stated.turns,
        result: stated.result,
    })
}

/// The header shared by the document and decision-view writers.
fn header_of(r#match: &Match, format: MatchFormat) -> Header<'_> {
    Header {
        build: &r#match.game_build,
        source: r#match.source,
        reinforce: r#match.reinforce,
        max_round: r#match.max_round,
        map_id: r#match.map_id,
        seed: r#match.seed,
        blue: HeaderSide::of(&r#match.blue, format),
        red: HeaderSide::of(&r#match.red, format),
    }
}

fn opening_side_of<'a>(side: &'a MatchSide, name: &str) -> Result<OpeningStateSide<'a>, String> {
    let reactor_core = side
        .reactor_core
        .filter(|&core| core > 0)
        .ok_or_else(|| format!("{name} round 0 state has no positive reactor_core"))?;
    Ok(OpeningStateSide {
        reactor_core,
        seed: side.seed,
        offers: &side.opening.offers,
        constructions: &side.constructions,
    })
}

/// A match's segments, in stream order, using caller-supplied expanded pools.
fn segments_of_with_pools<'a>(
    r#match: &'a Match,
    format: MatchFormat,
    opening_pool: Option<Vec<i32>>,
    round_pools: &[Option<Vec<i32>>],
) -> Result<Vec<Segment<'a>>, String> {
    let mut segments = vec![Segment::Match(header_of(r#match, format))];
    if r#match.has_opening {
        segments.push(Segment::State(StateKindSegment::Opening(
            OpeningStateSegment {
                round: 0,
                reinforce_pool: opening_pool,
                blue: opening_side_of(&r#match.blue, "blue")?,
                red: opening_side_of(&r#match.red, "red")?,
            },
        )));
        segments.push(Segment::Action(ActionSegment {
            round: 0,
            blue: Cow::Owned(r#match.blue.opening.action().into_iter().collect()),
            red: Cow::Owned(r#match.red.opening.action().into_iter().collect()),
        }));
    }
    for (idx, turn) in r#match.turns.iter().enumerate() {
        let reinforce_pool = match format {
            MatchFormat::Compact => StatePool::Compact(&turn.state.reinforce_pool),
            MatchFormat::Expanded => StatePool::Expanded(round_pools.get(idx).cloned().flatten()),
        };
        segments.push(Segment::State(StateKindSegment::Round(StateSegment {
            round: turn.round,
            random_state: turn.state.random_state,
            reinforce_pool,
            reinforce_offers: turn.state.reinforce_offers.as_ref(),
            blue: MatchRoundSide {
                side: &turn.state.blue,
                round: turn.round,
                team: 0,
                format,
            },
            red: MatchRoundSide {
                side: &turn.state.red,
                round: turn.round,
                team: 1,
                format,
            },
        })));
        // A destroyed reactor core ends the match on the state that states
        // it, so the round it opens has no decisions to write.
        if turn.state.blue.reactor_core <= 0 || turn.state.red.reactor_core <= 0 {
            break;
        }
        segments.push(Segment::Action(ActionSegment {
            round: turn.round,
            blue: Cow::Borrowed(&turn.actions.blue),
            red: Cow::Borrowed(&turn.actions.red),
        }));
    }
    if let Some(result) = &r#match.result {
        segments.push(Segment::Result(result));
    }
    Ok(segments)
}

/// Structurally deserializes a round `state` segment, preserving whether
/// `reinforce_pool` was omitted, a compact delta mapping, or an expanded card
/// member sequence — without running reinforcement compaction policy.
///
/// # Errors
///
/// Returns an error if `sub_effects`, card names, or `State` fields fail parsing.
pub fn parse_raw_round_state(
    mut value: Value,
    reinforce: bool,
) -> Result<(State, RawReinforcePool), String> {
    if let Some(fields) = value.as_mapping_mut() {
        let round = fields
            .get(Value::String("round".into()))
            .and_then(Value::as_i64)
            .and_then(|n| i32::try_from(n).ok())
            .unwrap_or(0);
        for (team, side_name) in ["blue", "red"].into_iter().enumerate() {
            if let Some(side_map) = fields
                .get_mut(Value::String(side_name.into()))
                .and_then(Value::as_mapping_mut)
            {
                crate::board::normalize_expanded_round_side(
                    side_map,
                    side_name,
                    round,
                    u32::try_from(team).unwrap_or(0),
                )?;
            }
        }
    }
    let pool_key = Value::String("reinforce_pool".into());
    let had_pool_mapping = value
        .as_mapping()
        .and_then(|fields| fields.get(&pool_key))
        .is_some_and(|val| !val.is_sequence());
    let expanded = value.as_mapping_mut().and_then(|fields| {
        fields
            .get(&pool_key)?
            .is_sequence()
            .then(|| fields.remove(&pool_key))?
    });
    let raw_members = match expanded {
        Some(seq) => {
            if !reinforce {
                return Err("states reinforce_pool while reinforcements are disabled".into());
            }
            let members = crate::names::card::many::deserialize(seq)
                .map_err(|error| format!("reinforce_pool: {error}"))?;
            Some(members)
        }
        None => None,
    };
    let state: State = payload(value).map_err(|error| error.to_string())?;
    let raw_pool = match raw_members {
        Some(members) => RawReinforcePool::Members(members),
        None if had_pool_mapping => RawReinforcePool::Delta(state.reinforce_pool.clone()),
        None => RawReinforcePool::Omitted,
    };
    Ok((state, raw_pool))
}

/// Deserializes a round `state` segment, compacting expanded card lists via
/// reinforcement policy.
pub(crate) fn read_round_state(value: Value, seed: i32, reinforce: bool) -> Result<State, String> {
    let (mut state, raw_pool) = parse_raw_round_state(value, reinforce)?;
    if let RawReinforcePool::Members(members) = raw_pool {
        state.reinforce_pool = crate::reinforcement::compact_pool(seed, &members)?;
    }
    Ok(state)
}

/// A match stream read as the segments it is made of, each checked for its
/// place in the sequence and otherwise left as YAML.
///
/// A reader that needs only part of a match deserializes only that part, so
/// what this checks is the grammar: which segment may follow which, and where
/// the stream has to stop.
#[derive(Debug)]
pub(crate) struct Segments {
    pub(crate) header: Value,
    /// Round zero's opening state segment (`offers` and `constructions`), absent
    /// from a stream that holds only its header or a partial match starting at
    /// a later round.
    pub(crate) opening_state: Option<Value>,
    /// The round-zero action segment, absent from a stream that holds only its
    /// header, stops on `state(0)`, or is a partial match starting at a later
    /// round.
    pub(crate) opening: Option<Value>,
    pub(crate) rounds: Vec<RoundSegments>,
    pub(crate) result: Option<RawMatchResultSegment>,
}

/// One deployment round: its state, and its decisions once they are known.
#[derive(Debug)]
pub(crate) struct RoundSegments {
    pub(crate) round: i32,
    pub(crate) state: Value,
    /// Absent only on the stream's last round, whose decisions are not yet
    /// stated.
    pub(crate) actions: Option<Value>,
}

/// Raw JSON-valued header and action segments of a parsed match stream so
/// external callers do not depend on `yaml_serde` or re-parse the YAML.
#[derive(Debug)]
pub struct MatchSegmentsJson {
    pub header: serde_json::Value,
    pub has_opening_state: bool,
    pub opening: Option<serde_json::Value>,
    pub rounds: Vec<RoundSegmentsJson>,
    pub result: Option<MatchResult>,
}

/// One deployment round's number and optional raw action segment inside
/// [`MatchSegmentsJson`].
#[derive(Debug)]
pub struct RoundSegmentsJson {
    pub round: i32,
    pub actions: Option<serde_json::Value>,
}

/// Parses a match stream once, returning both the validated [`Match`] and its
/// raw JSON header/action segments, or `None` when the file is not a match.
///
/// Unlike converting every round's raw `state` YAML to JSON, this only
/// materializes the header and action segments alongside the typed [`Match`].
///
/// # Errors
///
/// Returns an error if the match stream grammar is invalid, the build does not
/// match the active pack, a segment cannot be deserialized, or a header/action
/// segment carries a non-JSON-representable YAML value.
pub fn read_with_segments(bytes: &[u8]) -> Result<Option<(Match, MatchSegmentsJson)>, String> {
    let Some(stream) = segments(bytes)? else {
        return Ok(None);
    };
    let stated_build = stream.header.get("build").and_then(Value::as_str);
    crate::economy::require_current_build(stated_build)?;
    let segments_json = segments_to_json(&stream)?;
    let stated = crate::opening::stated_from_segments(stream)?;
    let game = read_from_stated(stated)?;
    Ok(Some((game, segments_json)))
}

fn segments_to_json(stream: &Segments) -> Result<MatchSegmentsJson, String> {
    let header = yaml_to_json(&stream.header)?;
    let opening = stream.opening.as_ref().map(yaml_to_json).transpose()?;
    let rounds = stream
        .rounds
        .iter()
        .map(|round| {
            Ok(RoundSegmentsJson {
                round: round.round,
                actions: round.actions.as_ref().map(yaml_to_json).transpose()?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(MatchSegmentsJson {
        header,
        has_opening_state: stream.opening_state.is_some(),
        opening,
        rounds,
        result: stream.result.as_ref().map(|raw| raw.result.clone()),
    })
}

fn yaml_to_json(value: &Value) -> Result<serde_json::Value, String> {
    match value {
        Value::Null => Ok(serde_json::Value::Null),
        Value::Bool(b) => Ok(serde_json::Value::Bool(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(serde_json::Value::Number(i.into()))
            } else if let Some(u) = n.as_u64() {
                Ok(serde_json::Value::Number(u.into()))
            } else if let Some(f) = n.as_f64() {
                serde_json::Number::from_f64(f)
                    .map(serde_json::Value::Number)
                    .ok_or_else(|| format!("non-finite YAML number: {n}"))
            } else {
                Err(format!("unsupported YAML number: {n}"))
            }
        }
        Value::String(s) => Ok(serde_json::Value::String(s.clone())),
        Value::Sequence(items) => items
            .iter()
            .map(yaml_to_json)
            .collect::<Result<Vec<_>, _>>()
            .map(serde_json::Value::Array),
        Value::Mapping(entries) => {
            let mut map = serde_json::Map::with_capacity(entries.len());
            for (k, v) in entries {
                let key = match k {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    Value::Bool(b) => b.to_string(),
                    Value::Null => "null".to_owned(),
                    other => return Err(format!("unsupported YAML mapping key: {other:?}")),
                };
                map.insert(key, yaml_to_json(v)?);
            }
            Ok(serde_json::Value::Object(map))
        }
        Value::Tagged(tagged) => yaml_to_json(&tagged.value),
    }
}

/// Reads a match stream into its segments, or nothing when the file is not a
/// match.
///
/// A file is a match when its first document says `kind: match`. After that
/// a complete prefix starts with round zero's state and actions. A partial match
/// starts with any positive round's state. Both then alternate consecutive
/// states and same-round actions. It may end after any segment. Only a final
/// result may follow a concession or a state in which a reactor core has fallen
/// to zero; nothing follows a result.
///
/// # Errors
///
/// Returns an error when a match's segments are out of order, misnumbered,
/// continue past the end of the match, or state a release in a round's
/// opening position.
pub(crate) fn segments(bytes: &[u8]) -> Result<Option<Segments>, String> {
    let mut documents = yaml_serde::Deserializer::from_slice(bytes);
    let Some(header) = documents
        .next()
        .and_then(|first| Value::deserialize(first).ok())
    else {
        return Ok(None);
    };
    if kind_of(&header) != Some("match") {
        return Ok(None);
    }
    let mut stream = Segments {
        header,
        opening_state: None,
        opening: None,
        rounds: Vec::new(),
        result: None,
    };
    let mut ended: Option<&str> = None;
    for (at, document) in documents.enumerate() {
        let position = at + 2;
        let segment = Value::deserialize(document)
            .map_err(|error| format!("match segment {position} is not YAML: {error}"))?;
        if stream.result.is_some() {
            return Err(format!("match segment {position} follows a result"));
        }
        if kind_of(&segment) == Some("result") {
            stream.result = Some(read_raw_result(segment, &stream.rounds, &stream.header)?);
            continue;
        }
        if let Some(end) = ended {
            return Err(format!("match segment {position} follows {end}"));
        }
        let kind = kind_of(&segment)
            .ok_or_else(|| format!("match segment {position} names no kind"))?
            .to_owned();
        let round = segment
            .get("round")
            .and_then(Value::as_i64)
            .and_then(|round| i32::try_from(round).ok())
            .ok_or_else(|| format!("match segment {position} ({kind}) names no round"))?;
        let (expected_kind, expected_round) =
            match (&stream.opening_state, &stream.opening, stream.rounds.last()) {
                (None, None, None) if kind == "state" && round >= 1 => ("state", round),
                (None, _, None) => ("state", 0),
                (Some(_), None, None) => ("action", 0),
                (Some(_), Some(_), None) => ("state", 1),
                (_, _, Some(last)) if last.actions.is_none() => ("action", last.round),
                (_, _, Some(last)) => (
                    "state",
                    last.round.checked_add(1).ok_or("match round overflow")?,
                ),
            };
        if kind != expected_kind || round != expected_round {
            return Err(format!(
                "match segment {position} is {kind} round {round}; \
                 the stream expects {expected_kind} round {expected_round}"
            ));
        }
        if kind == "state" {
            if round == 0 {
                stream.opening_state = Some(segment);
                continue;
            }
            if released(&segment) {
                return Err(format!(
                    "round {round} state carries a release; a match \
                     states the position a round opens with, before any decision"
                ));
            }
            if core_destroyed(&segment) {
                ended = Some("a destroyed reactor core");
            }
            stream.rounds.push(RoundSegments {
                round,
                state: segment,
                actions: None,
            });
        } else {
            if conceded(&segment, round)? {
                ended = Some("a concession");
            }
            match stream.rounds.last_mut() {
                None => stream.opening = Some(segment),
                Some(last) => last.actions = Some(segment),
            }
        }
    }
    Ok(Some(stream))
}

fn read_raw_result(
    segment: Value,
    rounds: &[RoundSegments],
    header: &Value,
) -> Result<RawMatchResultSegment, String> {
    let last = rounds
        .last()
        .ok_or("a result requires a deployment round")?;
    let mut value = segment;
    if let Value::Mapping(fields) = &mut value {
        fields.remove("kind");
    }
    let result: MatchResult = yaml_serde::from_value(value)
        .map_err(|error| format!("match result is not readable: {error}"))?;
    let last_core_destroyed = core_destroyed(&last.state);
    let last_has_actions = last.actions.is_some();
    let concession = last.actions.as_ref().and_then(|actions| {
        each_side(actions).find_map(|(side, list)| {
            list.as_sequence()?
                .iter()
                .any(|action| action.get("type").and_then(Value::as_str) == Some("concede"))
                .then_some(if side == "blue" {
                    Winner::Red
                } else {
                    Winner::Blue
                })
        })
    });
    let _map_id = header
        .get("map_id")
        .and_then(Value::as_i64)
        .and_then(|id| i32::try_from(id).ok())
        .ok_or("a result requires a map_id")?;
    let terminal_cores = if last_core_destroyed {
        let blue = last
            .state
            .get("blue")
            .and_then(|s| s.get("reactor_core"))
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok())
            .ok_or("terminal state blue is missing reactor_core")?;
        let red = last
            .state
            .get("red")
            .and_then(|s| s.get("reactor_core"))
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok())
            .ok_or("terminal state red is missing reactor_core")?;
        Some((blue, red))
    } else {
        None
    };
    let raw = RawMatchResultSegment {
        result,
        last_round: last.round,
        last_core_destroyed,
        last_has_actions,
        concession,
        terminal_cores,
    };
    // Validate immediately when header states an explicit max_round; otherwise
    // validate once mode policy resolves the map's default max_round.
    if let Some(value) = header.get("max_round") {
        let max_round = value
            .as_i64()
            .and_then(|round| i32::try_from(round).ok())
            .filter(|round| *round >= 1)
            .ok_or("match max_round must be >= 1")?;
        let _ = validate_raw_match_result(&raw, max_round)?;
    }
    Ok(raw)
}

fn kind_of(segment: &Value) -> Option<&str> {
    segment.get("kind").and_then(Value::as_str)
}

fn each_side(segment: &Value) -> impl Iterator<Item = (&'static str, &Value)> {
    ["blue", "red"]
        .into_iter()
        .filter_map(move |side| Some((side, segment.get(side)?)))
}

fn state_sides(segment: &Value) -> impl Iterator<Item = &Value> {
    ["blue", "red"]
        .into_iter()
        .filter_map(move |side| segment.get(side))
}

fn released(state: &Value) -> bool {
    state_sides(state).any(|side| {
        side.get("battle_skills")
            .and_then(Value::as_sequence)
            .is_some_and(|panel| panel.iter().any(|slot| slot.get("release").is_some()))
    })
}

fn core_destroyed(state: &Value) -> bool {
    state_sides(state).any(|side| {
        side.get("reactor_core")
            .and_then(Value::as_i64)
            .is_some_and(|core| core <= 0)
    })
}

/// Whether a side conceded in this action segment, refusing a concession that
/// is not its side's last decision.
fn conceded(actions: &Value, round: i32) -> Result<bool, String> {
    let mut any = false;
    for (side, list) in each_side(actions) {
        let Some(list) = list.as_sequence() else {
            continue;
        };
        let concede =
            |action: &Value| action.get("type").and_then(Value::as_str) == Some("concede");
        if let Some(at) = list.iter().position(concede) {
            if at + 1 != list.len() {
                return Err(format!(
                    "round {round} {side} decides after conceding; a concession is \
                     its side's last decision"
                ));
            }
            any = true;
        }
    }
    Ok(any)
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    #[test]
    fn hidden_and_explicit_zero_restore_the_same_level_bar() {
        use super::{Experience, StateUnit};
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());

        for (level, maximum) in [(1, 450), (2, 1014)] {
            for exp in [String::new(), format!(", exp: 0/{maximum}")] {
                let text = format!("{{name: crawler, index: 8, level: {level}{exp}}}");
                let unit: StateUnit = yaml_serde::from_str(&text).unwrap();
                assert_eq!(
                    unit.exp,
                    Some(Experience {
                        current: 0,
                        maximum
                    })
                );
                assert!(serde_json::to_value(&unit).unwrap().get("exp").is_none());
                assert_eq!(
                    yaml_serde::from_str::<StateUnit>(&yaml_serde::to_string(&unit).unwrap())
                        .unwrap(),
                    unit
                );
            }
        }
    }

    #[test]
    fn actions_read_targets_and_refuse_lost_operands() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        for target in [
            "{area: [{x: 10, y: -20}]}",
            "{unit: 4}",
            "{construction: 2}",
        ] {
            let yaml = format!(
                "{{type: release_commander_skill, index: 3, name: missile_strike, target: {target}}}"
            );
            let action: super::Action = yaml_serde::from_str(&yaml).unwrap();
            let spelled = yaml_serde::to_string(&action).unwrap();
            assert!(!spelled.contains('!'), "{spelled}");
            assert_eq!(
                yaml_serde::from_str::<super::Action>(&spelled).unwrap(),
                action
            );
        }
        for yaml in [
            "{type: buy_unit}",
            "{type: buy_unit, name: crawler, level: 1}",
            "{type: choose_advance_team, index: 1, name: vortex-fire_badger}",
            "{type: release_commander_skill, index: 0, target: {unit: 4}}",
            "{type: release_commander_skill, index: 0, name: missile_strike, target: !unit 4}",
            "{type: move_unit, index: 0, position: {x: 0, y: 0}, rotated: yes}",
            "{type: upgrade_unit, index: 0, typo: 1}",
            "{type: release_commander_skill, index: 0, name: missile_strike, target: {unknown: 1}}",
            "{type: unknown_action}",
        ] {
            assert!(
                yaml_serde::from_str::<super::Action>(yaml).is_err(),
                "{yaml}"
            );
        }
    }

    /// A unit type is written by name and ordered by ID: Vortex is unit 31
    /// and Mountain unit 2002, the reverse of their names' order. A number,
    /// or a name that is not a unit type, is refused.
    #[test]
    fn unit_types_are_names_in_id_order() {
        #[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq)]
        struct Loadout {
            #[serde(with = "crate::names::loadout")]
            rows: std::collections::BTreeMap<i32, Vec<i32>>,
        }
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let loadout = Loadout {
            rows: [(2002, vec![72_002]), (31, vec![631])].into(),
        };
        let yaml = yaml_serde::to_string(&loadout).unwrap();
        assert_eq!(
            yaml,
            "rows:\n  vortex:\n  - grid_integration\n  mountain:\n  - saturation_bombardment\n"
        );
        assert_eq!(yaml_serde::from_str::<Loadout>(&yaml).unwrap(), loadout);
        for yaml in [
            "{type: unlock_unit, name: 9}",
            "{type: unlock_unit, name: defensive_wall}",
            "{type: buy_unit, name: death_knell, position: {x: 0, y: -160}}",
        ] {
            assert!(
                yaml_serde::from_str::<super::Action>(yaml).is_err(),
                "{yaml}"
            );
        }
    }

    /// Every decision reads back what it writes. The match has no wildcard,
    /// so a decision added to [`super::Action`] stops this compiling until it
    /// is sampled here, and [`super::ActionReader`] is the other place it goes.
    #[test]
    fn every_action_reads_back_what_it_writes() {
        use super::{Action, SkillTarget};
        use crate::layout::Position;
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let at = Position { x: 10, y: -20 };
        let samples = [
            Action::ChooseReinforceItem {
                index: 4,
                id: crate::r#match::ReinforceChoice::Refund(50),
            },
            Action::ChooseReinforceItem {
                index: 2,
                id: crate::r#match::ReinforceChoice::Card(1_305_003),
            },
            Action::ChooseAdvanceTeam {
                index: 1,
                id: 9910,
                specialist: 20005,
            },
            Action::BuyUnit {
                unit: 2,
                position: Some(at),
                rotated: true,
            },
            Action::BuyUnit {
                unit: 2,
                position: Some(at),
                rotated: false,
            },
            Action::BuyUnit {
                unit: 2,
                position: None,
                rotated: false,
            },
            Action::UpgradeUnit { index: 0 },
            Action::UnlockUnit { unit: 9 },
            Action::UpgradeTechnology { unit: 2, tech: 702 },
            Action::ActiveBlueprint { id: 5 },
            Action::ActiveEnergyTowerSkill { skill: 1 },
            Action::StrengthenTower { tower: 1 },
            Action::UseEquipment {
                equipment: 13_030_001,
                index: 0,
            },
            Action::MoveUnit {
                index: 0,
                position: at,
                rotated: true,
            },
            Action::ReleaseCommanderSkill {
                index: 0,
                id: 300_001,
                target: SkillTarget::Area(vec![at]),
            },
            Action::ReleaseCommanderSkill {
                index: 0,
                id: 300_001,
                target: SkillTarget::Unit(4),
            },
            Action::ReleaseCommanderSkill {
                index: 0,
                id: 300_001,
                target: SkillTarget::Construction(2),
            },
            Action::ReleaseContraption {
                contraption: 10_001,
                position: at,
            },
            Action::Concede,
        ];
        for action in samples {
            match action {
                Action::ChooseReinforceItem { .. }
                | Action::ChooseAdvanceTeam { .. }
                | Action::BuyUnit { .. }
                | Action::UpgradeUnit { .. }
                | Action::UnlockUnit { .. }
                | Action::UpgradeTechnology { .. }
                | Action::ActiveBlueprint { .. }
                | Action::ActiveEnergyTowerSkill { .. }
                | Action::StrengthenTower { .. }
                | Action::UseEquipment { .. }
                | Action::MoveUnit { .. }
                | Action::ReleaseCommanderSkill { .. }
                | Action::ReleaseContraption { .. }
                | Action::Concede => {}
            }
            let value = yaml_serde::to_value(&action).unwrap();
            let spelled = crate::spelling::document(&value).unwrap();
            assert_eq!(
                yaml_serde::from_str::<Action>(&spelled).unwrap(),
                action,
                "{spelled}"
            );
        }
    }

    /// A round's offers are its structured cards and then the supply decline,
    /// and a list that does not end in the supply entry is not a round's offers.
    #[test]
    fn offers_end_in_the_decline_and_its_refund() {
        use super::{Offers, State, payload};
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let state = |offers: &str| {
            format!(
                "random_state: [1, 2, 3, 4]\nreinforce_offers: {offers}\nblue: {{random_state: [1, 2, 3, 4], reactor_core: 0, supply: 0, unlocked_units: [], \
                 tower_strengthen_levels: [], next_index: {{unit: 0, contraption: 0}}, units: []}}\n\
                 red: {{random_state: [1, 2, 3, 4], reactor_core: 0, supply: 0, unlocked_units: [], tower_strengthen_levels: [], \
                 next_index: {{unit: 0, contraption: 0}}, units: []}}\n"
            )
        };
        let read: State = yaml_serde::from_str(&state(
            "[{type: equipment, name: photon_coating, cost: 0}, \
              {type: commander_skill, name: missile_strike, cost: 50}, \
              {type: supply, name: refund_150, cost: -150}]",
        ))
        .unwrap();
        let offers = read.reinforce_offers.clone().unwrap();
        assert_eq!(
            offers,
            Offers {
                dealt: vec![1_305_003, 300_001],
                refund: 150
            }
        );
        assert_eq!(offers.decline_index(), 2);
        let written = yaml_serde::to_string(&read).unwrap();
        assert_eq!(yaml_serde::from_str::<State>(&written).unwrap(), read);
        assert!(written.contains("name: refund_150"));
        assert!(written.contains("cost: -150"));
        assert!(written.contains("cost: 0"));

        let unit_yaml = format!(
            "kind: state\nround: 2\n{}",
            state(
                "[{type: officer, name: super_supply_enhancement, cost: 250}, \
                  {type: unit, name: rhino_1x_lv1, unit: rhino, level: 1, squads: 1, cost: 50}, \
                  {type: supply, name: refund_200, cost: -200}]"
            )
        );
        let unit_state: State = payload(yaml_serde::from_str(&unit_yaml).unwrap()).unwrap();
        assert_eq!(
            unit_state.reinforce_offers,
            Some(Offers {
                dealt: vec![10_003, 102_115],
                refund: 200
            })
        );

        for amount in [0, 50, 400, i32::MAX] {
            let neg = -amount;
            let value: State = yaml_serde::from_str(&state(&format!(
                "[{{type: supply, name: refund_{amount}, cost: {neg}}}]"
            )))
            .unwrap();
            assert_eq!(value.reinforce_offers.unwrap().refund, amount);
        }
        for refused in [
            "[]",
            "[photon_coating, refund_50]",
            "[{type: supply, name: refund_-1, cost: 1}]",
            "[{type: supply, name: refund_2147483648, cost: -2147483648}]",
            "[{type: supply, name: refund_, cost: 0}]",
            "[{type: supply, name: refund_+50, cost: -50}]",
            "[{type: supply, name: refund_50, cost: 50}]",
            "[{type: supply, name: refund_50, cost: -100}]",
            "[{type: supply, name: refund_50, cost: -50}, {type: supply, name: refund_100, cost: -100}]",
            "[{type: equipment, name: photon_coating, cost: 0}, {type: commander_skill, name: missile_strike, cost: 50}]",
            "[{type: supply, name: refund_50, cost: -50}, {type: equipment, name: photon_coating, cost: 0}]",
            "[{type: commander_skill, name: photon_coating, cost: 0}, {type: supply, name: refund_50, cost: -50}]",
            "[{type: equipment, name: photon_coating, cost: 50}, {type: supply, name: refund_50, cost: -50}]",
            "[{type: equipment, name: photon_coating, cost: 0, extra: 1}, {type: supply, name: refund_50, cost: -50}]",
            "[{name: decline, refund: 50}]",
        ] {
            assert!(
                yaml_serde::from_str::<State>(&state(refused)).is_err(),
                "{refused}"
            );
        }
        for refused_unit in [
            "[{type: unit, name: rhino_1x_lv1, unit: wasp, level: 1, squads: 1, cost: 50}, {type: supply, name: refund_200, cost: -200}]",
            "[{type: unit, name: rhino_1x_lv1, unit: rhino, level: 2, squads: 1, cost: 50}, {type: supply, name: refund_200, cost: -200}]",
            "[{type: unit, name: rhino_1x_lv1, unit: rhino, level: 1, squads: 2, cost: 50}, {type: supply, name: refund_200, cost: -200}]",
            "[{type: unit, name: rhino_1x_lv1, unit: rhino, level: 1, squads: 1, cost: 0}, {type: supply, name: refund_200, cost: -200}]",
        ] {
            let yaml = format!("kind: state\nround: 2\n{}", state(refused_unit));
            assert!(
                payload::<State>(yaml_serde::from_str(&yaml).unwrap()).is_err(),
                "{refused_unit}"
            );
        }
    }

    #[test]
    fn pool_changes_use_card_names_and_require_complete_random_states() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let state = super::State {
            random_state: [1, 2, 3, 4],
            reinforce_pool: super::PoolDelta {
                removed: vec![300_001],
                added: vec![1_305_003],
            },
            blue: super::SideState {
                random_state: [5, 6, 7, 8],
                ..Default::default()
            },
            red: super::SideState {
                random_state: [9, 10, 11, 12],
                ..Default::default()
            },
            ..Default::default()
        };
        let yaml = yaml_serde::to_string(&state).unwrap();
        assert!(yaml.contains("missile_strike"));
        assert!(yaml.contains("photon_coating"));
        assert_eq!(yaml_serde::from_str::<super::State>(&yaml).unwrap(), state);
        for invalid in [
            yaml.replacen("random_state:", "missing_state:", 1),
            yaml.replacen("- 4\n", "", 1),
            yaml.replace("missile_strike", "unknown_card"),
        ] {
            assert!(yaml_serde::from_str::<super::State>(&invalid).is_err());
        }
        let empty = yaml_serde::to_string(&super::State::default()).unwrap();
        assert!(!empty.contains("reinforce_pool"));
    }

    #[test]
    fn a_state_refuses_a_field_it_does_not_define() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let formation = "{name: crawler, index: 0, position: {x: 0, y: -160}, value: 100}";
        let read =
            |formation: &str| yaml_serde::from_str::<super::StateUnit>(formation).map(|_| ());
        read(formation).unwrap();
        for broken in [
            formation.replace("value: 100", "value: 100, typo: 1"),
            formation.replace("value: 100", "value: 100, movable: true"),
            formation.replace("value: 100", "value: 100, unpinned: true"),
            formation.replace("value: 100", "value: 100, redeployed: true"),
            formation.replace(", index: 0", ""),
        ] {
            assert!(read(&broken).is_err(), "{broken}");
        }
    }

    #[test]
    fn equipments_spell_inline_and_tombstones_refuse_worn_items() {
        use super::{PanelSkill, Release, SideState, SkillTarget, StateUnit};
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());

        let unit: StateUnit = yaml_serde::from_str(
            "{name: crawler, index: 0, position: {x: 0, y: -160}, equipments: [heavy_armor, laser_sights]}",
        )
        .unwrap();
        assert_eq!(unit.equipments, [13_030_002, 13_030_001]);

        let equip_exp = crate::CompiledCatalog::test_mechabellum()
            .names
            .officers
            .id("equipment_expansion")
            .unwrap();
        let side = SideState {
            officers: vec![equip_exp],
            equipments: vec![13_030_001, 13_030_001],
            units: vec![unit],
            ..Default::default()
        };
        side.check_board(false).unwrap();
        let written = crate::spelling::document(&yaml_serde::to_value(&side).unwrap()).unwrap();
        assert!(
            written.contains("equipments: [laser_sights, laser_sights]\n"),
            "{written}"
        );
        assert!(
            written.contains(
                "- {name: crawler, index: 0, position: {x: 0, y: -160}, equipments: [heavy_armor, laser_sights]}\n"
            ),
            "{written}"
        );
        let restored: SideState = yaml_serde::from_str(&written).unwrap();
        assert_eq!(restored, side);

        let tombstone = StateUnit {
            recovered: true,
            position: None,
            equipments: vec![13_030_001],
            ..restored.units.into_iter().next().unwrap()
        };
        let invalid = SideState {
            battle_skills: vec![PanelSkill {
                index: 0,
                id: crate::ledger::RECOVERY_SKILLS[0],
                cooldown: 0,
                standing: Vec::new(),
                release: Some(Release {
                    order: None,
                    target: SkillTarget::Unit(0),
                }),
            }],
            units: vec![tombstone],
            ..Default::default()
        };
        assert!(
            invalid
                .check_board(false)
                .unwrap_err()
                .contains("recovery tombstone")
        );
    }

    use super::segments;

    #[test]
    fn the_header_always_preserves_its_game_build() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let input = b"kind: match\nsource: simulator\nreinforce: true\nmax_round: 40\nmap_id: 1021\nseed: 1\nblue: {tech_loadout: {}}\nred: {tech_loadout: {}}\n---\nkind: state\nround: 0\nblue: {reactor_core: 4500, offers: [], constructions: []}\nred: {reactor_core: 4500, offers: [], constructions: []}\n---\nkind: action\nround: 0\nblue: []\nred: []\n";
        let game = super::read(input).unwrap().unwrap();
        let written = super::canonical_yaml(&game).unwrap();
        let header = super::segment_values(&game).unwrap().remove(0);
        assert_eq!(
            header["build"].as_str(),
            Some(crate::CompiledCatalog::test_mechabellum().build.as_str())
        );
        assert!(header.get("game_build").is_none());
        let read = super::read(written.as_bytes()).unwrap().unwrap();
        assert_eq!(super::canonical_yaml(&read).unwrap(), written);
        let foreign_yaml = written.replace(
            &format!(
                "build: {}",
                crate::CompiledCatalog::test_mechabellum().build.as_str()
            ),
            "build: another-version",
        );
        let error = super::read(foreign_yaml.as_bytes()).unwrap_err();
        assert!(error.contains("unsupported game build"), "{error}");
    }

    #[test]
    fn historical_ratings_are_optional_header_metadata() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let input = b"kind: match\nsource: simulator\nreinforce: true\nmap_id: 1021\nseed: 1\nblue: {elo_score: 1448, tech_loadout: {}}\nred: {tech_loadout: {}}\n---\nkind: state\nround: 0\nblue: {reactor_core: 4500, offers: [], constructions: []}\nred: {reactor_core: 4500, offers: [], constructions: []}\n---\nkind: action\nround: 0\nblue: []\nred: []\n";
        let game = super::read(input).unwrap().unwrap();
        assert_eq!(game.blue.elo_score, Some(1448));
        assert_eq!(game.red.elo_score, None);
        let formatted = super::canonical_yaml(&game).unwrap();
        let restored = super::read(formatted.as_bytes()).unwrap().unwrap();
        assert_eq!(restored, game);
        let header = super::header_value(&restored).unwrap();
        assert_eq!(header["blue"]["elo_score"].as_i64(), Some(1448));
        assert!(header["red"].get("elo_score").is_none());
        let zero = String::from_utf8(input.to_vec())
            .unwrap()
            .replace("elo_score: 1448", "elo_score: 0");
        assert_eq!(
            super::read(zero.as_bytes())
                .unwrap()
                .unwrap()
                .blue
                .elo_score,
            Some(0)
        );
        let invalid = zero.replace("elo_score: 0", "elo_score: unknown");
        assert!(super::read(invalid.as_bytes()).is_err());
    }

    const HEADER: &str =
        "kind: match\nsource: simulator\nreinforce: true\nmax_round: 40\nmap_id: 1021\nseed: 1\n";
    const OPENING_STATE: &str = "---\nkind: state\nround: 0\nblue: {reactor_core: 4500, offers: [], constructions: []}\nred: {reactor_core: 4500, offers: [], constructions: []}\n";
    const OPENING: &str = "---\nkind: state\nround: 0\nblue: {reactor_core: 4500, offers: [], constructions: []}\nred: {reactor_core: 4500, offers: [], constructions: []}\n---\nkind: action\nround: 0\nblue: []\nred: []\n";

    fn state(round: i32, blue_core: i32) -> String {
        format!(
            "---\nkind: state\nround: {round}\nblue: {{reactor_core: {blue_core}}}\nred: {{reactor_core: 4800}}\n"
        )
    }

    fn actions(round: i32, red: &str) -> String {
        format!("---\nkind: action\nround: {round}\nblue: []\nred: {red}\n")
    }

    fn read(stream: &str) -> Result<super::Segments, String> {
        let parsed = segments(stream.as_bytes())?.expect("a match stream");
        if let Some(ref raw_result) = parsed.result
            && parsed.header.get("max_round").is_none()
        {
            let map_id = parsed
                .header
                .get("map_id")
                .and_then(super::Value::as_i64)
                .and_then(|id| i32::try_from(id).ok())
                .ok_or("a result requires a map_id")?;
            let max_round = crate::opening::max_round(map_id)?;
            let _ = super::validate_raw_match_result(raw_result, max_round)?;
        }
        Ok(parsed)
    }

    fn read_ok(stream: &str) -> bool {
        read(stream).is_ok()
    }

    #[test]
    fn final_results_are_terminal_and_require_consistent_scores() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let prefix = format!("{HEADER}{}{}", state(6, 4800), actions(6, "[]"));
        let result = "---\nkind: result\nround: 6\nwinner: blue\nblue: {reactor_core: 4700}\nred: {reactor_core: -240}\n";
        let complete = format!("{prefix}{result}");
        assert_eq!(
            read(&complete)
                .unwrap()
                .result
                .unwrap()
                .result
                .red
                .reactor_core,
            -240
        );
        for invalid in [
            format!("{complete}{}", state(7, 4700)),
            format!("{complete}{result}"),
            complete.replace("round: 6\nwinner", "round: 7\nwinner"),
            complete.replace("winner: blue", "winner: red"),
            complete.replace("red: {reactor_core: -240}", "red: {reactor_core: 240}"),
            complete.replace("blue: {reactor_core: 4700}\n", ""),
            format!("{HEADER}{}{result}", state(6, 4800)),
        ] {
            assert!(read(&invalid).is_err(), "{invalid}");
        }
        let conceded = format!(
            "{HEADER}{}{}{result}",
            state(6, 4800),
            actions(6, "[{type: concede}]")
        );
        assert!(read_ok(&conceded));
        let terminal = format!("{prefix}{}{result}", state(7, 0));
        assert!(read(&terminal).is_err());
    }

    #[test]
    fn positive_final_cores_require_the_maps_round_limit() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let stream = format!(
            "kind: match\nsource: simulator\nreinforce: true\nmap_id: 1012\nseed: 1\n{}{}---\nkind: result\nround: 13\nwinner: draw\nblue: {{reactor_core: 402}}\nred: {{reactor_core: 12}}\n",
            state(13, 402),
            actions(13, "[]"),
        );
        assert!(read_ok(&stream));
        assert!(read(&stream.replace("map_id: 1012", "map_id: 1011")).is_err());
        assert!(read(&stream.replace("map_id: 1012\n", "map_id: 1011\nmax_round: 13\n")).is_ok());
        assert!(read(&stream.replace("round: 13", "round: 12")).is_err());
        assert!(read(&stream.replace("winner: draw", "winner: blue")).is_err());
        assert!(read(&stream.replace("winner: draw", "winner: red")).is_err());
        assert!(read_ok(
            &stream.replace("reactor_core: 12", "reactor_core: 402")
        ));
        assert_eq!(crate::opening::max_round(1011).unwrap(), 40);
    }

    #[test]
    fn mutual_knockout_is_always_a_draw() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let stream = format!(
            "{HEADER}{}{}---\nkind: result\nround: 6\nwinner: draw\nblue: {{reactor_core: -100}}\nred: {{reactor_core: -500}}\n",
            state(6, 400),
            actions(6, "[]"),
        );
        assert!(read_ok(&stream));
        assert!(read(&stream.replace("winner: draw", "winner: blue")).is_err());
        assert!(read(&stream.replace("winner: draw", "winner: red")).is_err());
    }

    /// A stream may stop after any segment, which is what lets a later reader
    /// append the next one.
    #[test]
    fn a_stream_may_end_after_any_segment() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let full = format!(
            "{HEADER}{OPENING}{}{}{}",
            state(1, 4800),
            actions(1, "[]"),
            state(2, 4800)
        );
        let read = read(&full).unwrap();
        assert!(read.opening_state.is_some());
        assert!(read.opening.is_some());
        assert_eq!(read.rounds.len(), 2);
        assert!(read.rounds[0].actions.is_some());
        assert!(read.rounds[1].actions.is_none());
        assert!(super::segments(HEADER.as_bytes()).unwrap().is_some());
        let at_opening_state = format!("{HEADER}{OPENING_STATE}");
        let parsed = self::read(&at_opening_state).unwrap();
        assert!(parsed.opening_state.is_some());
        assert!(parsed.opening.is_none());
        let ends_on_actions = format!("{HEADER}{OPENING}{}{}", state(1, 4800), actions(1, "[]"));
        assert!(read_ok(&ends_on_actions));
    }

    #[test]
    fn segments_alternate_and_count_up() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let skipped = format!("{HEADER}{OPENING}{}", state(2, 4800));
        assert!(
            read(&skipped)
                .unwrap_err()
                .contains("the stream expects state round 1")
        );
        let doubled = format!("{HEADER}{OPENING}{}{}", state(1, 4800), state(2, 4800));
        assert!(
            read(&doubled)
                .unwrap_err()
                .contains("the stream expects action round 1")
        );
        for first in [1, 7] {
            let suffix = format!(
                "{HEADER}{}{}{}",
                state(first, 4800),
                actions(first, "[]"),
                state(first + 1, 4800)
            );
            let captured = read(&suffix).unwrap();
            assert!(captured.opening_state.is_none());
            assert!(captured.opening.is_none());
            assert_eq!(captured.rounds[0].round, first);
            assert!(!read_ok(&format!("{suffix}{}", actions(first + 2, "[]"))));
            assert!(!read_ok(&format!(
                "{HEADER}{}{}{}",
                state(first, 4800),
                actions(first, "[]"),
                state(first + 2, 4800)
            )));
        }
        let action_before_opening_state = format!("{HEADER}{}", actions(0, "[]"));
        assert!(!read_ok(&action_before_opening_state));
    }

    #[test]
    fn nothing_follows_a_concession() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let conceded = format!(
            "{HEADER}{OPENING}{}{}",
            state(1, 4800),
            actions(1, "[{type: concede}]")
        );
        assert!(read_ok(&conceded));
        let continued = format!("{conceded}{}", state(2, 4800));
        assert!(
            read(&continued)
                .unwrap_err()
                .contains("follows a concession")
        );
        let decided_after = format!(
            "{HEADER}{OPENING}{}{}",
            state(1, 4800),
            actions(1, "[{type: concede}, {type: unlock_unit, unit: 9}]")
        );
        assert!(
            read(&decided_after)
                .unwrap_err()
                .contains("round 1 red decides after conceding")
        );
    }

    #[test]
    fn nothing_follows_a_destroyed_reactor_core() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let ended = format!(
            "{HEADER}{OPENING}{}{}{}",
            state(1, 4800),
            actions(1, "[]"),
            state(2, 0)
        );
        assert!(read_ok(&ended));
        let continued = format!("{ended}{}", actions(2, "[]"));
        assert!(
            read(&continued)
                .unwrap_err()
                .contains("follows a destroyed reactor core")
        );
    }

    /// A match a fight has just ended is written as one a reader takes: its
    /// stream stops on the state that destroyed a reactor core, with no
    /// decisions after it.
    #[test]
    fn a_match_ended_by_a_fight_is_written_without_a_round_after_it() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let side = || super::MatchSide {
            elo_score: None,
            name: "player".to_owned(),
            opening: super::Opening {
                choose: None,
                offers: Vec::new(),
            },
            constructions: Vec::new(),
            tech_loadout: std::collections::BTreeMap::new(),
            reactor_core: Some(4500),
            seed: None,
        };
        let state = |round, blue| super::Turn {
            round,
            state: super::State {
                random_state: [0; 4],
                reinforce_pool: crate::r#match::PoolDelta::default(),
                reinforce_offers: None,
                blue: super::SideState {
                    reactor_core: blue,
                    ..Default::default()
                },
                red: super::SideState {
                    reactor_core: 4800,
                    ..Default::default()
                },
            },
            actions: super::TurnActions::default(),
        };
        let ended = super::Match {
            source: super::Source::Simulator,
            reinforce: true,
            max_round: 40,
            result: None,
            has_opening: true,
            game_build: crate::CompiledCatalog::test_mechabellum()
                .build
                .as_str()
                .to_owned(),
            map_id: 1021,
            seed: 1,
            blue: side(),
            red: side(),
            turns: vec![state(1, 4800), state(2, 0)],
        };
        let written = super::canonical_yaml(&ended).unwrap();
        let segments = read(&written).unwrap();
        assert_eq!(segments.rounds.len(), 2);
        assert!(segments.rounds[0].actions.is_some());
        assert!(segments.rounds[1].actions.is_none(), "{written}");
    }

    /// A state segment is the position a round opens with, so no decision of
    /// that round can have left a release on its panel.
    #[test]
    fn a_state_segment_carries_no_release() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let released = format!(
            "{HEADER}{OPENING}---\nkind: state\nround: 1\nblue:\n  battle_skills:\n  - {{index: 0, id: 900001, cooldown: 0, release: {{order: 1, target: {{unit: 4}}}}}}\n"
        );
        assert!(
            read(&released)
                .unwrap_err()
                .contains("round 1 state carries a release")
        );
    }

    /// The spelling follows the three rules and says what the value says.
    #[test]
    fn a_segment_is_spelled_by_shape() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let block = "kind: state\nround: 3\nreinforce_offers:\n- 1033115\n- 1031122\nblue:\n  shop:\n    unlocked_units:\n    - 2\n    - 10\n    buys_remaining: 2\n  next_index:\n    unit: 7\n    contraption: 0\n  units:\n  - type: vortex\n    index: 0\n    position:\n      x: -120\n      y: -100\n  constructions: []\nred:\n  units:\n  - type: release_commander_skill\n    target:\n      area:\n      - x: 197\n        y: -40\n  - type: concede\n";
        let value: yaml_serde::Value = yaml_serde::from_str(block).unwrap();
        let spelled = crate::spelling::document(&value).unwrap();
        assert_eq!(
            spelled,
            "kind: state\nround: 3\nreinforce_offers: [1033115, 1031122]\nblue:\n\
             \x20 shop:\n    unlocked_units: [2, 10]\n    buys_remaining: 2\n\
             \x20 next_index: {unit: 7, contraption: 0}\n  units:\n\
             \x20 - {type: vortex, index: 0, position: {x: -120, y: -100}}\n\
             \x20 constructions: []\nred:\n  units:\n\
             \x20 - {type: release_commander_skill, target: {area: [{x: 197, y: -40}]}}\n\
             \x20 - {type: concede}\n"
        );
        assert_eq!(
            yaml_serde::from_str::<yaml_serde::Value>(&spelled).unwrap(),
            value
        );
    }

    /// Integer keys, as a tech loadout has, are written bare.
    #[test]
    fn a_tech_loadout_row_is_one_line() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let value: yaml_serde::Value = yaml_serde::from_str(
            "blue:\n  tech_loadout:\n    1: [1001, 1105]\n    2001: [32001]\n",
        )
        .unwrap();
        assert_eq!(
            crate::spelling::document(&value).unwrap(),
            "blue:\n  tech_loadout:\n    1: [1001, 1105]\n    2001: [32001]\n"
        );
    }

    #[test]
    fn only_a_match_header_opens_a_match() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        assert!(segments(b"kind: layout\nsides: {}\n").unwrap().is_none());
        assert!(segments(b"not: [a document").unwrap().is_none());
        assert!(segments(b"").unwrap().is_none());
    }

    #[test]
    fn opening_state_segment_omits_and_refuses_reinforce_choice() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let side = || super::MatchSide {
            name: "side".into(),
            elo_score: None,
            opening: super::Opening {
                choose: None,
                offers: Vec::new(),
            },
            constructions: Vec::new(),
            tech_loadout: std::collections::BTreeMap::new(),
            reactor_core: None,
            seed: None,
        };
        let mut r2 = super::State {
            random_state: [1, 2, 3, 4],
            blue: super::SideState {
                random_state: [5, 6, 7, 8],
                reactor_core: 4800,
                tower_strengthen_levels: vec![0, 0],
                ..Default::default()
            },
            red: super::SideState {
                random_state: [9, 10, 11, 12],
                reactor_core: 4800,
                tower_strengthen_levels: vec![0, 0],
                ..Default::default()
            },
            ..Default::default()
        };
        r2.set_reinforce_offers(Some(super::Offers {
            dealt: vec![1_100_001],
            refund: 50,
        }));
        let game = super::Match {
            source: super::Source::Simulator,
            reinforce: true,
            max_round: 40,
            result: None,
            has_opening: false,
            game_build: crate::CompiledCatalog::test_mechabellum()
                .build
                .as_str()
                .to_owned(),
            map_id: 1021,
            seed: 1,
            blue: side(),
            red: side(),
            turns: vec![super::Turn {
                round: 2,
                state: r2,
                actions: super::TurnActions::default(),
            }],
        };
        let written = super::canonical_yaml(&game).unwrap();
        assert!(!written.contains("reinforce_choice"), "{written}");
        let restored = super::read(written.as_bytes()).unwrap().unwrap();
        assert_eq!(
            restored.turns[0].state.blue.reinforce_choice,
            Some(super::Offers::UNANSWERED)
        );
        assert_eq!(
            restored.turns[0].state.red.reinforce_choice,
            Some(super::Offers::UNANSWERED)
        );
        let explicit =
            written.replacen("  supply: 0\n", "  supply: 0\n  reinforce_choice: -1\n", 1);
        assert!(explicit.contains("reinforce_choice: -1"));
        assert!(
            super::read(explicit.as_bytes())
                .unwrap_err()
                .contains("reinforce_choice disagrees")
        );
    }

    #[test]
    fn invalid_tower_strengthen_levels_are_refused() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let valid = || super::State {
            blue: super::SideState {
                tower_strengthen_levels: vec![0, 0],
                ..Default::default()
            },
            red: super::SideState {
                tower_strengthen_levels: vec![0, 0],
                ..Default::default()
            },
            ..Default::default()
        };
        valid().check_towers(true).unwrap();

        let mut wrong_count = valid();
        wrong_count.blue.tower_strengthen_levels.pop();
        assert!(
            wrong_count
                .check_towers(true)
                .unwrap_err()
                .contains("2 levels")
        );

        let mut bad_level = valid();
        bad_level.red.tower_strengthen_levels[1] = 5;
        assert!(bad_level.check_towers(true).unwrap_err().contains("0..=4"));
    }

    #[test]
    fn opening_offer_serializes_core_modify_and_refuses_mismatch() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let predicted = crate::opening::predict(
            &crate::CompiledCatalog::test_mechabellum().economy,
            12345,
            1012,
        )
        .unwrap();
        let offer = predicted.deal.blue[0];
        let expected_modify = offer.core_modify().unwrap();
        let value = yaml_serde::to_value(offer).unwrap();
        let text = yaml_serde::to_string(&value).unwrap();
        assert_eq!(
            value.get("core_modify").and_then(yaml_serde::Value::as_i64),
            Some(i64::from(expected_modify))
        );
        let parsed: super::OpeningOffer = yaml_serde::from_str(&text).unwrap();
        assert_eq!(parsed, offer);

        let wrong = text.replace(
            &format!("core_modify: {expected_modify}"),
            &format!("core_modify: {}", expected_modify + 100),
        );
        assert!(
            yaml_serde::from_str::<super::OpeningOffer>(&wrong)
                .unwrap_err()
                .to_string()
                .contains("core_modify")
        );
    }

    #[test]
    fn canonical_match_writes_compact_and_expanded_loadouts() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let mut custom = economy.unit_technologies();
        for (unit, list) in &mut custom {
            list.truncate(super::research_limit(*unit));
        }
        let side = |loadout| super::MatchSide {
            name: "side".into(),
            elo_score: None,
            opening: super::Opening {
                choose: None,
                offers: Vec::new(),
            },
            constructions: Vec::new(),
            tech_loadout: loadout,
            reactor_core: Some(4700),
            seed: None,
        };
        let game = super::Match {
            has_opening: true,
            game_build: crate::CompiledCatalog::test_mechabellum()
                .build
                .as_str()
                .to_owned(),
            source: super::Source::Simulator,
            reinforce: true,
            max_round: 13,
            map_id: 1012,
            seed: 1,
            blue: side(economy.unit_technologies()),
            red: side(custom),
            turns: Vec::new(),
            result: None,
        };
        let compact = super::canonical_yaml(&game).unwrap();
        assert!(compact.contains("reinforce: true\nmax_round: 13\n"));
        assert!(compact.contains("tech_loadout: full"));
        assert!(compact.contains("---\nkind: state\nround: 0\nblue:\n  reactor_core: 4700\n"));
        assert_eq!(super::read(compact.as_bytes()).unwrap().unwrap(), game);

        let expanded = super::canonical_yaml_with(&game, super::MatchFormat::Expanded).unwrap();
        assert!(expanded.contains("  tech_loadout:\n    fortress: ["));
        assert!(expanded.contains("round: 0\nreinforce_pool: ["));
        assert_eq!(super::read(expanded.as_bytes()).unwrap().unwrap(), game);
    }

    #[test]
    fn canonical_match_expanded_preserves_tower_levels_and_rejects_towers_or_size() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let pred = crate::opening::predict(economy, 7, 1001).unwrap();
        let side = || super::MatchSide {
            name: "side".into(),
            elo_score: None,
            opening: super::Opening {
                choose: Some(0),
                offers: pred.deal.blue.clone(),
            },
            constructions: pred.constructions.blue.clone(),
            tech_loadout: economy.unit_technologies(),
            reactor_core: Some(4500),
            seed: None,
        };
        let mut deployed_side: super::SideState = serde_json::from_value(serde_json::json!({
            "random_state": [1, 2, 3, 4],
            "reactor_core": 4500,
            "supply": 200,
            "unlocked_units": [],
            "tower_strengthen_levels": [1, 2],
            "next_index": {"unit": 2, "contraption": 2},
            "units": [
                {"name": "steel_ball", "index": 0, "value": 200, "position": {"x": -330, "y": 50}, "rotated": true},
                {"name": "steel_ball", "index": 1, "value": 200, "position": {"x": -330, "y": 150}},
            ],
            "constructions": pred.constructions.blue.clone(),
            "contraptions": [
                {"name": "shield", "index": 0, "position": {"x": 0, "y": -80}},
                {"name": "interceptor", "index": 1, "position": {"x": 60, "y": -80}},
            ],
        }))
        .unwrap();
        deployed_side.shop = super::Allowances {
            buys_remaining: 2,
            unlocks_remaining: 1,
            contraptions_remaining: 8,
        };
        let game = super::Match {
            has_opening: true,
            game_build: crate::CompiledCatalog::test_mechabellum()
                .build
                .as_str()
                .to_owned(),
            source: super::Source::Simulator,
            reinforce: true,
            max_round: 40,
            map_id: 1001,
            seed: 7,
            blue: side(),
            red: side(),
            turns: vec![super::Turn {
                round: 1,
                state: super::State {
                    random_state: [5, 6, 7, 8],
                    reinforce_pool: super::PoolDelta::default(),
                    reinforce_offers: None,
                    blue: deployed_side.clone(),
                    red: deployed_side,
                },
                actions: super::TurnActions::default(),
            }],
            result: None,
        };
        let expanded = super::canonical_yaml_with(&game, super::MatchFormat::Expanded).unwrap();
        assert!(expanded.contains("tower_strengthen_levels: [1, 2]"));
        assert!(!expanded.contains("  towers:"));
        assert!(!expanded.contains("size:"));
        assert_eq!(super::read(expanded.as_bytes()).unwrap().unwrap(), game);

        for broken in [
            expanded.replace(
                "rotated: true}",
                "rotated: true, size: {width: 20, depth: 50}}",
            ),
            expanded.replace(
                "  tower_strengthen_levels: [1, 2]\n",
                "  towers:\n  - {name: energy_tower, index: 0, position: {x: -140, y: -170}, level: 1}\n",
            ),
        ] {
            assert!(super::read(broken.as_bytes()).is_err(), "{broken}");
        }
    }

    fn pool_fixture_match(reinforce: bool) -> super::Match {
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let initial = crate::reinforcement::initial_members(7).unwrap();
        let group1 = [30101, 30102, 30104, 30105];
        let removed = *group1
            .iter()
            .find(|id| initial.contains(id))
            .expect("group-1 card in seed 7 initial pool");
        let added = *group1
            .iter()
            .find(|id| !initial.contains(id))
            .expect("group-1 card outside seed 7 initial pool");
        let side = || super::MatchSide {
            name: "side".into(),
            elo_score: None,
            opening: super::Opening {
                choose: None,
                offers: Vec::new(),
            },
            constructions: Vec::new(),
            tech_loadout: economy.unit_technologies(),
            reactor_core: Some(4500),
            seed: None,
        };
        let side_state = || super::SideState {
            random_state: [1, 2, 3, 4],
            reactor_core: 4500,
            supply: 200,
            shop: super::Allowances {
                buys_remaining: 2,
                unlocks_remaining: 1,
                contraptions_remaining: 8,
            },
            next_index: super::NextIndex {
                unit: 0,
                contraption: 0,
            },
            tower_strengthen_levels: vec![0, 0],
            ..Default::default()
        };
        let delta = if reinforce {
            super::PoolDelta {
                removed: vec![removed],
                added: vec![added],
            }
        } else {
            super::PoolDelta::default()
        };
        super::Match {
            has_opening: true,
            game_build: crate::CompiledCatalog::test_mechabellum()
                .build
                .as_str()
                .to_owned(),
            source: super::Source::Simulator,
            reinforce,
            max_round: 40,
            map_id: 1001,
            seed: 7,
            blue: side(),
            red: side(),
            turns: vec![
                super::Turn {
                    round: 1,
                    state: super::State {
                        random_state: [1, 2, 3, 4],
                        reinforce_pool: super::PoolDelta::default(),
                        reinforce_offers: None,
                        blue: side_state(),
                        red: side_state(),
                    },
                    actions: super::TurnActions::default(),
                },
                super::Turn {
                    round: 2,
                    state: super::State {
                        random_state: [5, 6, 7, 8],
                        reinforce_pool: delta,
                        reinforce_offers: None,
                        blue: side_state(),
                        red: side_state(),
                    },
                    actions: super::TurnActions::default(),
                },
            ],
            result: None,
        }
    }

    #[test]
    fn expanded_reinforce_pool_round_trips() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let game = pool_fixture_match(true);
        let expanded = super::canonical_yaml_with(&game, super::MatchFormat::Expanded).unwrap();
        assert_eq!(expanded.matches("reinforce_pool: [").count(), 3);
        assert_eq!(super::read(expanded.as_bytes()).unwrap().unwrap(), game);

        let no_reinforce = pool_fixture_match(false);
        let no_reinforce_expanded =
            super::canonical_yaml_with(&no_reinforce, super::MatchFormat::Expanded).unwrap();
        assert!(!no_reinforce_expanded.contains("reinforce_pool"));
        assert_eq!(
            super::read(no_reinforce_expanded.as_bytes())
                .unwrap()
                .unwrap(),
            no_reinforce
        );
    }

    #[test]
    fn expanded_reinforce_pool_refuses_invalid_lists() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let game = pool_fixture_match(true);
        let expanded = super::canonical_yaml_with(&game, super::MatchFormat::Expanded).unwrap();
        let no_reinforce = pool_fixture_match(false);
        let no_reinforce_expanded =
            super::canonical_yaml_with(&no_reinforce, super::MatchFormat::Expanded).unwrap();

        let initial = crate::reinforcement::initial_members(7).unwrap();
        let first_card = crate::names::card::name::<yaml_serde::Error>(initial[0]).unwrap();
        let second_card = crate::names::card::name::<yaml_serde::Error>(initial[1]).unwrap();
        let group1 = [30101, 30102, 30104, 30105];
        let mut with_group_dup = initial;
        let extra = *group1
            .iter()
            .find(|id| !with_group_dup.contains(id))
            .expect("spare group-1 card");
        with_group_dup.push(extra);
        with_group_dup.sort_unstable();
        let dup_names: Vec<_> = with_group_dup
            .iter()
            .map(|id| crate::names::card::name::<yaml_serde::Error>(*id).unwrap())
            .collect();
        let dup_line = format!("reinforce_pool: [{}]", dup_names.join(", "));
        let initial_line = expanded
            .lines()
            .find(|line| line.starts_with("reinforce_pool: ["))
            .unwrap();

        for invalid in [
            no_reinforce_expanded.replace(
                "round: 0\n",
                &format!("round: 0\nreinforce_pool: [{first_card}]\n"),
            ),
            expanded.replace(
                &format!("[{first_card}, {second_card}"),
                &format!("[{second_card}, {first_card}"),
            ),
            expanded.replace(&format!("[{first_card}, "), "[no_such_card, "),
            expanded.replacen(initial_line, &dup_line, 1),
            expanded.replacen(&format!("[{first_card}, "), "[", 1),
            super::canonical_yaml(&game).unwrap().replace(
                "round: 0\n",
                &format!("round: 0\nreinforce_pool:\n  removed: [{first_card}]\n"),
            ),
        ] {
            assert!(super::read(invalid.as_bytes()).is_err(), "{invalid}");
        }
    }

    #[test]
    fn expanded_match_does_not_expand_standing_oil_and_rejects_sub_effects() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let mut game = pool_fixture_match(false);
        let mut grid_rows = std::collections::BTreeMap::new();
        grid_rows.insert(0, Vec::new());
        grid_rows.insert(
            2,
            vec![
                240, 1020, 2046, 2046, 4095, 4095, 1023, 511, 254, 126, 60, 48,
            ],
        );
        let standing_oil_id = crate::CompiledCatalog::test_mechabellum().standing_oil_skills()[0];
        game.turns[0]
            .state
            .blue
            .battle_skills
            .push(super::PanelSkill {
                index: 0,
                id: standing_oil_id,
                cooldown: 1,
                standing: vec![crate::layout::Standing::Oil(crate::layout::OilArea {
                    control_points: vec![
                        crate::layout::Position { x: -24, y: 11 },
                        crate::layout::Position { x: 80, y: 1 },
                    ],
                    grid_rows,
                })],
                release: None,
            });
        game.turns[0]
            .state
            .red
            .battle_skills
            .push(super::PanelSkill {
                index: 0,
                id: standing_oil_id,
                cooldown: 1,
                standing: vec![crate::layout::Standing::Oil(crate::layout::OilArea {
                    control_points: vec![
                        crate::layout::Position { x: -30, y: 20 },
                        crate::layout::Position { x: 30, y: 20 },
                    ],
                    grid_rows: std::collections::BTreeMap::new(),
                })],
                release: None,
            });

        let expanded = super::canonical_yaml_with(&game, super::MatchFormat::Expanded).unwrap();
        assert!(!expanded.contains("sub_effects:"));
        assert_eq!(super::read(expanded.as_bytes()).unwrap().unwrap(), game);

        let tampered = expanded.replace(
            "control_points: [{x: -30, y: 20}, {x: 30, y: 20}]",
            "control_points: [{x: -30, y: 20}, {x: 30, y: 20}]\n      sub_effects: []",
        );
        assert_ne!(tampered, expanded);
        assert!(super::read(tampered.as_bytes()).is_err());
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    use std::sync::Arc;

    fn reference_catalog() -> Arc<crate::CompiledCatalog> {
        Arc::new(
            crate::CompiledCatalog::from_pack(mechcore_modpack::testing::sandbox_pack())
                .expect("sandbox pack compiles"),
        )
    }

    #[test]
    fn parse_match_with_segments_parses_once_and_preserves_header_and_actions() {
        let catalog = reference_catalog();
        let side = |name: &str| MatchSide {
            name: name.to_owned(),
            elo_score: None,
            opening: Opening {
                choose: None,
                offers: Vec::new(),
            },
            constructions: Vec::new(),
            tech_loadout: BTreeMap::new(),
            reactor_core: None,
            seed: None,
        };
        let sniper_id = catalog.units["sniper"].id;
        let game = Match {
            has_opening: false,
            game_build: catalog.build.clone(),
            source: Source::Simulator,
            reinforce: false,
            max_round: 10,
            map_id: 1021,
            seed: 7,
            blue: side("blue"),
            red: side("red"),
            turns: vec![Turn {
                round: 1,
                state: State {
                    blue: SideState {
                        reactor_core: 3000,
                        supply: 200,
                        tower_strengthen_levels: vec![0, 0],
                        ..SideState::default()
                    },
                    red: SideState {
                        reactor_core: 3000,
                        supply: 200,
                        tower_strengthen_levels: vec![0, 0],
                        ..SideState::default()
                    },
                    ..State::default()
                },
                actions: TurnActions {
                    blue: vec![Action::UnlockUnit { unit: sniper_id }],
                    red: Vec::new(),
                },
            }],
            result: None,
        };
        let yaml = catalog
            .canonical_match_yaml(&game)
            .expect("serialize reference match");

        let (parsed, segments) = catalog
            .parse_match_with_segments(yaml.as_bytes())
            .expect("parse match with segments")
            .expect("is a match");
        let parsed_plain = catalog
            .parse_match_yaml(yaml.as_bytes())
            .expect("parse match yaml")
            .expect("is a match");
        assert_eq!(parsed, parsed_plain);
        assert_eq!(segments.header["kind"], "match");
        assert_eq!(segments.header["build"], catalog.build);
        assert!(!segments.has_opening_state);
        assert!(segments.opening.is_none());
        assert_eq!(segments.rounds.len(), 1);
        assert_eq!(segments.rounds[0].round, 1);
        let actions = segments.rounds[0]
            .actions
            .as_ref()
            .expect("round 1 has actions");
        assert_eq!(actions["blue"][0]["type"], "unlock_unit");
        assert_eq!(actions["blue"][0]["name"], "sniper");
        assert!(segments.result.is_none());

        // Non-match document returns Ok(None).
        assert!(
            catalog
                .parse_match_with_segments(b"kind: layout\nround: 1\n")
                .expect("non-match")
                .is_none()
        );

        // Wrong build fails closed.
        let wrong_build = yaml.replace(&format!("build: {}", catalog.build), "build: 9.9.9");
        let err = catalog
            .parse_match_with_segments(wrong_build.as_bytes())
            .unwrap_err();
        assert!(err.contains("9.9.9"), "{err}");
    }

    #[test]
    fn raw_match_codec_runs_with_passive_refs_without_compiled_catalog_or_policy() {
        let pack = mechcore_modpack::testing::sandbox_pack();
        let rules = pack.compiled_rules();
        let (_, mode) = rules.rules.single_mode().unwrap().unwrap();
        let mode_ids = rules.resolve_single_mode_ids().unwrap().unwrap();
        let refs = Arc::new(
            crate::ModeReferenceTable::from_mode(&rules, mode, &mode_ids)
                .expect("build passive mode reference table"),
        );

        let stream_yaml = br"kind: match
source: simulator
reinforce: true
map_id: 1
seed: 42
blue:
  name: blue
  tech_loadout: full
red:
  name: red
  tech_loadout: {}
---
kind: state
round: 1
random_state: [1, 2, 3, 4]
reinforce_pool: [tactical_officer, range_optic]
blue:
  random_state: [1, 2, 3, 4]
  reactor_core: 3000
  supply: 200
  unlocked_units: []
  tower_strengthen_levels: [0, 0]
  next_index: {unit: 0, contraption: 0}
  units: []
red:
  random_state: [5, 6, 7, 8]
  reactor_core: 3000
  supply: 200
  unlocked_units: []
  tower_strengthen_levels: [0, 0]
  next_index: {unit: 0, contraption: 0}
  units: []
";
        let raw = crate::scope_document(&rules, Some(&refs), || {
            // Confirm no CompiledCatalog is scoped!
            assert!(crate::CompiledCatalog::active().is_err());
            parse_raw_match_stream(stream_yaml, false)
        })
        .expect("structural raw match parses without policy")
        .expect("is a match");

        // Omitted max_round stays None (no opening::max_round policy run).
        assert_eq!(raw.header.max_round, None);
        assert!(!raw.header.blue.tech_loadout.is_empty());
        assert!(raw.header.red.tech_loadout.is_empty());
        // Expanded member list stays RawReinforcePool::Members (no compact_pool run).
        assert!(matches!(
            &raw.rounds[0].raw_reinforce_pool,
            RawReinforcePool::Members(members) if members.len() == 2
        ));
    }
}
