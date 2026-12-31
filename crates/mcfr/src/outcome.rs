//! What a fight decided, read out of a recording of it.
//!
//! `docs/spec/document/match.md` names four fields as the fight's: the damage
//! each reactor core takes, the experience each unit gains, and which
//! contraptions and which objects earlier releases left standing remain, with
//! what this round's releases leave. `docs/spec/document/fight.md` writes them
//! onto the layout the fight started from, and this reads a recording for
//! each of them. What the recording does not answer is named rather than
//! approximated, and a fight document is written only when nothing is.
//!
//! The reader is the seam the backends meet at. A fight the simulator ran and
//! a fight the game played are the same timeline, one kept in memory and the
//! other an MCFR on disk, both read as a [`Recording`], so what turns one into
//! a fight document, and a match's next position, is written once, here.

use std::collections::BTreeMap;
#[cfg(feature = "archive")]
use std::path::Path;
use std::sync::Arc;

use crate::ExpandedEvidence;
#[cfg(feature = "archive")]
use crate::McfrReader;
use crate::{
    EventPayload, Identities, Producer, Recording, ShieldOrigin, ShieldRoundPolicy, ShieldState,
    TerrainOrigin, TerrainType, WorldSnapshot,
};
use mechcore_document::{
    CompiledRules, Fight, FightHash, FightKind, FightOutcome, InterceptorOutcome, Layout,
    MissileOutcome, OilOutcome, OutcomeSide, ShieldOutcome, ShieldSource, Source, UnitOutcome,
    reactor_damage, validate_fight_with,
};

use crate::{
    Error,
    outcome_stats::{ExpandedContext, OilOutcomeMap, build_expanded_outcome},
    scene::{self, ContraptionRole, FIRST_TICK, Side},
};

/// Q32.32 fixed-point unit (`1.0`).
const ONE: i64 = 1 << 32;

/// A recording read for what its fight decided.
pub struct Reading {
    catalog: Arc<CompiledRules>,
    layout: Layout,
    source: Source,
    ticks: u32,
    hash: Option<FightHash>,
    sides: [SideReading; 2],
    expanded: Option<ExpandedBundle>,
    /// What this fight decided that the recording does not answer. A fight
    /// with an entry here converts to no fight document and settles no round.
    pub unresolved: Vec<String>,
}

struct ExpandedBundle {
    identities: Identities,
    formations: BTreeMap<u64, (Side, i32)>,
    opened: WorldSnapshot,
    ended: WorldSnapshot,
    shields: BTreeMap<u64, ShieldState>,
    settlement: crate::Settlement,
    expanded: ExpandedEvidence,
}

type BattleSkillOutcomeReading = (bool, BTreeMap<u32, Vec<u32>>);

/// One side's share of the reading, each result beside the layout entry it
/// belongs to; `None` is a result `unresolved` names.
struct SideReading {
    core_damage: Option<i64>,
    /// Post-fight final experience for each `units` placement in layout order.
    exp: Vec<Option<i32>>,
    /// Retention per `contraptions` entry in layout order.
    contraptions: Vec<Option<bool>>,
    /// `(retained, grid_rows)` per `battle_skills` entry in layout order.
    battle_skills: Vec<Option<BattleSkillOutcomeReading>>,
}

/// Opens a recording on disk against an explicit [`CompiledRules`].
///
/// # Errors
///
/// Returns a refusal when the file is not a recording this catalog reads.
#[cfg(feature = "archive")]
pub fn open_with(catalog: &Arc<CompiledRules>, path: &Path) -> Result<McfrReader, Error> {
    McfrReader::open_with(path, catalog)
        .map_err(|error| Error::invalid(format!("cannot read {}: {error}", path.display())))
}

/// Opens a recording on disk.
///
/// # Errors
///
/// Returns a refusal when the file is not a recording this build reads.
#[cfg(feature = "archive")]
pub fn open(path: &Path) -> Result<McfrReader, Error> {
    let catalog = mechcore_document::active_rules().map_err(Error::invalid)?;
    open_with(&catalog, path)
}

/// The fight document a recording on disk converts to, using an explicit [`CompiledRules`].
///
/// # Errors
///
/// Returns a refusal when the file is not a recording this catalog reads, and
/// one naming everything the recording does not answer.
#[cfg(feature = "archive")]
pub fn fight_with(catalog: &Arc<CompiledRules>, path: &Path) -> Result<Fight, Error> {
    read_with(catalog, &open_with(catalog, path)?)?.fight()
}

/// The fight document a recording on disk converts to.
///
/// # Errors
///
/// Returns a refusal when the file is not a recording this build reads, and
/// one naming everything the recording does not answer.
#[cfg(feature = "archive")]
pub fn fight(path: &Path) -> Result<Fight, Error> {
    let catalog = mechcore_document::active_rules().map_err(Error::invalid)?;
    fight_with(&catalog, path)
}

/// The expanded fight document a recording on disk converts to, using an explicit
/// [`CompiledRules`].
///
/// # Errors
///
/// Returns a refusal when the file is not a readable recording for this catalog
/// or leaves required settlement fields unresolved.
#[cfg(feature = "archive")]
pub fn fight_expanded_with(catalog: &Arc<CompiledRules>, path: &Path) -> Result<Fight, Error> {
    read_expanded_with(catalog, &open_with(catalog, path)?)?.fight_expanded()
}

/// The expanded fight document a recording on disk converts to.
///
/// # Errors
///
/// Returns a refusal when the file is not a readable recording for this build
/// or leaves required settlement fields unresolved.
#[cfg(feature = "archive")]
pub fn fight_expanded(path: &Path) -> Result<Fight, Error> {
    let catalog = mechcore_document::active_rules().map_err(Error::invalid)?;
    fight_expanded_with(&catalog, path)
}

/// Reads a recording, open on disk or kept in memory, against an explicit
/// [`CompiledRules`].
///
/// # Errors
///
/// Returns a failure when the recording's scene cannot be matched to the
/// layout it embeds.
pub fn read_with(catalog: &Arc<CompiledRules>, reader: &dyn Recording) -> Result<Reading, Error> {
    read_recording(catalog, reader, false)
}

/// Reads a recording, open on disk or kept in memory, for what its fight
/// decided.
///
/// # Errors
///
/// Returns a failure when the recording's scene cannot be matched to the
/// layout it embeds.
pub fn read(reader: &dyn Recording) -> Result<Reading, Error> {
    let catalog = mechcore_document::active_rules().map_err(Error::invalid)?;
    read_with(&catalog, reader)
}

/// Reads a recording with full per-tick expanded outcome evidence against an
/// explicit [`CompiledRules`].
///
/// # Errors
///
/// Returns an error when the recording cannot be read or matched against its
/// embedded layout.
pub fn read_expanded_with(
    catalog: &Arc<CompiledRules>,
    reader: &dyn Recording,
) -> Result<Reading, Error> {
    read_recording(catalog, reader, true)
}

/// Reads a recording with full per-tick expanded outcome evidence.
///
/// # Errors
///
/// Returns an error when the recording cannot be read or matched against its
/// embedded layout.
pub fn read_expanded(reader: &dyn Recording) -> Result<Reading, Error> {
    let catalog = mechcore_document::active_rules().map_err(Error::invalid)?;
    read_expanded_with(&catalog, reader)
}

fn read_recording(
    catalog: &Arc<CompiledRules>,
    reader: &dyn Recording,
    expanded: bool,
) -> Result<Reading, Error> {
    catalog
        .require_build(Some(reader.game_build()))
        .map_err(Error::invalid)?;
    let layout = reader.layout().clone();
    let last = reader.terminal_tick();
    let opened = scene::snapshot(reader, FIRST_TICK)?;
    let ended = scene::snapshot(reader, last)?;
    let hash = Some(FightHash {
        profile: crate::HASH_PROFILE.to_owned(),
        result: reader.hashes().result_hash.clone(),
    });
    let source = match reader.producer() {
        Producer::Game => Source::Game,
        Producer::Simulator => Source::Simulator,
    };
    let timeline = if expanded {
        Timeline::read_expanded(reader, &opened, &ended)?
    } else {
        Timeline {
            shields: BTreeMap::new(),
            expanded: None,
        }
    };
    read_parts(
        catalog,
        layout,
        &opened,
        ended,
        timeline,
        reader.identities(),
        reader.settlement(),
        last,
        source,
        hash,
    )
}

/// Builds a compact [`Fight`] from simulator settlement evidence against an
/// explicit [`CompiledRules`].
///
/// # Errors
///
/// Returns a refusal if the build mismatches or settlement evidence is incomplete.
pub fn observed_with(
    catalog: &Arc<CompiledRules>,
    layout: Layout,
    facts: crate::SettlementEvidence,
    tick: u32,
) -> Result<Fight, Error> {
    catalog
        .require_build(Some(&layout.game_build))
        .map_err(Error::invalid)?;
    read_parts(
        catalog,
        layout,
        &facts.first,
        facts.last,
        Timeline {
            shields: facts.shields,
            expanded: None,
        },
        &facts.identities,
        &facts.settlement,
        tick,
        Source::Simulator,
        None,
    )?
    .fight()
}

/// Builds a compact [`Fight`] from simulator settlement evidence.
///
/// # Errors
///
/// Returns a refusal if the build mismatches or settlement evidence is incomplete.
pub fn observed(
    layout: Layout,
    facts: crate::SettlementEvidence,
    tick: u32,
) -> Result<Fight, Error> {
    let catalog = mechcore_document::active_rules().map_err(Error::invalid)?;
    observed_with(&catalog, layout, facts, tick)
}

/// Builds an expanded [`Fight`] (with entity statistics) from simulator
/// settlement evidence against an explicit [`CompiledRules`].
///
/// # Errors
///
/// Returns a refusal if the build mismatches or settlement evidence is incomplete.
pub fn observed_expanded_with(
    catalog: &Arc<CompiledRules>,
    layout: Layout,
    facts: crate::SettlementEvidence,
    tick: u32,
) -> Result<Fight, Error> {
    catalog
        .require_build(Some(&layout.game_build))
        .map_err(Error::invalid)?;
    read_parts(
        catalog,
        layout,
        &facts.first,
        facts.last,
        Timeline {
            shields: facts.shields,
            expanded: Some(facts.expanded),
        },
        &facts.identities,
        &facts.settlement,
        tick,
        Source::Simulator,
        None,
    )?
    .fight_expanded()
}

/// Builds an expanded [`Fight`] (with entity statistics) from simulator
/// settlement evidence.
///
/// # Errors
///
/// Returns a refusal if the build mismatches or settlement evidence is incomplete.
pub fn observed_expanded(
    layout: Layout,
    facts: crate::SettlementEvidence,
    tick: u32,
) -> Result<Fight, Error> {
    let catalog = mechcore_document::active_rules().map_err(Error::invalid)?;
    observed_expanded_with(&catalog, layout, facts, tick)
}

#[allow(clippy::too_many_arguments)]
fn read_parts(
    catalog: &Arc<CompiledRules>,
    layout: Layout,
    opened: &WorldSnapshot,
    mut ended: WorldSnapshot,
    timeline: Timeline,
    identities: &Identities,
    settlement: &crate::Settlement,
    last: u32,
    source: Source,
    hash: Option<FightHash>,
) -> Result<Reading, Error> {
    ended.formations.clone_from(&settlement.formations);
    let formations = scene::formations(identities);

    let mut unresolved = Vec::new();
    let scores = scores(settlement)?;
    let damage = match scores {
        [Some(blue), Some(red)] => {
            let (blue, red) = reactor_damage::damage(blue, red);
            [Some(blue), Some(red)]
        }
        _ => [None, None],
    };
    let scene = Scene {
        formations: &formations,
        opened,
        ended: &ended,
        identities,
    };
    let blue_layout = scene::side_of(&layout, Side::Blue)?;
    let red_layout = scene::side_of(&layout, Side::Red)?;
    let sides = [(Side::Blue, blue_layout), (Side::Red, red_layout)].map(|(side, side_layout)| {
        let mut unresolved_here = Vec::new();
        let reading = SideReading {
            core_damage: damage[side.seat()],
            exp: experience(catalog, side_layout, side, &scene, &mut unresolved_here),
            contraptions: contraptions(side_layout, side, settlement),
            battle_skills: battle_skills(catalog, side_layout, side, &scene, &mut unresolved_here),
        };
        (reading, unresolved_here)
    });
    let [(blue, blue_unresolved), (red, red_unresolved)] = sides;
    unresolved.extend(blue_unresolved);
    unresolved.extend(red_unresolved);
    let expanded = timeline.expanded.map(|exp| ExpandedBundle {
        identities: identities.clone(),
        formations,
        opened: opened.clone(),
        ended,
        shields: timeline.shields,
        settlement: settlement.clone(),
        expanded: exp,
    });
    Ok(Reading {
        catalog: Arc::clone(catalog),
        layout,
        source,
        ticks: last,
        hash,
        sides: [blue, red],
        expanded,
        unresolved,
    })
}

impl Reading {
    /// The fight document: the layout the recording embeds, with the result
    /// written in.
    ///
    /// # Errors
    ///
    /// Refuses a reading with anything unresolved, naming all of it, because
    /// a fight document states nothing it did not read.
    pub fn fight(self) -> Result<Fight, Error> {
        self.build_fight(false)
    }

    /// The expanded fight document with entity-level statistics.
    ///
    /// # Errors
    ///
    /// Refuses a reading with unresolved settlement facts or missing expanded evidence.
    pub fn fight_expanded(self) -> Result<Fight, Error> {
        self.build_fight(true)
    }

    fn build_fight(self, want_expanded: bool) -> Result<Fight, Error> {
        if !self.unresolved.is_empty() {
            return Err(Error::invalid(format!(
                "the recording does not answer everything its fight decided: {}",
                self.unresolved.join("; ")
            )));
        }
        let Layout {
            game_build,
            map,
            seed,
            round,
            sides,
            structure_levels,
            ..
        } = self.layout;
        let seed = seed.ok_or_else(|| Error::invalid("the recording embeds no seed"))?;
        let [blue_reading, red_reading] = self.sides;
        let layout_for_ctx = Layout {
            kind: mechcore_document::DocumentKind::Layout,
            game_build: game_build.clone(),
            map: map.clone(),
            seed: Some(seed),
            round,
            sides: sides.clone(),
            structure_levels: structure_levels.clone(),
        };
        let blue = layout_for_ctx.blue().map_err(Error::invalid)?;
        let red = layout_for_ctx.red().map_err(Error::invalid)?;
        let outcome = if want_expanded {
            let bundle = self
                .expanded
                .ok_or_else(|| Error::internal("expanded reading missing ExpandedBundle"))?;
            let (blue_exps, blue_oils) = side_exp_and_oils(&self.catalog, blue, &blue_reading)?;
            let (red_exps, red_oils) = side_exp_and_oils(&self.catalog, red, &red_reading)?;
            let blue_side = outcome_side(&self.catalog, blue, blue_reading)?;
            let red_side = outcome_side(&self.catalog, red, red_reading)?;
            let ctx = ExpandedContext {
                catalog: &self.catalog,
                identities: &bundle.identities,
                layout: &layout_for_ctx,
                formations: &bundle.formations,
                opened: &bundle.opened,
                ended: &bundle.ended,
                shields: &bundle.shields,
                settlement: &bundle.settlement,
                expanded: &bundle.expanded,
                last: self.ticks,
            };
            build_expanded_outcome(
                &ctx,
                [blue_side.core_damage, red_side.core_damage],
                [&blue_exps, &red_exps],
                [&blue_oils, &red_oils],
            )?
        } else {
            FightOutcome {
                blue: outcome_side(&self.catalog, blue, blue_reading)?,
                red: outcome_side(&self.catalog, red, red_reading)?,
            }
        };
        let fight = Fight {
            kind: FightKind::Fight,
            game_build,
            map,
            seed,
            round,
            source: self.source,
            trajectory: self.hash.map(|hash| mechcore_document::fight::Trajectory {
                ticks: self.ticks,
                hash,
            }),
            // A recording answers queries; which ones a fixture asks is the
            // fixture's.
            asserts: Vec::new(),
            outcome,
            sides,
            structure_levels,
        };
        validate_fight_with(&self.catalog, &fight).map_err(|error| {
            Error::internal(format!("the fight read is not a valid fight: {error}"))
        })?;
        Ok(fight.normalized())
    }
}

fn side_exp_and_oils(
    catalog: &CompiledRules,
    side: &mechcore_document::Side,
    read: &SideReading,
) -> Result<(Vec<i32>, OilOutcomeMap), Error> {
    let answered = || Error::internal("a result was left unanswered with nothing unresolved");
    let exps = read
        .exp
        .iter()
        .map(|exp| exp.ok_or_else(answered))
        .collect::<Result<Vec<_>, _>>()?;
    let mut oils = BTreeMap::new();
    for ((ordinal, entry), outcome) in side.tactics.iter().enumerate().zip(&read.battle_skills) {
        let (retained, grid_rows) = outcome.as_ref().ok_or_else(answered)?;
        if scene::is_oil_release_entry(catalog, entry) {
            oils.insert(ordinal, (*retained, grid_rows.clone()));
        }
    }
    Ok((exps, oils))
}

/// Builds one side's `OutcomeSide` from the layout side and recorded readings.
fn outcome_side(
    catalog: &CompiledRules,
    side: &mechcore_document::Side,
    read: SideReading,
) -> Result<OutcomeSide, Error> {
    let answered = || Error::internal("a result was left unanswered with nothing unresolved");
    let core_damage = read.core_damage.ok_or_else(answered)?;
    let core_damage = i32::try_from(core_damage)
        .map_err(|_| Error::internal(format!("core damage {core_damage} is out of range")))?;

    let mut units = Vec::new();
    for (unit, exp) in side.units.iter().zip(read.exp) {
        let after = exp.ok_or_else(answered)?;
        let before = unit.exp.map_or(0, |e| e.current);
        if after != before {
            units.push(UnitOutcome {
                index: unit.index,
                exp: after,
                stats: None,
            });
        }
    }

    let mut shields = Vec::new();
    let mut interceptors = Vec::new();
    let mut missiles = Vec::new();
    for (contraption, retained) in side.contraptions.iter().zip(read.contraptions) {
        let retained = retained.ok_or_else(answered)?;
        if !retained {
            match scene::contraption_role(catalog, &contraption.type_name) {
                Some(ContraptionRole::Shield) => shields.push(ShieldOutcome {
                    source: ShieldSource::Contraption,
                    index: Some(contraption.index),
                    ordinal: None,
                    retained: false,
                    stats: None,
                }),
                Some(ContraptionRole::Interceptor) => interceptors.push(InterceptorOutcome {
                    index: contraption.index,
                    retained: false,
                    stats: None,
                }),
                Some(ContraptionRole::Missile) => missiles.push(MissileOutcome {
                    index: contraption.index,
                    retained: false,
                    stats: None,
                }),
                None => {
                    return Err(Error::internal(format!(
                        "unsupported contraption type {:?} in outcome",
                        contraption.type_name
                    )));
                }
            }
        }
    }

    let mut oils = Vec::new();
    for ((ordinal, entry), outcome) in side.tactics.iter().enumerate().zip(read.battle_skills) {
        let (retained, grid_rows) = outcome.ok_or_else(answered)?;
        if scene::is_shield_battle_skill_entry(catalog, entry) {
            if !retained {
                shields.push(ShieldOutcome {
                    source: ShieldSource::BattleSkill,
                    index: None,
                    ordinal: Some(ordinal),
                    retained: false,
                    stats: None,
                });
            }
            continue;
        }
        if scene::is_oil_release_entry(catalog, entry) {
            oils.push(OilOutcome {
                ordinal,
                grid_rows,
                retained,
            });
        }
    }

    Ok(OutcomeSide {
        core_damage,
        score: None,
        dynamic_score: None,
        turned_score: None,
        units,
        summons: Vec::new(),
        towers: Vec::new(),
        constructions: Vec::new(),
        shields,
        interceptors,
        missiles,
        oils,
    })
}

/// What the whole fight shows, beside its first and last snapshots.
struct Timeline {
    /// Every shield the fight held at any tick, as it was when first seen.
    shields: BTreeMap<u64, ShieldState>,
    expanded: Option<ExpandedEvidence>,
}

impl Timeline {
    fn read_expanded(
        reader: &dyn Recording,
        opened: &WorldSnapshot,
        ended: &WorldSnapshot,
    ) -> Result<Self, Error> {
        let last = reader.terminal_tick();
        let mut shields = BTreeMap::new();
        for shield in &opened.shields {
            shields.insert(shield.shield_id, shield.clone());
        }
        let mut expanded = ExpandedEvidence::default();
        for tick in FIRST_TICK..=last {
            let state_owned;
            let state = if tick == FIRST_TICK {
                opened
            } else if tick == last {
                ended
            } else {
                state_owned = scene::snapshot(reader, tick)?;
                &state_owned
            };
            let events = reader.events(tick).map_err(|error| {
                Error::invalid(format!("recording has no events at tick {tick}: {error}"))
            })?;

            expanded.record_tick(tick, state, &events.events, reader.identities());
            if events
                .events
                .iter()
                .any(|e| matches!(e.payload, EventPayload::ShieldCreated { .. }))
            {
                for shield in &state.shields {
                    shields
                        .entry(shield.shield_id)
                        .or_insert_with(|| shield.clone());
                }
            }
        }

        Ok(Self {
            shields,
            expanded: Some(expanded),
        })
    }
}

/// What every reading of one side is taken against.
struct Scene<'a> {
    formations: &'a BTreeMap<u64, (Side, i32)>,
    opened: &'a WorldSnapshot,
    ended: &'a WorldSnapshot,
    identities: &'a Identities,
}

/// The team a side is recorded under.
const fn team(side: Side) -> u32 {
    match side {
        Side::Blue => 0,
        Side::Red => 1,
    }
}

/// The native scores, recorded after exit independently of combat ticks.
fn scores(settlement: &crate::Settlement) -> Result<[Option<i64>; 2], Error> {
    settlement
        .validate()
        .map_err(|error| Error::invalid(error.to_string()))?;
    Ok([
        Some(i64::from(settlement.teams[0].score)),
        Some(i64::from(settlement.teams[1].score)),
    ])
}

/// Each unit's experience: layout before, recorded settlement after and maximum.
/// The first snapshot checks the layout pairing; no final value is inferred
/// from a combat snapshot or truncated by the consumer.
fn experience(
    catalog: &CompiledRules,
    side_layout: &mechcore_document::Side,
    side: Side,
    scene: &Scene,
    unresolved: &mut Vec<String>,
) -> Vec<Option<i32>> {
    let recorded = |snapshot: &WorldSnapshot, formation: u64| {
        snapshot
            .formations
            .iter()
            .find(|row| row.formation_id == formation)
            .copied()
    };
    let whole = |raw: i64| (raw % ONE == 0).then_some(raw / ONE);
    let gained = |raw: i64| if raw == -ONE { Some(0) } else { whole(raw) };
    side_layout
        .units
        .iter()
        .map(|placement| {
            let at = format!(
                "{} units index {} ({}) exp",
                side.name(),
                placement.index,
                placement.type_name
            );
            let answer = unit_experience(
                catalog,
                placement,
                side,
                scene,
                &recorded,
                [&gained, &gained, &whole],
            );
            answer
                .map_err(|reason| unresolved.push(format!("{at}: {reason}")))
                .ok()
        })
        .collect()
}

fn unit_experience(
    catalog: &CompiledRules,
    placement: &mechcore_document::UnitPlacement,
    side: Side,
    scene: &Scene,
    recorded: &dyn Fn(&WorldSnapshot, u64) -> Option<crate::FormationState>,
    [gained, final_value, whole]: [&dyn Fn(i64) -> Option<i64>; 3],
) -> Result<i32, String> {
    let formation = scene
        .formations
        .iter()
        .find(|(_, owner)| **owner == (side, placement.index))
        .map(|(formation, _)| *formation)
        .ok_or("no recorded formation is this placement's")?;
    let (Some(opened), Some(ended)) = (
        recorded(scene.opened, formation),
        recorded(scene.ended, formation),
    ) else {
        return Err(format!(
            "formation {formation} has no experience row at the first or the last tick"
        ));
    };
    let level = placement.level.unwrap_or(1);
    let bar = catalog
        .experience_full(&placement.type_name, level)
        .ok_or_else(|| format!("the table holds no bar for level {level}"))?;
    let before = placement.exp.map_or(0, |exp| exp.current);
    let to_i32 = |value: i64| i32::try_from(value).ok();
    let opened_with = gained(opened.experience).and_then(to_i32);
    if opened_with != Some(before) {
        return Err(format!(
            "formation {formation} opens the fight holding {} raw, and the layout says {before}",
            opened.experience
        ));
    }
    let maximum = whole(ended.max_experience).and_then(to_i32);
    if maximum != Some(bar) {
        return Err(format!(
            "formation {formation}'s bar is {} raw, and level {level}'s is {bar}",
            ended.max_experience
        ));
    }
    let after = final_value(ended.experience)
        .and_then(to_i32)
        .ok_or_else(|| {
            format!(
                "formation {formation} ends holding {} raw, which is no experience",
                ended.experience
            )
        })?;
    if after > bar {
        return Err(format!(
            "formation {formation} ends holding {after}, past its bar {bar}, which the build \
             does not allow"
        ));
    }
    if after < before {
        return Err(format!(
            "formation {formation} ends holding {after}, less than the {before} it opened with"
        ));
    }
    Ok(after)
}

/// Each deployment's retention, from the native final contraption records.
fn contraptions(
    side_layout: &mechcore_document::Side,
    side: Side,
    settlement: &crate::Settlement,
) -> Vec<Option<bool>> {
    let retained = &settlement.teams[side.seat()].retained_contraptions;
    side_layout
        .contraptions
        .iter()
        .map(|placed| Some(retained.binary_search(&placed.index).is_ok()))
        .collect()
}

/// Whether a shield stands at the end and carries into the next round.
fn stands(ended: &WorldSnapshot, shield: u64) -> bool {
    ended.shields.iter().any(|standing| {
        standing.shield_id == shield
            && standing.round_policy != ShieldRoundPolicy::DestroyAtRoundEnd
    })
}

/// Identify each standing object by its layout ordinal, including repeated
/// releases at exactly the same point.
fn battle_skills(
    catalog: &CompiledRules,
    side_layout: &mechcore_document::Side,
    side: Side,
    scene: &Scene,
    unresolved: &mut Vec<String>,
) -> Vec<Option<BattleSkillOutcomeReading>> {
    let ids = scene.identities;
    side_layout
        .tactics
        .iter()
        .enumerate()
        .map(|(at, entry)| {
            let answer = if scene::is_shield_battle_skill_entry(catalog, entry) {
                let retained = skill_shield(ids, team(side), at)
                    .is_some_and(|s| stands(scene.ended, s.shield_id));
                Ok((retained, BTreeMap::new()))
            } else if scene::is_oil_release_entry(catalog, entry) {
                oil(catalog, scene, side, at)
            } else {
                Ok((true, BTreeMap::new()))
            };
            answer
                .map_err(|reason| {
                    unresolved.push(format!(
                        "{} battle_skills[{at}] ({}): {reason}",
                        side.name(),
                        scene::battle_skill_label(entry)
                    ));
                })
                .ok()
        })
        .collect()
}

#[must_use]
pub(crate) fn skill_shield(
    ids: &Identities,
    team: u32,
    ordinal: usize,
) -> Option<&crate::ShieldIdentity> {
    let skill = ids
        .skills
        .iter()
        .find(|s| s.team_id == team && s.layout_ordinal as usize == ordinal);
    ids.shields.iter().find(|s| {
        s.team_id == team
            && match s.source {
                ShieldOrigin::CommanderSkill {
                    layout_ordinal: Some(at),
                    ..
                } => at as usize == ordinal,
                ShieldOrigin::CommanderSkill {
                    skill_id: Some(id), ..
                } => skill.is_some_and(|skill| skill.skill_id == id),
                _ => false,
            }
    })
}

fn oil(
    catalog: &CompiledRules,
    scene: &Scene,
    side: Side,
    ordinal: usize,
) -> Result<BattleSkillOutcomeReading, String> {
    let ids = scene.identities;
    let release = ids
        .skills
        .iter()
        .find(|s| s.team_id == team(side) && s.layout_ordinal as usize == ordinal)
        .ok_or("missing skill identity")?;
    let oil_spec = catalog.oil_power_spec(&release.name)?.ok_or_else(|| {
        format!(
            "battle skill {:?} is not an oil terrain power",
            release.name
        )
    })?;
    let expected_x = oil_spec.grid_size_x;
    let expected_y = oil_spec.grid_size_y;
    let mut grid_rows = BTreeMap::new();
    for terrain in &scene.ended.terrains {
        if terrain.terrain_type != TerrainType::Oil || terrain.remaining_rounds.unwrap_or(0) == 0 {
            continue;
        }
        let identity = ids
            .terrains
            .iter()
            .find(|t| t.terrain_id == terrain.terrain_id)
            .ok_or("missing terrain identity")?;
        let TerrainOrigin::BattleSkill {
            skill_id,
            sub_index: point,
        } = identity.origin
        else {
            continue;
        };
        if skill_id != release.skill_id {
            continue;
        }
        if point >= oil_spec.count {
            return Err(format!(
                "point {point} exceeds oil skill {:?} count {}",
                release.name, oil_spec.count
            ));
        }
        let rows = match &terrain.grid {
            None => Vec::new(),
            Some(grid)
                if grid.size_x == expected_x
                    && grid.size_y == expected_y
                    && grid.rows.len() == expected_x as usize =>
            {
                match side {
                    Side::Blue => grid.rows.clone(),
                    Side::Red => {
                        mechcore_document::rotate_oil_grid_rows_sized(&grid.rows, expected_y)
                    }
                }
            }
            Some(grid) => {
                return Err(format!(
                    "point {point}'s grid is {}x{}, expected {expected_x}x{expected_y} for {:?}",
                    grid.size_x, grid.size_y, release.name
                ));
            }
        };
        if grid_rows.insert(point, rows).is_some() {
            return Err(format!("point {point} is left twice"));
        }
    }
    Ok((!grid_rows.is_empty(), grid_rows))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{QVec3, SkillIdentity, TerrainGridState, TerrainIdentity, TerrainState};

    fn make_oil_scene(
        skill_type_id: u32,
        side: Side,
        sub_index: u32,
        grid_dim: u32,
        rows: Vec<u32>,
    ) -> (Identities, WorldSnapshot) {
        let identities = Identities {
            formations: Vec::new(),
            units: Vec::new(),
            buildings: Vec::new(),
            shields: Vec::new(),
            skills: vec![SkillIdentity {
                skill_id: 1,
                team_id: team(side),
                skill_type_id,
                name: "aa_oil".to_owned(),
                layout_ordinal: 0,
                positions: Vec::new(),
                trigger_tick: Some(0),
            }],
            terrains: vec![TerrainIdentity {
                terrain_id: 1,
                team_id: Some(team(side)),
                terrain_type: TerrainType::Oil,
                origin: TerrainOrigin::BattleSkill {
                    skill_id: 1,
                    sub_index,
                },
            }],
            missiles: Vec::new(),
        };
        let ended = WorldSnapshot {
            terrains: vec![TerrainState {
                applications: Vec::new(),
                terrain_id: 1,
                team_id: Some(team(side)),
                terrain_type: TerrainType::Oil,
                position: QVec3 { x: 0, y: 0, z: 0 },
                radius: 20 << 32,
                logic_lifetime: None,
                remaining_rounds: Some(1),
                grid: Some(TerrainGridState {
                    origin_x: 0,
                    origin_y: 0,
                    size_x: grid_dim,
                    size_y: grid_dim,
                    rows,
                }),
            }],
            ..WorldSnapshot::default()
        };
        (identities, ended)
    }

    #[test]
    fn oil_outcome_uses_source_power_grid_dimensions_and_count() {
        let mut rules = (*mechcore_modpack::testing::sandbox_pack().rules).clone();
        rules.tactics.insert(
            "aa_oil".to_owned(),
            serde_json::from_str(
                r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":2,"shape":{"type":"line","width":20,"length":60},"map_rule":"overlap"},"effect":{"category":"terrain","kind":"oil","count":4,"rounds":2,"start_time":0,"fire_life_time":8}}"#,
            )
            .unwrap(),
        );
        let catalog = CompiledRules::from_rules(Arc::new(rules), None).unwrap();
        let skill_type_id = u32::try_from(catalog.battle_skill_id("aa_oil").unwrap()).unwrap();
        let formations = BTreeMap::new();
        let empty = WorldSnapshot::default();
        let run = |side, sub_index, grid_dim, rows| {
            let (identities, ended) =
                make_oil_scene(skill_type_id, side, sub_index, grid_dim, rows);
            let scene = Scene {
                formations: &formations,
                opened: &empty,
                ended: &ended,
                identities: &identities,
            };
            oil(&catalog, &scene, side, 0)
        };

        let (retained, rows_b) = run(Side::Blue, 3, 8, vec![1, 0, 0, 0, 0, 0, 0, 0]).unwrap();
        assert!(retained);
        assert_eq!(rows_b[&3], vec![1, 0, 0, 0, 0, 0, 0, 0]);
        let (_, rows_r) = run(Side::Red, 0, 8, vec![1, 0, 0, 0, 0, 0, 0, 0]).unwrap();
        assert_eq!(rows_r[&0], vec![0, 0, 0, 0, 0, 0, 0, 1 << 7]);
        assert!(
            run(Side::Blue, 0, 12, vec![1; 12])
                .unwrap_err()
                .contains("expected 8x8")
        );
        assert!(
            run(Side::Blue, 4, 8, vec![1; 8])
                .unwrap_err()
                .contains("exceeds oil skill")
        );
    }
}
