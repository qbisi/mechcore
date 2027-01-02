//! How much of a match's next position its decisions predict.
//!
//! `docs/spec/document/match.md` defines the measure. Each transition of a
//! match starts from a round's opening position and the decisions taken from
//! it, [`crate::transition::predict`] produces the position the next round
//! opens with, and every leaf field of the recorded next position is put in one
//! of four classes. The recorded position is only ever compared against: no
//! prediction reads it.
//!
//! A leaf is a scalar reached through mappings, a formation or a panel slot
//! field aligned by its `index`, or a whole list otherwise, so an ID set and an
//! inventory with repeats are one leaf each. A leaf only one side has is still
//! a leaf, so a formation missing from the prediction counts against it.

use crate::mode::{
    StandardMode,
    opening::{Stated, Stream},
    project,
    reinforcement::Verified,
    transition::{self, Unsettled, before_opening},
};
use mechcore_document::fight::{Fight, OutcomeSide};
use mechcore_document::layout::{Layout, Position, Side, Standing};
use mechcore_document::r#match::{
    Action, MatchResult, Offers, SideState, SkillTarget, State, Turn,
};
use serde::Serialize;
use std::collections::BTreeMap;
use yaml_serde::Value;

/// What the fight decides, by field group. The fight runs between the
/// decisions and the next opening, and nothing in a match document says what
/// it did, so these leaves are neither predicted nor compared. Standard 1v1
/// has no fight-phase income, which is why `supply` is not here.
pub const FIGHT: &[&str] = &[
    "reactor_core",
    "units.exp",
    "contraptions",
    "battle_skills.standing",
];

/// Field groups whose opening rule [`crate::transition::open_round`] does not
/// hold yet. Their leaves count as unimplemented whatever the prediction says,
/// because a value no rule produced can only agree by accident. A group leaves
/// this list with the rule that predicts it.
pub const UNIMPLEMENTED: &[&str] = &[];

/// The fields the reinforcement deal reads from the position it is dealt in.
/// A deal checked against the recorded position is a deal of the predicted
/// one only where these leaves agree on both sides.
const DEALT_FROM: &[&str] = &[
    "units.index",
    "units.name",
    "next_index.unit",
    "unlocked_units",
    "techs",
    "perks",
    "variants",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Equal,
    Unequal,
    Unimplemented,
    Fight,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub equal: usize,
    pub unequal: usize,
    pub unimplemented: usize,
    pub fight: usize,
}

impl Counts {
    fn add(&mut self, class: Class) {
        match class {
            Class::Equal => self.equal += 1,
            Class::Unequal => self.unequal += 1,
            Class::Unimplemented => self.unimplemented += 1,
            Class::Fight => self.fight += 1,
        }
    }

    fn merge(&mut self, other: Self) {
        self.equal += other.equal;
        self.unequal += other.unequal;
        self.unimplemented += other.unimplemented;
        self.fight += other.fight;
    }
}

/// One side's transition, or the match's own fields as `side: match`.
#[derive(Debug, Serialize)]
pub struct Transition {
    /// The round the decisions were taken in; the recorded position is the
    /// one `round + 1` opens with.
    pub round: i32,
    pub side: &'static str,
    #[serde(flatten)]
    pub counts: Counts,
    /// Why nothing of this transition was predicted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unpredicted: Option<String>,
}

/// A leaf the prediction got wrong. An absent value is `null`.
///
/// A decision the position cannot take is reported once, at the path
/// `actions` with the reason as its prediction, and every leaf of that side's
/// transition outside the fight counts as unequal.
#[derive(Debug, Serialize)]
pub struct Difference {
    pub round: i32,
    pub side: &'static str,
    pub path: String,
    pub predicted: Option<String>,
    pub recorded: Option<String>,
}

#[derive(Debug, Default, Serialize)]
pub struct Coverage {
    pub total: Counts,
    /// Leaves by field group: the path with its `[index]` parts removed.
    pub fields: BTreeMap<String, Counts>,
    pub transitions: Vec<Transition>,
    pub unequal: Vec<Difference>,
    /// The last round's decisions, when no position or result follows them. They have
    /// nothing to be compared against, and are not a transition.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub untargeted_round: Option<i32>,
}

impl Coverage {
    /// Whether every leaf outside the fight was predicted and agrees.
    #[must_use]
    pub const fn complete(&self) -> bool {
        self.total.unequal == 0 && self.total.unimplemented == 0
    }

    fn record(&mut self, leaves: &[(String, Class)]) -> Counts {
        let mut counts = Counts::default();
        for (path, class) in leaves {
            counts.add(*class);
            self.fields.entry(group(path)).or_default().add(*class);
        }
        self.total.merge(counts);
        counts
    }
}

/// A round's offers as a document writes them.
fn render_offers(mode: &StandardMode, offers: &Offers) -> String {
    render(&mode.scope(|| to_value(offers)))
}

/// A side's own stream from `seed`, `draws` values on.
fn player_stream(seed: Option<i32>, draws: u32) -> Option<Stream> {
    seed.map(|seed| {
        let mut stream = Stream::seeded(seed);
        stream.skip(draws);
        stream
    })
}

/// Measures every transition a match states.
///
/// `deal` is the reinforcement check's result over the same match. It is the
/// prediction of `reinforce_offers`, which is dealt from a stream the header
/// seeds rather than from the decisions.
#[must_use]
pub fn measure(mode: &StandardMode, stated: &Stated, deal: Result<&Verified, &str>) -> Coverage {
    let mut coverage = Coverage::default();
    if let Some(first) = stated.turns.first().filter(|_| stated.has_opening) {
        coverage.opening(mode, stated, first);
    }
    for pair in stated.turns.windows(2) {
        let [turn, next] = pair else { continue };
        let mut dealt_from = true;
        for (side, red) in [("blue", false), ("red", true)] {
            let (state, actions, recorded) = sides(turn, next, red);
            dealt_from &= coverage.side(
                mode,
                (turn.round, turn.state.reinforce_offers.as_ref()),
                state,
                actions,
                recorded,
                (side, Stream::from_state(state.random_state).ok()),
            );
        }
        coverage.deal(mode, turn, next, deal.ok(), dealt_from);
    }
    if stated.ends_on_actions && stated.result.is_none() {
        coverage.untargeted_round = stated.turns.last().map(|turn| turn.round);
    }
    coverage
}

impl Coverage {
    /// Round zero's transition, from the position each side chooses its
    /// opening in onto the one round 1 opens with. The header deals that
    /// position, so it is built rather than read; nothing is fought in between.
    fn opening(&mut self, mode: &StandardMode, stated: &Stated, first: &Turn) {
        for (side, header, actions, recorded) in [
            (
                "blue",
                &stated.blue,
                &stated.opening.blue,
                &first.state.blue,
            ),
            ("red", &stated.red, &stated.opening.red, &first.state.red),
        ] {
            let base_core = header
                .reactor_core
                .expect("round 0 opening state has reactor_core");
            let before = before_opening(base_core, header.constructions.clone());
            let stream = player_stream(header.seed, 0);
            self.side(mode, (0, None), &before, actions, recorded, (side, stream));
        }
    }

    /// One side's transition: `actions` taken from `state` in `round`, onto
    /// the recorded position the next round opens with. Answers whether every
    /// field the deal is dealt from came out equal.
    fn side(
        &mut self,
        mode: &StandardMode,
        (round, offers): (i32, Option<&Offers>),
        state: &SideState,
        actions: &[Action],
        recorded: &SideState,
        (side, stream): (&'static str, Option<Stream>),
    ) -> bool {
        let red = side == "red";
        // Round zero ends in round 1's opening without a fight.
        let fought = round > 0;
        let predicted = transition::predict(mode, round, state, actions, red, offers, stream);
        let (leaves, unpredicted) = match &predicted {
            Ok(predicted) => {
                let mut leaves = compare(mode, predicted, recorded, fought);
                if fought {
                    stray_shields(mode, state, actions, recorded, &mut leaves);
                }
                (leaves, None)
            }
            Err(reason) => {
                // Tables without a row, or a board without a rule for where a
                // grant lands, are what the prediction lacks. A decision
                // naming what the position does not hold, or one the game
                // refuses, is the record contradicting the rules.
                let class = match reason {
                    Unsettled::Unpriced(_) | Unsettled::GrantedPosition => Class::Unimplemented,
                    Unsettled::Missing(_) | Unsettled::Refused(_) => {
                        self.unequal.push(Difference {
                            round,
                            side,
                            path: "actions".into(),
                            predicted: Some(format!("{reason:?}")),
                            recorded: None,
                        });
                        Class::Unequal
                    }
                };
                let leaves = side_leaves(mode, recorded)
                    .into_iter()
                    .map(|(path, value)| {
                        let class = fixed(&path, fought).unwrap_or(class);
                        (path, class, None, Some(value))
                    })
                    .collect();
                (leaves, Some(format!("{reason:?}")))
            }
        };
        let dealt_from_agrees = leaves.iter().all(|(path, class, _, _)| {
            !DEALT_FROM.iter().any(|field| within(&group(path), field)) || *class == Class::Equal
        });
        let mut classes = Vec::with_capacity(leaves.len());
        for (path, class, predicted, recorded) in leaves {
            if class == Class::Unequal && unpredicted.is_none() {
                self.unequal.push(Difference {
                    round,
                    side,
                    path: path.clone(),
                    predicted,
                    recorded,
                });
            }
            classes.push((path, class));
        }
        let counts = self.record(&classes);
        self.transitions.push(Transition {
            round,
            side,
            counts,
            unpredicted,
        });
        dealt_from_agrees
    }

    /// The offers `next` is dealt. The deal is checked against the recorded
    /// position, so it is a deal of the predicted one only where `dealt_from`
    /// says every field it reads agreed.
    fn deal(
        &mut self,
        mode: &StandardMode,
        turn: &Turn,
        next: &Turn,
        deal: Option<&Verified>,
        dealt_from: bool,
    ) {
        let Some(recorded) = &next.state.reinforce_offers else {
            return;
        };
        let dealt = deal.and_then(|verified| {
            verified
                .rounds
                .iter()
                .find(|round| round.round == next.round)
        });
        let predicted = dealt.map(|round| Offers {
            dealt: round.offers.clone(),
            refund: round.declined,
        });
        let class = match &predicted {
            Some(offers) if offers == recorded && dealt_from => Class::Equal,
            Some(offers) if offers == recorded => Class::Unimplemented,
            _ => Class::Unequal,
        };
        if class == Class::Unequal {
            self.unequal.push(Difference {
                round: turn.round,
                side: "match",
                path: "mode_state.reinforce.offers".into(),
                predicted: predicted.as_ref().map(|offers| render_offers(mode, offers)),
                recorded: Some(render_offers(mode, recorded)),
            });
        }
        let counts = self.record(&[("mode_state.reinforce.offers".into(), class)]);
        self.transitions.push(Transition {
            round: turn.round,
            side: "match",
            counts,
            unpredicted: None,
        });
    }
}

fn sides<'a>(
    turn: &'a Turn,
    next: &'a Turn,
    red: bool,
) -> (&'a SideState, &'a [Action], &'a SideState) {
    if red {
        (&turn.state.red, &turn.actions.red, &next.state.red)
    } else {
        (&turn.state.blue, &turn.actions.blue, &next.state.blue)
    }
}

type Leaf = (String, Class, Option<String>, Option<String>);

/// Classifies every leaf either position has. `fought` says whether a fight
/// ran between the decisions and the recorded position.
fn compare(
    mode: &StandardMode,
    predicted: &SideState,
    recorded: &SideState,
    fought: bool,
) -> Vec<Leaf> {
    let mut predicted = side_leaves(mode, predicted);
    let mut pairs: Vec<(String, Option<String>, Option<String>)> = side_leaves(mode, recorded)
        .into_iter()
        .map(|(path, held)| {
            let actual = predicted.remove(&path);
            (path, actual, Some(held))
        })
        .collect();
    pairs.extend(
        predicted
            .into_iter()
            .map(|(path, actual)| (path, Some(actual), None)),
    );
    let mut leaves: Vec<Leaf> = pairs
        .into_iter()
        .map(|(path, made, held)| {
            let class = fixed(&path, fought).unwrap_or(if made == held {
                Class::Equal
            } else {
                Class::Unequal
            });
            (path, class, made, held)
        })
        .collect();
    leaves.sort_by(|left, right| left.0.cmp(&right.0));
    leaves
}

fn stray_shields(
    mode: &StandardMode,
    state: &SideState,
    actions: &[Action],
    recorded: &SideState,
    leaves: &mut [Leaf],
) {
    // Slot identity matters only to resolve replacement. Once released, a
    // shield belongs to its side, and each origin can justify one survivor.
    let mut possible: Vec<_> = state
        .battle_skills
        .iter()
        .flat_map(|slot| {
            slot.standing
                .iter()
                .filter_map(shield_center)
                .map(move |center| (slot.id, center))
        })
        .collect();
    let mut last = BTreeMap::new();
    for action in actions {
        if let Action::ReleaseCommanderSkill {
            index,
            id,
            target: SkillTarget::Area(points),
        } = action
        {
            last.insert(index, (*id, points));
        }
    }
    for (id, points) in last.into_values() {
        if mode.rules.is_standing_shield_skill(id) {
            possible.extend(points.iter().map(|&center| (id, center)));
        }
    }
    for slot in &recorded.battle_skills {
        if !slot
            .standing
            .iter()
            .filter_map(shield_center)
            .all(|center| consume_shield(&mut possible, slot.id, center))
        {
            for leaf in leaves
                .iter_mut()
                .filter(|leaf| leaf.0 == "battle_skills.standing")
            {
                leaf.1 = Class::Unequal;
            }
        }
    }
}

fn consume_shield(possible: &mut Vec<(i32, Position)>, id: i32, center: Position) -> bool {
    if let Some(i) = possible.iter().position(|entry| *entry == (id, center)) {
        possible.swap_remove(i);
        true
    } else {
        false
    }
}

const fn shield_center(standing: &Standing) -> Option<Position> {
    match standing {
        Standing::Shield { position } => Some(*position),
        Standing::Oil(_) => None,
    }
}

fn fixed(path: &str, fought: bool) -> Option<Class> {
    let group = group(path);
    if fought && FIGHT.iter().any(|field| within(&group, field)) {
        Some(Class::Fight)
    } else if UNIMPLEMENTED.iter().any(|field| within(&group, field)) {
        Some(Class::Unimplemented)
    } else {
        None
    }
}

/// Whether `group` is `field` or lies under it.
fn within(group: &str, field: &str) -> bool {
    group
        .strip_prefix(field)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

/// A leaf's path with its `[index]` parts removed.
fn group(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut inside = false;
    for character in path.chars() {
        match character {
            '[' => inside = true,
            ']' => inside = false,
            _ if !inside => out.push(character),
            _ => {}
        }
    }
    out
}

fn to_value<T: Serialize>(value: &T) -> Value {
    yaml_serde::to_value(value).unwrap_or(Value::Null)
}

/// Every leaf of one side's position, by path.
fn side_leaves(mode: &StandardMode, state: &SideState) -> BTreeMap<String, String> {
    let mut leaves = BTreeMap::new();
    if let Value::Mapping(fields) = mode.scope(|| to_value(state)) {
        for (key, value) in &fields {
            walk(key.as_str().unwrap_or_default(), value, &mut leaves);
        }
    }
    // Compare the complete multiset independent of the legacy panel slot.
    leaves.retain(|key, _| group(key) != "battle_skills.standing");
    let mut objects = Vec::new();
    for slot in &state.battle_skills {
        for item in &slot.standing {
            objects.push((slot.id, render(&to_value(item))));
        }
    }
    if !objects.is_empty() {
        objects.sort();
        leaves.insert("battle_skills.standing".into(), render(&to_value(&objects)));
    }
    leaves
}

fn walk(path: &str, value: &Value, leaves: &mut BTreeMap<String, String>) {
    match value {
        Value::Mapping(fields) => {
            for (key, field) in fields {
                walk(
                    &format!("{path}.{}", key.as_str().unwrap_or_default()),
                    field,
                    leaves,
                );
            }
        }
        Value::Sequence(items)
            if !items.is_empty() && items.iter().all(|item| index(item).is_some()) =>
        {
            for item in items {
                let at = index(item).unwrap_or_default();
                walk(&format!("{path}[{at}]"), item, leaves);
            }
        }
        other => {
            leaves.insert(path.to_owned(), render(other));
        }
    }
}

/// The `index` a listed object is aligned by.
fn index(item: &Value) -> Option<i64> {
    item.as_mapping()?.get("index")?.as_i64()
}

/// A value on one line, in the document's flow spelling.
fn render(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => text.clone(),
        Value::Sequence(items) => format!(
            "[{}]",
            items.iter().map(render).collect::<Vec<_>>().join(", ")
        ),
        Value::Mapping(fields) => format!(
            "{{{}}}",
            fields
                .iter()
                .map(|(key, field)| format!("{}: {}", render(key), render(field)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Tagged(tagged) => format!("{} {}", tagged.tag, render(&tagged.value)),
    }
}

#[cfg(test)]
mod pure_tests {
    use super::*;

    #[test]
    fn surviving_shields_need_distinct_origins() {
        let p = Position { x: 1, y: 2 };
        let mut sources = vec![(3, p), (3, p)];
        assert!(!consume_shield(&mut sources, 4, p));
        assert!(consume_shield(&mut sources, 3, p));
        assert!(consume_shield(&mut sources, 3, p));
        assert!(!consume_shield(&mut sources, 3, p));
    }

    #[test]
    fn only_equal_rounds_pass_verification() {
        let mut fights = Fights {
            rounds: vec![Fought::Equal { round: 5 }],
        };
        assert!(fights.complete());
        assert!(fights.first_stop().is_none());
        fights.rounds.push(fight_comparison(
            6,
            vec![Difference {
                round: 6,
                side: "blue",
                path: "reactor_core".into(),
                predicted: Some("3000".into()),
                recorded: Some("2900".into()),
            }],
        ));
        assert!(!fights.complete());
        assert!(matches!(
            fights.first_stop(),
            Some(Fought::Differs { round: 6, .. })
        ));
        fights.rounds.push(Fought::Unsupported {
            round: 7,
            reason: "unimplemented".into(),
        });
        assert!(!fights.complete());
        assert_eq!(fights.first_stop().unwrap().round(), 6);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every field a side's position can hold, as the dotted path a leaf is
    /// grouped under, read off a fully populated sample position.
    fn side_fields(mode: &StandardMode) -> Vec<String> {
        fn walk(value: &serde_json::Value, path: &str, out: &mut Vec<String>) {
            match value {
                serde_json::Value::Object(fields) => {
                    for (name, field) in fields {
                        let at = if path.is_empty() {
                            name.clone()
                        } else {
                            format!("{path}.{name}")
                        };
                        out.push(at.clone());
                        walk(field, &at, out);
                    }
                }
                serde_json::Value::Array(items) => {
                    for item in items {
                        walk(item, path, out);
                    }
                }
                _ => {}
            }
        }
        let sample = SideState {
            random_state: [1, 2, 3, 4],
            reactor_core: 4500,
            supply: 200,
            reinforce_choice: Some(-1),
            unlocked_units: vec![2],
            blueprints: vec![1],
            energy_tower_skills: vec![1],
            tower_strengthen_levels: vec![0, 0],
            equipments: vec![1_305_003],
            battle_skills: vec![mechcore_document::r#match::PanelSkill {
                index: 0,
                id: mode.rules.standing_shield_skills()[0],
                cooldown: 0,
                standing: vec![Standing::Shield {
                    position: Position { x: 0, y: -50 },
                }],
                release: Some(mechcore_document::r#match::Release {
                    order: Some(0),
                    target: SkillTarget::Area(vec![Position { x: 0, y: -50 }]),
                }),
            }],
            next_index: mechcore_document::r#match::NextIndex {
                unit: 1,
                contraption: 1,
            },
            perks: vec![10002],
            variants: vec![*mode.rules.ids.variants.values().next().unwrap()],
            techs: vec![702],
            units: vec![mechcore_document::r#match::StateUnit {
                type_name: "marksman".into(),
                index: 0,
                value: Some(100),
                level: Some(1),
                source: mechcore_document::layout::UnitSource::Joined,
                recovered: false,
                position: Some(Position { x: 0, y: -50 }),
                exp: mechcore_document::layout::Experience::at_level_in(
                    &mode.rules,
                    10,
                    "marksman",
                    1,
                ),
                rotated: Some(false),
                equipments: vec![1_305_003],
                travelling: Some(false),
                record_position: Some(Position { x: 0, y: -50 }),
                record_rotated: Some(false),
            }],
            constructions: vec![mechcore_document::layout::StaticPlacement {
                type_name: "defensive_wall".into(),
                index: 0,
                position: Position { x: 0, y: -50 },
            }],
            contraptions: vec![mechcore_document::layout::ContraptionPlacement {
                type_name: "missile_interceptor".into(),
                index: 0,
                position: Position { x: 0, y: -50 },
            }],
            ..SideState::default()
        };
        let value = mode.scope(|| serde_json::to_value(&sample).unwrap());
        let mut out = Vec::new();
        walk(&value, "", &mut out);
        out
    }

    /// Every field the lists name is one a position can hold, so renaming a
    /// field cannot leave an entry that no leaf matches.
    #[test]
    fn every_listed_field_is_one_a_position_holds() {
        let mode = StandardMode::test_mechabellum();
        let fields = side_fields(mode);
        assert!(fields.iter().any(|field| field == "units.exp"));
        for field in DEALT_FROM.iter().chain(FIGHT).chain(UNIMPLEMENTED) {
            assert!(
                fields.iter().any(|group| within(group, field)),
                "{field} names no field a position holds"
            );
        }
    }
}

/// What fighting each of a match's rounds found, round by round.
///
/// Every round is fought from its own position, which the match states, so a
/// round that does not agree leaves the rounds after it to be fought as well.
#[derive(Debug, Default, Serialize)]
pub struct Fights {
    /// Each round with a next position or final score to compare, in order.
    pub rounds: Vec<Fought>,
}

/// One round's fight, and how it came out.
#[derive(Debug, Serialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum Fought {
    /// The fight decided what the match says.
    Equal { round: i32 },
    /// The round's deployment does not project onto a layout.
    NotProjected { round: i32, reason: String },
    /// The simulator refuses the round's layout.
    Unsupported { round: i32, reason: String },
    /// The fight's result, written onto the deployment, is not the position
    /// the next round opens with: each leaf of what the fight decides that
    /// differs.
    Differs {
        round: i32,
        differences: Vec<Difference>,
    },
}

impl Fought {
    #[must_use]
    pub const fn round(&self) -> i32 {
        match self {
            Self::Equal { round }
            | Self::NotProjected { round, .. }
            | Self::Unsupported { round, .. }
            | Self::Differs { round, .. } => *round,
        }
    }

    #[must_use]
    pub const fn passes(&self) -> bool {
        matches!(self, Self::Equal { .. })
    }
}

impl Fights {
    /// Whether every round agrees.
    #[must_use]
    pub fn complete(&self) -> bool {
        self.rounds.iter().all(Fought::passes)
    }

    /// The first failed round.
    #[must_use]
    pub fn first_stop(&self) -> Option<&Fought> {
        self.rounds.iter().find(|round| !round.passes())
    }
}

/// Fights every one of a match's rounds and holds each fight's result to the
/// position the next round opens with.
///
/// A round is fought from the position its decisions deploy, projected as
/// `convert --to layout` projects it; `fight` answers the fight document for
/// that layout, or why it cannot. Its result is written onto the deployment
/// as [`crate::transition::settle`] writes it, and only the leaves the fight
/// decides, [`FIGHT`], are compared: everything else about the next opening
/// is [`measure`]'s. A final result compares only the cores without opening
/// another round. A round with neither a next position nor a result is not fought.
pub fn fights(
    mode: &StandardMode,
    stated: &Stated,
    mut fight: impl FnMut(&Layout) -> Result<Fight, String>,
) -> Fights {
    let mut found = Fights::default();
    for (index, turn) in stated.turns.iter().enumerate() {
        let next = stated.turns.get(index + 1);
        let result = stated
            .result
            .as_ref()
            .filter(|result| result.round == turn.round);
        if next.is_none() && result.is_none() {
            continue;
        }
        if turn.actions.blue.contains(&Action::Concede)
            || turn.actions.red.contains(&Action::Concede)
        {
            if let Some(result) = result {
                found.rounds.push(concession_comparison(turn, result));
            }
            continue;
        }
        let projected = project::deployment(
            mode,
            &turn.state,
            &turn.actions,
            turn.round,
            stated.map_id,
            stated.seed,
        );
        let deployment = match projected {
            Ok(deployment) => deployment,
            Err(reason) => {
                found.rounds.push(Fought::NotProjected {
                    round: turn.round,
                    reason,
                });
                continue;
            }
        };
        let position = deployment.state;
        let layout = deployment.layout;
        let fought = match fight(&layout) {
            Ok(fought) => fought,
            Err(reason) => {
                found.rounds.push(Fought::Unsupported {
                    round: turn.round,
                    reason,
                });
                continue;
            }
        };
        found.rounds.push(compare_round_fight(
            mode, turn.round, &position, &fought, next, result,
        ));
    }
    found
}

fn compare_round_fight(
    mode: &StandardMode,
    round: i32,
    position: &State,
    fought: &Fight,
    next: Option<&Turn>,
    result: Option<&MatchResult>,
) -> Fought {
    let (fought_blue, fought_red) = match (fought.blue(), fought.red()) {
        (Ok(blue), Ok(red)) => (blue, red),
        (Err(reason), _) | (_, Err(reason)) => return Fought::Unsupported { round, reason },
    };
    let mut differences = Vec::new();
    for (side, red) in [("blue", false), ("red", true)] {
        let (deployed, layout_side, outcome_side) = if red {
            (&position.red, fought_red, &fought.outcome.red)
        } else {
            (&position.blue, fought_blue, &fought.outcome.blue)
        };
        if let Some(next) = next {
            let recorded = if red {
                &next.state.red
            } else {
                &next.state.blue
            };
            differences.extend(settled_differences(
                mode,
                round,
                (deployed, layout_side, outcome_side, recorded),
                (side, red),
                Stream::from_state(deployed.random_state).ok(),
            ));
        } else if let Some(result) = result {
            let recorded = if red {
                result.red.reactor_core
            } else {
                result.blue.reactor_core
            };
            core_difference(
                &mut differences,
                round,
                side,
                deployed.reactor_core - outcome_side.core_damage,
                recorded,
            );
        }
    }
    fight_comparison(round, differences)
}

fn concession_comparison(turn: &Turn, result: &MatchResult) -> Fought {
    let mut differences = Vec::new();
    for (side, predicted, recorded) in [
        (
            "blue",
            turn.state.blue.reactor_core,
            result.blue.reactor_core,
        ),
        ("red", turn.state.red.reactor_core, result.red.reactor_core),
    ] {
        core_difference(&mut differences, turn.round, side, predicted, recorded);
    }
    fight_comparison(turn.round, differences)
}

fn core_difference(
    differences: &mut Vec<Difference>,
    round: i32,
    side: &'static str,
    predicted: i32,
    recorded: i32,
) {
    if predicted != recorded {
        differences.push(Difference {
            round,
            side,
            path: "reactor_core".into(),
            predicted: Some(predicted.to_string()),
            recorded: Some(recorded.to_string()),
        });
    }
}

fn fight_comparison(round: i32, differences: Vec<Difference>) -> Fought {
    if differences.is_empty() {
        Fought::Equal { round }
    } else {
        Fought::Differs { round, differences }
    }
}

/// The leaves the fight decides on which `recorded` differs from `deployed`
/// with the fight's result written on and the next round opened, for one
/// side; the one entry `fight` when the result does not settle.
fn settled_differences(
    mode: &StandardMode,
    round: i32,
    (deployed, layout_side, outcome_side, recorded): (&SideState, &Side, &OutcomeSide, &SideState),
    (side, red): (&'static str, bool),
    stream: Option<Stream>,
) -> Vec<Difference> {
    let predicted = match transition::settle(
        mode,
        round,
        deployed,
        layout_side,
        outcome_side,
        red,
        stream,
    ) {
        Ok(predicted) => predicted,
        Err(unsettled) => {
            return vec![Difference {
                round,
                side,
                path: "fight".into(),
                predicted: Some(format!("{unsettled:?}")),
                recorded: None,
            }];
        }
    };
    let mut predicted = side_leaves(mode, &predicted);
    let recorded = side_leaves(mode, recorded);
    let paths: std::collections::BTreeSet<String> =
        predicted.keys().chain(recorded.keys()).cloned().collect();
    paths
        .into_iter()
        .filter(|path| {
            let group = group(path);
            FIGHT.iter().any(|field| within(&group, field))
        })
        .filter_map(|path| {
            let actual = predicted.remove(&path);
            let held = recorded.get(&path).cloned();
            (actual != held).then_some(Difference {
                round,
                side,
                path,
                predicted: actual,
                recorded: held,
            })
        })
        .collect()
}
