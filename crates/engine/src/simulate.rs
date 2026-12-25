//! Battle simulation, zero-tick deployment previews, and settlement extraction.

use std::sync::atomic::AtomicBool;

use mechcore_document::{Fight, Layout};
use mechcore_mcfr::MemoryRecording;
pub use mechcore_simulation::{
    DivergentTick, ObservationPlan, Parallelism, Phases, Record, SimulationCatalog,
    SimulationComparison, SimulationOptions, SimulationProfile, SimulationResult, SlowestStep,
    TimelineSummary,
};
use serde_json::{Value, json};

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

/// Simulates `layout` against an explicit [`SimulationCatalog`].
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Cancelled`] if cancelled,
/// [`crate::error::ErrorKind::Refused`] if the build mismatches, the layout is
/// invalid, or the simulator refuses an unmodeled mechanic.
pub(crate) fn simulate_with(
    catalog: &SimulationCatalog,
    layout: &Layout,
    record: Record<'_>,
    options: &SimulationOptions<'_>,
) -> Result<SimulationResult> {
    catalog
        .document
        .require_build(Some(&layout.game_build))
        .map_err(Error::refused)?;
    mechcore_simulation::simulate(catalog, layout, record, options)
        .map_err(|error| Error::from_simulation(&error))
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
        .document
        .require_build(Some(&layout.game_build))
        .map_err(Error::refused)?;
    let plan = ObservationPlan::parse(None, None).map_err(Error::failed)?;
    let observation = plan
        .run(catalog, &layout, cancel)
        .map_err(|error| Error::from_simulation(&error))?;
    let evidence = observation
        .evidence
        .ok_or_else(|| Error::failed("fight did not settle"))?;
    outcome::observed_with(&catalog.document, layout, evidence, observation.tick)
}

/// Simulates `layout` to completion in memory against an explicit
/// [`SimulationCatalog`] with cooperative cancellation.
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Cancelled`] if `cancel` is triggered,
/// [`crate::error::ErrorKind::Refused`] when the build mismatches or the
/// simulator refuses an unmodeled mechanic, or
/// [`crate::error::ErrorKind::Failed`] if no recording was produced.
pub(crate) fn simulate_recording_with(
    catalog: &SimulationCatalog,
    layout: &Layout,
    seed: Option<i32>,
    parallelism: Parallelism,
    cancel: &AtomicBool,
) -> Result<(SimulationResult, MemoryRecording)> {
    let options = SimulationOptions::default()
        .with_seed(seed)
        .with_parallelism(parallelism)
        .with_cancel(cancel);
    let mut result = simulate_with(catalog, layout, Record::Memory, &options)?;
    let recording = result
        .recording
        .take()
        .ok_or_else(|| Error::failed("the simulator kept no recording of the fight"))?;
    Ok((result, recording))
}

/// Simulates the layout embedded in an MCFR against an explicit [`SimulationCatalog`]
/// and compares canonical ticks directly.
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Cancelled`] if cancelled, or
/// [`crate::error::ErrorKind::Refused`] on build mismatch or simulation refusal.
#[cfg(feature = "archive")]
pub(crate) fn compare_recording_with(
    catalog: &SimulationCatalog,
    recording: &mechcore_mcfr::McfrReader,
    cancel: &AtomicBool,
) -> Result<SimulationComparison> {
    mechcore_simulation::compare_recording(catalog, recording, Some(cancel))
        .map_err(|error| Error::from_simulation(&error))
}

/// Computes the zero-tick pre-search deployment preview for `layout` against
/// an explicit [`SimulationCatalog`].
///
/// # Errors
///
/// Returns [`crate::error::ErrorKind::Cancelled`] if cancelled,
/// [`crate::error::ErrorKind::Refused`] if the layout fails placement
/// compilation or build checks, or [`crate::error::ErrorKind::Failed`] on
/// unexpected internal error.
pub(crate) fn preview_layout_with(
    catalog: &SimulationCatalog,
    layout: Layout,
    cancel: &AtomicBool,
) -> Result<Value> {
    let plan = ObservationPlan::parse(Some(json!({"tick": 0})), Some(json!({"board": "preview"})))
        .map_err(Error::failed)?;
    let mut output =
        simulate_observed_with(catalog, layout, true, plan, cancel, Parallelism::Serial)?;
    output
        .collect
        .remove("board")
        .ok_or_else(|| Error::failed("preview observation returned no board payload"))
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
        .document
        .require_build(Some(&layout.game_build))
        .map_err(Error::refused)?;

    if is_tick_zero {
        catalog.document.compile_placement_layout(layout.clone())
    } else {
        catalog.document.compile_layout(layout.clone())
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

    if let Some(evidence) = observation.evidence {
        let fight =
            outcome::observed_expanded_with(&catalog.document, layout, evidence, observation.tick)?;
        for name in outcome_names {
            observation.values.insert(name, json!(fight.outcome));
        }
    }

    Ok(ObservationOutput {
        tick: observation.tick,
        stop: observation.stop,
        settled: observation.settled,
        collect: observation.values.into_iter().collect(),
    })
}
