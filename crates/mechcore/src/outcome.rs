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

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use mechcore_document::{
    BattleSkillEntry, Fight, FightHash, FightKind, FightOutcome, InterceptorOutcome, Layout,
    MissileOutcome, OilOutcome, OutcomeSide, Position, ShieldOutcome, ShieldSource, Source,
    Standing, UnitOutcome, reactor_damage,
};
use mechcore_mcfr::{
    EventPayload, McfrReader, ObjectKind, Producer, Recording, ShieldRoundPolicy, ShieldSourceKind,
    ShieldState, TerrainType, WorldSnapshot,
};
use mechcore_simulation::{CreatedUnitEvidence, ExpandedEvidence, MissileEvidence};

use crate::{
    cli::Failure,
    outcome_stats::{ExpandedContext, OilOutcomeMap, build_expanded_outcome},
    scene::{self, FIRST_TICK},
    side::Side,
};

/// `FPoint`'s one, the recording's fixed point.
const ONE: i64 = 1 << 32;

/// How far a Sticky Oil Bomb's point may stand from the line its control
/// points span, raw. The build steps along the line with a fixed-point square
/// root and clamp, so its five inner points differ slightly from linear
/// interpolation; this bound only refuses a point that belongs to no such
/// line.
const OIL_POINT_REACH: i64 = 1 << 16;

/// The seven points a Sticky Oil Bomb's line expands into.
const OIL_POINTS: i64 = 7;

/// A recording read for what its fight decided.
pub(crate) struct Reading {
    layout: Layout,
    source: Source,
    ticks: u32,
    hash: Option<FightHash>,
    sides: [SideReading; 2],
    expanded: Option<ExpandedBundle>,
    /// What this fight decided that the recording does not answer. A fight
    /// with an entry here converts to no fight document and settles no round.
    pub(crate) unresolved: Vec<String>,
}

struct ExpandedBundle {
    formations: BTreeMap<u64, (Side, i32)>,
    opened: WorldSnapshot,
    ended: WorldSnapshot,
    shields: BTreeMap<u64, ShieldState>,
    settlement: mechcore_mcfr::Settlement,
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

/// Opens a recording on disk.
///
/// # Errors
///
/// Returns a refusal when the file is not a recording this build reads.
pub(crate) fn open(path: &Path) -> Result<McfrReader, Failure> {
    McfrReader::open(path)
        .map_err(|error| Failure::refused(format!("cannot read {}: {error}", path.display())))
}

/// The fight document a recording on disk converts to.
///
/// # Errors
///
/// Returns a refusal when the file is not a recording this build reads, and
/// one naming everything the recording does not answer.
pub(crate) fn fight(path: &Path) -> Result<Fight, Failure> {
    read(&open(path)?)?.fight()
}

/// The expanded fight document a recording on disk converts to.
pub(crate) fn fight_expanded(path: &Path) -> Result<Fight, Failure> {
    read_expanded(&open(path)?)?.fight_expanded()
}

/// Reads a recording, open on disk or kept in memory, for what its fight
/// decided.
///
/// # Errors
///
/// Returns a failure when the recording's scene cannot be matched to the
/// layout it embeds.
pub(crate) fn read(reader: &dyn Recording) -> Result<Reading, Failure> {
    read_recording(reader, false)
}

/// Reads a recording with full per-tick expanded outcome evidence.
pub(crate) fn read_expanded(reader: &dyn Recording) -> Result<Reading, Failure> {
    read_recording(reader, true)
}

fn read_recording(reader: &dyn Recording, expanded: bool) -> Result<Reading, Failure> {
    let catalog =
        mechcore_document::CatalogRegistry::resolve_active_or_embedded(Some(reader.game_build()))
            .map_err(Failure::refused)?;
    catalog.scope_if_needed(|| {
        let layout = scene::layout(reader)?;
        let last = reader.terminal_tick();
        let opened = scene::snapshot(reader, FIRST_TICK)?;
        let ended = scene::snapshot(reader, last)?;
        let hash = Some(FightHash {
            profile: mechcore_mcfr::HASH_PROFILE.to_owned(),
            result: reader.hashes().result_hash.clone(),
        });
        let source = match reader.producer() {
            Producer::Game => Source::Game,
            Producer::Simulator => Source::Simulator,
        };
        let timeline = if expanded {
            Timeline::read_expanded(reader, &opened, &ended)?
        } else {
            Timeline::read(reader, &opened)?
        };
        read_parts(
            layout,
            &opened,
            ended,
            timeline,
            reader.settlement(),
            last,
            source,
            hash,
        )
    })
}

pub(crate) fn observed(
    layout: Layout,
    facts: mechcore_simulation::SettlementEvidence,
    tick: u32,
) -> Result<Fight, Failure> {
    let catalog =
        mechcore_document::CatalogRegistry::resolve_active_or_embedded(Some(&layout.game_build))
            .map_err(Failure::refused)?;
    catalog.scope_if_needed(|| {
        read_parts(
            layout,
            &facts.first,
            facts.last,
            Timeline {
                shields: facts.shields,
                expanded: None,
            },
            &facts.settlement,
            tick,
            Source::Simulator,
            None,
        )?
        .fight()
    })
}

pub(crate) fn observed_expanded(
    layout: Layout,
    facts: mechcore_simulation::SettlementEvidence,
    tick: u32,
) -> Result<Fight, Failure> {
    let catalog =
        mechcore_document::CatalogRegistry::resolve_active_or_embedded(Some(&layout.game_build))
            .map_err(Failure::refused)?;
    catalog.scope_if_needed(|| {
        read_parts(
            layout,
            &facts.first,
            facts.last,
            Timeline {
                shields: facts.shields,
                expanded: Some(facts.expanded),
            },
            &facts.settlement,
            tick,
            Source::Simulator,
            None,
        )?
        .fight_expanded()
    })
}

#[allow(clippy::too_many_arguments)]
fn read_parts(
    layout: Layout,
    opened: &WorldSnapshot,
    mut ended: WorldSnapshot,
    timeline: Timeline,
    settlement: &mechcore_mcfr::Settlement,
    last: u32,
    source: Source,
    hash: Option<FightHash>,
) -> Result<Reading, Failure> {
    ended.formations.clone_from(&settlement.formations);
    let formations = scene::formations(&layout, opened)?;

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
        timeline: &timeline,
    };
    let sides = Side::BOTH.map(|side| {
        let mut unresolved_here = Vec::new();
        let reading = SideReading {
            core_damage: damage[side.seat()],
            exp: experience(&layout, side, &scene, &mut unresolved_here),
            contraptions: contraptions(&layout, side, settlement),
            battle_skills: battle_skills(&layout, side, &scene, &mut unresolved_here),
        };
        (reading, unresolved_here)
    });
    let [(blue, blue_unresolved), (red, red_unresolved)] = sides;
    unresolved.extend(blue_unresolved);
    unresolved.extend(red_unresolved);
    let expanded = timeline.expanded.map(|exp| ExpandedBundle {
        formations,
        opened: opened.clone(),
        ended,
        shields: timeline.shields,
        settlement: settlement.clone(),
        expanded: exp,
    });
    Ok(Reading {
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
    pub(crate) fn fight(self) -> Result<Fight, Failure> {
        self.build_fight(false)
    }

    /// The expanded fight document with entity-level statistics.
    pub(crate) fn fight_expanded(self) -> Result<Fight, Failure> {
        self.build_fight(true)
    }

    fn build_fight(self, want_expanded: bool) -> Result<Fight, Failure> {
        if !self.unresolved.is_empty() {
            return Err(Failure::refused(format!(
                "the recording does not answer everything its fight decided: {}",
                self.unresolved.join("; ")
            )));
        }
        let Layout {
            game_build,
            map_id,
            seed,
            round,
            blue,
            red,
            ..
        } = self.layout;
        let seed = seed.ok_or_else(|| Failure::refused("the recording embeds no seed"))?;
        let [blue_reading, red_reading] = self.sides;
        let outcome = if want_expanded {
            let bundle = self
                .expanded
                .ok_or_else(|| Failure::failed("expanded reading missing ExpandedBundle"))?;
            let (blue_exps, blue_oils) = side_exp_and_oils(&blue, &blue_reading)?;
            let (red_exps, red_oils) = side_exp_and_oils(&red, &red_reading)?;
            let blue_side = outcome_side(&blue, blue_reading)?;
            let red_side = outcome_side(&red, red_reading)?;
            let layout_for_ctx = Layout {
                kind: mechcore_document::DocumentKind::Layout,
                game_build: game_build.clone(),
                map_id,
                seed: Some(seed),
                round,
                blue: blue.clone(),
                red: red.clone(),
            };
            let ctx = ExpandedContext {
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
                blue: outcome_side(&blue, blue_reading)?,
                red: outcome_side(&red, red_reading)?,
            }
        };
        let fight = Fight {
            kind: FightKind::Fight,
            game_build,
            map_id,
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
            blue,
            red,
        };
        mechcore_document::fight::validate(&fight).map_err(|error| {
            Failure::failed(format!("the fight read is not a valid fight: {error}"))
        })?;
        Ok(fight.normalized())
    }
}

fn side_exp_and_oils(
    side: &mechcore_document::Side,
    read: &SideReading,
) -> Result<(Vec<i32>, OilOutcomeMap), Failure> {
    let answered = || Failure::failed("a result was left unanswered with nothing unresolved");
    let exps = read
        .exp
        .iter()
        .map(|exp| exp.ok_or_else(answered))
        .collect::<Result<Vec<_>, _>>()?;
    let mut oils = BTreeMap::new();
    for ((ordinal, entry), outcome) in side
        .battle_skills
        .iter()
        .enumerate()
        .zip(&read.battle_skills)
    {
        let (retained, grid_rows) = outcome.as_ref().ok_or_else(answered)?;
        if let BattleSkillEntry::Release(release) = entry
            && release.type_name == "sticky_oil_bomb"
        {
            oils.insert(ordinal, (*retained, grid_rows.clone()));
        }
    }
    Ok((exps, oils))
}

/// Builds one side's `OutcomeSide` from the layout side and recorded readings.
fn outcome_side(side: &mechcore_document::Side, read: SideReading) -> Result<OutcomeSide, Failure> {
    let answered = || Failure::failed("a result was left unanswered with nothing unresolved");
    let core_damage = read.core_damage.ok_or_else(answered)?;
    let core_damage = i32::try_from(core_damage)
        .map_err(|_| Failure::failed(format!("core damage {core_damage} is out of range")))?;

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
            match contraption.type_name.as_str() {
                "shield" => shields.push(ShieldOutcome {
                    source: ShieldSource::Contraption,
                    index: Some(contraption.index),
                    ordinal: None,
                    retained: false,
                    stats: None,
                }),
                "interceptor" => interceptors.push(InterceptorOutcome {
                    index: contraption.index,
                    retained: false,
                    stats: None,
                }),
                "missile" => missiles.push(MissileOutcome {
                    index: contraption.index,
                    retained: false,
                    stats: None,
                }),
                other => {
                    return Err(Failure::failed(format!(
                        "unsupported contraption type {other:?} in outcome"
                    )));
                }
            }
        }
    }

    let mut oils = Vec::new();
    for ((ordinal, entry), outcome) in side
        .battle_skills
        .iter()
        .enumerate()
        .zip(read.battle_skills)
    {
        let (retained, grid_rows) = outcome.ok_or_else(answered)?;
        let is_shield = matches!(entry, BattleSkillEntry::Standing(Standing::Shield { .. }))
            || matches!(
                entry,
                BattleSkillEntry::Release(release) if release.type_name == "shield_airdrop"
            );
        if is_shield {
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
        if let BattleSkillEntry::Release(release) = entry
            && release.type_name == "sticky_oil_bomb"
        {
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
    fn read(reader: &dyn Recording, opened: &WorldSnapshot) -> Result<Self, Failure> {
        let mut timeline = Self {
            shields: BTreeMap::new(),
            expanded: None,
        };
        for shield in &opened.shields {
            timeline.shields.insert(shield.shield_id, shield.clone());
        }
        for tick in FIRST_TICK..=reader.terminal_tick() {
            let events = reader.events(tick).map_err(|error| {
                Failure::refused(format!("recording has no events at tick {tick}: {error}"))
            })?;
            let shielded = events.events.iter().any(|event| {
                event
                    .subject
                    .is_some_and(|subject| subject.kind == ObjectKind::Shield)
                    && matches!(event.payload, EventPayload::ShieldCreated { .. })
            });
            if !shielded {
                continue;
            }
            let state = scene::snapshot(reader, tick)?;
            for shield in state.shields {
                timeline.shields.entry(shield.shield_id).or_insert(shield);
            }
        }
        Ok(timeline)
    }

    fn read_expanded(
        reader: &dyn Recording,
        opened: &WorldSnapshot,
        ended: &WorldSnapshot,
    ) -> Result<Self, Failure> {
        let last = reader.terminal_tick();
        let mut shields = BTreeMap::new();
        for shield in &opened.shields {
            shields.insert(shield.shield_id, shield.clone());
        }
        let mut expanded = ExpandedEvidence::default();
        let mut last_team = BTreeMap::new();
        let mut missile_index: BTreeMap<u64, usize> = BTreeMap::new();

        for unit in &opened.live_units {
            last_team.insert(unit.unit_id, unit.original_team_id);
            expanded.units_seen_live.insert(unit.unit_id);
            expanded
                .unit_max_life
                .insert(unit.unit_id, unit.life.maximum);
        }
        for building in &opened.buildings {
            expanded
                .building_max_life
                .insert(building.building_id, building.life.maximum);
        }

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
                Failure::refused(format!("recording has no events at tick {tick}: {error}"))
            })?;

            record_expanded_tick(
                tick,
                &events.events,
                opened,
                state,
                &mut shields,
                &mut expanded,
                &mut last_team,
                &mut missile_index,
            );

            if tick == last {
                for building in &ended.buildings {
                    expanded
                        .building_max_life
                        .insert(building.building_id, building.life.maximum);
                }
            }
        }

        Ok(Self {
            shields,
            expanded: Some(expanded),
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn record_expanded_tick(
    tick: u32,
    tick_events: &[mechcore_mcfr::Event],
    opened: &WorldSnapshot,
    state: &WorldSnapshot,
    shields: &mut BTreeMap<u64, ShieldState>,
    expanded: &mut ExpandedEvidence,
    last_team: &mut BTreeMap<u64, u32>,
    missile_index: &mut BTreeMap<u64, usize>,
) {
    let shielded = tick_events.iter().any(|event| {
        event
            .subject
            .is_some_and(|subject| subject.kind == ObjectKind::Shield)
            && matches!(event.payload, EventPayload::ShieldCreated { .. })
    });
    if shielded {
        for shield in &state.shields {
            shields
                .entry(shield.shield_id)
                .or_insert_with(|| shield.clone());
        }
    }

    let mut same_tick_damage: BTreeMap<u64, i32> = BTreeMap::new();
    for event in tick_events {
        record_expanded_event(
            tick,
            event,
            tick_events,
            opened,
            state,
            shields,
            expanded,
            last_team,
            missile_index,
            &mut same_tick_damage,
        );
    }

    for unit in &state.live_units {
        expanded.units_seen_live.insert(unit.unit_id);
        if unit.rebirth_count > 0 && unit.team_id == unit.original_team_id {
            expanded.units_seen_reborn_on_orig.insert(unit.unit_id);
        }
        expanded
            .unit_max_life
            .insert(unit.unit_id, unit.life.maximum);
        if let Some(&prev) = last_team.get(&unit.unit_id) {
            if prev != unit.team_id {
                expanded
                    .unit_team_changes
                    .entry(unit.unit_id)
                    .or_default()
                    .push((tick, prev, unit.team_id));
                last_team.insert(unit.unit_id, unit.team_id);
            }
        } else {
            last_team.insert(unit.unit_id, unit.team_id);
        }
    }

    for (uid, dmg) in same_tick_damage {
        if expanded
            .unit_deaths
            .get(&uid)
            .is_some_and(|ticks| ticks.contains(&tick))
            && !expanded.units_seen_live.contains(&uid)
        {
            expanded.unit_max_life.entry(uid).or_insert(dmg);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn record_expanded_event(
    tick: u32,
    event: &mechcore_mcfr::Event,
    tick_events: &[mechcore_mcfr::Event],
    opened: &WorldSnapshot,
    state: &WorldSnapshot,
    shields: &BTreeMap<u64, ShieldState>,
    expanded: &mut ExpandedEvidence,
    last_team: &mut BTreeMap<u64, u32>,
    missile_index: &mut BTreeMap<u64, usize>,
    same_tick_damage: &mut BTreeMap<u64, i32>,
) {
    match event.payload {
        EventPayload::UnitCreated {
            formation_id,
            position,
            team_id,
            unit_type_id,
        } => {
            if let Some(subj) = event.subject
                && subj.kind == ObjectKind::Unit
            {
                expanded.unit_created.push(CreatedUnitEvidence {
                    unit_id: subj.id,
                    formation_id,
                    team_id,
                    unit_type_id,
                    tick,
                    position,
                });
                last_team.entry(subj.id).or_insert(team_id);
            }
        }
        EventPayload::BuildingDestroyed { .. } => {
            if let Some(subj) = event.subject
                && subj.kind == ObjectKind::Building
            {
                expanded
                    .building_destroyed_tick
                    .entry(subj.id)
                    .or_insert(tick);
            }
        }
        EventPayload::ShieldDestroyed { .. } => {
            if let Some(subj) = event.subject
                && subj.kind == ObjectKind::Shield
            {
                expanded
                    .shield_destroyed_tick
                    .entry(subj.id)
                    .or_insert(tick);
            }
        }
        EventPayload::Damage { amount, .. } => {
            if let Some(tgt) = event.target
                && tgt.kind == ObjectKind::Unit
            {
                *same_tick_damage.entry(tgt.id).or_default() += amount;
            }
            record_expanded_missile_event(
                tick,
                event,
                tick_events,
                opened,
                state,
                shields,
                last_team,
                expanded,
                missile_index,
            );
        }
        EventPayload::UnitDied { .. } => {
            if let Some(subj) = event.subject
                && subj.kind == ObjectKind::Unit
            {
                expanded.unit_deaths.entry(subj.id).or_default().push(tick);
            }
            record_expanded_missile_event(
                tick,
                event,
                tick_events,
                opened,
                state,
                shields,
                last_team,
                expanded,
                missile_index,
            );
        }
        _ => record_expanded_missile_event(
            tick,
            event,
            tick_events,
            opened,
            state,
            shields,
            last_team,
            expanded,
            missile_index,
        ),
    }
}

fn resolve_same_tick_recorded_missile(
    subj: mechcore_mcfr::ObjectRef,
    target: Option<mechcore_mcfr::ObjectRef>,
    tick_events: &[mechcore_mcfr::Event],
    opened: &WorldSnapshot,
    shields: &BTreeMap<u64, ShieldState>,
    last_team: &BTreeMap<u64, u32>,
) -> Option<(u32, mechcore_mcfr::QVec3)> {
    let mechcore_mcfr::Event {
        payload:
            EventPayload::ProjectileRemoved {
                position,
                absorbed_by,
                ..
            },
        ..
    } = tick_events.iter().find(|ev| {
        ev.subject == Some(subj) && matches!(ev.payload, EventPayload::ProjectileRemoved { .. })
    })?
    else {
        return None;
    };
    let enemy_team = match target {
        Some(t) if t.kind == ObjectKind::Unit => last_team.get(&t.id).copied(),
        Some(t) if t.kind == ObjectKind::Building => opened
            .buildings
            .iter()
            .find(|b| b.building_id == t.id)
            .map(|b| b.team_id),
        _ => None,
    }
    .or_else(|| {
        absorbed_by.and_then(|ab| {
            if ab.kind == ObjectKind::Shield {
                shields.get(&ab.id).map(|s| s.team_id)
            } else {
                None
            }
        })
    });
    enemy_team.map(|et| (u32::from(et == 0), *position))
}

#[allow(clippy::too_many_arguments)]
fn record_expanded_missile_event(
    tick: u32,
    event: &mechcore_mcfr::Event,
    tick_events: &[mechcore_mcfr::Event],
    opened: &WorldSnapshot,
    state: &WorldSnapshot,
    shields: &BTreeMap<u64, ShieldState>,
    last_team: &BTreeMap<u64, u32>,
    expanded: &mut ExpandedEvidence,
    missile_index: &mut BTreeMap<u64, usize>,
) {
    match event.payload {
        EventPayload::ProjectileReleased {
            skill_slot: None,
            weapon_index: None,
        } if event.source.is_none() => {
            if let Some(subj) = event.subject
                && subj.kind == ObjectKind::Projectile
            {
                let resolved = if let Some(proj) = state
                    .projectiles
                    .iter()
                    .find(|p| p.projectile_id == subj.id)
                {
                    Some((proj.team_id, proj.position))
                } else {
                    resolve_same_tick_recorded_missile(
                        subj,
                        event.target,
                        tick_events,
                        opened,
                        shields,
                        last_team,
                    )
                };

                if let Some((team_id, spawn_position)) = resolved {
                    let idx = expanded.missiles.len();
                    expanded.missiles.push(MissileEvidence {
                        projectile_id: subj.id,
                        team_id,
                        triggered_tick: tick,
                        resolved_tick: None,
                        spawn_position,
                        target: event.target,
                        damage_real: 0,
                        kills: 0,
                        intercepted: false,
                        absorbed_by: None,
                    });
                    missile_index.insert(subj.id, idx);
                }
            }
        }
        EventPayload::Damage { amount, .. } => {
            if let Some(src) = event.source
                && src.kind == ObjectKind::Projectile
                && let Some(&idx) = missile_index.get(&src.id)
            {
                expanded.missiles[idx].damage_real += i64::from(amount);
            }
        }
        EventPayload::UnitDied { .. } => {
            if let Some(src) = event.source
                && src.kind == ObjectKind::Projectile
                && let Some(&idx) = missile_index.get(&src.id)
            {
                expanded.missiles[idx].kills += 1;
            }
        }
        EventPayload::ProjectileRemoved {
            absorbed_by,
            intercepted,
            ..
        } => {
            if let Some(subj) = event.subject
                && subj.kind == ObjectKind::Projectile
                && let Some(&idx) = missile_index.get(&subj.id)
            {
                expanded.missiles[idx].resolved_tick = Some(tick);
                expanded.missiles[idx].intercepted = intercepted;
                expanded.missiles[idx].absorbed_by = absorbed_by;
            }
        }
        _ => {}
    }
}

/// What every reading of one side is taken against.
struct Scene<'a> {
    formations: &'a BTreeMap<u64, (Side, i32)>,
    opened: &'a WorldSnapshot,
    ended: &'a WorldSnapshot,
    timeline: &'a Timeline,
}

/// The team a side is recorded under.
const fn team(side: Side) -> u32 {
    match side {
        Side::Blue => 0,
        Side::Red => 1,
    }
}

/// Where a layout position stands in the world, in the recording's raw fixed
/// point.
fn raw(position: Position, side: Side) -> (i64, i64) {
    let (x, z) = scene::world(position, side);
    (x * ONE, z * ONE)
}

/// The native scores, recorded after exit independently of combat ticks.
fn scores(settlement: &mechcore_mcfr::Settlement) -> Result<[Option<i64>; 2], Failure> {
    settlement
        .validate()
        .map_err(|error| Failure::refused(error.to_string()))?;
    Ok([
        Some(i64::from(settlement.teams[0].score)),
        Some(i64::from(settlement.teams[1].score)),
    ])
}

/// Each unit's experience: layout before, recorded settlement after and maximum.
/// The first snapshot checks the layout pairing; no final value is inferred
/// from a combat snapshot or truncated by the consumer.
fn experience(
    layout: &Layout,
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
    scene::units_of(layout, side)
        .iter()
        .map(|placement| {
            let at = format!(
                "{} units index {} ({}) exp",
                side.name(),
                placement.index,
                placement.type_name
            );
            let answer = unit_experience(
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
    placement: &mechcore_document::UnitPlacement,
    side: Side,
    scene: &Scene,
    recorded: &dyn Fn(&WorldSnapshot, u64) -> Option<mechcore_mcfr::FormationState>,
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
    let bar = mechcore_document::experience::full(&placement.type_name, level)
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
    layout: &Layout,
    side: Side,
    settlement: &mechcore_mcfr::Settlement,
) -> Vec<Option<bool>> {
    let retained = &settlement.teams[side.seat()].retained_contraptions;
    scene::side_of(layout, side)
        .contraptions
        .iter()
        .map(|placed| Some(retained.binary_search(&placed.index).is_ok()))
        .collect()
}

/// Whether the shield standing at `position` when the fight opens still
/// stands when it ends.
///
/// A shield stands until it is destroyed and resets between rounds, so one
/// the recording still holds at its last tick carries on, spent or not; one
/// the build destroys as the round ends does not. `taken` are shields another
/// entry already answers for.
fn standing_shield(
    scene: &Scene,
    side: Side,
    source: ShieldSourceKind,
    position: (i64, i64),
    taken: &[u64],
) -> Result<bool, String> {
    let found: Vec<&ShieldState> = scene
        .opened
        .shields
        .iter()
        .filter(|shield| {
            shield.team_id == team(side)
                && shield.source_kind == source
                && (shield.position.x, shield.position.z) == position
                && !taken.contains(&shield.shield_id)
        })
        .collect();
    let [shield] = found[..] else {
        return Err(format!(
            "the fight opens with {} shields of its kind where it stands",
            found.len()
        ));
    };
    Ok(stands(scene.ended, shield.shield_id))
}

/// Whether a shield stands at the end and carries into the next round.
fn stands(ended: &WorldSnapshot, shield: u64) -> bool {
    ended.shields.iter().any(|standing| {
        standing.shield_id == shield
            && standing.round_policy != ShieldRoundPolicy::DestroyAtRoundEnd
    })
}

/// Each `battle_skills` entry with what the fight left of it.
///
/// A standing shield is read as a shield contraption is, from the shields of
/// the commander-skill source. A standing oil area is in its last round and
/// carries nothing. A Shield Airdrop released this round is retained when a
/// commander-skill shield of the side stands where it was released at the
/// end; a Sticky Oil Bomb released this round leaves the points of its line
/// the fight created and still holds as oil that outlives the round. Every
/// other release carries nothing.
fn battle_skills(
    layout: &Layout,
    side: Side,
    scene: &Scene,
    unresolved: &mut Vec<String>,
) -> Vec<Option<BattleSkillOutcomeReading>> {
    let entries = &scene::side_of(layout, side).battle_skills;
    // A shield a standing entry answers for is not also a release's.
    let mut standing_ids = Vec::new();
    for entry in entries {
        if let BattleSkillEntry::Standing(Standing::Shield { position }) = entry {
            let position = raw(*position, side);
            standing_ids.extend(
                scene
                    .opened
                    .shields
                    .iter()
                    .filter(|shield| {
                        shield.team_id == team(side)
                            && shield.source_kind == ShieldSourceKind::CommanderSkill
                            && (shield.position.x, shield.position.z) == position
                    })
                    .map(|shield| shield.shield_id),
            );
        }
    }
    // Where this round's Shield Airdrops dropped, and how many at each place.
    let place = |positions: &[Position]| -> Vec<(i32, i32)> {
        positions
            .iter()
            .map(|position| (position.x, position.y))
            .collect()
    };
    let mut dropped_at: BTreeMap<Vec<(i32, i32)>, usize> = BTreeMap::new();
    for entry in entries {
        if let BattleSkillEntry::Release(release) = entry
            && release.type_name == "shield_airdrop"
        {
            *dropped_at.entry(place(&release.positions)).or_default() += 1;
        }
    }
    entries
        .iter()
        .enumerate()
        .map(|(at, entry)| {
            let answer = match entry {
                BattleSkillEntry::Standing(standing) => match standing {
                    Standing::Shield { position } => standing_shield(
                        scene,
                        side,
                        ShieldSourceKind::CommanderSkill,
                        raw(*position, side),
                        &[],
                    )
                    .map(|retained| (retained, BTreeMap::new())),
                    Standing::Oil(_) => Ok((true, BTreeMap::new())),
                },
                BattleSkillEntry::Release(release) => match release.type_name.as_str() {
                    "shield_airdrop" if dropped_at[&place(&release.positions)] > 1 => Err(
                        "another Shield Airdrop is released at the same place, and one shield \
                         there cannot answer for both"
                            .to_owned(),
                    ),
                    "shield_airdrop" => airdrop(scene, side, &release.positions, &standing_ids)
                        .map(|retained| (retained, BTreeMap::new())),
                    "sticky_oil_bomb" => oil(scene, side, &release.positions),
                    _ => Ok((true, BTreeMap::new())),
                },
            };
            answer
                .map_err(|reason| {
                    unresolved.push(format!(
                        "{} battle_skills[{at}] ({}): {reason}",
                        side.name(),
                        entry_name(entry)
                    ));
                })
                .ok()
        })
        .collect()
}

fn entry_name(entry: &BattleSkillEntry) -> &str {
    match entry {
        BattleSkillEntry::Release(release) => &release.type_name,
        BattleSkillEntry::Standing(Standing::Shield { .. }) => "shield_airdrop",
        BattleSkillEntry::Standing(Standing::Oil(_)) => "sticky_oil_bomb",
    }
}

/// Whether the shield a Shield Airdrop released this round stands at the
/// fight's end: a commander-skill shield of the side, at the release's one
/// position, that no standing entry answers for. The fight may have made
/// one and destroyed it, or never made one; either way none stands.
fn airdrop(
    scene: &Scene,
    side: Side,
    positions: &[Position],
    standing: &[u64],
) -> Result<bool, String> {
    let [position] = positions else {
        return Err(format!(
            "a release names {} positions, and a Shield Airdrop drops one shield",
            positions.len()
        ));
    };
    let position = raw(*position, side);
    let made: Vec<u64> = scene
        .timeline
        .shields
        .values()
        .filter(|shield| {
            shield.team_id == team(side)
                && shield.source_kind == ShieldSourceKind::CommanderSkill
                && (shield.position.x, shield.position.z) == position
                && !standing.contains(&shield.shield_id)
        })
        .map(|shield| shield.shield_id)
        .collect();
    if made.len() > 1 {
        return Err(format!(
            "the fight made {} shields where it dropped one",
            made.len()
        ));
    }
    Ok(made.iter().any(|shield| stands(scene.ended, *shield)))
}

/// What a Sticky Oil Bomb released this round leaves: whether any of its
/// points does, and `grid_rows` for those that do, in the side's own frame.
///
/// Its seven points lie on the line between its two positions, and each the
/// fight created is an oil terrain of the side at one of them. One that still
/// stands at the end with a round left to run carries into the next round,
/// whole when it holds no grid, and as its grid's rows when it does.
fn oil(
    scene: &Scene,
    side: Side,
    positions: &[Position],
) -> Result<(bool, BTreeMap<u32, Vec<u32>>), String> {
    let [start, end] = positions else {
        return Err(format!(
            "a release names {} positions, and a Sticky Oil Bomb's line two",
            positions.len()
        ));
    };
    let (start, end) = (raw(*start, side), raw(*end, side));
    let points: Vec<(i64, i64)> = (0..OIL_POINTS)
        .map(|index| {
            let along = |from: i64, to: i64| {
                let step = i128::from(to - from) * i128::from(index) / i128::from(OIL_POINTS - 1);
                from + i64::try_from(step).unwrap_or(0)
            };
            (along(start.0, end.0), along(start.1, end.1))
        })
        .collect();
    let there_before: BTreeSet<u64> = scene
        .opened
        .terrains
        .iter()
        .map(|terrain| terrain.terrain_id)
        .collect();
    let mut grid_rows = BTreeMap::new();
    for terrain in scene.ended.terrains.iter().filter(|terrain| {
        terrain.terrain_type == TerrainType::Oil
            && terrain.team_id == Some(team(side))
            && !there_before.contains(&terrain.terrain_id)
    }) {
        let beside: Vec<usize> = points
            .iter()
            .enumerate()
            .filter(|(_, point)| {
                (terrain.position.x - point.0).abs() <= OIL_POINT_REACH
                    && (terrain.position.z - point.1).abs() <= OIL_POINT_REACH
            })
            .map(|(index, _)| index)
            .collect();
        let point = match beside[..] {
            [] => continue,
            [point] => u32::try_from(point).unwrap_or(u32::MAX),
            _ => {
                return Err(format!(
                    "an oil terrain stands on points {beside:?} at once"
                ));
            }
        };
        if terrain.remaining_rounds.unwrap_or(0) == 0 {
            continue;
        }
        let rows = match &terrain.grid {
            None => Vec::new(),
            Some(grid) if grid.size_x == 12 && grid.size_y == 12 && grid.rows.len() == 12 => {
                match side {
                    Side::Blue => grid.rows.clone(),
                    Side::Red => mechcore_document::rotate_oil_grid_rows(&grid.rows),
                }
            }
            Some(grid) => {
                return Err(format!(
                    "point {point}'s grid is {}x{}, and an oil point's is 12x12",
                    grid.size_x, grid.size_y
                ));
            }
        };
        if grid_rows.insert(point, rows).is_some() {
            return Err(format!("point {point} is left twice"));
        }
    }
    Ok((!grid_rows.is_empty(), grid_rows))
}
