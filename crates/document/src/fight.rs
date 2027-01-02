//! A fight keeps the starting layout beside an independent root `outcome`.
//!
//! `docs/spec/document/fight.md` defines the separated layout sides (`blue`,
//! `red`), the root `outcome`, optional assertions (`asserts`), and optional
//! trajectory pins (`ticks`, `hash`). [`project`] extracts the pure layout;
//! [`parse_yaml`] validates that layout, the outcome invariants, and trajectory.

use crate::compile::compile_layout;
use crate::layout::{BattleSkillEntry, Layout, Side, Standing, Team, resolve_blue_red_sides};
use mechcore_modpack::ContraptionKind;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const FIGHT_KIND: &str = "fight";

/// A fight document: the layout it starts from (`map`, `sides`,
/// `structure_levels`), what the fight decided (`outcome`), optional SQL
/// assertions, and optional trajectory hash.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(try_from = "WrittenFight", into = "WrittenFight")]
pub struct Fight {
    pub kind: FightKind,
    /// The build whose tables this document is written against, which a
    /// document stating nothing inherits from the binary that reads it.
    pub game_build: String,
    /// Physical map slug in `rules/maps/` (defaults to the active pack's
    /// default physical map when omitted).
    pub map: Option<String>,
    /// The match seed the fight was fought with: a result is one seed's.
    pub seed: i32,
    pub round: i32,
    /// Who fought it, and so what it may be checked against.
    pub source: Source,
    /// Per-slot combat sides keyed by map slot slug.
    pub sides: BTreeMap<String, Side>,
    /// Non-zero map tower strengthen levels keyed by unique structure instance ID.
    pub structure_levels: BTreeMap<String, i32>,
    /// What the fight decided for both sides.
    pub outcome: FightOutcome,
    /// What the fixture claims about how the fight went, each a query of its
    /// recording and the rows the game's recording answered.
    pub asserts: Vec<Assert>,
    /// The fight's ticks and trajectory hash, which a document states
    /// together or not at all.
    pub trajectory: Option<Trajectory>,
}

impl Fight {
    /// Extracts the standard 1v1 `((blue_slot, blue), (red_slot, red))` pair.
    ///
    /// # Errors
    ///
    /// Fails closed if `sides` does not contain one `blue` side and one `red` side.
    pub fn blue_red_slots(&self) -> Result<crate::layout::SidePair<'_>, String> {
        resolve_blue_red_sides(&self.sides)
    }

    /// Returns the sole `blue` side of a standard 1v1 fight.
    ///
    /// # Errors
    ///
    /// Fails closed if `sides` does not contain one `blue` side and one `red` side.
    pub fn blue(&self) -> Result<&Side, String> {
        Ok(self.blue_red_slots()?.0.1)
    }

    /// Returns the sole `red` side of a standard 1v1 fight.
    ///
    /// # Errors
    ///
    /// Fails closed if `sides` does not contain one `blue` side and one `red` side.
    pub fn red(&self) -> Result<&Side, String> {
        Ok(self.blue_red_slots()?.1.1)
    }

    /// Returns a mutable reference to the sole side assigned to `team`.
    #[must_use]
    pub fn side_for_team_mut(&mut self, team: Team) -> Option<(&str, &mut Side)> {
        if self.sides.values().filter(|s| s.team == team).count() != 1 {
            return None;
        }
        self.sides
            .iter_mut()
            .find(|(_, side)| side.team == team)
            .map(|(slot, side)| (slot.as_str(), side))
    }

    /// Returns a mutable reference to the sole `blue` side of a 1v1 fight.
    ///
    /// # Errors
    ///
    /// Fails closed if `sides` does not contain exactly one `blue` side.
    pub fn blue_mut(&mut self) -> Result<&mut Side, String> {
        self.side_for_team_mut(Team::Blue)
            .map(|(_, side)| side)
            .ok_or_else(|| "fight does not contain a unique blue side".to_owned())
    }

    /// Returns a mutable reference to the sole `red` side of a 1v1 fight.
    ///
    /// # Errors
    ///
    /// Fails closed if `sides` does not contain exactly one `red` side.
    pub fn red_mut(&mut self) -> Result<&mut Side, String> {
        self.side_for_team_mut(Team::Red)
            .map(|(_, side)| side)
            .ok_or_else(|| "fight does not contain a unique red side".to_owned())
    }
}

/// Complete outcome for both sides of a fight.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FightOutcome {
    pub blue: OutcomeSide,
    pub red: OutcomeSide,
}

/// Outcome of one side in a fight, keyed cleanly back to the layout entries.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(try_from = "RawOutcomeSide")]
pub struct OutcomeSide {
    /// Core damage taken by this side's reactor core (`>= 0`).
    pub core_damage: i32,
    /// Total attributed score dealt to opposing core (`>= 0`, equal to opponent `core_damage`).
    pub score: Option<i32>,
    /// Portion of `score` contributed by dynamic spawned/split units (`>= 0`).
    pub dynamic_score: Option<i32>,
    /// Portion of `score` contributed by enemy mind-controlled units surviving on this side (`>= 0`).
    pub turned_score: Option<i32>,
    /// Post-fight outcomes for units (sparse `exp != before` in compact, dense in expanded).
    pub units: Vec<UnitOutcome>,
    /// Dense post-fight outcomes for airdrop summon battle skills (expanded only).
    pub summons: Vec<SummonOutcome>,
    /// Fixed 2-element post-fight state for `[energy_tower, research_center]` (expanded only).
    pub towers: Vec<TowerOutcome>,
    /// Dense post-fight outcomes for layout constructions (expanded only).
    pub constructions: Vec<ConstructionOutcome>,
    /// Shield retention/stat entries (both contraption shields and shield airdrops).
    pub shields: Vec<ShieldOutcome>,
    /// Interceptor retention/stat entries (by contraption `index`).
    pub interceptors: Vec<InterceptorOutcome>,
    /// Missile retention/stat entries (by contraption `index`).
    pub missiles: Vec<MissileOutcome>,
    /// Post-fight oil area retention/clipping for this round's released `sticky_oil_bomb`.
    pub oils: Vec<OilOutcome>,
}

impl OutcomeSide {
    /// Returns whether this side carries expanded outcome fields.
    #[must_use]
    pub fn is_expanded(&self) -> bool {
        self.score.is_some()
            || self.dynamic_score.is_some()
            || self.turned_score.is_some()
            || !self.summons.is_empty()
            || !self.towers.is_empty()
            || !self.constructions.is_empty()
            || self.units.iter().any(|u| u.stats.is_some())
            || self.shields.iter().any(|s| s.stats.is_some())
            || self.interceptors.iter().any(|i| i.stats.is_some())
            || self.missiles.iter().any(|m| m.stats.is_some())
    }

    fn strip_to_compact(&mut self) {
        self.score = None;
        self.dynamic_score = None;
        self.turned_score = None;
        self.summons.clear();
        self.towers.clear();
        self.constructions.clear();
        for unit in &mut self.units {
            unit.stats = None;
        }
        for shield in &mut self.shields {
            shield.stats = None;
        }
        for interceptor in &mut self.interceptors {
            interceptor.stats = None;
        }
        for missile in &mut self.missiles {
            missile.stats = None;
        }
    }
}

impl FightOutcome {
    /// Returns whether either side of the outcome carries expanded fields.
    #[must_use]
    pub fn is_expanded(&self) -> bool {
        self.blue.is_expanded() || self.red.is_expanded()
    }
}

/// Expanded battle statistics for one deployed unit formation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnitOutcomeStats {
    pub alive: u32,
    pub alive_reborn: u32,
    pub alive_turned: u32,
    pub score: i32,
    pub turned_score: i32,
    pub hp: i32,
    pub max_hp: i32,
    pub damage: i32,
    pub damage_real: i32,
    pub damage_taken: i32,
    pub kills: i32,
    pub death_ticks: Vec<u32>,
    pub rebirth_death_ticks: Vec<u32>,
    pub reborn_death_ticks: Vec<u32>,
}

/// Post-fight outcome for one unit placement.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(try_from = "RawUnitOutcome")]
pub struct UnitOutcome {
    pub index: i32,
    pub exp: i32,
    pub stats: Option<UnitOutcomeStats>,
}

/// Post-fight expanded outcome for one airdrop summon battle skill.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SummonOutcome {
    pub ordinal: usize,
    pub spawned: u32,
    pub alive: u32,
    pub alive_reborn: u32,
    pub alive_turned: u32,
    pub score: i32,
    pub turned_score: i32,
    pub hp: i32,
    pub max_hp: i32,
    pub damage: i32,
    pub damage_real: i32,
    pub damage_taken: i32,
    pub kills: i32,
    pub death_ticks: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rebirth_death_ticks: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reborn_death_ticks: Vec<u32>,
}

/// Canonical fixed side tower identifier in `OutcomeSide::towers`.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum TowerName {
    EnergyTower,
    ResearchCenter,
}

/// Post-fight state for one side tower.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TowerOutcome {
    pub name: TowerName,
    pub alive: bool,
    pub hp: i32,
    pub max_hp: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destroyed_tick: Option<u32>,
}

/// Post-fight expanded outcome for one deployed construction.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ConstructionOutcome {
    pub index: i32,
    pub alive_segments: u32,
    pub hp: i32,
    pub max_hp: i32,
    pub destroyed_ticks: Vec<u32>,
    pub damage: i32,
    pub damage_real: i32,
    pub damage_taken: i32,
    pub kills: i32,
}

/// Origin of a battlefield shield referenced in `shields`.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum ShieldSource {
    Contraption,
    BattleSkill,
}

/// Expanded energy and destruction timing for a battlefield shield.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShieldOutcomeStats {
    pub energy: i32,
    pub max_energy: i32,
    pub destroyed_tick: Option<u32>,
}

/// Retention result for one shield contraption or `shield_airdrop` skill.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(try_from = "RawShieldOutcome")]
pub struct ShieldOutcome {
    pub source: ShieldSource,
    pub index: Option<i32>,
    pub ordinal: Option<usize>,
    pub retained: bool,
    pub stats: Option<ShieldOutcomeStats>,
}

/// Expanded health and destruction timing for an interceptor contraption.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InterceptorOutcomeStats {
    pub hp: i32,
    pub max_hp: i32,
    pub destroyed_tick: Option<u32>,
}

/// Retention result for one `interceptor` contraption.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(try_from = "RawInterceptorOutcome")]
pub struct InterceptorOutcome {
    pub index: i32,
    pub retained: bool,
    pub stats: Option<InterceptorOutcomeStats>,
}

/// Lifecycle state of a sentry `missile` contraption.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MissileStatus {
    Untriggered,
    Hit,
    Intercepted,
    Absorbed,
    InFlight,
}

/// Opponent entity locked on when a sentry `missile` fired.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(try_from = "RawMissileTarget", into = "RawMissileTarget")]
pub enum MissileTarget {
    Unit(i32),
    Summon(usize),
    Construction(i32),
    Interceptor(i32),
    Dynamic(String),
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawMissileTarget {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unit: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    summon: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    construction: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    interceptor: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dynamic: Option<String>,
}

impl TryFrom<RawMissileTarget> for MissileTarget {
    type Error = String;

    fn try_from(raw: RawMissileTarget) -> Result<Self, String> {
        let count = usize::from(raw.unit.is_some())
            + usize::from(raw.summon.is_some())
            + usize::from(raw.construction.is_some())
            + usize::from(raw.interceptor.is_some())
            + usize::from(raw.dynamic.is_some());
        if count != 1 {
            return Err("missile target must specify exactly one of unit, summon, construction, interceptor, or dynamic".into());
        }
        if let Some(id) = raw.unit {
            Ok(Self::Unit(id))
        } else if let Some(ord) = raw.summon {
            Ok(Self::Summon(ord))
        } else if let Some(id) = raw.construction {
            Ok(Self::Construction(id))
        } else if let Some(id) = raw.interceptor {
            Ok(Self::Interceptor(id))
        } else if let Some(name) = raw.dynamic {
            Ok(Self::Dynamic(name))
        } else {
            unreachable!()
        }
    }
}

impl From<MissileTarget> for RawMissileTarget {
    fn from(target: MissileTarget) -> Self {
        match target {
            MissileTarget::Unit(id) => Self {
                unit: Some(id),
                ..Self::default()
            },
            MissileTarget::Summon(ord) => Self {
                summon: Some(ord),
                ..Self::default()
            },
            MissileTarget::Construction(id) => Self {
                construction: Some(id),
                ..Self::default()
            },
            MissileTarget::Interceptor(id) => Self {
                interceptor: Some(id),
                ..Self::default()
            },
            MissileTarget::Dynamic(name) => Self {
                dynamic: Some(name),
                ..Self::default()
            },
        }
    }
}

/// Expanded lifecycle, target, and combat statistics for a sentry `missile`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissileOutcomeStats {
    pub status: MissileStatus,
    pub triggered_tick: Option<u32>,
    pub resolved_tick: Option<u32>,
    pub target: Option<MissileTarget>,
    pub damage_real: Option<i64>,
    pub kills: Option<i32>,
}

/// Retention result for one `missile` contraption.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(try_from = "RawMissileOutcome")]
pub struct MissileOutcome {
    pub index: i32,
    pub retained: bool,
    pub stats: Option<MissileOutcomeStats>,
}

/// Post-fight remaining oil grid for one released `sticky_oil_bomb`.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OilOutcome {
    pub ordinal: usize,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub retained: bool,
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "crate::layout::deserialize_grid_rows"
    )]
    pub grid_rows: BTreeMap<u32, Vec<u32>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawOutcomeSide {
    core_damage: i32,
    #[serde(default)]
    score: Option<i32>,
    #[serde(default)]
    dynamic_score: Option<i32>,
    #[serde(default)]
    turned_score: Option<i32>,
    #[serde(default)]
    units: Vec<UnitOutcome>,
    #[serde(default)]
    summons: Vec<SummonOutcome>,
    #[serde(default)]
    towers: Vec<TowerOutcome>,
    #[serde(default)]
    constructions: Vec<ConstructionOutcome>,
    #[serde(default)]
    shields: Vec<ShieldOutcome>,
    #[serde(default)]
    interceptors: Vec<InterceptorOutcome>,
    #[serde(default)]
    missiles: Vec<MissileOutcome>,
    #[serde(default)]
    oils: Vec<OilOutcome>,
}

impl TryFrom<RawOutcomeSide> for OutcomeSide {
    type Error = String;

    fn try_from(raw: RawOutcomeSide) -> Result<Self, String> {
        Ok(Self {
            core_damage: raw.core_damage,
            score: raw.score,
            dynamic_score: raw.dynamic_score,
            turned_score: raw.turned_score,
            units: raw.units,
            summons: raw.summons,
            towers: raw.towers,
            constructions: raw.constructions,
            shields: raw.shields,
            interceptors: raw.interceptors,
            missiles: raw.missiles,
            oils: raw.oils,
        })
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawUnitOutcome {
    index: i32,
    exp: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    alive: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    alive_reborn: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    alive_turned: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    score: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    turned_score: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hp: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_hp: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    damage: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    damage_real: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    damage_taken: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kills: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    death_ticks: Option<Vec<u32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rebirth_death_ticks: Option<Vec<u32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reborn_death_ticks: Option<Vec<u32>>,
}

impl TryFrom<RawUnitOutcome> for UnitOutcome {
    type Error = String;

    fn try_from(raw: RawUnitOutcome) -> Result<Self, String> {
        let stats = match (
            raw.alive,
            raw.alive_reborn,
            raw.alive_turned,
            raw.score,
            raw.turned_score,
            raw.hp,
            raw.max_hp,
            raw.damage,
            raw.damage_real,
            raw.damage_taken,
            raw.kills,
            raw.death_ticks,
        ) {
            (None, None, None, None, None, None, None, None, None, None, None, None) => {
                if raw.rebirth_death_ticks.is_some() || raw.reborn_death_ticks.is_some() {
                    return Err(format!(
                        "unit outcome {} mixes compact and expanded fields",
                        raw.index
                    ));
                }
                None
            }
            (
                Some(alive),
                Some(alive_reborn),
                Some(alive_turned),
                Some(score),
                Some(turned_score),
                Some(hp),
                Some(max_hp),
                Some(damage),
                Some(damage_real),
                Some(damage_taken),
                Some(kills),
                Some(death_ticks),
            ) => Some(UnitOutcomeStats {
                alive,
                alive_reborn,
                alive_turned,
                score,
                turned_score,
                hp,
                max_hp,
                damage,
                damage_real,
                damage_taken,
                kills,
                death_ticks,
                rebirth_death_ticks: raw.rebirth_death_ticks.unwrap_or_default(),
                reborn_death_ticks: raw.reborn_death_ticks.unwrap_or_default(),
            }),
            _ => {
                return Err(format!(
                    "unit outcome {} mixes compact and expanded fields",
                    raw.index
                ));
            }
        };
        Ok(Self {
            index: raw.index,
            exp: raw.exp,
            stats,
        })
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawShieldOutcome {
    source: ShieldSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    index: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ordinal: Option<usize>,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    retained: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    energy: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_energy: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    destroyed_tick: Option<u32>,
}

impl TryFrom<RawShieldOutcome> for ShieldOutcome {
    type Error = String;

    fn try_from(raw: RawShieldOutcome) -> Result<Self, String> {
        let stats = match (raw.energy, raw.max_energy, raw.destroyed_tick) {
            (None, None, None) => None,
            (Some(energy), Some(max_energy), destroyed_tick) => Some(ShieldOutcomeStats {
                energy,
                max_energy,
                destroyed_tick,
            }),
            _ => {
                return Err("shield outcome mixes compact and expanded fields".to_owned());
            }
        };
        Ok(Self {
            source: raw.source,
            index: raw.index,
            ordinal: raw.ordinal,
            retained: raw.retained,
            stats,
        })
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawInterceptorOutcome {
    index: i32,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    retained: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hp: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_hp: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    destroyed_tick: Option<u32>,
}

impl TryFrom<RawInterceptorOutcome> for InterceptorOutcome {
    type Error = String;

    fn try_from(raw: RawInterceptorOutcome) -> Result<Self, String> {
        let stats = match (raw.hp, raw.max_hp, raw.destroyed_tick) {
            (None, None, None) => None,
            (Some(hp), Some(max_hp), destroyed_tick) => Some(InterceptorOutcomeStats {
                hp,
                max_hp,
                destroyed_tick,
            }),
            _ => {
                return Err(format!(
                    "interceptor outcome {} mixes compact and expanded fields",
                    raw.index
                ));
            }
        };
        Ok(Self {
            index: raw.index,
            retained: raw.retained,
            stats,
        })
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawMissileOutcome {
    index: i32,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    retained: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    status: Option<MissileStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    triggered_tick: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resolved_tick: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target: Option<MissileTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    damage_real: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kills: Option<i32>,
}

impl TryFrom<RawMissileOutcome> for MissileOutcome {
    type Error = String;

    fn try_from(raw: RawMissileOutcome) -> Result<Self, String> {
        let stats = match raw.status {
            None => {
                if raw.triggered_tick.is_some()
                    || raw.resolved_tick.is_some()
                    || raw.target.is_some()
                    || raw.damage_real.is_some()
                    || raw.kills.is_some()
                {
                    return Err(format!(
                        "missile outcome {} mixes compact and expanded fields",
                        raw.index
                    ));
                }
                None
            }
            Some(status) => Some(MissileOutcomeStats {
                status,
                triggered_tick: raw.triggered_tick,
                resolved_tick: raw.resolved_tick,
                target: raw.target,
                damage_real: raw.damage_real,
                kills: raw.kills,
            }),
        };
        Ok(Self {
            index: raw.index,
            retained: raw.retained,
            stats,
        })
    }
}

#[derive(Serialize)]
struct WrittenExpandedShield {
    source: ShieldSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    index: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ordinal: Option<usize>,
    retained: bool,
    energy: i32,
    max_energy: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    destroyed_tick: Option<u32>,
}

#[derive(Serialize)]
struct WrittenExpandedInterceptor {
    index: i32,
    retained: bool,
    hp: i32,
    max_hp: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    destroyed_tick: Option<u32>,
}

#[derive(Serialize)]
struct WrittenExpandedMissile<'a> {
    index: i32,
    retained: bool,
    status: MissileStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    triggered_tick: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    resolved_tick: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<&'a MissileTarget>,
    #[serde(skip_serializing_if = "Option::is_none")]
    damage_real: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    kills: Option<i32>,
}

#[derive(Serialize)]
struct WrittenExpandedOil<'a> {
    ordinal: usize,
    retained: bool,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    grid_rows: &'a BTreeMap<u32, Vec<u32>>,
}

#[derive(Serialize)]
struct WrittenExpandedOutcomeSide<'a> {
    core_damage: i32,
    score: i32,
    dynamic_score: i32,
    turned_score: i32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    units: Vec<RawUnitOutcome>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    summons: &'a Vec<SummonOutcome>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    towers: &'a Vec<TowerOutcome>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    constructions: &'a Vec<ConstructionOutcome>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    shields: Vec<WrittenExpandedShield>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    interceptors: Vec<WrittenExpandedInterceptor>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    missiles: Vec<WrittenExpandedMissile<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    oils: Vec<WrittenExpandedOil<'a>>,
}

#[derive(Serialize)]
struct WrittenCompactOutcomeSide<'a> {
    core_damage: i32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    units: Vec<RawUnitOutcome>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    shields: Vec<RawShieldOutcome>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    interceptors: Vec<RawInterceptorOutcome>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    missiles: Vec<RawMissileOutcome>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    oils: &'a Vec<OilOutcome>,
}

impl UnitOutcome {
    fn to_expanded_wire(&self) -> RawUnitOutcome {
        let stats = self.stats.as_ref();
        RawUnitOutcome {
            index: self.index,
            exp: self.exp,
            alive: stats.map(|s| s.alive),
            alive_reborn: stats.map(|s| s.alive_reborn),
            alive_turned: stats.map(|s| s.alive_turned),
            score: stats.map(|s| s.score),
            turned_score: stats.map(|s| s.turned_score),
            hp: stats.map(|s| s.hp),
            max_hp: stats.map(|s| s.max_hp),
            damage: stats.map(|s| s.damage),
            damage_real: stats.map(|s| s.damage_real),
            damage_taken: stats.map(|s| s.damage_taken),
            kills: stats.map(|s| s.kills),
            death_ticks: stats.map(|s| s.death_ticks.clone()),
            rebirth_death_ticks: stats
                .filter(|s| !s.rebirth_death_ticks.is_empty())
                .map(|s| s.rebirth_death_ticks.clone()),
            reborn_death_ticks: stats
                .filter(|s| !s.reborn_death_ticks.is_empty())
                .map(|s| s.reborn_death_ticks.clone()),
        }
    }
}

impl OutcomeSide {
    fn to_compact_wire(&self) -> WrittenCompactOutcomeSide<'_> {
        WrittenCompactOutcomeSide {
            core_damage: self.core_damage,
            units: self
                .units
                .iter()
                .map(|u| RawUnitOutcome {
                    index: u.index,
                    exp: u.exp,
                    alive: None,
                    alive_reborn: None,
                    alive_turned: None,
                    score: None,
                    turned_score: None,
                    hp: None,
                    max_hp: None,
                    damage: None,
                    damage_real: None,
                    damage_taken: None,
                    kills: None,
                    death_ticks: None,
                    rebirth_death_ticks: None,
                    reborn_death_ticks: None,
                })
                .collect(),
            shields: self
                .shields
                .iter()
                .map(|s| RawShieldOutcome {
                    source: s.source,
                    index: s.index,
                    ordinal: s.ordinal,
                    retained: s.retained,
                    energy: None,
                    max_energy: None,
                    destroyed_tick: None,
                })
                .collect(),
            interceptors: self
                .interceptors
                .iter()
                .map(|i| RawInterceptorOutcome {
                    index: i.index,
                    retained: i.retained,
                    hp: None,
                    max_hp: None,
                    destroyed_tick: None,
                })
                .collect(),
            missiles: self
                .missiles
                .iter()
                .map(|m| RawMissileOutcome {
                    index: m.index,
                    retained: m.retained,
                    status: None,
                    triggered_tick: None,
                    resolved_tick: None,
                    target: None,
                    damage_real: None,
                    kills: None,
                })
                .collect(),
            oils: &self.oils,
        }
    }

    fn to_expanded_wire(&self) -> WrittenExpandedOutcomeSide<'_> {
        WrittenExpandedOutcomeSide {
            core_damage: self.core_damage,
            score: self.score.unwrap_or(0),
            dynamic_score: self.dynamic_score.unwrap_or(0),
            turned_score: self.turned_score.unwrap_or(0),
            units: self
                .units
                .iter()
                .map(UnitOutcome::to_expanded_wire)
                .collect(),
            summons: &self.summons,
            towers: &self.towers,
            constructions: &self.constructions,
            shields: self
                .shields
                .iter()
                .map(|s| {
                    let st = s.stats.unwrap_or(ShieldOutcomeStats {
                        energy: 0,
                        max_energy: 0,
                        destroyed_tick: None,
                    });
                    WrittenExpandedShield {
                        source: s.source,
                        index: s.index,
                        ordinal: s.ordinal,
                        retained: s.retained,
                        energy: st.energy,
                        max_energy: st.max_energy,
                        destroyed_tick: st.destroyed_tick,
                    }
                })
                .collect(),
            interceptors: self
                .interceptors
                .iter()
                .map(|i| {
                    let st = i.stats.unwrap_or(InterceptorOutcomeStats {
                        hp: 0,
                        max_hp: 0,
                        destroyed_tick: None,
                    });
                    WrittenExpandedInterceptor {
                        index: i.index,
                        retained: i.retained,
                        hp: st.hp,
                        max_hp: st.max_hp,
                        destroyed_tick: st.destroyed_tick,
                    }
                })
                .collect(),
            missiles: self
                .missiles
                .iter()
                .map(|m| {
                    let st = m.stats.as_ref();
                    WrittenExpandedMissile {
                        index: m.index,
                        retained: m.retained,
                        status: st.map_or(MissileStatus::Untriggered, |s| s.status),
                        triggered_tick: st.and_then(|s| s.triggered_tick),
                        resolved_tick: st.and_then(|s| s.resolved_tick),
                        target: st.and_then(|s| s.target.as_ref()),
                        damage_real: st.and_then(|s| s.damage_real),
                        kills: st.and_then(|s| s.kills),
                    }
                })
                .collect(),
            oils: self
                .oils
                .iter()
                .map(|o| WrittenExpandedOil {
                    ordinal: o.ordinal,
                    retained: o.retained,
                    grid_rows: &o.grid_rows,
                })
                .collect(),
        }
    }
}

impl Serialize for OutcomeSide {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.is_expanded() {
            self.to_expanded_wire().serialize(serializer)
        } else {
            self.to_compact_wire().serialize(serializer)
        }
    }
}

/// One claim about a fight's recording: a query, as `mechcore query` reads
/// one, and the rows the game's recording of the fight answered it with.
///
/// Rows must come from a live-game recording. Until then they are absent.
/// The query's selection and ordering determine whether the claim is bound
/// to a tick or only to the order of events.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Assert {
    /// The SQL the recording is asked.
    pub sql: String,
    /// What the game's recording answered, row by row, each cell as the
    /// query answers it; absent until it is recorded.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_rows"
    )]
    pub rows: Option<Vec<Vec<serde_json::Value>>>,
}

// Materialize cells as plain scalars for non-JSON serializers, even when
// feature unification enables serde_json/arbitrary_precision.
fn serialize_rows<S: serde::Serializer>(
    rows: &impl Serialize,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serde_json::to_value(rows)
        .and_then(serde_json::from_value::<yaml_serde::Value>)
        .map_err(serde::ser::Error::custom)?
        .serialize(serializer)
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
        default = "crate::compiled_catalog::this_build",
        skip_serializing_if = "crate::compiled_catalog::is_this_build"
    )]
    game_build: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    map: Option<String>,
    seed: i32,
    round: i32,
    sides: BTreeMap<String, Side>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    structure_levels: BTreeMap<String, i32>,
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
            map: written.map,
            seed: written.seed,
            round: written.round,
            source: written.source,
            sides: written.sides,
            structure_levels: written.structure_levels,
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
            map: fight.map,
            seed: fight.seed,
            round: fight.round,
            sides: fight.sides,
            structure_levels: fight.structure_levels,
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
    /// The game: evidence of what the game does.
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
/// `<profile>:<result>` with a decimal profile and 64 lowercase hex digits.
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
        map: fight.map.clone(),
        seed: Some(fight.seed),
        round: fight.round,
        sides: fight.sides.clone(),
        structure_levels: fight.structure_levels.clone(),
    }
}

impl Fight {
    /// Return settlement in the input layout's ordinal space, including
    /// opponent summon references. Equal standing entries retain their order.
    /// # Errors
    /// Rejects unrelated placements or invalid team bindings.
    pub fn outcome_for(&self, layout: &Layout) -> Result<FightOutcome, String> {
        fn inverse(source: &Side, expected: &Side) -> Result<Vec<usize>, String> {
            let mut normalized = source.clone();
            let map = crate::layout::normalize_side(&mut normalized);
            if &normalized != expected {
                return Err("fight does not match deployment".into());
            }
            let mut inverse = vec![0; map.len()];
            for (old, new) in map.into_iter().enumerate() {
                inverse[new] = old;
            }
            Ok(inverse)
        }
        let fight = self.clone().normalized();
        let blue = layout.blue()?;
        let red = layout.red()?;
        let b = inverse(blue, fight.blue()?)?;
        let r = inverse(red, fight.red()?)?;
        let mut result = fight.outcome;
        normalize_outcome_side(blue, &mut result.blue, &b, &r);
        normalize_outcome_side(red, &mut result.red, &r, &b);
        Ok(result)
    }

    /// Rewrites a fight into its canonical normal form, preserving expanded
    /// `outcome` statistics when present.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.structure_levels.retain(|_, level| *level != 0);
        let mut blue_map = Vec::new();
        let mut red_map = Vec::new();
        for side in self.sides.values_mut() {
            let map = crate::layout::normalize_side(side);
            match side.team {
                Team::Blue => blue_map = map,
                Team::Red => red_map = map,
            }
        }
        if let Ok(((_, blue), (_, red))) = resolve_blue_red_sides(&self.sides) {
            normalize_outcome_side(blue, &mut self.outcome.blue, &blue_map, &red_map);
            normalize_outcome_side(red, &mut self.outcome.red, &red_map, &blue_map);
        }
        self
    }

    /// Strips any expanded `outcome` fields and normalizes to compact form.
    #[must_use]
    pub fn into_compact(mut self) -> Self {
        self.outcome.blue.strip_to_compact();
        self.outcome.red.strip_to_compact();
        self.normalized()
    }
}

fn normalize_outcome_side(
    side: &Side,
    outcome: &mut OutcomeSide,
    own_map: &[usize],
    opp_map: &[usize],
) {
    let expanded = outcome.is_expanded();
    if expanded {
        for unit in &mut outcome.units {
            if let Some(stats) = &mut unit.stats {
                stats.death_ticks.sort_unstable();
                stats.rebirth_death_ticks.sort_unstable();
                stats.reborn_death_ticks.sort_unstable();
            }
        }
    } else {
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
    }
    outcome.units.sort_by_key(|u| u.index);

    for summon in &mut outcome.summons {
        summon.ordinal = own_map
            .get(summon.ordinal)
            .copied()
            .unwrap_or(summon.ordinal);
        summon.death_ticks.sort_unstable();
        summon.rebirth_death_ticks.sort_unstable();
        summon.reborn_death_ticks.sort_unstable();
    }
    outcome.summons.sort_by_key(|s| s.ordinal);

    outcome.towers.sort_by_key(|t| t.name);

    for construction in &mut outcome.constructions {
        construction.destroyed_ticks.sort_unstable();
    }
    outcome.constructions.sort_by_key(|c| c.index);

    for shield in &mut outcome.shields {
        if shield.source == ShieldSource::BattleSkill
            && let Some(ordinal) = &mut shield.ordinal
        {
            *ordinal = own_map.get(*ordinal).copied().unwrap_or(*ordinal);
        }
    }
    if !expanded {
        outcome.shields.retain(|s| !s.retained);
    }
    outcome
        .shields
        .sort_by_key(|s| (s.source, s.index, s.ordinal));

    if !expanded {
        outcome.interceptors.retain(|i| !i.retained);
    }
    outcome.interceptors.sort_by_key(|i| i.index);

    for missile in &mut outcome.missiles {
        if let Some(stats) = &mut missile.stats
            && let Some(MissileTarget::Summon(ordinal)) = &mut stats.target
        {
            *ordinal = opp_map.get(*ordinal).copied().unwrap_or(*ordinal);
        }
    }
    if !expanded {
        outcome.missiles.retain(|m| !m.retained);
    }
    outcome.missiles.sort_by_key(|m| m.index);

    for oil in &mut outcome.oils {
        oil.ordinal = own_map.get(oil.ordinal).copied().unwrap_or(oil.ordinal);
        let point_count = side
            .tactics
            .get(oil.ordinal)
            .and_then(|entry| match entry {
                BattleSkillEntry::Release(r) => crate::compiled_catalog::active_rules()
                    .ok()
                    .and_then(|rules| rules.oil_power_spec(&r.type_name).ok().flatten())
                    .map(|spec| spec.count),
                BattleSkillEntry::Standing(_) => None,
            })
            .unwrap_or(crate::layout::OIL_TERRAIN_POINT_COUNT);
        crate::layout::normalize_grid_rows_for(&mut oil.grid_rows, point_count);
    }
    if !expanded {
        outcome
            .oils
            .retain(|o| !o.retained || !o.grid_rows.is_empty());
    }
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
    let stated_build = match yaml_serde::from_slice::<Header>(bytes) {
        Ok(header) => {
            require_fight_kind(header.kind.as_deref())?;
            header.game_build
        }
        Err(_) => None,
    };
    crate::compiled_catalog::require_current_build(stated_build.as_deref())?;
    let fight: Fight = if bytes
        .windows(b"sub_effects".len())
        .any(|w| w == b"sub_effects")
    {
        let mut value: yaml_serde::Value = yaml_serde::from_slice(bytes)
            .map_err(|error| format!("invalid fight YAML: {error}"))?;
        crate::board::normalize_expanded_layout_doc(&mut value)?;
        yaml_serde::from_value(value).map_err(|error| format!("invalid fight YAML: {error}"))?
    } else {
        yaml_serde::from_slice(bytes).map_err(|error| format!("invalid fight YAML: {error}"))?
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
    crate::compiled_catalog::check_current_document_build(&fight.game_build)?;
    compile_layout(project(fight))?;
    validate_trajectory(fight)?;
    let blue_exp = fight.outcome.blue.is_expanded();
    let red_exp = fight.outcome.red.is_expanded();
    if blue_exp != red_exp {
        return Err("outcome.blue and outcome.red must both be compact or both be expanded".into());
    }
    let ((_, blue_layout), (_, red_layout)) = fight.blue_red_slots()?;
    for (side_name, layout_side, opp_layout, outcome_side, opp_outcome) in [
        (
            "blue",
            blue_layout,
            red_layout,
            &fight.outcome.blue,
            &fight.outcome.red,
        ),
        (
            "red",
            red_layout,
            blue_layout,
            &fight.outcome.red,
            &fight.outcome.blue,
        ),
    ] {
        validate_outcome_side(
            side_name,
            layout_side,
            opp_layout,
            outcome_side,
            opp_outcome,
            blue_exp,
        )?;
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

fn normalize_for_output(
    fight: Fight,
    format: crate::r#match::MatchFormat,
) -> Result<Fight, String> {
    crate::compiled_catalog::check_current_document_build(&fight.game_build)?;
    validate(&fight)?;
    Ok(match format {
        crate::r#match::MatchFormat::Compact => fight.into_compact(),
        crate::r#match::MatchFormat::Expanded => fight.normalized(),
    })
}

/// Serializes a fight in canonical compact or expanded YAML.
///
/// [`MatchFormat::Compact`](crate::match::MatchFormat::Compact) strips expanded
/// `outcome` statistics and `battle_skills` `sub_effects`;
/// [`MatchFormat::Expanded`](crate::match::MatchFormat::Expanded) preserves
/// expanded `outcome` when present and expands random-circle `battle_skills`
/// `sub_effects` onto `blue` and `red` entries.
///
/// # Errors
///
/// Returns an error when the fight is invalid, expansion fails, or the
/// document cannot be serialized.
pub fn canonical_yaml_with(
    fight: Fight,
    format: crate::r#match::MatchFormat,
) -> Result<String, String> {
    let fight = normalize_for_output(fight, format)?;
    let mut value = yaml_serde::to_value(&fight)
        .map_err(|error| format!("cannot serialize fight YAML: {error}"))?;
    if format == crate::r#match::MatchFormat::Expanded
        && let Some(sides_map) = value
            .as_mapping_mut()
            .and_then(|root| root.get_mut(yaml_serde::Value::String("sides".into())))
            .and_then(yaml_serde::Value::as_mapping_mut)
    {
        for (slot_name, side) in &fight.sides {
            if let Some(side_map) = sides_map
                .get_mut(yaml_serde::Value::String(slot_name.clone()))
                .and_then(yaml_serde::Value::as_mapping_mut)
            {
                crate::board::expand_layout_side_yaml(side_map, side, fight.round, side.team.id())?;
            }
        }
    }
    crate::spelling::fight(&value)
}

/// Renders `fight` as canonical YAML while preserving any leading comment or
/// blank lines from `original`.
///
/// # Errors
///
/// Returns an error when `fight` is invalid or cannot be serialized.
pub fn render_preserving_header(
    original: &[u8],
    fight: Fight,
    format: crate::r#match::MatchFormat,
) -> Result<String, String> {
    let text = String::from_utf8_lossy(original);
    let body = canonical_yaml_with(fight, format)?;
    let header: String = text
        .lines()
        .take_while(|line| line.starts_with('#') || line.trim().is_empty())
        .flat_map(|line| [line, "\n"])
        .collect();
    Ok(header + &body)
}

/// One differing field between a stated fight document and an actual run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FightDifference {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actual: Option<serde_json::Value>,
}

/// Compares a stated `document` against `actual` (fought by `actor`, e.g.
/// `"the simulator's fight"` or `"the game's fight"`), returning a diagnostic
/// error summary when they differ and the field-level differences.
///
/// # Errors
///
/// Returns an error if either fight fails normalization serialization.
pub fn compare(
    document: &Fight,
    actual: &Fight,
    actor: &str,
) -> Result<(Option<String>, Vec<FightDifference>), String> {
    let differences = crate::diff::document_differences(document, actual)?
        .into_iter()
        .map(|difference| FightDifference {
            path: difference.path,
            expected: difference.left,
            actual: difference.right,
        })
        .collect::<Vec<_>>();
    if differences.is_empty() {
        return Ok((None, differences));
    }
    let paths = differences
        .iter()
        .map(|difference| difference.path.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let unrecorded = if document.asserts.iter().any(|assert| assert.rows.is_none()) {
        "; missing assertion rows must be populated from a live-game recording"
    } else {
        ""
    };
    let incomparable = document
        .trajectory
        .as_ref()
        .zip(actual.trajectory.as_ref())
        .map(|(stated, computed)| (&stated.hash, &computed.hash))
        .filter(|(stated, computed)| stated.profile != computed.profile)
        .map(|(stated, computed)| {
            format!(
                "; the document's hash is under {} and this build computes {}, so the two \
                 hashes are not comparable",
                stated.profile, computed.profile
            )
        })
        .unwrap_or_default();
    Ok((
        Some(format!(
            "{actor} differs from the document in {paths}{incomparable}{unrecorded}"
        )),
        differences,
    ))
}

/// Serializes a validated fight into canonical compact or expanded JSON.
///
/// # Errors
///
/// Returns an error when the fight is invalid, expansion fails, or the
/// document cannot be serialized.
pub fn to_json_value(
    fight: Fight,
    format: crate::r#match::MatchFormat,
) -> Result<serde_json::Value, String> {
    let fight = normalize_for_output(fight, format)?;
    let mut value = serde_json::to_value(&fight)
        .map_err(|error| format!("cannot serialize fight JSON: {error}"))?;
    if format == crate::r#match::MatchFormat::Expanded
        && let Some(sides_map) = value
            .as_object_mut()
            .and_then(|root| root.get_mut("sides"))
            .and_then(serde_json::Value::as_object_mut)
    {
        for (slot_name, side) in &fight.sides {
            if let Some(side_map) = sides_map
                .get_mut(slot_name)
                .and_then(serde_json::Value::as_object_mut)
            {
                crate::board::expand_layout_side_json(side_map, side, fight.round, side.team.id())?;
            }
        }
    }
    Ok(value)
}

#[derive(Deserialize)]
struct Header {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    game_build: Option<String>,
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
    opp_layout: &Side,
    outcome_side: &OutcomeSide,
    opp_outcome: &OutcomeSide,
    expanded: bool,
) -> Result<(), String> {
    if outcome_side.core_damage < 0 {
        return Err(format!(
            "outcome.{side_name} core_damage must be non-negative"
        ));
    }
    validate_outcome_units(side_name, layout_side, &outcome_side.units, expanded)?;
    validate_outcome_summons(side_name, layout_side, &outcome_side.summons, expanded)?;
    validate_outcome_towers(side_name, &outcome_side.towers, expanded)?;
    validate_outcome_constructions(
        side_name,
        layout_side,
        &outcome_side.constructions,
        expanded,
    )?;
    validate_outcome_shields(side_name, layout_side, &outcome_side.shields, expanded)?;
    validate_outcome_interceptors(side_name, layout_side, &outcome_side.interceptors, expanded)?;
    validate_outcome_missiles(
        side_name,
        layout_side,
        opp_layout,
        &outcome_side.missiles,
        expanded,
    )?;
    validate_outcome_oils(side_name, layout_side, &outcome_side.oils, expanded)?;

    if expanded {
        validate_outcome_scores(side_name, outcome_side, opp_outcome)?;
    }
    Ok(())
}

fn validate_outcome_scores(
    side_name: &str,
    outcome_side: &OutcomeSide,
    opp_outcome: &OutcomeSide,
) -> Result<(), String> {
    let (Some(score), Some(dynamic_score), Some(turned_score)) = (
        outcome_side.score,
        outcome_side.dynamic_score,
        outcome_side.turned_score,
    ) else {
        return Err(format!(
            "outcome.{side_name} missing score, dynamic_score, or turned_score in expanded mode"
        ));
    };
    if score < 0 || dynamic_score < 0 || turned_score < 0 {
        return Err(format!(
            "outcome.{side_name} score, dynamic_score, and turned_score must be non-negative"
        ));
    }
    if score != opp_outcome.core_damage {
        return Err(format!(
            "outcome.{side_name}.score ({score}) must equal opposing core_damage ({})",
            opp_outcome.core_damage
        ));
    }
    let unit_sum: i64 = outcome_side
        .units
        .iter()
        .filter_map(|u| u.stats.as_ref().map(|s| i64::from(s.score)))
        .sum();
    let summon_sum: i64 = outcome_side
        .summons
        .iter()
        .map(|s| i64::from(s.score))
        .sum();
    let expected = unit_sum + summon_sum + i64::from(dynamic_score) + i64::from(turned_score);
    if i64::from(score) != expected {
        return Err(format!(
            "outcome.{side_name}.score ({score}) != units ({unit_sum}) + summons ({summon_sum}) + dynamic_score ({dynamic_score}) + turned_score ({turned_score})"
        ));
    }
    Ok(())
}

fn check_ticks_sorted_positive(label: &str, ticks: &[u32]) -> Result<(), String> {
    if let Some(&bad) = ticks.iter().find(|&&t| t == 0) {
        return Err(format!("{label} contains non-positive tick {bad}"));
    }
    if ticks.windows(2).any(|w| w[0] > w[1]) {
        return Err(format!("{label} ticks are not sorted ascending"));
    }
    Ok(())
}

fn validate_outcome_units(
    side_name: &str,
    layout_side: &Side,
    units: &[UnitOutcome],
    expanded: bool,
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
        if expanded {
            let Some(st) = &unit_out.stats else {
                return Err(format!("{at} missing expanded stats"));
            };
            let members = crate::catalog::unit_member_count(&unit.type_name)
                .ok_or_else(|| format!("{at} has no catalog member count"))?;
            validate_formation_stats(
                &at,
                members,
                st.alive,
                st.alive_reborn,
                st.alive_turned,
                st.score,
                st.turned_score,
                st.hp,
                st.max_hp,
                st.damage,
                st.damage_real,
                st.damage_taken,
                st.kills,
                &st.death_ticks,
                &st.rebirth_death_ticks,
                &st.reborn_death_ticks,
                true,
            )?;
        }
    }
    if expanded && units.len() != layout_side.units.len() {
        return Err(format!(
            "outcome.{side_name}.units count {} must match layout units count {}",
            units.len(),
            layout_side.units.len()
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn validate_formation_stats(
    at: &str,
    expected_total: u32,
    alive: u32,
    alive_reborn: u32,
    alive_turned: u32,
    score: i32,
    turned_score: i32,
    hp: i32,
    max_hp: i32,
    damage: i32,
    damage_real: i32,
    damage_taken: i32,
    kills: i32,
    death_ticks: &[u32],
    rebirth_death_ticks: &[u32],
    reborn_death_ticks: &[u32],
    require_positive_max_hp: bool,
) -> Result<(), String> {
    let direct_exits = u32::try_from(death_ticks.len()).unwrap_or(u32::MAX);
    let rebirth_deaths = u32::try_from(rebirth_death_ticks.len()).unwrap_or(u32::MAX);
    let reborn_exits = u32::try_from(reborn_death_ticks.len()).unwrap_or(u32::MAX);
    let exits = direct_exits.saturating_add(reborn_exits);
    if alive.saturating_add(exits) != expected_total {
        return Err(format!(
            "{at}: alive ({alive}) + death_ticks.len() ({direct_exits}) + reborn_death_ticks.len() ({reborn_exits}) != expected total ({expected_total})"
        ));
    }
    if alive_reborn > alive {
        return Err(format!(
            "{at}: alive_reborn ({alive_reborn}) > alive ({alive})"
        ));
    }
    if rebirth_deaths != alive_reborn.saturating_add(reborn_exits) {
        return Err(format!(
            "{at}: rebirth_death_ticks.len() ({rebirth_deaths}) != alive_reborn ({alive_reborn}) + reborn_death_ticks.len() ({reborn_exits})"
        ));
    }
    if alive_turned > exits {
        return Err(format!(
            "{at}: alive_turned ({alive_turned}) > total exits ({exits})"
        ));
    }
    if score < 0 || turned_score < 0 || (alive_turned == 0 && turned_score != 0) {
        return Err(format!(
            "{at}: invalid score {score} or turned_score {turned_score}"
        ));
    }
    if max_hp < 0
        || (require_positive_max_hp && expected_total > 0 && max_hp == 0)
        || (!require_positive_max_hp && expected_total == 0 && max_hp != 0)
        || hp < 0
        || hp > max_hp
        || (alive == 0 && hp != 0)
    {
        return Err(format!(
            "{at}: invalid hp {hp} / max_hp {max_hp} for alive {alive}"
        ));
    }
    if damage < 0 || damage_real < 0 || damage_taken < 0 || kills < 0 {
        return Err(format!("{at}: negative combat statistic"));
    }
    check_ticks_sorted_positive(at, death_ticks)?;
    check_ticks_sorted_positive(at, rebirth_death_ticks)?;
    check_ticks_sorted_positive(at, reborn_death_ticks)
}

fn validate_outcome_summons(
    side_name: &str,
    layout_side: &Side,
    summons: &[SummonOutcome],
    expanded: bool,
) -> Result<(), String> {
    if !expanded {
        if summons.is_empty() {
            return Ok(());
        }
        return Err(format!(
            "outcome.{side_name}.summons is only valid in expanded mode"
        ));
    }
    let mut expected_ordinals = Vec::new();
    for (ordinal, entry) in layout_side.tactics.iter().enumerate() {
        if let BattleSkillEntry::Release(release) = entry
            && let Some(spec) = crate::catalog::resolve_battle_skill_type(&release.type_name)
            && crate::skill_effects::summon_skill_info(spec.commander_skill_id)?.is_some()
        {
            expected_ordinals.push((ordinal, release.type_name.as_str(), spec.commander_skill_id));
        }
    }
    let mut seen = BTreeSet::new();
    for summon in summons {
        if !seen.insert(summon.ordinal) {
            return Err(format!(
                "outcome.{side_name}.summons duplicates ordinal {}",
                summon.ordinal
            ));
        }
        let Some(&(_, type_name, skill_id)) = expected_ordinals
            .iter()
            .find(|&&(ord, _, _)| ord == summon.ordinal)
        else {
            return Err(format!(
                "outcome.{side_name}.summons ordinal {} is not an airdrop summon release",
                summon.ordinal
            ));
        };
        let info = crate::skill_effects::summon_skill_info(skill_id)?
            .ok_or_else(|| format!("missing summon info for {type_name}"))?;
        let at = format!(
            "outcome.{side_name}.summons[{}:{type_name}]",
            summon.ordinal
        );
        if summon.spawned > info.max_count {
            return Err(format!(
                "{at}: spawned ({}) > max_count ({})",
                summon.spawned, info.max_count
            ));
        }
        validate_formation_stats(
            &at,
            summon.spawned,
            summon.alive,
            summon.alive_reborn,
            summon.alive_turned,
            summon.score,
            summon.turned_score,
            summon.hp,
            summon.max_hp,
            summon.damage,
            summon.damage_real,
            summon.damage_taken,
            summon.kills,
            &summon.death_ticks,
            &summon.rebirth_death_ticks,
            &summon.reborn_death_ticks,
            false,
        )?;
    }
    if summons.len() != expected_ordinals.len() {
        return Err(format!(
            "outcome.{side_name}.summons count {} must match airdrop summon count {}",
            summons.len(),
            expected_ordinals.len()
        ));
    }
    Ok(())
}

fn validate_outcome_towers(
    side_name: &str,
    towers: &[TowerOutcome],
    expanded: bool,
) -> Result<(), String> {
    if !expanded {
        if towers.is_empty() {
            return Ok(());
        }
        return Err(format!(
            "outcome.{side_name}.towers is only valid in expanded mode"
        ));
    }
    let [first, second] = towers else {
        return Err(format!(
            "outcome.{side_name}.towers must contain exactly 2 entries"
        ));
    };
    if first.name != TowerName::EnergyTower || second.name != TowerName::ResearchCenter {
        return Err(format!(
            "outcome.{side_name}.towers must be ordered [energy_tower, research_center]"
        ));
    }
    for tower in towers {
        if tower.max_hp <= 0 || tower.hp < 0 || tower.hp > tower.max_hp {
            return Err(format!(
                "outcome.{side_name}.towers {:?} has invalid hp {} / max_hp {}",
                tower.name, tower.hp, tower.max_hp
            ));
        }
        if tower.alive {
            if tower.destroyed_tick.is_some() {
                return Err(format!(
                    "outcome.{side_name}.towers {:?} is alive but sets destroyed_tick",
                    tower.name
                ));
            }
        } else if tower.hp != 0 || tower.destroyed_tick.is_none_or(|t| t == 0) {
            return Err(format!(
                "outcome.{side_name}.towers {:?} is destroyed and must have hp == 0 and destroyed_tick >= 1",
                tower.name
            ));
        }
    }
    Ok(())
}

fn validate_outcome_constructions(
    side_name: &str,
    layout_side: &Side,
    constructions: &[ConstructionOutcome],
    expanded: bool,
) -> Result<(), String> {
    if !expanded {
        if constructions.is_empty() {
            return Ok(());
        }
        return Err(format!(
            "outcome.{side_name}.constructions is only valid in expanded mode"
        ));
    }
    let mut seen = BTreeSet::new();
    for con_out in constructions {
        if !seen.insert(con_out.index) {
            return Err(format!(
                "outcome.{side_name}.constructions duplicates index {}",
                con_out.index
            ));
        }
        let Some(con) = layout_side
            .constructions
            .iter()
            .find(|c| c.index == con_out.index)
        else {
            return Err(format!(
                "outcome.{side_name}.constructions references unknown index {}",
                con_out.index
            ));
        };
        let segments = crate::catalog::construction_segment_count(&con.type_name)
            .ok_or_else(|| format!("unknown construction type {:?}", con.type_name))?;
        let at = format!("outcome.{side_name}.constructions[{}]", con_out.index);
        let destroyed = u32::try_from(con_out.destroyed_ticks.len()).unwrap_or(u32::MAX);
        if con_out.alive_segments.saturating_add(destroyed) != segments {
            return Err(format!(
                "{at}: alive_segments ({}) + destroyed_ticks.len() ({destroyed}) != segments ({segments})",
                con_out.alive_segments
            ));
        }
        if con_out.max_hp <= 0
            || con_out.hp < 0
            || con_out.hp > con_out.max_hp
            || (con_out.alive_segments == 0 && con_out.hp != 0)
        {
            return Err(format!(
                "{at}: invalid hp {} / max_hp {} for alive_segments {}",
                con_out.hp, con_out.max_hp, con_out.alive_segments
            ));
        }
        if con_out.damage < 0
            || con_out.damage_real < 0
            || con_out.damage_taken < 0
            || con_out.kills < 0
        {
            return Err(format!("{at}: negative combat statistic"));
        }
        check_ticks_sorted_positive(&at, &con_out.destroyed_ticks)?;
    }
    if constructions.len() != layout_side.constructions.len() {
        return Err(format!(
            "outcome.{side_name}.constructions count {} must match layout count {}",
            constructions.len(),
            layout_side.constructions.len()
        ));
    }
    Ok(())
}

fn expected_shield_count(layout_side: &Side) -> usize {
    let contraptions = layout_side
        .contraptions
        .iter()
        .filter(|c| crate::catalog::contraption_kind(&c.type_name) == Some(ContraptionKind::Shield))
        .count();
    let skills = crate::compiled_catalog::with_active_rules(|rules| {
        layout_side
            .tactics
            .iter()
            .filter(|entry| {
                matches!(
                    entry,
                    BattleSkillEntry::Standing(s) if matches!(s.standing, Standing::Shield { .. })
                ) || matches!(
                    entry,
                    BattleSkillEntry::Release(r) if rules.is_standing_shield_skill_name(&r.type_name)
                )
            })
            .count()
    });
    contraptions + skills
}

fn validate_outcome_shields(
    side_name: &str,
    layout_side: &Side,
    shields: &[ShieldOutcome],
    expanded: bool,
) -> Result<(), String> {
    let mut seen_contraptions = BTreeSet::new();
    let mut seen_skills = BTreeSet::new();
    for shield in shields {
        let is_standing_shield = match shield.source {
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
                let valid = layout_side.contraptions.iter().any(|c| {
                    c.index == index
                        && crate::catalog::contraption_kind(&c.type_name)
                            == Some(ContraptionKind::Shield)
                });
                if !valid {
                    return Err(format!(
                        "outcome.{side_name}.shields contraption index {index} is not a shield"
                    ));
                }
                true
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
                match layout_side.tactics.get(ordinal) {
                    Some(BattleSkillEntry::Standing(s))
                        if matches!(s.standing, Standing::Shield { .. }) =>
                    {
                        true
                    }
                    Some(BattleSkillEntry::Release(r))
                        if crate::compiled_catalog::with_active_rules(|rules| {
                            rules.is_standing_shield_skill_name(&r.type_name)
                        }) =>
                    {
                        false
                    }
                    _ => {
                        return Err(format!(
                            "outcome.{side_name}.shields battle_skill ordinal {ordinal} is not a standing shield power"
                        ));
                    }
                }
            }
        };
        if expanded {
            let Some(st) = shield.stats else {
                return Err(format!(
                    "outcome.{side_name}.shields entry missing expanded stats"
                ));
            };
            let invalid_tick = st.destroyed_tick == Some(0)
                || (shield.retained && st.destroyed_tick.is_some())
                || (st.destroyed_tick.is_some() && st.energy != 0);
            let invalid_energy = st.max_energy < 0 || st.energy < 0 || st.energy > st.max_energy;
            let invalid_lifecycle = if st.max_energy == 0 {
                // Only an unlanded standing-shield release can end with zero max_energy.
                is_standing_shield
                    || shield.retained
                    || st.energy != 0
                    || st.destroyed_tick.is_some()
            } else if shield.retained {
                st.energy == 0 || st.destroyed_tick.is_some()
            } else {
                st.energy != 0 || st.destroyed_tick.is_none()
            };
            if invalid_tick || invalid_energy || invalid_lifecycle {
                return Err(format!(
                    "outcome.{side_name}.shields has inconsistent stats {st:?} for retained={}",
                    shield.retained
                ));
            }
        }
    }
    if expanded && shields.len() != expected_shield_count(layout_side) {
        return Err(format!(
            "outcome.{side_name}.shields count {} must match layout shields count {}",
            shields.len(),
            expected_shield_count(layout_side)
        ));
    }
    Ok(())
}

fn validate_outcome_interceptors(
    side_name: &str,
    layout_side: &Side,
    interceptors: &[InterceptorOutcome],
    expanded: bool,
) -> Result<(), String> {
    validate_outcome_contraption_kind(
        side_name,
        layout_side,
        "interceptors",
        ContraptionKind::Interceptor,
        interceptors.iter().map(|i| i.index),
    )?;
    if !expanded {
        return Ok(());
    }
    let expected = layout_side
        .contraptions
        .iter()
        .filter(|c| {
            crate::catalog::contraption_kind(&c.type_name) == Some(ContraptionKind::Interceptor)
        })
        .count();
    if interceptors.len() != expected {
        return Err(format!(
            "outcome.{side_name}.interceptors count {} must match layout count {expected}",
            interceptors.len()
        ));
    }
    for interceptor in interceptors {
        let Some(st) = interceptor.stats else {
            return Err(format!(
                "outcome.{side_name}.interceptors[{}] missing expanded stats",
                interceptor.index
            ));
        };
        if st.max_hp <= 0
            || st.hp < 0
            || st.hp > st.max_hp
            || (interceptor.retained && (st.destroyed_tick.is_some() || st.hp == 0))
            || (!interceptor.retained && (st.hp != 0 || st.destroyed_tick.is_none_or(|t| t == 0)))
        {
            return Err(format!(
                "outcome.{side_name}.interceptors[{}] has invalid stats {st:?} for retained={}",
                interceptor.index, interceptor.retained
            ));
        }
    }
    Ok(())
}

fn validate_missile_target(
    side_name: &str,
    opp_layout: &Side,
    index: i32,
    target: &MissileTarget,
) -> Result<(), String> {
    let valid = match target {
        MissileTarget::Unit(unit_idx) => opp_layout.units.iter().any(|u| u.index == *unit_idx),
        MissileTarget::Summon(ordinal) => {
            opp_layout
                .tactics
                .get(*ordinal)
                .is_some_and(|entry| match entry {
                    BattleSkillEntry::Release(r) => crate::catalog::resolve_battle_skill_type(
                        &r.type_name,
                    )
                    .is_some_and(|spec| {
                        crate::skill_effects::summon_skill_info(spec.commander_skill_id)
                            .ok()
                            .flatten()
                            .is_some()
                    }),
                    BattleSkillEntry::Standing(_) => false,
                })
        }
        MissileTarget::Construction(c_idx) => {
            opp_layout.constructions.iter().any(|c| c.index == *c_idx)
        }
        MissileTarget::Interceptor(i_idx) => opp_layout.contraptions.iter().any(|c| {
            c.index == *i_idx
                && crate::catalog::contraption_kind(&c.type_name)
                    == Some(ContraptionKind::Interceptor)
        }),
        MissileTarget::Dynamic(name) => crate::catalog::is_known_unit_name(name),
    };
    if !valid {
        return Err(format!(
            "outcome.{side_name}.missiles[{index}] references unknown opposing target {target:?}"
        ));
    }
    Ok(())
}

fn validate_outcome_missiles(
    side_name: &str,
    layout_side: &Side,
    opp_layout: &Side,
    missiles: &[MissileOutcome],
    expanded: bool,
) -> Result<(), String> {
    validate_outcome_contraption_kind(
        side_name,
        layout_side,
        "missiles",
        ContraptionKind::Missile,
        missiles.iter().map(|m| m.index),
    )?;
    if !expanded {
        return Ok(());
    }
    let expected = layout_side
        .contraptions
        .iter()
        .filter(|c| {
            crate::catalog::contraption_kind(&c.type_name) == Some(ContraptionKind::Missile)
        })
        .count();
    if missiles.len() != expected {
        return Err(format!(
            "outcome.{side_name}.missiles count {} must match layout count {expected}",
            missiles.len()
        ));
    }
    for missile in missiles {
        let Some(st) = &missile.stats else {
            return Err(format!(
                "outcome.{side_name}.missiles[{}] missing expanded stats",
                missile.index
            ));
        };
        let at = format!("outcome.{side_name}.missiles[{}]", missile.index);
        if missile.retained {
            if st.status != MissileStatus::Untriggered
                || st.triggered_tick.is_some()
                || st.resolved_tick.is_some()
                || st.target.is_some()
                || st.damage_real.is_some()
                || st.kills.is_some()
            {
                return Err(format!(
                    "{at}: retained missile must have status untriggered with no trigger stats"
                ));
            }
            continue;
        }
        let Some(triggered) = st.triggered_tick.filter(|&t| t >= 1) else {
            return Err(format!("{at}: spent missile missing triggered_tick >= 1"));
        };
        let Some(target) = &st.target else {
            return Err(format!("{at}: spent missile missing target"));
        };
        validate_missile_target(side_name, opp_layout, missile.index, target)?;
        let (Some(damage_real), Some(kills)) = (st.damage_real, st.kills) else {
            return Err(format!("{at}: spent missile missing damage_real or kills"));
        };
        if damage_real < 0 || kills < 0 {
            return Err(format!("{at}: negative damage_real or kills"));
        }
        match st.status {
            MissileStatus::Untriggered => {
                return Err(format!("{at}: spent missile cannot be untriggered"));
            }
            MissileStatus::InFlight => {
                if st.resolved_tick.is_some() {
                    return Err(format!("{at}: in_flight missile must omit resolved_tick"));
                }
            }
            MissileStatus::Hit | MissileStatus::Intercepted | MissileStatus::Absorbed => {
                if st.resolved_tick.is_none_or(|resolved| resolved < triggered) {
                    return Err(format!(
                        "{at}: resolved missile requires resolved_tick >= triggered_tick"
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
    expected_kind: ContraptionKind,
    indices: impl Iterator<Item = i32>,
) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for index in indices {
        if !seen.insert(index) {
            return Err(format!(
                "outcome.{side_name}.{field} duplicates index {index}"
            ));
        }
        let valid = layout_side.contraptions.iter().any(|c| {
            c.index == index
                && crate::catalog::contraption_kind(&c.type_name) == Some(expected_kind)
        });
        if !valid {
            return Err(format!(
                "outcome.{side_name}.{field} index {index} is not a {}",
                expected_kind.label()
            ));
        }
    }
    Ok(())
}

fn validate_outcome_oils(
    side_name: &str,
    layout_side: &Side,
    oils: &[OilOutcome],
    expanded: bool,
) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for oil in oils {
        if !seen.insert(oil.ordinal) {
            return Err(format!(
                "outcome.{side_name}.oils duplicates ordinal {}",
                oil.ordinal
            ));
        }
        let release_name = match layout_side.tactics.get(oil.ordinal) {
            Some(BattleSkillEntry::Release(r)) => r.type_name.as_str(),
            _ => {
                return Err(format!(
                    "outcome.{side_name}.oils ordinal {} is not a standing oil release",
                    oil.ordinal
                ));
            }
        };
        let oil_spec = crate::compiled_catalog::try_with_active_rules(|rules| {
            rules.oil_power_spec(release_name)
        })?
        .filter(|spec| spec.recoverable)
        .ok_or_else(|| {
            format!(
                "outcome.{side_name}.oils ordinal {} ({release_name}) is not a recoverable standing oil release",
                oil.ordinal
            )
        })?;
        if !oil.retained && !oil.grid_rows.is_empty() {
            return Err(format!(
                "outcome.{side_name}.oils ordinal {} states both grid_rows and retained: false",
                oil.ordinal
            ));
        }
        crate::compile::validate_grid_rows_for(
            &format!("outcome.{side_name}.oils[{}]", oil.ordinal),
            &oil.grid_rows,
            oil_spec,
        )?;
    }
    if expanded {
        let expected = crate::compiled_catalog::with_active_rules(|rules| {
            layout_side
                .tactics
                .iter()
                .filter(|entry| {
                    matches!(
                        entry,
                        BattleSkillEntry::Release(r) if rules.is_standing_oil_skill_name(&r.type_name)
                    )
                })
                .count()
        });
        if oils.len() != expected {
            return Err(format!(
                "outcome.{side_name}.oils count {} must match released standing oil count {expected}",
                oils.len()
            ));
        }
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
sides:
  north:
    team: red
    units:
    - {name: arclight, index: 0, position: {x: 0, y: -100}}
    tactics:
    - {name: sticky_oil_bomb, positions: [{x: -30, y: 150}, {x: 75, y: 150}]}
  south:
    team: blue
    variants:
      marksman: [extended_range]
    units:
    - {name: marksman, index: 0, position: {x: 0, y: -50}, exp: 12/650}
    contraptions:
    - {name: interceptor, index: 0, position: {x: 5, y: -95}}
    tactics:
    - {name: shield_airdrop, standing: {position: {x: -150, y: -150}}}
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
        let _scope = crate::enter_rules_scope(crate::test_mechabellum_rules());
        let fight = example();
        assert_eq!(fight.source, Source::Game);
        assert_eq!(fight.outcome.blue.core_damage, 0);
        assert_eq!(fight.outcome.red.core_damage, 37);
        assert_eq!(
            fight.outcome.blue.units[0],
            UnitOutcome {
                index: 0,
                exp: 170,
                stats: None,
            }
        );
        assert_eq!(
            fight.outcome.red.units[0],
            UnitOutcome {
                index: 0,
                exp: 40,
                stats: None,
            }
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
        let _scope = crate::enter_rules_scope(crate::test_mechabellum_rules());
        let projected = project(&example());
        assert_eq!(
            projected.blue().unwrap().units[0].exp,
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
        let _scope = crate::enter_rules_scope(crate::test_mechabellum_rules());
        let mut fight = example();
        fight.blue_mut().unwrap().units[0].rotated = Some(true);
        fight.blue_mut().unwrap().units[0].record_rotated = Some(false);
        let text = canonical_yaml(fight).unwrap();
        assert!(text.contains("recordRotated: false"));
        let fight = parse_yaml(text.as_bytes()).unwrap();
        assert_eq!(
            project(&fight).blue().unwrap().units[0].record_rotated,
            Some(false)
        );
        let mut redundant = fight;
        redundant.blue_mut().unwrap().units[0].record_rotated = Some(true);
        assert!(!canonical_yaml(redundant).unwrap().contains("recordRotated"));
    }

    #[test]
    fn normalization_remaps_battle_skill_ordinals_and_drops_defaults() {
        let _scope = crate::enter_rules_scope(crate::test_mechabellum_rules());
        let text = "\
kind: fight
source: game
seed: 4242
round: 3
sides:
  south:
    team: blue
    units:
    - {name: marksman, index: 0, position: {x: 0, y: -50}, exp: 12/650}
    tactics:
    - {name: shield_airdrop, standing: {position: {x: 150, y: -150}}}
    - {name: shield_airdrop, positions: [{x: 0, y: -150}]}
    - {name: shield_airdrop, standing: {position: {x: -150, y: -150}}}
    - {name: sticky_oil_bomb, positions: [{x: -30, y: 150}, {x: 75, y: 150}]}
  north:
    team: red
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
        let mut layout = super::project(&fight);
        let result = fight.clone().normalized().outcome_for(&layout).unwrap();
        assert_eq!(result.blue.shields[0].ordinal, Some(1));
        assert_eq!(result.blue.oils[0].ordinal, 3);
        layout.blue_mut().unwrap().tactics.pop();
        assert!(fight.outcome_for(&layout).is_err());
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
        let _scope = crate::enter_rules_scope(crate::test_mechabellum_rules());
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
        let _scope = crate::enter_rules_scope(crate::test_mechabellum_rules());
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
        let _scope = crate::enter_rules_scope(crate::test_mechabellum_rules());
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
sides:
  south:
    team: blue
    units:
    - {name: marksman, index: 0, position: {x: 0, y: -50}}
    tactics:
    - {name: orbital_bombardment, positions: [{x: -10, y: 120}]}
    - {name: lightning_storm, positions: [{x: 20, y: 140}]}
    - {name: sticky_oil_bomb, positions: [{x: -30, y: 150}, {x: 75, y: 150}]}
    - {name: wasp_swarm, positions: [{x: 0, y: 80}]}
    - {name: mobile_beacon, positions: [{x: 0, y: -50}, {x: 0, y: 0}, {x: 0, y: 50}]}
  north:
    team: red
    units:
    - {name: arclight, index: 0, position: {x: 0, y: -100}}
    tactics:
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
        let _scope = crate::enter_rules_scope(crate::test_mechabellum_rules());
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
        let parsed_val: yaml_serde::Value = yaml_serde::from_str(&expanded_layout).unwrap();
        assert_eq!(
            parsed_val["sides"]["south"]["tactics"][0]["sub_effects"]
                .as_sequence()
                .unwrap()
                .len(),
            15
        );
        assert_eq!(
            parsed_val["sides"]["south"]["tactics"][1]["sub_effects"]
                .as_sequence()
                .unwrap()
                .len(),
            30
        );
        assert!(
            parsed_val["sides"]["south"]["tactics"][2]
                .get("sub_effects")
                .is_none()
        );
        assert!(
            parsed_val["sides"]["north"]["tactics"][1]["standing"]
                .get("sub_effects")
                .is_none()
        );
    }

    #[test]
    fn expanded_layout_and_fight_reject_invalid_sub_effects() {
        let _scope = crate::enter_rules_scope(crate::test_mechabellum_rules());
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
                "{name: sticky_oil_bomb, positions: [{x: -30, y: 150}, {x: 75, y: 150}]}",
                "{name: sticky_oil_bomb, positions: [{x: -30, y: 150}, {x: 75, y: 150}], sub_effects: []}",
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

    #[test]
    fn expanded_outcome_rebirth_death_ticks_round_trip_and_validation() {
        let _scope = crate::enter_rules_scope(crate::test_mechabellum_rules());
        let base = expanded_outcome_fight_yaml();

        // Reborn-then-dead member splits its first death (0.75 mass) and final exit (0.25 mass).
        let valid_reborn_dead = base.replacen(
            "death_ticks: [50]",
            "death_ticks: [], rebirth_death_ticks: [20], reborn_death_ticks: [50]",
            1,
        );
        let parsed_reborn = parse_yaml(valid_reborn_dead.as_bytes()).unwrap();
        let red_u0 = parsed_reborn.outcome.red.units[0].stats.as_ref().unwrap();
        assert_eq!(red_u0.death_ticks, [] as [u32; 0]);
        assert_eq!(red_u0.rebirth_death_ticks, vec![20]);
        assert_eq!(red_u0.reborn_death_ticks, vec![50]);

        // Mismatched rebirth_death_ticks count vs alive_reborn + reborn_death_ticks.
        let bad_rebirth_count = base.replacen(
            "death_ticks: [50]",
            "death_ticks: [50], rebirth_death_ticks: [20]",
            1,
        );
        assert!(
            parse_yaml(bad_rebirth_count.as_bytes())
                .unwrap_err()
                .contains("rebirth_death_ticks.len()")
        );
    }

    fn expanded_outcome_fight_yaml() -> &'static str {
        "\
kind: fight
source: simulator
seed: 77
round: 3
sides:
  south:
    team: blue
    units:
    - {name: crawler, index: 0, position: {x: 5, y: -60}}
    constructions:
    - {name: defensive_wall, index: 0, position: {x: 0, y: -35}}
    contraptions:
    - {name: shield, index: 0, position: {x: -40, y: -90}}
    - {name: interceptor, index: 1, position: {x: 45, y: -45}}
    - {name: missile, index: 2, position: {x: 5, y: -45}}
    tactics:
    - {name: shield_airdrop, standing: {position: {x: 0, y: -80}}}
    - {name: wasp_swarm, positions: [{x: 20, y: -70}]}
    - {name: sticky_oil_bomb, positions: [{x: -30, y: 120}, {x: 75, y: 120}]}
  north:
    team: red
    units:
    - {name: marksman, index: 0, position: {x: 0, y: -80}}
    tactics:
    - {name: wasp_swarm, positions: [{x: 0, y: 70}]}
    - {name: underground_threat, positions: [{x: -20, y: -20}]}
outcome:
  blue:
    core_damage: 100
    score: 200
    dynamic_score: 0
    turned_score: 0
    units:
    - {index: 0, exp: 0, alive: 0, alive_reborn: 0, alive_turned: 0, score: 0, turned_score: 0, hp: 0, max_hp: 6000, damage: 120, damage_real: 100, damage_taken: 6000, kills: 0, death_ticks: [10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10]}
    summons:
    - {ordinal: 1, spawned: 12, alive: 12, alive_reborn: 0, alive_turned: 0, score: 200, turned_score: 0, hp: 3000, max_hp: 3000, damage: 400, damage_real: 350, damage_taken: 0, kills: 1, death_ticks: []}
    towers:
    - {name: energy_tower, alive: true, hp: 3400, max_hp: 3400}
    - {name: research_center, alive: false, hp: 0, max_hp: 3400, destroyed_tick: 45}
    constructions:
    - {index: 0, alive_segments: 4, hp: 4000, max_hp: 5560, destroyed_ticks: [25], damage: 0, damage_real: 0, damage_taken: 1560, kills: 0}
    shields:
    - {source: contraption, index: 0, retained: true, energy: 20000, max_energy: 40000}
    - {source: battle_skill, ordinal: 0, retained: false, energy: 0, max_energy: 40000, destroyed_tick: 18}
    interceptors:
    - {index: 1, retained: true, hp: 200, max_hp: 200}
    missiles:
    - {index: 2, retained: false, status: hit, triggered_tick: 12, resolved_tick: 28, target: {summon: 0}, damage_real: 1500, kills: 1}
    oils:
    - {ordinal: 2, retained: true}
  red:
    core_damage: 200
    score: 100
    dynamic_score: 100
    turned_score: 0
    units:
    - {index: 0, exp: 50, alive: 0, alive_reborn: 0, alive_turned: 0, score: 0, turned_score: 0, hp: 0, max_hp: 1500, damage: 2000, damage_real: 1800, damage_taken: 1500, kills: 24, death_ticks: [50]}
    summons:
    - {ordinal: 0, spawned: 12, alive: 0, alive_reborn: 0, alive_turned: 0, score: 0, turned_score: 0, hp: 0, max_hp: 3000, damage: 0, damage_real: 0, damage_taken: 3000, kills: 0, death_ticks: [28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28]}
    - {ordinal: 1, spawned: 0, alive: 0, alive_reborn: 0, alive_turned: 0, score: 0, turned_score: 0, hp: 0, max_hp: 0, damage: 0, damage_real: 0, damage_taken: 0, kills: 0, death_ticks: []}
    towers:
    - {name: energy_tower, alive: true, hp: 3400, max_hp: 3400}
    - {name: research_center, alive: true, hp: 3400, max_hp: 3400}
"
    }

    #[test]
    fn expanded_outcome_round_trip_cross_side_remap_and_compact_collapse() {
        let _scope = crate::enter_rules_scope(crate::test_mechabellum_rules());
        let fight = parse_yaml(expanded_outcome_fight_yaml().as_bytes()).unwrap();
        assert!(fight.outcome.is_expanded());
        // Cross-side MissileTarget::Summon ordinal remapping:
        // Insert a standing shield AFTER red's wasp_swarm (index 0), so normalization
        // partitions Standing before Release, moving wasp_swarm from 0 -> 1.
        let mut reordered = fight.clone();
        reordered.red_mut().unwrap().tactics.insert(
            2,
            BattleSkillEntry::Standing(crate::layout::StandingBattleSkill {
                type_name: "shield_airdrop".to_owned(),
                standing: Standing::Shield {
                    position: crate::Position { x: 0, y: -150 },
                },
            }),
        );
        reordered.outcome.red.shields.push(ShieldOutcome {
            source: ShieldSource::BattleSkill,
            index: None,
            ordinal: Some(2),
            retained: true,
            stats: Some(ShieldOutcomeStats {
                energy: 1000,
                max_energy: 40000,
                destroyed_tick: None,
            }),
        });
        reordered.outcome.blue.missiles[0]
            .stats
            .as_mut()
            .unwrap()
            .target = Some(MissileTarget::Summon(0));
        let normalized = reordered.normalized();
        assert_eq!(
            normalized.outcome.blue.missiles[0]
                .stats
                .as_ref()
                .unwrap()
                .target,
            Some(MissileTarget::Summon(1))
        );
        assert_eq!(normalized.outcome.red.shields[0].ordinal, Some(0));
        assert_eq!(normalized.outcome.red.summons[0].ordinal, 1);

        let yaml_expanded =
            canonical_yaml_with(normalized.clone(), crate::r#match::MatchFormat::Expanded).unwrap();
        let reparsed = parse_yaml(yaml_expanded.as_bytes()).unwrap();
        assert_eq!(
            canonical_yaml_with(reparsed.clone(), crate::r#match::MatchFormat::Expanded).unwrap(),
            yaml_expanded
        );

        let compact_yaml = canonical_yaml(reparsed).unwrap();
        let compact = parse_yaml(compact_yaml.as_bytes()).unwrap();
        assert!(!compact.outcome.is_expanded());
        assert_eq!(compact.outcome.blue.units.len(), 0);
        assert_eq!(compact.outcome.blue.shields.len(), 1);
        assert_eq!(compact.outcome.blue.interceptors.len(), 0);
        assert_eq!(compact.outcome.blue.missiles.len(), 1);
        assert_eq!(compact.outcome.blue.oils.len(), 0);
        assert_eq!(compact.outcome.red.units.len(), 1);
    }

    #[test]
    fn expanded_outcome_rejects_half_expanded_and_inconsistent_fields() {
        let _scope = crate::enter_rules_scope(crate::test_mechabellum_rules());
        let base = expanded_outcome_fight_yaml();

        // Missing dynamic_score makes side half-expanded.
        let missing_dyn = base.replacen("    dynamic_score: 0\n", "", 1);
        assert!(
            parse_yaml(missing_dyn.as_bytes())
                .unwrap_err()
                .contains("missing score, dynamic_score, or turned_score")
        );

        // Score mismatch vs opponent core_damage.
        let bad_score = base.replacen("score: 200", "score: 201", 1);
        assert!(
            parse_yaml(bad_score.as_bytes())
                .unwrap_err()
                .contains("opposing core_damage")
        );

        // death_ticks length mismatch.
        let bad_deaths = base.replacen("death_ticks: [50]", "death_ticks: []", 1);
        assert!(
            parse_yaml(bad_deaths.as_bytes())
                .unwrap_err()
                .contains("death_ticks.len()")
        );

        // turned_score != 0 with alive_turned == 0.
        let bad_turned = base.replacen(
            "score: 0, turned_score: 0, hp: 0, max_hp: 1500",
            "score: 0, turned_score: 10, hp: 0, max_hp: 1500",
            1,
        );
        assert!(
            parse_yaml(bad_turned.as_bytes())
                .unwrap_err()
                .contains("turned_score")
        );

        // Alive tower with destroyed_tick.
        let bad_tower = base.replacen(
            "{name: energy_tower, alive: true, hp: 3400, max_hp: 3400}",
            "{name: energy_tower, alive: true, hp: 3400, max_hp: 3400, destroyed_tick: 12}",
            1,
        );
        assert!(
            parse_yaml(bad_tower.as_bytes())
                .unwrap_err()
                .contains("is alive but sets destroyed_tick")
        );

        // Unknown opposing missile target summon ordinal.
        let bad_target = base.replacen("target: {summon: 0}", "target: {summon: 9}", 1);
        assert!(
            parse_yaml(bad_target.as_bytes())
                .unwrap_err()
                .contains("unknown opposing target")
        );

        // Non-retained shield with remaining energy / missing destroyed_tick.
        let bad_shield_not_retained = base.replacen(
            "{source: battle_skill, ordinal: 0, retained: false, energy: 0, max_energy: 40000, destroyed_tick: 18}",
            "{source: battle_skill, ordinal: 0, retained: false, energy: 12000, max_energy: 40000}",
            1,
        );
        assert!(
            parse_yaml(bad_shield_not_retained.as_bytes())
                .unwrap_err()
                .contains("inconsistent stats")
        );

        // Retained shield with zero remaining energy.
        let bad_shield_retained = base.replacen(
            "{source: contraption, index: 0, retained: true, energy: 20000, max_energy: 40000}",
            "{source: contraption, index: 0, retained: true, energy: 0, max_energy: 40000}",
            1,
        );
        assert!(
            parse_yaml(bad_shield_retained.as_bytes())
                .unwrap_err()
                .contains("inconsistent stats")
        );
    }
}
