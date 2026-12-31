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
use std::collections::BTreeMap;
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

/// Maximum researched technologies for one unit type under explicit static rules.
#[must_use]
pub fn research_limit_in(rules: &mechcore_modpack::CompiledRules, unit: i32) -> usize {
    rules.research_limit(unit)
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
    #[serde(with = "crate::names::perk::one")]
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
    /// The global perks the side holds, a multiset in ascending ID, by name.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        with = "crate::names::perk::many"
    )]
    pub perks: Vec<i32>,
    /// The unit-owned variants the side holds, unique per variant ID in
    /// ascending ID order, written grouped by the unit they belong to.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        with = "crate::names::variants"
    )]
    pub variants: Vec<i32>,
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

/// A round's deployment allowances.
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
    ///
    /// # Errors
    ///
    /// Returns an error if the formation has no board position.
    pub fn placement(&self) -> Result<UnitPlacement, String> {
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

    /// Marks this formation as recovered in place, clearing its active board fields.
    pub fn mark_recovered(&mut self) {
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

    /// Iterates every held perk and unit variant ID (perks first, then variants).
    pub fn all_modifier_ids(&self) -> impl Iterator<Item = i32> + '_ {
        self.perks.iter().chain(&self.variants).copied()
    }

    /// What a formation wears, in fitting order, including duplicate items.
    #[must_use]
    pub fn worn_equipment(&self, index: i32) -> Vec<i32> {
        self.active_units()
            .find(|unit| unit.index == index)
            .map(|unit| unit.equipments.clone())
            .unwrap_or_default()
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
    #[must_use]
    pub fn battle_order(&self) -> Option<i32> {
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
        #[serde(with = "crate::names::perk::one")]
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
    pub fn read_in_round(value: &serde_json::Value, round: i32) -> Result<Self, String> {
        let mut value = Value::deserialize(value).map_err(|error| error.to_string())?;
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
        #[serde(with = "crate::names::perk::one")]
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
    #[serde(default = "crate::compiled_catalog::this_build")]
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

/// Parses a pre-segmented match stream structurally without executing any
/// opening, reinforcement, allowance, or deployment policy.
///
/// # Errors
///
/// Returns an error on build mismatch or malformed segment payloads.
pub fn parse_raw_match_stream_from_segments(
    stream: Segments,
    with_segments_json: bool,
) -> Result<RawMatchStream, String> {
    let stated_build = stream.header.get("build").and_then(Value::as_str);
    crate::compiled_catalog::require_current_build(stated_build)?;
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
    crate::compiled_catalog::require_current_build(Some(&game.game_build))?;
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
    crate::compiled_catalog::require_current_build(Some(&game.game_build))?;
    yaml_serde::to_value(Segment::Match(header_of(game, MatchFormat::Compact)))
        .map_err(|error| format!("cannot serialize match header: {error}"))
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

/// A match stream read as the segments it is made of, each checked for its
/// place in the sequence and otherwise left as YAML.
///
/// A reader that needs only part of a match deserializes only that part, so
/// what this checks is the grammar: which segment may follow which, and where
/// the stream has to stop.
#[derive(Debug)]
pub struct Segments {
    pub header: Value,
    /// Round zero's opening state segment (`offers` and `constructions`), absent
    /// from a stream that holds only its header or a partial match starting at
    /// a later round.
    pub opening_state: Option<Value>,
    /// The round-zero action segment, absent from a stream that holds only its
    /// header, stops on `state(0)`, or is a partial match starting at a later
    /// round.
    pub opening: Option<Value>,
    pub rounds: Vec<RoundSegments>,
    pub result: Option<RawMatchResultSegment>,
}

/// One deployment round: its state, and its decisions once they are known.
#[derive(Debug)]
pub struct RoundSegments {
    pub round: i32,
    pub state: Value,
    /// Absent only on the stream's last round, whose decisions are not yet
    /// stated.
    pub actions: Option<Value>,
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

/// Converts a segmented match stream's header and action segments to JSON.
///
/// # Errors
///
/// Returns an error if a header or action segment carries a non-JSON-representable YAML value.
pub fn segments_to_json(stream: &Segments) -> Result<MatchSegmentsJson, String> {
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
pub fn segments(bytes: &[u8]) -> Result<Option<Segments>, String> {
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

#[cfg(test)]
mod unit_tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn parse_raw_match_with_segments_json_preserves_header_and_actions_without_policy() {
        let pack = mechcore_modpack::testing::sandbox_pack();
        let rules = pack.compiled_rules();
        let (_, mode) = rules.rules.single_mode().unwrap().unwrap();
        let mode_ids = rules.resolve_single_mode_ids().unwrap().unwrap();
        let refs = Arc::new(
            crate::ModeReferenceTable::from_mode(&rules, mode, &mode_ids)
                .expect("build passive mode reference table"),
        );
        let sniper_id = rules.units["sniper"].id;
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
        let game = Match {
            has_opening: false,
            game_build: rules.build.clone(),
            source: Source::Simulator,
            reinforce: false,
            max_round: 10,
            map_id: 1,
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
        let yaml = crate::scope_document(&rules, Some(&refs), || {
            canonical_yaml_with_pools(&game, MatchFormat::Compact, None, &[None])
        })
        .expect("serialize structural match");

        let raw = crate::scope_document(&rules, Some(&refs), || {
            parse_raw_match_stream(yaml.as_bytes(), true)
        })
        .expect("parse raw match with segments")
        .expect("is a match");
        let segments = raw.segments_json.expect("segments json");
        assert_eq!(segments.header["kind"], "match");
        assert_eq!(segments.header["build"], rules.build);
        assert!(!segments.has_opening_state);
        assert!(segments.opening.is_none());
        assert_eq!(segments.rounds.len(), 1);
        assert_eq!(segments.rounds[0].round, 1);
        let actions = segments.rounds[0]
            .actions
            .as_ref()
            .expect("round 1 actions");
        assert_eq!(actions["blue"][0]["type"], "unlock_unit");
        assert_eq!(actions["blue"][0]["name"], "sniper");
        assert!(segments.result.is_none());

        assert!(
            crate::scope_document(&rules, Some(&refs), || {
                parse_raw_match_stream(b"kind: layout\nround: 1\n", true)
            })
            .expect("non-match")
            .is_none()
        );
        let wrong_build = yaml.replace(&format!("build: {}", rules.build), "build: 9.9.9");
        let err = crate::scope_document(&rules, Some(&refs), || {
            parse_raw_match_stream(wrong_build.as_bytes(), true)
        })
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
            // Confirm pure static rules + passive ModeReferenceTable scope works without policy.
            assert!(crate::active_mode_refs().is_ok());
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
