//! Streaming simulation and settlement projection.
use mechcore_document::{Fight, Layout};
use mechcore_frame::{
    AnnotatedFrameSink, AnnotatedTick, ExpandedEvidence, FrameHeader, FrameSink, HashSink, Hashes,
    Identities, Settlement, SettlementEvidence, WorldSnapshot,
};
pub use mechcore_simulation::{
    ObservationPlan, Parallelism, Phases, SimulationCatalog, SimulationOptions, SimulationProfile,
    SlowestStep, StreamSimulationResult, TeamResult,
};
use serde_json::{Value, json};
use std::sync::atomic::AtomicBool;

use crate::{
    error::{Error, Result},
    outcome,
};

/// Result of an observed simulation (`until` + `collect`).
#[derive(Clone, Debug)]
pub struct ObservationOutput {
    pub tick: u32,
    pub stop: Value,
    pub settled: bool,
    pub collect: serde_json::Map<String, Value>,
}

/// Simulates `layout` to completion against an explicit [`SimulationCatalog`]
/// and returns its settled [`Fight`].
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Cancelled`] if `cancel` is triggered,
/// [`crate::error::ErrorKind::Refused`] if the build mismatches or the
/// simulator refuses an unmodeled mechanic, or
/// [`crate::error::ErrorKind::Failed`] if the fight did not settle.
pub(crate) fn fight_outcome_with(
    catalog: &SimulationCatalog,
    layout: Layout,
    cancel: &AtomicBool,
) -> Result<Fight> {
    catalog
        .rules
        .check_document_build(&layout.game_build)
        .map_err(Error::refused)?;
    let plan = ObservationPlan::parse(None, None).map_err(Error::failed)?;
    let observation = plan
        .run(catalog, &layout, cancel)
        .map_err(|error| Error::from_simulation(&error))?;
    let evidence = observation
        .evidence
        .ok_or_else(|| Error::failed("fight did not settle"))?;
    outcome::observed_with(&catalog.rules, layout, evidence, observation.tick)
}

/// Runs an [`ObservationPlan`] against `layout` and an explicit [`SimulationCatalog`].
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Cancelled`] when `cancel` is triggered,
/// [`crate::error::ErrorKind::Refused`] when build validation, layout
/// compilation, or simulation fails (with `sites` preserved on simulator
/// refusals), or [`crate::error::ErrorKind::Failed`] on internal errors.
pub(crate) fn simulate_observed_with(
    catalog: &SimulationCatalog,
    layout: Layout,
    is_tick_zero: bool,
    plan: ObservationPlan,
    cancel: &AtomicBool,
    parallelism: Parallelism,
) -> Result<ObservationOutput> {
    catalog
        .rules
        .check_document_build(&layout.game_build)
        .map_err(Error::refused)?;

    if is_tick_zero {
        mechcore_document::compile_placement_layout_with(&catalog.rules, layout.clone())
    } else {
        mechcore_document::compile_layout_with(&catalog.rules, layout.clone())
    }
    .map_err(Error::refused)?;

    let outcome_names = plan.outcome_names();
    let mut observation = plan
        .run_with_parallelism(catalog, &layout, cancel, parallelism)
        .map_err(|error| {
            let err = Error::from_simulation(&error);
            if err.kind() == crate::error::ErrorKind::Refused {
                err.with_details(json!({"status": "unresolved"}))
            } else {
                err
            }
        })?;
    if !outcome_names.is_empty()
        && let Some(evidence) = observation.evidence.take()
    {
        let fight =
            outcome::observed_expanded_with(&catalog.rules, layout, evidence, observation.tick)?;
        let value = serde_json::to_value(&fight.outcome)
            .map_err(|error| Error::failed(format!("cannot serialize outcome: {error}")))?;
        for name in outcome_names {
            observation.values.insert(name, value.clone());
        }
    }
    Ok(ObservationOutput {
        tick: observation.tick,
        stop: observation.stop,
        settled: observation.settled,
        collect: observation.values.into_iter().collect(),
    })
}

/// Stream the trajectory hash and the facts needed for settlement in one pass.
#[derive(Default)]
pub(crate) struct FightSink {
    hash: HashSink,
    first: Option<WorldSnapshot>,
    last: Option<WorldSnapshot>,
    stats: Option<ExpandedEvidence>,
}
impl FightSink {
    pub(crate) fn new(expanded: bool) -> Self {
        Self {
            stats: expanded.then(ExpandedEvidence::default),
            ..Self::default()
        }
    }
}
impl AnnotatedFrameSink for FightSink {
    type Output = (Hashes, SettlementEvidence);
    fn on_start(&mut self, header: &FrameHeader) -> mechcore_frame::Result<()> {
        self.hash.on_start(header)
    }
    fn on_tick(
        &mut self,
        tick: AnnotatedTick<'_>,
    ) -> mechcore_frame::Result<std::ops::ControlFlow<()>> {
        let frame = tick.frame;
        let flow = self.hash.on_tick(frame)?;
        if frame.tick == 0 {
            self.first = Some(frame.state.clone());
        } else if tick.annotations.terminal {
            self.last = Some(frame.state.clone());
        }
        if let Some(stats) = &mut self.stats {
            stats.record_tick(
                frame.tick,
                &frame.state,
                &frame.events.events,
                &tick.annotations.missile_launches,
            );
        }
        Ok(flow)
    }
    fn on_finish(
        self,
        identities: &Identities,
        settlement: &Settlement,
    ) -> mechcore_frame::Result<Self::Output> {
        let hashes = self.hash.on_finish(identities, settlement)?;
        Ok((
            hashes,
            SettlementEvidence {
                first: self
                    .first
                    .ok_or_else(|| mechcore_frame::Error::invalid("missing opening state"))?,
                last: self
                    .last
                    .ok_or_else(|| mechcore_frame::Error::invalid("missing terminal state"))?,
                identities: identities.clone(),
                settlement: settlement.clone(),
                expanded: self.stats,
            },
        ))
    }
}
