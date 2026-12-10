//! In-memory match runner for `mechcore arena`.

use std::{fs, path::Path, sync::Arc};

use mechcore_document::{
    CompiledCatalog,
    layout::StaticPlacement,
    r#match::{
        Action, FinalCore, Match, MatchResult, MatchSide, Offers, Opening, OpeningOffer, PoolDelta,
        SideState, State, Turn as MatchTurn, TurnActions, Winner,
    },
    opening::{self, Stream},
    standalone::{StandaloneState, problem_json},
    transition,
};
use serde_json::Value;

use crate::{cli::Failure, side::Side};

/// Rule configuration for a freshly dealt arena match.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MatchOptions {
    pub reinforce: bool,
    pub full_tech_loadout: bool,
    pub max_round: Option<i32>,
    pub base_core: Option<i32>,
}

/// An in-memory match driven round by round by `mechcore arena`.
#[derive(Clone)]
pub(crate) struct Game {
    catalog: Arc<CompiledCatalog>,
    r#match: Match,
}

impl Game {
    /// Deals a new match in memory using random or caller-supplied seed/map/rules.
    pub(crate) fn arena_new(
        seed: Option<i32>,
        map: Option<i32>,
        options: MatchOptions,
    ) -> Result<Self, Failure> {
        let mut draw = seed.map_or_else(Draw::new, |seed| Draw(u64::from(seed.unsigned_abs())));
        let seed = seed.unwrap_or_else(|| draw.seed().max(1));
        if seed <= 0 {
            return Err(Failure::refused(
                "an arena battle requires a positive match seed",
            ));
        }
        dealt_game(seed, map, options, draw)
    }

    /// Loads a match document from disk and reopens the requested round checkpoint in memory.
    pub(crate) fn arena_load(
        path: &Path,
        round: i32,
        max_round: Option<i32>,
        base_core: Option<i32>,
    ) -> Result<Self, Failure> {
        let mut document = read_match(path)?;
        if let Some(max_round) = max_round {
            if max_round < 1 {
                return Err(Failure::refused("match max_round must be >= 1"));
            }
            document.max_round = max_round;
        }
        if let Some(base_core) = base_core {
            if base_core <= 0 {
                return Err(Failure::refused("match base_core must be > 0"));
            }
            if round != 0 || !document.has_opening {
                return Err(Failure::refused(
                    "--base-core only applies when loading round 0",
                ));
            }
            document.blue.reactor_core = Some(base_core);
            document.red.reactor_core = Some(base_core);
        }
        reopen_match(document, round)
    }

    /// Assigns bot names to both sides and clears historical Elo scores.
    pub(crate) fn set_arena_names(&mut self, [blue, red]: [String; 2]) {
        self.r#match.blue.name = blue;
        self.r#match.red.name = red;
        // Historical ratings belong to the recorded players.
        self.r#match.blue.elo_score = None;
        self.r#match.red.elo_score = None;
    }

    /// The round currently in progress (`0` during opening before round 1 opens).
    pub(crate) fn round(&self) -> i32 {
        self.r#match.turns.last().map_or(0, |turn| turn.round)
    }

    /// Whether the match has ended due to result, concession, or non-positive core.
    pub(crate) fn over(&self) -> bool {
        if self.r#match.result.is_some() {
            return true;
        }
        let Some(turn) = self.r#match.turns.last() else {
            return false;
        };
        let conceded = Side::BOTH
            .into_iter()
            .any(|side| actions_of(&turn.actions, side).contains(&Action::Concede));
        conceded
            || state_of(&turn.state, Side::Blue).reactor_core <= 0
            || state_of(&turn.state, Side::Red).reactor_core <= 0
    }

    /// Serializes the match document in canonical YAML form.
    pub(crate) fn document(&self) -> Result<String, Failure> {
        mechcore_document::r#match::canonical_yaml(&self.r#match).map_err(Failure::failed)
    }

    /// Extracts the immutable round opening as a standalone state.
    pub(crate) fn standalone_opening(&self) -> Result<StandaloneState, Failure> {
        StandaloneState::from_match_round(&self.r#match, self.round()).map_err(Failure::failed)
    }

    /// Builds the pure-JSON `solve` problem payload for the current round opening.
    pub(crate) fn problem_json(&self, ref_id: &str) -> Result<Value, Failure> {
        problem_json(&self.r#match, self.round(), Some(ref_id)).map_err(Failure::failed)
    }

    /// Publishes both sides' validated answers, settles the round, and opens the next if ongoing.
    pub(crate) fn advance_answers(&mut self, answers: TurnActions) -> Result<(), Failure> {
        self.publish_answers(answers);
        if self.over() {
            self.record_concession();
            return Ok(());
        }
        let round = self.round();
        let fight = if round > 0 {
            let fought = self.fought_outcome(round)?;
            self.r#match.source = mechcore_document::r#match::Source::Simulator;
            Some(fought)
        } else {
            None
        };
        let mut states = Vec::new();
        for side in Side::BOTH {
            let unsettled = |unsettled| {
                Failure::failed(format!(
                    "round {round} {} is not settled: {unsettled}",
                    side.name()
                ))
            };
            let next = self.catalog.scope_if_needed(|| match &fight {
                None => {
                    let opened = self.opened(side);
                    let actions = self.committed_actions(side);
                    let stream = self.match_side(side).seed.map(Stream::seeded);
                    transition::predict(
                        &self.catalog.economy,
                        round,
                        &opened,
                        &actions,
                        side.red(),
                        None,
                        stream,
                    )
                    .map_err(unsettled)
                }
                Some(fight) => {
                    let position = self.position(side)?;
                    let (layout_side, outcome_side) = match side {
                        Side::Blue => (&fight.blue, &fight.outcome.blue),
                        Side::Red => (&fight.red, &fight.outcome.red),
                    };
                    transition::settle(
                        &self.catalog.economy,
                        round,
                        &position,
                        layout_side,
                        outcome_side,
                        side.red(),
                        self.stream(side),
                    )
                    .map_err(unsettled)
                }
            })?;
            states.push(next);
        }
        let [blue, red] = [states.remove(0), states.remove(0)];
        if self.settle_round_result(round, &blue, &red) {
            return Ok(());
        }
        let dealt = self.deal().map_err(Failure::failed)?;
        if let Some(opened) = self.r#match.turns.last_mut() {
            opened.state.set_reinforce_offers(dealt.offers);
            dealt.checkpoint.write_to(&mut opened.state);
        }
        Ok(())
    }

    fn publish_answers(&mut self, answers: TurnActions) {
        for (side, seq) in [(Side::Blue, answers.blue), (Side::Red, answers.red)] {
            if let Some(turn) = self.r#match.turns.last_mut() {
                *actions_of_mut(&mut turn.actions, side) = seq;
            } else if let Some(Action::ChooseAdvanceTeam { index, .. }) = seq.first() {
                match side {
                    Side::Blue => self.r#match.blue.opening.choose = Some(*index),
                    Side::Red => self.r#match.red.opening.choose = Some(*index),
                }
            }
        }
    }

    fn record_concession(&mut self) {
        if self.r#match.result.is_some() {
            return;
        }
        let Some(turn) = self.r#match.turns.last() else {
            return;
        };
        let winner = match (
            turn.actions.blue.contains(&Action::Concede),
            turn.actions.red.contains(&Action::Concede),
        ) {
            (true, false) => Winner::Red,
            (false, true) => Winner::Blue,
            _ => return,
        };
        self.r#match.result = Some(MatchResult {
            round: turn.round,
            winner,
            blue: FinalCore {
                reactor_core: turn.state.blue.reactor_core,
            },
            red: FinalCore {
                reactor_core: turn.state.red.reactor_core,
            },
        });
    }

    fn stream(&self, side: Side) -> Option<Stream> {
        self.r#match
            .turns
            .last()
            .and_then(|turn| Stream::from_state(state_of(&turn.state, side).random_state).ok())
    }

    fn deal(&self) -> Result<mechcore_document::reinforcement::Dealt, String> {
        self.catalog.scope_if_needed(|| {
            let yaml = mechcore_document::r#match::canonical_yaml(&self.r#match)?;
            let stated = mechcore_document::opening::stated(yaml.as_bytes())?
                .ok_or("a match in progress is not a match document")?;
            mechcore_document::reinforcement::deal_checkpoint(&self.catalog.economy, &stated)
        })
    }

    fn fought_outcome(&self, round: i32) -> Result<mechcore_document::Fight, Failure> {
        let actions = TurnActions {
            blue: self.committed_actions(Side::Blue),
            red: self.committed_actions(Side::Red),
        };
        let layout = self.fight_layout(&actions).map_err(Failure::failed)?;
        crate::arena_simulation::fight(layout).map_err(|failure| {
            let reason = format!("round {round} is not settled: {}", failure.reason());
            let mut out = Failure::failed(reason);
            if let Some(sites) = failure
                .object("fight")
                .get("sites")
                .and_then(Value::as_array)
            {
                out = out.with_sites(
                    sites
                        .iter()
                        .filter_map(|s| s.as_str().map(str::to_owned))
                        .collect(),
                );
            }
            out
        })
    }

    fn fight_layout(&self, actions: &TurnActions) -> Result<mechcore_document::Layout, String> {
        let turn = self
            .r#match
            .turns
            .last()
            .ok_or("no deployment round to fight")?;
        self.catalog.scope_if_needed(|| {
            crate::convert::project_match(
                &self.catalog.economy,
                &turn.state,
                actions,
                turn.round,
                self.r#match.map_id,
                self.r#match.seed,
            )
            .map(|p| p.layout)
        })
    }

    fn opened(&self, side: Side) -> SideState {
        if let Some(turn) = self.r#match.turns.last() {
            return state_of(&turn.state, side).clone();
        }
        transition::before_opening(
            self.match_side(side)
                .reactor_core
                .expect("round 0 opening has reactor_core"),
            self.match_side(side).constructions.clone(),
        )
    }

    fn match_side(&self, side: Side) -> &MatchSide {
        match side {
            Side::Blue => &self.r#match.blue,
            Side::Red => &self.r#match.red,
        }
    }

    fn settle_round_result(&mut self, round: i32, blue: &SideState, red: &SideState) -> bool {
        let core_winner = Winner::from_cores(blue.reactor_core, red.reactor_core);
        let at_limit = round >= self.r#match.max_round;
        let winner = core_winner.or_else(|| {
            at_limit.then(|| match blue.reactor_core.cmp(&red.reactor_core) {
                std::cmp::Ordering::Greater => Winner::Blue,
                std::cmp::Ordering::Less => Winner::Red,
                std::cmp::Ordering::Equal => Winner::Draw,
            })
        });
        if let Some(winner) = winner {
            self.r#match.result = Some(MatchResult {
                round,
                winner,
                blue: FinalCore {
                    reactor_core: blue.reactor_core,
                },
                red: FinalCore {
                    reactor_core: red.reactor_core,
                },
            });
        }
        if at_limit && core_winner.is_none() {
            return true;
        }
        self.r#match.turns.push(MatchTurn {
            round: round + 1,
            state: State {
                random_state: [0; 4],
                reinforce_pool: PoolDelta::default(),
                reinforce_offers: None,
                blue: blue.clone(),
                red: red.clone(),
            },
            actions: TurnActions::default(),
        });
        false
    }

    fn committed_actions(&self, side: Side) -> Vec<Action> {
        match self.r#match.turns.last() {
            Some(turn) => actions_of(&turn.actions, side).to_vec(),
            None => self.match_side(side).opening.action().into_iter().collect(),
        }
    }

    fn offers(&self) -> Option<&Offers> {
        self.r#match
            .turns
            .last()
            .and_then(|turn| turn.state.reinforce_offers.as_ref())
    }

    fn position(&self, side: Side) -> Result<SideState, Failure> {
        let actions = self.committed_actions(side);
        self.catalog
            .scope_if_needed(|| {
                transition::deployed(
                    &self.catalog.economy,
                    &self.opened(side),
                    &actions,
                    side.red(),
                    self.offers(),
                )
            })
            .map_err(|unsettled| {
                Failure::failed(format!(
                    "a decision this match holds is not settled: {unsettled}"
                ))
            })
    }
}

fn dealt_game(
    seed: i32,
    map: Option<i32>,
    options: MatchOptions,
    mut draw: Draw,
) -> Result<Game, Failure> {
    let catalog =
        Arc::clone(mechcore_document::CompiledCatalog::embedded().map_err(Failure::failed)?);
    catalog.scope_if_needed(|| {
        let economy = &catalog.economy;
        let maps = opening::maps().map_err(Failure::failed)?;
        let map_id = match map {
            Some(map) => map,
            None => *draw.one(&maps),
        };
        let max_round = match options.max_round {
            Some(value) => value,
            None => opening::max_round(map_id).map_err(Failure::refused)?,
        };
        if max_round < 1 {
            return Err(Failure::refused(format!(
                "match max_round must be >= 1, not {max_round}"
            )));
        }
        let base_core = match options.base_core {
            Some(value) => value,
            None => opening::reactor_core(map_id, 0).map_err(Failure::refused)?,
        };
        if base_core <= 0 {
            return Err(Failure::refused(format!(
                "match base_core must be > 0, not {base_core}"
            )));
        }
        let dealt = opening::predict(economy, seed, map_id).map_err(Failure::refused)?;
        let loadout = if options.full_tech_loadout {
            economy.unit_technologies()
        } else {
            mechcore_document::names::loadout::deserialize(serde_yaml::Deserializer::from_str(
                include_str!("../default-loadout.yaml"),
            ))
            .map_err(|error| Failure::failed(format!("cannot read the default loadout: {error}")))?
        };
        // Each player brings a seed of its own, as the game's server hands one
        // out, which an officer that draws its hand-out draws from.
        let mut side =
            |name: String, offers: &[OpeningOffer], constructions: &[StaticPlacement]| MatchSide {
                elo_score: None,
                name,
                opening: Opening {
                    choose: None,
                    offers: offers.to_vec(),
                },
                constructions: constructions.to_vec(),
                tech_loadout: loadout.clone(),
                reactor_core: Some(base_core),
                seed: Some(draw.seed()),
            };
        let r#match = Match {
            source: mechcore_document::r#match::Source::Simulator,
            reinforce: options.reinforce,
            max_round,
            result: None,
            has_opening: true,
            game_build: mechcore_document::game_build().to_owned(),
            map_id,
            seed,
            blue: side(
                "blue".to_owned(),
                &dealt.deal.blue,
                &dealt.constructions.blue,
            ),
            red: side("red".to_owned(), &dealt.deal.red, &dealt.constructions.red),
            turns: Vec::new(),
        };
        Ok(Game {
            catalog: Arc::clone(&catalog),
            r#match,
        })
    })
}

fn read_match(path: &Path) -> Result<Match, Failure> {
    let bytes = fs::read(path)
        .map_err(|error| Failure::failed(format!("cannot read {}: {error}", path.display())))?;
    mechcore_document::r#match::read(&bytes)
        .map_err(Failure::refused)?
        .ok_or_else(|| Failure::refused(format!("{} is not a match document", path.display())))
}

fn reopen_match(mut document: Match, round: i32) -> Result<Game, Failure> {
    document.result = None;
    if round == 0 && document.has_opening {
        document.turns.clear();
        document.blue.opening.choose = None;
        document.red.opening.choose = None;
    } else {
        let index = document
            .turns
            .iter()
            .position(|turn| turn.round == round)
            .ok_or_else(|| Failure::refused(format!("this match has no round {round}")))?;
        document.turns.truncate(index + 1);
        document.turns[index].actions = TurnActions::default();
    }
    let catalog = Arc::clone(
        mechcore_document::CatalogRegistry::embedded()
            .map_err(Failure::failed)?
            .get(&document.game_build)
            .map_err(Failure::refused)?,
    );
    let game = Game {
        catalog,
        r#match: document,
    };
    let current_round = game.round();
    if game.over() {
        return Err(Failure::refused(format!(
            "round {current_round} opens with a finished match"
        )));
    }
    Ok(game)
}

fn state_of(state: &State, side: Side) -> &SideState {
    match side {
        Side::Blue => &state.blue,
        Side::Red => &state.red,
    }
}

fn actions_of(actions: &TurnActions, side: Side) -> &[Action] {
    match side {
        Side::Blue => &actions.blue,
        Side::Red => &actions.red,
    }
}

fn actions_of_mut(actions: &mut TurnActions, side: Side) -> &mut Vec<Action> {
    match side {
        Side::Blue => &mut actions.blue,
        Side::Red => &mut actions.red,
    }
}

/// Deterministic PRNG used to draw map IDs and player seeds when creating an arena match.
struct Draw(u64);

impl Draw {
    fn new() -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| {
                u64::try_from(since.as_nanos()).unwrap_or(u64::MAX)
            });
        Self(nanos ^ (u64::from(std::process::id()) << 40))
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    fn one<'a, T>(&mut self, from: &'a [T]) -> &'a T {
        let count = u64::try_from(from.len()).unwrap_or(1).max(1);
        let at = usize::try_from(self.next() % count).unwrap_or(0);
        &from[at]
    }

    fn seed(&mut self) -> i32 {
        i32::try_from(self.next() % u64::from(i32::MAX.unsigned_abs())).unwrap_or(0)
    }
}
