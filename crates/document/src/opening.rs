//! How a match's seed decides the four openings each side is dealt.
//!
//! The opening is the one part of a match that no action records and no
//! snapshot carries: a replay stores the combination taken and not the three
//! refused. It is not lost, though. The deal is drawn from the match's
//! reinforcement stream, which is seeded from the match seed, so the four
//! combinations are a deterministic function of a number the document already
//! holds.
//!
//! Initialization advances the reinforcement stream explicitly; map
//! constructions use a separate stream seeded with the same match seed.

use crate::economy::{Economy, OpeningKind};
use crate::layout::{Position, StaticPlacement};
use crate::r#match::{Action, OpeningOffer, Turn, TurnActions};
use mechcore_modpack::{PackRules, ResolvedIds};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// How many combinations a side is dealt.
///
/// The standard 1v1 opening deals 4 choices per seat, capped by the available
/// advance teams and specialists per player.
pub const CHOOSE_COUNT: usize = 4;

/// `RandAdvance`'s `diffUnitLimit` under this mode's match setting.
///
/// It is a floor rather than a cap: a candidate team is refused unless every
/// price tier it touches can still reach this many different units by the time
/// the deal is over. The build passes `MatchSetting.advanceSameUnitMaximum`
/// (3 for standard versus maps) into this parameter. Despite that field's
/// name, `RandAdvance` compares a minimum count of distinct units per tier.
pub const DIFFERENT_UNIT_FLOOR: i32 = 3;

/// The match's reinforcement random stream.
///
/// `GRRandom` delegates to `RanState`, which is Lua 5.4's generator: xoshiro256\*\*
/// for the values and Lua's own rejection loop for a range. Both are reproduced
/// here rather than approximated, because the replay records the generator's
/// 256-bit state and a near miss would not land on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stream {
    state: [u64; 4],
    draws: u32,
}

impl Stream {
    /// The stream as it stands, which a replay records once per round.
    ///
    /// # Errors
    ///
    /// Refuses the all-zero state, which cannot be reached by this generator.
    pub fn from_state(state: [u64; 4]) -> Result<Self, String> {
        if state == [0; 4] {
            return Err("opening random state must not be all zero".into());
        }
        Ok(Self { state, draws: 0 })
    }

    /// The stream a match seed starts, as `math_randomseed(seed, 0)` builds it.
    ///
    /// Lua fills the state with the seed, a constant, the second seed and zero,
    /// then throws away sixteen values to spread it. Every tracked match seed is
    /// positive, so which way a negative one widens is not covered.
    #[must_use]
    pub fn seeded(seed: i32) -> Self {
        let mut stream = Self {
            state: [i64::from(seed).cast_unsigned(), 0xff, 0, 0],
            draws: 0,
        };
        for _ in 0..16 {
            stream.value();
        }
        stream.draws = 0;
        stream
    }

    /// Where the stream stands, for a caller comparing against a recorded one.
    #[must_use]
    pub const fn state(&self) -> [u64; 4] {
        self.state
    }

    pub(crate) const fn draws(&self) -> u32 {
        self.draws
    }

    /// Steps the stream without reading it.
    pub fn skip(&mut self, values: u32) {
        for _ in 0..values {
            self.value();
        }
    }

    /// `nextrand`: one xoshiro256\*\* value.
    fn value(&mut self) -> u64 {
        self.draws += 1;
        let [zero, one, two, three] = self.state;
        let two = two ^ zero;
        let three = three ^ one;
        let result = one.wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        self.state = [
            zero ^ three,
            one ^ two,
            two ^ (one << 17),
            three.rotate_left(45),
        ];
        result
    }

    /// `math_random(low, up)`: uniform on the inclusive range.
    ///
    /// The mask is folded five times rather than six, so this build's copy is
    /// the 32-bit one. Nothing here draws a range that would notice.
    fn range(&mut self, low: u64, up: u64) -> u64 {
        let mut value = self.value();
        let span = up.wrapping_sub(low);
        if (span + 1) & span == 0 {
            return low.wrapping_add(value & span);
        }
        let mut limit = span;
        for shift in [1, 2, 4, 8, 16] {
            limit |= limit >> shift;
        }
        value &= limit;
        while value > span {
            value = self.value() & limit;
        }
        low.wrapping_add(value)
    }

    /// `ReinforcePool.ServerRand(bottom, top)`: uniform on `bottom..top`.
    pub(crate) fn pick(&mut self, bottom: usize, top: usize) -> usize {
        let low = bottom as u64 + 1;
        let up = top as u64;
        usize::try_from(self.range(low, up)).unwrap_or(bottom) - 1
    }
}

/// The four combinations each side was dealt.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Deal {
    pub blue: Vec<OpeningOffer>,
    pub red: Vec<OpeningOffer>,
}

/// The two pools an opening is dealt from, each sorted as `RandAdvance` sorts.
struct Pools {
    teams: Vec<i32>,
    specialists: Vec<i32>,
    /// Each team's units grouped by what one costs, which is the tier the
    /// different-unit floor counts within.
    tiers: BTreeMap<i32, BTreeMap<i32, BTreeSet<i32>>>,
}

impl Pools {
    fn read(economy: &Economy) -> Result<Self, String> {
        let mut teams = Vec::new();
        let mut specialists = Vec::new();
        let mut tiers = BTreeMap::new();
        for (id, team) in economy.advance_teams() {
            match team.kind {
                OpeningKind::Officer => specialists.push(id),
                OpeningKind::Units => {
                    let mut grouped: BTreeMap<i32, BTreeSet<i32>> = BTreeMap::new();
                    for unit in &team.units {
                        let price = economy.unit(*unit).ok_or_else(|| {
                            format!("advance team {id} fields unit {unit}, which has no price")
                        })?;
                        grouped.entry(price.supply).or_default().insert(*unit);
                    }
                    teams.push(id);
                    tiers.insert(id, grouped);
                }
            }
        }
        teams.sort_unstable();
        specialists.sort_unstable();
        Ok(Self {
            teams,
            specialists,
            tiers,
        })
    }
}

/// The deal the stream is standing at the start of.
///
/// Blue is dealt first and red draws from what is left, which is why no
/// specialist is offered to both sides. The stream is left where the deal ended,
/// so a caller can compare it against the state the next round recorded.
///
/// # Errors
///
/// Returns an error when a pool runs dry or a team fields a unit with no price.
pub fn deal(economy: &Economy, stream: &mut Stream) -> Result<Deal, String> {
    deal_from_pools(&Pools::read(economy)?, stream)
}

fn deal_from_pools(pools: &Pools, stream: &mut Stream) -> Result<Deal, String> {
    let mut teams = pools.teams.clone();
    let mut specialists = pools.specialists.clone();
    let mut sides = Vec::with_capacity(2);
    for _ in 0..2 {
        let offers = rand_advance(pools, stream, &mut teams, &mut specialists)?;
        sides.push(offers);
    }
    let [blue, red]: [Vec<OpeningOffer>; 2] = sides
        .try_into()
        .map_err(|_| "an opening deals two sides".to_string())?;
    Ok(Deal { blue, red })
}

/// Deals the opening combinations offered to one side.
///
/// Both pools are sorted on entry and drawn by a partial Fisher-Yates, so the
/// `i`th pick is the `i`th offer. The team half is refused and redrawn until it
/// passes the different-unit floor, and a refused team leaves the window for the
/// rest of the call rather than only for this pick.
fn rand_advance(
    pools: &Pools,
    stream: &mut Stream,
    teams: &mut Vec<i32>,
    specialists: &mut Vec<i32>,
) -> Result<Vec<OpeningOffer>, String> {
    teams.sort_unstable();
    specialists.sort_unstable();
    let mut held: BTreeMap<i32, BTreeSet<i32>> = BTreeMap::new();
    let mut window = teams.len();
    let mut offers = Vec::with_capacity(CHOOSE_COUNT);
    for taken in 0..CHOOSE_COUNT {
        let mut accepted = None;
        while accepted.is_none() {
            if window <= taken {
                return Err(format!(
                    "the advance team pool ran out with {taken} of {CHOOSE_COUNT} dealt"
                ));
            }
            let at = stream.pick(taken, window);
            let candidate = *teams
                .get(at)
                .ok_or_else(|| format!("advance team pool has no entry {at}"))?;
            if passes(pools, &held, candidate, taken)? {
                teams.swap(taken, at);
                accepted = Some(candidate);
            } else {
                window -= 1;
                teams.swap(at, window);
            }
        }
        let team = accepted.ok_or_else(|| "no advance team was accepted".to_string())?;
        for (tier, units) in tiers_of(pools, team)? {
            held.entry(*tier).or_default().extend(units);
        }
        if specialists.len() <= taken {
            return Err(format!(
                "the specialist pool ran out with {taken} of {CHOOSE_COUNT} dealt"
            ));
        }
        let at = stream.pick(taken, specialists.len());
        specialists.swap(taken, at);
        offers.push(OpeningOffer {
            team,
            specialist: specialists[taken],
        });
    }
    teams.retain(|team| !offers.iter().any(|offer| offer.team == *team));
    specialists.retain(|officer| !offers.iter().any(|offer| offer.specialist == *officer));
    Ok(offers)
}

fn tiers_of(pools: &Pools, team: i32) -> Result<&BTreeMap<i32, BTreeSet<i32>>, String> {
    pools
        .tiers
        .get(&team)
        .ok_or_else(|| format!("advance team {team} is not in the units pool"))
}

/// Whether a candidate team can still be dealt.
///
/// For every price tier the candidate touches, the units already held there,
/// the ones it would add, and one for each pick still to come have to reach the
/// floor. A tier that cannot get there sends the candidate back.
fn passes(
    pools: &Pools,
    held: &BTreeMap<i32, BTreeSet<i32>>,
    candidate: i32,
    taken: usize,
) -> Result<bool, String> {
    // The native instruction is `not eax`, not arithmetic negation:
    // num + !taken is num - taken - 1, excluding the current pick.
    let remaining = i32::try_from(CHOOSE_COUNT - taken - 1).unwrap_or(0);
    for (tier, units) in tiers_of(pools, candidate)? {
        let known = held.get(tier);
        let standing = known.map_or(0, BTreeSet::len);
        let fresh = units
            .iter()
            .filter(|unit| !known.is_some_and(|known| known.contains(*unit)))
            .count();
        let reach = i32::try_from(standing + fresh).unwrap_or(i32::MAX) + remaining;
        if reach < DIFFERENT_UNIT_FLOOR {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The shipped inputs to initialization, loaded from [`PackRules`].
pub(crate) struct Setup {
    officer_groups: BTreeMap<i32, Vec<i32>>,
    unit_round_pools: Vec<i32>,
    maps: BTreeMap<i32, MapSetup>,
    constructions: BTreeMap<i32, Vec<Construction>>,
}

struct MapSetup {
    groups: Vec<i32>,
    centers: [Position; 2],
    reactor_cores: Vec<i32>,
    max_round: i32,
}

struct Construction {
    unit: i32,
    position: Position,
}

impl Setup {
    #[allow(
        clippy::too_many_lines,
        reason = "resolves all opening tables from pack rules in one constructor"
    )]
    pub(crate) fn from_pack_rules(rules: &PackRules, ids: &ResolvedIds) -> Result<Self, String> {
        let (_, mode) = rules
            .single_mode()?
            .ok_or_else(|| "pack rules define no game mode".to_owned())?;
        let opening = &mode.opening;

        let mut officer_groups = BTreeMap::new();
        for (group_slug, members) in &opening.specialist_groups {
            let &group_id = ids.specialist_groups.get(group_slug).ok_or_else(|| {
                format!("missing resolved id for specialist group {group_slug:?}")
            })?;
            let member_ids = members
                .iter()
                .map(|m| {
                    ids.specialists.get(m).copied().ok_or_else(|| {
                        format!("specialist group {group_slug} references unknown specialist {m:?}")
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            officer_groups.insert(group_id, member_ids);
        }

        // Derive the ordered pool ID list from `reinforcements.pools` sorted by
        // resolved pool ID (matches native ascending pool-ID selection order).
        let mut unit_round_pools: Vec<i32> =
            mode.reinforcements
                .pools
                .keys()
                .map(|pool_slug| {
                    ids.unit_round_pools.get(pool_slug).copied().ok_or_else(|| {
                        format!("missing resolved id for unit_round_pool {pool_slug:?}")
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
        unit_round_pools.sort_unstable();

        let defaults = &opening.scenario_defaults;
        let mut maps = BTreeMap::new();
        for (scenario_slug, scenario) in &opening.scenarios {
            let &map_id = ids
                .scenarios
                .get(scenario_slug)
                .ok_or_else(|| format!("missing resolved id for scenario {scenario_slug:?}"))?;
            let structure_groups = scenario
                .structure_groups
                .as_deref()
                .unwrap_or(defaults.structure_groups.as_slice());
            let groups = structure_groups
                .iter()
                .map(|g| {
                    ids.structure_groups.get(g).copied().ok_or_else(|| {
                        format!("scenario {scenario_slug} references unknown structure group {g:?}")
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            let centers = scenario.centers.or(defaults.centers).ok_or_else(|| {
                format!("scenario {scenario_slug:?} is missing `centers` (and no scenario_defaults.centers)")
            })?;
            let core_hp = scenario
                .core_hp
                .as_deref()
                .unwrap_or(defaults.core_hp.as_slice());
            if core_hp.is_empty() {
                return Err(format!(
                    "scenario {scenario_slug:?} is missing `core_hp` (and no scenario_defaults.core_hp)"
                ));
            }
            let max_round = scenario.max_round.or(defaults.max_round).ok_or_else(|| {
                format!("scenario {scenario_slug:?} is missing `max_round` (and no scenario_defaults.max_round)")
            })?;
            maps.insert(
                map_id,
                MapSetup {
                    groups,
                    centers,
                    reactor_cores: core_hp.to_vec(),
                    max_round,
                },
            );
        }

        let mut constructions = BTreeMap::new();
        for (group_slug, list) in &opening.opening_structures {
            let &group_id = ids
                .structure_groups
                .get(group_slug)
                .ok_or_else(|| format!("missing resolved id for structure group {group_slug:?}"))?;
            let entries = list
                .iter()
                .map(|c| -> Result<Construction, String> {
                    let &unit = ids.fortifications.get(&c.structure).ok_or_else(|| {
                        format!(
                            "opening structure group {group_slug} references unknown fortification {:?}",
                            c.structure
                        )
                    })?;
                    Ok(Construction {
                        unit,
                        position: c.position,
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            constructions.insert(group_id, entries);
        }

        Ok(Self {
            officer_groups,
            unit_round_pools,
            maps,
            constructions,
        })
    }

    fn initialize(&self, seed: i32) -> Initialization {
        let mut stream = Stream::seeded(seed);
        let mut officers = BTreeMap::new();
        // RandomTypeGroup sorts positive type IDs, then each group's members.
        // A singleton is retained without calling ServerRand.
        for (&kind, members) in &self.officer_groups {
            let at = if members.len() == 1 {
                0
            } else {
                stream.pick(0, members.len())
            };
            officers.insert(kind, members[at]);
        }
        let officer_draws = stream.draws;
        let unit_round_pool = self.unit_round_pools[stream.pick(0, self.unit_round_pools.len())];
        Initialization {
            stream,
            officers,
            officer_draws,
            unit_round_pool,
        }
    }
}

/// The reinforcement stream after pool setup and before the opening deal.
/// Raw draw counts exclude seeding's sixteen warm-up values and include retries.
#[derive(Debug, Serialize)]
pub struct Initialization {
    #[serde(skip)]
    pub stream: Stream,
    pub officers: BTreeMap<i32, i32>,
    pub officer_draws: u32,
    pub unit_round_pool: i32,
}

/// Advances the stream through officer selection and unit reinforcement setup.
///
/// # Errors
/// Returns an error if the embedded initialization inputs cannot be read.
pub fn initialize(seed: i32) -> Result<Initialization, String> {
    crate::CompiledCatalog::try_with_current(|catalog| Ok(catalog.opening.initialize(seed)))
}

/// Both initial construction lists in the match document's side-local frame.
#[derive(Debug, Serialize)]
pub struct Constructions {
    pub blue: Vec<StaticPlacement>,
    pub red: Vec<StaticPlacement>,
}

/// A seed-only prediction plus the exact stream boundaries for auditing it.
#[derive(Debug, Serialize)]
pub struct Prediction {
    pub map_id: i32,
    pub seed: i32,
    pub initialization: Initialization,
    pub opening_offset: u32,
    pub opening_state: [u64; 4],
    pub after_opening_offset: u32,
    pub after_opening_state: [u64; 4],
    pub deal: Deal,
    pub construction_group: i32,
    pub reversed: [bool; 2],
    pub construction_draws: u32,
    pub constructions: Constructions,
}

impl Setup {
    pub(crate) fn map_ids(&self) -> Vec<i32> {
        self.maps.keys().copied().collect()
    }

    pub(crate) fn reactor_core_for(&self, map_id: i32, seat: usize) -> Result<i32, String> {
        let cores = &self
            .maps
            .get(&map_id)
            .ok_or_else(|| format!("map {map_id} has no supported opening initialization"))?
            .reactor_cores;
        let at = if cores.len() < 2 { 0 } else { seat };
        cores
            .get(at)
            .copied()
            .ok_or_else(|| format!("map {map_id} states no reactor core for seat {seat}"))
    }

    pub(crate) fn max_round_for(&self, map_id: i32) -> Result<i32, String> {
        self.maps
            .get(&map_id)
            .map(|map| map.max_round)
            .ok_or_else(|| format!("map {map_id} has no supported opening initialization"))
    }
}

/// The maps this build has an opening initialization for, in ID order.
///
/// A match dealt on any of them is one [`predict`] can deal, so this is what a
/// caller that was given no map draws from.
///
/// # Errors
/// Returns an error when the embedded initialization cannot be read.
pub fn maps() -> Result<Vec<i32>, String> {
    crate::CompiledCatalog::try_with_current(|catalog| Ok(catalog.opening.map_ids()))
}

/// The reactor core a seat starts a match on `map_id` with, before its
/// opening moves it.
///
/// Reads the map's `reactor_cores` by seat and falls back to the first entry
/// when the list holds fewer than two. `seat` is 0 for blue and 1 for red.
///
/// # Errors
/// Refuses a map without a supported opening, or a seat the list cannot name.
pub fn reactor_core(map_id: i32, seat: usize) -> Result<i32, String> {
    crate::CompiledCatalog::try_with_current(|catalog| {
        let cores = &catalog
            .opening
            .maps
            .get(&map_id)
            .ok_or_else(|| format!("map {map_id} has no supported opening initialization"))?
            .reactor_cores;
        let at = if cores.len() < 2 { 0 } else { seat };
        cores
            .get(at)
            .copied()
            .ok_or_else(|| format!("map {map_id} states no reactor core for seat {seat}"))
    })
}

/// The round limit of the map's `MatchSetting` preset.
///
/// # Errors
/// Refuses a map without a supported initialization preset.
pub fn max_round(map_id: i32) -> Result<i32, String> {
    crate::CompiledCatalog::try_with_current(|catalog| {
        catalog
            .opening
            .maps
            .get(&map_id)
            .map(|map| map.max_round)
            .ok_or_else(|| format!("map {map_id} has no supported opening initialization"))
    })
}

/// Predicts standard 1v1 offers and initial defensive constructions from a seed.
/// Player choices are inputs to play, so this predicts their options only.
///
/// # Errors
/// Refuses unsupported maps or negative seeds, unreadable configuration, and
/// pools that cannot deal a complete opening.
pub fn predict(economy: &Economy, seed: i32, map_id: i32) -> Result<Prediction, String> {
    if seed < 0 {
        return Err("negative match seeds are outside the verified opening scope".into());
    }
    crate::CompiledCatalog::try_with_current(|catalog| {
        let setup = &catalog.opening;
        let map = setup
            .maps
            .get(&map_id)
            .ok_or_else(|| format!("map {map_id} has no supported opening initialization"))?;
        let initialization = setup.initialize(seed);
        let mut stream = initialization.stream;
        let opening_offset = stream.draws;
        let opening_state = stream.state();
        let deal = deal(economy, &mut stream)?;
        // MapSystem copies GRRandom.seed; it does not draw from Match.random.
        let mut map_stream = Stream::seeded(seed);
        let construction_group = map.groups[map_stream.pick(0, map.groups.len())];
        // GRRandom.NextBool is Next(1000) < 500, including range rejection.
        let reversed = [
            map_stream.pick(0, 1000) < 500,
            map_stream.pick(0, 1000) < 500,
        ];
        let group = setup
            .constructions
            .get(&construction_group)
            .ok_or_else(|| format!("construction group {construction_group} is missing"))?;
        let build_side = |side: usize| -> Result<Vec<StaticPlacement>, String> {
            group
                .iter()
                .enumerate()
                .map(|(index, unit)| {
                    let (type_name, _) = catalog
                        .construction_type_from_id(unit.unit)
                        .ok_or_else(|| format!("unknown construction {}", unit.unit))?;
                    Ok(StaticPlacement {
                        type_name: type_name.into(),
                        index: i32::try_from(index).map_err(|error| error.to_string())?,
                        position: Position {
                            x: map.centers[side].x
                                + if reversed[side] {
                                    -unit.position.x
                                } else {
                                    unit.position.x
                                },
                            y: map.centers[side].y + unit.position.y,
                        },
                    })
                })
                .collect()
        };
        Ok(Prediction {
            map_id,
            seed,
            initialization,
            opening_offset,
            opening_state,
            after_opening_offset: stream.draws,
            after_opening_state: stream.state(),
            deal,
            construction_group,
            reversed,
            construction_draws: map_stream.draws,
            constructions: Constructions {
                blue: build_side(0)?,
                red: build_side(1)?,
            },
        })
    })
}

/// What a match document says about its two openings and its rounds.
///
/// States and decisions use the complete document types. A seed check may
/// read only part of them, but malformed payloads must never pass unnoticed.
#[derive(Debug)]
pub struct Stated {
    pub has_opening: bool,
    pub build: String,
    pub source: crate::r#match::Source,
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
    pub result: Option<crate::r#match::MatchResult>,
}

#[derive(Debug)]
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

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StatedHeaderSide {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    elo_score: Option<i32>,
    #[serde(with = "crate::names::loadout")]
    tech_loadout: BTreeMap<i32, Vec<i32>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OpeningState {
    #[serde(default, with = "crate::names::card::many_opt")]
    reinforce_pool: Option<Vec<i32>>,
    blue: OpeningStateSide,
    red: OpeningStateSide,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OpeningStateSide {
    reactor_core: i32,
    #[serde(default)]
    seed: Option<i32>,
    offers: Vec<OpeningOffer>,
    constructions: Vec<StaticPlacement>,
}

/// The opening decision one side states in round zero.
#[derive(Debug, Default)]
pub struct StatedOpening {
    /// The zero-based `index` the decision names.
    pub choose: i32,
    /// The team and specialist the decision says that offer holds.
    pub taken: OpeningOffer,
}

impl StatedSide {
    /// Checks the complete deal after verification validates its choice.
    fn agrees(&self, dealt: &[OpeningOffer]) -> bool {
        self.offers == dealt
    }
}

fn default_reinforce() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StatedHeader {
    #[allow(dead_code)]
    kind: String,
    /// A match that states no build is this binary's, as a layout is.
    #[serde(default = "crate::economy::this_build")]
    build: String,
    source: crate::r#match::Source,
    #[serde(default = "default_reinforce")]
    reinforce: bool,
    #[serde(default)]
    max_round: Option<i32>,
    map_id: i32,
    seed: i32,
    blue: StatedHeaderSide,
    red: StatedHeaderSide,
}

impl StatedOpening {
    /// Reads one side's round-zero decisions, which are its opening or, while
    /// the side has not taken one, nothing.
    fn opening(choices: &[Action], side: &str) -> Result<Option<StatedOpening>, String> {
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

/// Reads the openings and rounds out of a match stream, or nothing when the
/// file is not one.
///
/// # Errors
///
/// Returns an error when the document names itself a match and then breaks
/// the stream's grammar, states a build other than the active pack's build, or has a
/// malformed state field or action operand.
pub fn stated(bytes: &[u8]) -> Result<Option<Stated>, String> {
    let Some(stream) = crate::r#match::segments(bytes)? else {
        return Ok(None);
    };
    stated_from_segments(stream).map(Some)
}

pub(crate) fn stated_from_segments(stream: crate::r#match::Segments) -> Result<Stated, String> {
    let stated_build = stream
        .header
        .get("build")
        .and_then(yaml_serde::Value::as_str);
    crate::economy::require_current_build(stated_build)?;
    let header: StatedHeader = yaml_serde::from_value(stream.header)
        .map_err(|error| format!("match header is not readable: {error}"))?;
    let max_round = stated_header_max_round(&header)?;
    let has_opening = stream.opening_state.is_some();
    if !has_opening && stream.rounds.is_empty() {
        return Err("match states no round 0 opening state or captured state".into());
    }
    let opening_state: Option<OpeningState> = stream
        .opening_state
        .map(|value| crate::r#match::payload(value).map_err(|error| error.to_string()))
        .transpose()
        .map_err(|error| format!("round 0 state segment is not readable: {error}"))?;
    if let Some(members) = opening_state
        .as_ref()
        .and_then(|state| state.reinforce_pool.as_deref())
    {
        if !header.reinforce {
            return Err("round 0 states reinforce_pool while reinforcements are disabled".into());
        }
        let delta = crate::reinforcement::compact_pool(header.seed, members)
            .map_err(|error| format!("round 0: {error}"))?;
        if !delta.is_empty() {
            return Err(
                "round 0 reinforce_pool disagrees with the match seed's initial pool".into(),
            );
        }
    }
    let opening: TurnActions = stream
        .opening
        .map(crate::r#match::payload)
        .transpose()
        .map_err(|error| format!("round 0 action segment is not readable: {error}"))?
        .unwrap_or_default();
    let (blue_open, red_open) = match opening_state {
        Some(state) => (Some(state.blue), Some(state.red)),
        None => (None, None),
    };
    let blue = stated_side(header.blue, blue_open, &opening.blue, "blue")?;
    let red = stated_side(header.red, red_open, &opening.red, "red")?;
    let ends_on_actions = stream
        .rounds
        .last()
        .is_some_and(|round| round.actions.is_some());
    let turns = stated_turns(stream.rounds, header.seed, header.reinforce)?;
    let stated = Stated {
        has_opening,
        build: header.build,
        source: header.source,
        reinforce: header.reinforce,
        max_round,
        map_id: header.map_id,
        seed: header.seed,
        blue,
        red,
        turns,
        opening,
        ends_on_actions,
        result: stream.result,
    };
    validate_rules(&stated)?;
    Ok(stated)
}

fn stated_header_max_round(header: &StatedHeader) -> Result<i32, String> {
    let resolved_max = match header.max_round {
        Some(value) => value,
        None => max_round(header.map_id)?,
    };
    if resolved_max < 1 {
        return Err(format!("match max_round must be >= 1, not {resolved_max}"));
    }
    Ok(resolved_max)
}

fn stated_side(
    header: StatedHeaderSide,
    open: Option<OpeningStateSide>,
    actions: &[crate::r#match::Action],
    seat: &str,
) -> Result<StatedSide, String> {
    let (reactor_core, seed, offers, constructions) = match open {
        Some(open) => {
            if open.reactor_core <= 0 {
                return Err(format!(
                    "{seat} round 0 reactor_core must be > 0, not {}",
                    open.reactor_core
                ));
            }
            (
                Some(open.reactor_core),
                open.seed,
                open.offers,
                open.constructions,
            )
        }
        None => (None, None, Vec::new(), Vec::new()),
    };
    Ok(StatedSide {
        name: header.name,
        elo_score: header.elo_score,
        opening: StatedOpening::opening(actions, seat)?,
        reactor_core,
        seed,
        offers,
        constructions,
        tech_loadout: header.tech_loadout,
    })
}

fn stated_turns(
    rounds: Vec<crate::r#match::RoundSegments>,
    seed: i32,
    reinforce: bool,
) -> Result<Vec<Turn>, String> {
    rounds
        .into_iter()
        .map(|round| {
            let mut state: crate::r#match::State =
                crate::r#match::read_round_state(round.state, seed, reinforce).map_err(
                    |error| format!("round {} state is not readable: {error}", round.round),
                )?;
            state
                .check_reinforcement(true)
                .map_err(|error| format!("round {}: {error}", round.round))?;
            state
                .check_towers(true)
                .map_err(|error| format!("round {}: {error}", round.round))?;
            // A state segment is the position a round opens with, so its
            // unanswered reinforcement choice and allowances come from the opening.
            state.open_reinforcement();
            crate::transition::open_allowances(&mut state.blue);
            crate::transition::open_allowances(&mut state.red);
            let actions = match round.actions {
                Some(actions) => crate::r#match::payload(actions).map_err(|error| {
                    format!("round {} actions are not readable: {error}", round.round)
                })?,
                None => TurnActions::default(),
            };
            Ok(Turn {
                round: round.round,
                state,
                actions,
            })
        })
        .collect()
}

fn validate_rules(stated: &Stated) -> Result<(), String> {
    crate::CompiledCatalog::try_with_current(|catalog| {
        let economy = &catalog.economy;
        for (index, turn) in stated.turns.iter().enumerate() {
            if !stated.reinforce
                && (turn.state.reinforce_offers.is_some() || !turn.state.reinforce_pool.is_empty())
            {
                return Err(format!(
                    "round {} states reinforcements while they are disabled",
                    turn.round
                ));
            }
            let conceded = turn.actions.blue.contains(&Action::Concede)
                || turn.actions.red.contains(&Action::Concede);
            // The live writer can end on an empty action segment for the round
            // still being played. Its decisions and commits are private.
            let finished = index + 1 < stated.turns.len()
                || !turn.actions.blue.is_empty()
                || !turn.actions.red.is_empty()
                || stated
                    .result
                    .as_ref()
                    .is_some_and(|result| result.round == turn.round);
            for (name, side, opened, actions) in [
                ("blue", &stated.blue, &turn.state.blue, &turn.actions.blue),
                ("red", &stated.red, &turn.state.red, &turn.actions.red),
            ] {
                let mut techs = opened.techs.clone();
                for tech in &techs {
                    validate_technology(economy, &side.tech_loadout, *tech, &techs)?;
                }
                let invalid = |error| format!("round {} {name}: {error}", turn.round);
                let mut choice = opened.reinforce_choice;
                for action in actions {
                    choice = crate::transition::reinforcement_after(
                        choice,
                        action,
                        turn.state.reinforce_offers.as_ref(),
                    )
                    .map_err(invalid)?;
                    if let Action::UpgradeTechnology { tech, .. } = action {
                        techs.push(*tech);
                        validate_technology(economy, &side.tech_loadout, *tech, &techs)?;
                    }
                }
                if finished {
                    crate::transition::check_reinforcement_finished(choice, conceded)
                        .map_err(invalid)?;
                }
            }
        }
        Ok(())
    })
}

fn validate_technology(
    economy: &Economy,
    loadout: &BTreeMap<i32, Vec<i32>>,
    tech: i32,
    held: &[i32],
) -> Result<(), String> {
    let unit = economy
        .technology_owner(tech)
        .ok_or("unknown research technology")?;
    if !loadout.get(&unit).is_some_and(|row| row.contains(&tech)) {
        return Err(format!("technology {tech} is outside its unit loadout"));
    }
    if held
        .iter()
        .filter(|id| economy.technology_owner(**id) == Some(unit))
        .count()
        > crate::r#match::research_limit(unit)
    {
        return Err(format!("unit {unit} exceeds its technology research limit"));
    }
    Ok(())
}

/// Checks both offer arrays and construction lists against their seed and map.
/// The chosen index must be in range; a seed cannot determine a player's choice.
///
/// # Errors
/// Returns an error for a mismatched deal, layout, invalid choice or unsupported
/// initialization scope.
pub fn verify(economy: &Economy, stated: &Stated) -> Result<Prediction, String> {
    let found = predict(economy, stated.seed, stated.map_id)?;
    if !stated.has_opening {
        return Ok(found);
    }
    for (name, side, offers, constructions) in [
        (
            "blue",
            &stated.blue,
            &found.deal.blue,
            &found.constructions.blue,
        ),
        (
            "red",
            &stated.red,
            &found.deal.red,
            &found.constructions.red,
        ),
    ] {
        if side.offers.len() != CHOOSE_COUNT {
            return Err(format!("{name} opening requires {CHOOSE_COUNT} offers"));
        }
        // A match in progress may have one opening and not the other, and a
        // side that has taken none has nothing here to disagree with. What
        // the seed deals it is checked below all the same.
        if let Some(opening) = &side.opening {
            let Some(offered) = usize::try_from(opening.choose)
                .ok()
                .filter(|at| *at < CHOOSE_COUNT)
                .map(|at| side.offers[at])
            else {
                return Err(format!(
                    "{name} opening offer {} is outside 0..{CHOOSE_COUNT}",
                    opening.choose
                ));
            };
            if opening.taken != offered {
                return Err(format!(
                    "{name} opening offer {} holds team {} and specialist {}, \
                     and the decision names {:?}",
                    opening.choose, offered.team, offered.specialist, opening.taken
                ));
            }
        }
        if !side.agrees(offers) {
            return Err(format!(
                "seed {} does not deal the stated {name} opening",
                stated.seed
            ));
        }
        if side.constructions != *constructions {
            return Err(format!(
                "seed {} does not produce the stated {name} constructions on map {}",
                stated.seed, stated.map_id
            ));
        }
    }
    Ok(found)
}

#[cfg(test)]
mod stream_tests {
    use super::Stream;

    #[test]
    fn an_all_zero_state_is_refused() {
        assert!(Stream::from_state([0; 4]).is_err());
        let seeded = Stream::seeded(1);
        assert_eq!(Stream::from_state(seeded.state()).unwrap(), seeded);
    }

    /// The stream is the one thing here with no tolerance at all.
    #[test]
    fn the_stream_is_lua_54_seeded_the_way_lua_seeds_it() {
        let mut stream = Stream::seeded(1);
        // Lua 5.4 `math.randomseed(1, 0)` xoshiro256** state after 16 warm-up draws.
        assert_eq!(
            stream.state(),
            [
                0xc2a9_7c4e_b6c8_bd1e,
                0xc8a8_9186_f9b9_5c3f,
                0x9926_46ac_d103_1a35,
                0x6bff_63fd_ae17_18d7,
            ]
        );
        let draw = stream.value();
        assert_eq!(draw, 0xd0ca_5cf2_ca9b_8d9d);
        assert_eq!(
            stream.state(),
            [
                0x61fe_8e35_e166_f9f6,
                0x9327_ab64_9e72_fb14,
                0x7882_c990_dfb5_a72b,
                0xc89d_146a_fe4f_6af5,
            ]
        );
        let mut again = Stream::seeded(1);
        again.skip(1);
        assert_eq!(stream.state(), again.state());
        assert_ne!(Stream::seeded(1).state(), Stream::seeded(2).state());
    }
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    use super::{Stream, deal, stated};

    /// Nothing but a match takes this path.
    #[test]
    fn a_layout_is_not_a_match() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        assert!(stated(b"kind: layout\nround: 1\n").unwrap().is_none());
        assert!(stated(b"not a document at all").unwrap().is_none());
    }

    /// Dealing twice from one position gives one answer.
    #[test]
    fn a_deal_is_a_function_of_the_position_it_starts_from() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let mut one = Stream::seeded(31_103_914);
        one.skip(29);
        let mut two = Stream::seeded(31_103_914);
        two.skip(29);
        assert_eq!(
            deal(economy, &mut one).unwrap(),
            deal(economy, &mut two).unwrap()
        );
        assert_eq!(one.state(), two.state());
    }
}
