//! Streaming frame interface (`FrameSink`) and validation helpers.
//!
//! See `docs/spec/mcfr/stream.md` for the lifecycle, poisoning, early-stop, and
//! identity-delta contract.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ops::ControlFlow,
};

use serde::{Deserialize, Serialize};

use crate::{
    BuildingIdentity, DurableContext, Error, FormationIdentity, FormationState, Identities,
    MissileIdentity, Producer, Result, Settlement, ShieldIdentity, SkillIdentity, TerrainIdentity,
    TickFrame, UnitIdentity, WorldSnapshot, validate_event_refs,
};

/// Immutable header delivered once at stream start (`FrameSink::on_start`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameHeader {
    pub producer: Producer,
    pub game_build: String,
    pub pack_fingerprint: Option<String>,
    pub context: DurableContext,
}

impl FrameHeader {
    /// Validates `context`, `game_build`, and `pack_fingerprint` consistency.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] if any required header invariant is violated.
    pub fn validate(&self) -> Result<()> {
        self.context.validate()?;
        if self.game_build.trim().is_empty() {
            return Err(Error::invalid("frame header game_build must not be empty"));
        }
        if self.context.match_seed == 0 {
            return Err(Error::invalid(
                "frame header durable context match_seed must be non-zero",
            ));
        }
        if let Some(fingerprint) = &self.pack_fingerprint
            && (fingerprint.len() != 64
                || !fingerprint
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        {
            return Err(Error::invalid(
                "frame header pack_fingerprint must be a 64-character lowercase hex string",
            ));
        }
        Ok(())
    }
}

/// Optional incremental entity identity batch emitted before or alongside ticks
/// (`FrameSink::on_identity_delta`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdentityDelta {
    pub buildings: Vec<BuildingIdentity>,
    pub formations: Vec<FormationIdentity>,
    pub missiles: Vec<MissileIdentity>,
    pub shields: Vec<ShieldIdentity>,
    pub skills: Vec<SkillIdentity>,
    pub terrains: Vec<TerrainIdentity>,
    pub units: Vec<UnitIdentity>,
}

impl IdentityDelta {
    /// Returns `true` when all seven identity categories are empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.buildings.is_empty()
            && self.formations.is_empty()
            && self.missiles.is_empty()
            && self.shields.is_empty()
            && self.skills.is_empty()
            && self.terrains.is_empty()
            && self.units.is_empty()
    }
}

/// Structured reason why a frame stream aborted before [`FrameSink::on_finish`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AbortReason {
    /// Caller cancelled via cooperative cancellation token.
    Cancelled,
    /// Downstream sink returned `ControlFlow::Break(())` in [`FrameSink::on_tick`].
    EarlyStop,
    /// Live recorder was preempted by a higher-priority request.
    Evicted,
    /// Producer encountered an error, timeout, validation failure, or refusal.
    ProducerFailed(String),
}

/// Unified single-consumption consumer contract for canonical per-tick combat frames.
///
/// Lifecycle state machine: `Ready -> Streaming -> Finished | Aborted`. Any
/// method returning `Err` poisons the sink; subsequent non-`on_abort` calls
/// must fail closed with [`Error::Invalid`].
pub trait FrameSink: Sized {
    type Output;

    /// Called once before any tick or identity delta with immutable stream metadata.
    ///
    /// # Errors
    ///
    /// Returns an error if called more than once, if `header` fails validation,
    /// or if sink initialization fails.
    fn on_start(&mut self, header: &FrameHeader) -> Result<()>;

    /// Optional incremental identity hook called at `tick >= 0` (`0` for
    /// opening deployment, `tick >= 1` for entities created on `tick`).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] if called before `on_start`, if `tick` moves
    /// backwards, or if an entity is redeclared with conflicting attributes.
    fn on_identity_delta(&mut self, _tick: u32, _delta: &IdentityDelta) -> Result<()> {
        Ok(())
    }

    /// Consumes one strictly sequential, canonicalized logical tick (`0..=N`).
    ///
    /// Tick `0` is the combat-entry state `S(0)` with empty `events`; ticks
    /// `1..=N` are advancing combat ticks. Returning `Ok(ControlFlow::Break(()))`
    /// requests a clean early stop; the producer must call [`Self::on_abort`]
    /// with [`AbortReason::EarlyStop`] and must not call [`Self::on_finish`].
    ///
    /// # Errors
    ///
    /// Returns an error on lifecycle violation, non-sequential `tick`,
    /// non-canonical snapshot, invalid object keys/references, or sink failure.
    fn on_tick(&mut self, frame: &TickFrame) -> Result<ControlFlow<()>>;

    /// Completes the stream after natural settlement (`N >= 1`) with the
    /// authoritative full [`Identities`] manifest and [`Settlement`].
    ///
    /// # Errors
    ///
    /// Returns an error on zero-tick completion, poisoned state, invalid
    /// settlement or identities, or commit failure.
    fn on_finish(self, identities: &Identities, settlement: &Settlement) -> Result<Self::Output>;

    /// Aborts the stream before [`Self::on_finish`], releasing temporary
    /// resources without publishing partial outputs.
    fn on_abort(self, _reason: AbortReason) {}
}

/// Reusable sink lifecycle state machine for [`FrameSink`] implementations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SinkState {
    Ready,
    Streaming,
    Stopped,
    Poisoned,
}

/// Validates tick sequencing, canonical snapshot ordering, object key
/// uniqueness, and event reference validity for a [`TickFrame`].
///
/// # Errors
///
/// Returns [`Error::Invalid`] if any precondition fails.
pub fn validate_tick_frame(frame: &TickFrame, expected_tick: u32) -> Result<()> {
    validate_tick_parts(frame.tick, expected_tick, &frame.state, &frame.events)
}

/// Validates tick sequencing, canonical snapshot ordering, object key
/// uniqueness, and event reference validity from borrowed tick components.
///
/// # Errors
///
/// Returns [`Error::Invalid`] if any precondition fails.
pub fn validate_tick_parts(
    tick: u32,
    expected_tick: u32,
    state: &WorldSnapshot,
    events: &crate::TransitionEvents,
) -> Result<()> {
    if tick != expected_tick {
        return Err(Error::invalid(format!(
            "expected tick {expected_tick}, received tick {tick}"
        )));
    }
    if tick == 0 {
        if !events.events.is_empty() {
            return Err(Error::invalid("tick 0 must have no events"));
        }
        if !state.projectiles.is_empty() || !state.rebirths.is_empty() {
            return Err(Error::invalid(
                "tick 0 must have no projectiles or rebirths",
            ));
        }
    }
    if !state.is_canonical() {
        return Err(Error::invalid("snapshot is not in canonical order"));
    }
    state.object_keys()?;
    for event in &events.events {
        validate_event_refs(event)?;
    }
    Ok(())
}

/// Validates that `settlement` is structurally valid and that its formation
/// roster matches the terminal tick's `last_formations`
/// (`(formation_id, team_id, max_experience)`).
///
/// # Errors
///
/// Returns [`Error::Invalid`] when `settlement` fails validation or disagrees
/// with `last_formations`.
pub fn validate_settlement_formations(
    last_formations: &[FormationState],
    settlement: &Settlement,
) -> Result<()> {
    settlement.validate()?;
    if settlement
        .formations
        .iter()
        .map(|f| (f.formation_id, f.team_id, f.max_experience))
        .ne(last_formations
            .iter()
            .map(|f| (f.formation_id, f.team_id, f.max_experience)))
    {
        return Err(Error::invalid(
            "settlement must contain every terminal formation with its identity and bar",
        ));
    }
    Ok(())
}

/// Tracks incremental [`IdentityDelta`] announcements so sinks can reject
/// backwards ticks, conflicting redeclarations, or terminal [`Identities`]
/// missing previously announced entries.
#[derive(Clone, Debug, Default)]
pub struct IdentityDeltaTracker {
    last_delta_tick: Option<u32>,
    buildings: BTreeMap<u64, BuildingIdentity>,
    formations: BTreeMap<u64, FormationIdentity>,
    missiles: BTreeMap<u64, MissileIdentity>,
    shields: BTreeMap<u64, ShieldIdentity>,
    skills: BTreeMap<u64, SkillIdentity>,
    terrains: BTreeMap<u64, TerrainIdentity>,
    units: BTreeMap<u64, UnitIdentity>,
}

impl IdentityDeltaTracker {
    /// Returns `true` when no delta entries have been recorded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.buildings.is_empty()
            && self.formations.is_empty()
            && self.missiles.is_empty()
            && self.shields.is_empty()
            && self.skills.is_empty()
            && self.terrains.is_empty()
            && self.units.is_empty()
    }

    /// Records one `on_identity_delta(tick, delta)` batch after checking
    /// monotonic tick progression and conflict-free immutable fields.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] if `tick` moves backwards relative to
    /// `current_tick` or a previous delta, or if an entity conflicts with a
    /// prior declaration.
    pub fn record(&mut self, tick: u32, current_tick: u32, delta: &IdentityDelta) -> Result<()> {
        if tick < current_tick || self.last_delta_tick.is_some_and(|prev| tick < prev) {
            return Err(Error::invalid(format!(
                "identity delta tick {tick} moved backwards"
            )));
        }
        self.last_delta_tick = Some(tick);

        for b in &delta.buildings {
            let key = b
                .members
                .iter()
                .copied()
                .min()
                .ok_or_else(|| Error::invalid("building identity delta has empty members"))?;
            insert_exact(&mut self.buildings, key, b, "building")?;
        }
        for f in &delta.formations {
            insert_exact(&mut self.formations, f.formation_id, f, "formation")?;
        }
        for m in &delta.missiles {
            insert_exact(&mut self.missiles, m.projectile_id, m, "missile")?;
        }
        for s in &delta.shields {
            insert_compat(
                &mut self.shields,
                s.shield_id,
                s,
                "shield",
                shields_compatible,
                |p, n| {
                    if p.initial_max_energy.is_none() {
                        p.initial_max_energy = n.initial_max_energy;
                    }
                },
            )?;
        }
        for sk in &delta.skills {
            insert_compat(
                &mut self.skills,
                sk.skill_id,
                sk,
                "skill",
                skills_compatible,
                |p, n| {
                    if p.trigger_tick.is_none() {
                        p.trigger_tick = n.trigger_tick;
                    }
                },
            )?;
        }
        for t in &delta.terrains {
            insert_exact(&mut self.terrains, t.terrain_id, t, "terrain")?;
        }
        for u in &delta.units {
            insert_compat(
                &mut self.units,
                u.unit_id,
                u,
                "unit",
                units_compatible,
                |p, n| {
                    if p.initial_max_life.is_none() {
                        p.initial_max_life = n.initial_max_life;
                    }
                },
            )?;
        }
        Ok(())
    }

    /// Verifies that every entry previously declared via `on_identity_delta`
    /// is present and consistent in the authoritative terminal `identities`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] if any previously declared entry is missing
    /// or conflicts with `identities`.
    pub fn verify_subset_of(&self, identities: &Identities) -> Result<()> {
        if self.is_empty() {
            return Ok(());
        }
        verify_entries(
            &self.buildings,
            &identities.buildings,
            |b| b.members.iter().copied().min(),
            |a, b| a == b,
            "building",
        )?;
        verify_entries(
            &self.formations,
            &identities.formations,
            |f| Some(f.formation_id),
            |a, b| a == b,
            "formation",
        )?;
        verify_entries(
            &self.missiles,
            &identities.missiles,
            |m| Some(m.projectile_id),
            |a, b| a == b,
            "missile",
        )?;
        verify_entries(
            &self.shields,
            &identities.shields,
            |s| Some(s.shield_id),
            shields_terminal_compatible,
            "shield",
        )?;
        verify_entries(
            &self.skills,
            &identities.skills,
            |s| Some(s.skill_id),
            skills_terminal_compatible,
            "skill",
        )?;
        verify_entries(
            &self.terrains,
            &identities.terrains,
            |t| Some(t.terrain_id),
            |a, b| a == b,
            "terrain",
        )?;
        verify_entries(
            &self.units,
            &identities.units,
            |u| Some(u.unit_id),
            units_terminal_compatible,
            "unit",
        )
    }
}

fn insert_exact<T: Clone + PartialEq>(
    map: &mut BTreeMap<u64, T>,
    id: u64,
    item: &T,
    label: &str,
) -> Result<()> {
    if let Some(prev) = map.get(&id) {
        if prev != item {
            return Err(Error::invalid(format!(
                "conflicting {label} identity delta for {label} {id}"
            )));
        }
    } else {
        map.insert(id, item.clone());
    }
    Ok(())
}

fn insert_compat<T: Clone>(
    map: &mut BTreeMap<u64, T>,
    id: u64,
    item: &T,
    label: &str,
    compatible: impl Fn(&T, &T) -> bool,
    merge: impl Fn(&mut T, &T),
) -> Result<()> {
    if let Some(prev) = map.get_mut(&id) {
        if !compatible(prev, item) {
            return Err(Error::invalid(format!(
                "conflicting {label} identity delta for {label} {id}"
            )));
        }
        merge(prev, item);
    } else {
        map.insert(id, item.clone());
    }
    Ok(())
}

fn verify_entries<T>(
    expected: &BTreeMap<u64, T>,
    actual: &[T],
    key: impl Fn(&T) -> Option<u64>,
    compatible: impl Fn(&T, &T) -> bool,
    label: &str,
) -> Result<()> {
    if expected.is_empty() {
        return Ok(());
    }
    let actual_by_id: HashMap<u64, &T> = actual
        .iter()
        .filter_map(|item| key(item).map(|id| (id, item)))
        .collect();
    for (&id, want) in expected {
        let found = actual_by_id.get(&id).copied().ok_or_else(|| {
            Error::invalid(format!("terminal identities missing delta {label} {id}"))
        })?;
        if !compatible(want, found) {
            return Err(Error::invalid(format!(
                "terminal identities disagree with delta {label} {id}"
            )));
        }
    }
    Ok(())
}

fn shields_compatible(prev: &ShieldIdentity, next: &ShieldIdentity) -> bool {
    prev.shield_id == next.shield_id
        && prev.team_id == next.team_id
        && prev.source == next.source
        && match (prev.initial_max_energy, next.initial_max_energy) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        }
}

fn shields_terminal_compatible(expected: &ShieldIdentity, actual: &ShieldIdentity) -> bool {
    expected.shield_id == actual.shield_id
        && expected.team_id == actual.team_id
        && expected.source == actual.source
        && match (expected.initial_max_energy, actual.initial_max_energy) {
            (Some(a), Some(b)) => a == b,
            (Some(_), None) => false,
            (None, _) => true,
        }
}

fn skills_compatible(prev: &SkillIdentity, next: &SkillIdentity) -> bool {
    prev.skill_id == next.skill_id
        && prev.layout_ordinal == next.layout_ordinal
        && prev.name == next.name
        && prev.positions == next.positions
        && prev.skill_type_id == next.skill_type_id
        && prev.team_id == next.team_id
        && match (prev.trigger_tick, next.trigger_tick) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        }
}

fn skills_terminal_compatible(expected: &SkillIdentity, actual: &SkillIdentity) -> bool {
    expected.skill_id == actual.skill_id
        && expected.layout_ordinal == actual.layout_ordinal
        && expected.name == actual.name
        && expected.positions == actual.positions
        && expected.skill_type_id == actual.skill_type_id
        && expected.team_id == actual.team_id
        && match (expected.trigger_tick, actual.trigger_tick) {
            (Some(a), Some(b)) => a == b,
            (Some(_), None) => false,
            (None, _) => true,
        }
}

fn units_compatible(prev: &UnitIdentity, next: &UnitIdentity) -> bool {
    prev.unit_id == next.unit_id
        && prev.level == next.level
        && prev.origin == next.origin
        && prev.original_team_id == next.original_team_id
        && prev.unit_type_id == next.unit_type_id
        && match (prev.initial_max_life, next.initial_max_life) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        }
}

fn units_terminal_compatible(expected: &UnitIdentity, actual: &UnitIdentity) -> bool {
    expected.unit_id == actual.unit_id
        && expected.level == actual.level
        && expected.origin == actual.origin
        && expected.original_team_id == actual.original_team_id
        && expected.unit_type_id == actual.unit_type_id
        && match (expected.initial_max_life, actual.initial_max_life) {
            (Some(a), Some(b)) => a == b,
            (Some(_), None) => false,
            (None, _) => true,
        }
}

/// Tracks every entity ID observed across streamed snapshots so sinks can
/// verify terminal [`Identities`] coverage on finish.
#[derive(Debug, Default)]
pub struct ObservedEntityIds {
    units: HashSet<u64>,
    buildings: HashSet<u64>,
    shields: HashSet<u64>,
    terrains: HashSet<u64>,
    formations: HashSet<u64>,
}

impl ObservedEntityIds {
    pub fn record_snapshot(&mut self, state: &WorldSnapshot) {
        for u in &state.live_units {
            self.units.insert(u.unit_id);
        }
        for r in &state.rebirths {
            self.units.insert(r.unit_id);
        }
        for b in &state.buildings {
            self.buildings.insert(b.building_id);
        }
        for s in &state.shields {
            self.shields.insert(s.shield_id);
        }
        for t in &state.terrains {
            self.terrains.insert(t.terrain_id);
        }
        for f in &state.formations {
            self.formations.insert(f.formation_id);
        }
    }

    pub fn clear(&mut self) {
        self.units.clear();
        self.buildings.clear();
        self.shields.clear();
        self.terrains.clear();
        self.formations.clear();
    }

    /// Verifies that every entity observed in snapshots is listed in `identities`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] if any observed entity is missing from `identities`.
    pub fn verify_covered_by(&self, identities: &Identities) -> Result<()> {
        verify_id_coverage(
            &self.units,
            identities.units.iter().map(|u| u.unit_id),
            "unit",
        )?;
        verify_id_coverage(
            &self.buildings,
            identities
                .buildings
                .iter()
                .flat_map(|b| b.members.iter().copied()),
            "building",
        )?;
        verify_id_coverage(
            &self.shields,
            identities.shields.iter().map(|s| s.shield_id),
            "shield",
        )?;
        verify_id_coverage(
            &self.terrains,
            identities.terrains.iter().map(|t| t.terrain_id),
            "terrain",
        )?;
        verify_id_coverage(
            &self.formations,
            identities.formations.iter().map(|f| f.formation_id),
            "formation",
        )
    }
}

fn verify_id_coverage(
    observed: &HashSet<u64>,
    present: impl Iterator<Item = u64>,
    label: &str,
) -> Result<()> {
    if observed.is_empty() {
        return Ok(());
    }
    let known: HashSet<u64> = present.collect();
    for &id in observed {
        if !known.contains(&id) {
            return Err(Error::invalid(format!(
                "terminal identities missing observed {label} {id}"
            )));
        }
    }
    Ok(())
}

/// Fan-out [`FrameSink`] driving two downstream sinks from a single frame stream.
///
/// Any error from either child poisons the tee and fails the stream. If either
/// child requests an early stop (`ControlFlow::Break(())`), `TeeSink` propagates
/// `Break(())` so the producer aborts both children cleanly with
/// [`AbortReason::EarlyStop`].
pub struct TeeSink<A, B> {
    first: A,
    second: B,
    state: SinkState,
}

impl<A, B> TeeSink<A, B> {
    #[must_use]
    pub const fn new(first: A, second: B) -> Self {
        Self {
            first,
            second,
            state: SinkState::Ready,
        }
    }

    /// Consumes the tee and returns its inner sinks.
    #[must_use]
    pub fn into_inner(self) -> (A, B) {
        (self.first, self.second)
    }
}

impl<A: FrameSink, B: FrameSink> FrameSink for TeeSink<A, B> {
    type Output = (A::Output, B::Output);

    fn on_start(&mut self, header: &FrameHeader) -> Result<()> {
        if self.state != SinkState::Ready {
            self.state = SinkState::Poisoned;
            return Err(Error::invalid(
                "FrameSink::on_start called on a started or poisoned TeeSink",
            ));
        }
        self.state = SinkState::Poisoned;
        self.first.on_start(header)?;
        self.second.on_start(header)?;
        self.state = SinkState::Streaming;
        Ok(())
    }

    fn on_identity_delta(&mut self, tick: u32, delta: &IdentityDelta) -> Result<()> {
        if self.state != SinkState::Streaming {
            self.state = SinkState::Poisoned;
            return Err(Error::invalid("TeeSink is not in streaming state"));
        }
        self.state = SinkState::Poisoned;
        self.first.on_identity_delta(tick, delta)?;
        self.second.on_identity_delta(tick, delta)?;
        self.state = SinkState::Streaming;
        Ok(())
    }

    fn on_tick(&mut self, frame: &TickFrame) -> Result<ControlFlow<()>> {
        if self.state != SinkState::Streaming {
            self.state = SinkState::Poisoned;
            return Err(Error::invalid("TeeSink is not in streaming state"));
        }
        self.state = SinkState::Poisoned;
        if self.first.on_tick(frame)?.is_break() {
            self.state = SinkState::Stopped;
            return Ok(ControlFlow::Break(()));
        }
        let flow = self.second.on_tick(frame)?;
        self.state = if flow.is_break() {
            SinkState::Stopped
        } else {
            SinkState::Streaming
        };
        Ok(flow)
    }

    fn on_finish(self, identities: &Identities, settlement: &Settlement) -> Result<Self::Output> {
        if self.state != SinkState::Streaming {
            self.first.on_abort(AbortReason::ProducerFailed(
                "TeeSink::on_finish called on unstarted or poisoned sink".into(),
            ));
            self.second.on_abort(AbortReason::ProducerFailed(
                "TeeSink::on_finish called on unstarted or poisoned sink".into(),
            ));
            return Err(Error::invalid(
                "TeeSink::on_finish requires a streaming, unpoisoned sink",
            ));
        }
        let first_out = match self.first.on_finish(identities, settlement) {
            Ok(out) => out,
            Err(err) => {
                self.second
                    .on_abort(AbortReason::ProducerFailed(err.to_string()));
                return Err(err);
            }
        };
        let second_out = self.second.on_finish(identities, settlement)?;
        Ok((first_out, second_out))
    }

    fn on_abort(self, reason: AbortReason) {
        self.first.on_abort(reason.clone());
        self.second.on_abort(reason);
    }
}
