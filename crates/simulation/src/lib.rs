//! Deterministic single-round layout simulation streaming canonical combat
//! frames into a [`mechcore_frame::FrameSink`] or streaming observer.
//!
//! Unsupported layout mechanisms fail closed.

mod compiled_catalog;
mod data;
mod fight;
mod layout;
mod modifier;
mod rules;
#[cfg(test)]
pub(crate) mod test_support;

pub use compiled_catalog::SimulationCatalog;

use std::{
    fmt, process,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

pub use fight::observe::{Observation, ObservationPlan};
pub use fight::{Phases, SimulationProfile, SlowestStep, StreamSimulationResult, TeamResult};

/// Intra-fight parallelism policy injected by callers such as the RPC compute pool.
#[derive(Clone, Debug, Default)]
pub enum Parallelism {
    /// Always execute intra-fight kernels serially on the calling thread.
    #[default]
    Serial,
    /// Dispatch intra-fight Rayon kernels only when the shared compute pool has
    /// spare worker threads (`active_jobs < max_threads`) and the kernel work
    /// item count reaches its granularity threshold.
    Adaptive {
        active_jobs: Arc<AtomicUsize>,
        max_threads: usize,
    },
}

impl Parallelism {
    #[inline]
    #[must_use]
    pub(crate) fn should_parallelize(&self, work_items: usize, min_items: usize) -> bool {
        match self {
            Self::Serial => false,
            Self::Adaptive {
                active_jobs,
                max_threads,
            } => {
                *max_threads > 1
                    && work_items >= min_items
                    && active_jobs.load(Ordering::Relaxed) < *max_threads
            }
        }
    }
}

/// Execution parameters controlling a single-round simulation call.
#[derive(Clone, Debug, Default)]
pub struct SimulationOptions<'a> {
    /// Optional match seed override (`Some(0)` is rejected).
    pub seed: Option<i32>,
    /// Intra-fight scheduling policy.
    pub parallelism: Parallelism,
    /// Optional cooperative cancellation flag polled between logic ticks.
    pub cancel: Option<&'a AtomicBool>,
    /// When `true` and neither `options.seed` nor `layout.seed` is specified,
    /// generates a non-zero system seed and reports `seed_source = "generated"`.
    pub allow_generated_seed: bool,
}

impl<'a> SimulationOptions<'a> {
    #[must_use]
    pub fn with_seed(mut self, seed: Option<i32>) -> Self {
        self.seed = seed;
        self
    }

    #[must_use]
    pub fn with_parallelism(mut self, parallelism: Parallelism) -> Self {
        self.parallelism = parallelism;
        self
    }

    #[must_use]
    pub const fn with_cancel(mut self, cancel: &'a AtomicBool) -> Self {
        self.cancel = Some(cancel);
        self
    }

    #[must_use]
    pub const fn allow_generated_seed(mut self) -> Self {
        self.allow_generated_seed = true;
        self
    }
}

/// Why the simulator does not fight something, and where in it each reason
/// was raised.
#[derive(Debug)]
pub struct Error {
    message: String,
    sites: Vec<&'static std::panic::Location<'static>>,
    cancelled: bool,
}

impl Error {
    #[track_caller]
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            sites: vec![std::panic::Location::caller()],
            cancelled: false,
        }
    }

    pub(crate) fn cancelled(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            sites: Vec::new(),
            cancelled: true,
        }
    }

    /// Whether this simulation was aborted early by a cancellation token.
    #[must_use]
    pub const fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    /// The same reasons under a prefix that says where they arose, raised
    /// where they were.
    fn context(self, prefix: impl fmt::Display) -> Self {
        Self {
            message: format!("{prefix}: {}", self.message),
            sites: self.sites,
            cancelled: self.cancelled,
        }
    }

    /// Where in the simulator's source each reason was raised, as
    /// `file:line`, in the order the reasons are given. A batch of fights
    /// counts its refusals by them.
    #[must_use]
    pub fn sites(&self) -> Vec<String> {
        self.sites
            .iter()
            .map(|site| format!("{}:{}", site.file(), site.line()))
            .collect()
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

impl From<mechcore_frame::Error> for Error {
    #[track_caller]
    fn from(error: mechcore_frame::Error) -> Self {
        if matches!(error, mechcore_frame::Error::Cancelled(_)) {
            Self::cancelled(error.to_string())
        } else {
            Self::new(error.to_string())
        }
    }
}

type Result<T> = std::result::Result<T, Error>;

struct PreparedSimulation {
    compiled: layout::CompiledLayout,
    seed: i32,
    seed_source: &'static str,
}

fn prepare_inputs(
    catalog: &SimulationCatalog,
    layout: &mechcore_document::Layout,
    options: &SimulationOptions<'_>,
) -> Result<PreparedSimulation> {
    if options
        .cancel
        .is_some_and(|flag| flag.load(Ordering::Relaxed))
    {
        return Err(Error::cancelled("simulation cancelled"));
    }
    catalog
        .rules
        .check_document_build(&layout.game_build)
        .map_err(Error::new)?;
    let (layout_seed, compiled, _) = layout::prepare(layout.clone(), catalog)?;
    let (seed, seed_source) = match (options.seed, layout_seed) {
        (Some(0), _) => {
            return Err(Error::new(
                "seed 0 is the system-random request, not a match seed: omit the seed to generate one",
            ));
        }
        (Some(seed), _) => (seed, "external"),
        (None, Some(seed)) => (seed, "layout"),
        (None, None) if options.allow_generated_seed => (generate_seed()?, "generated"),
        (None, None) => {
            return Err(Error::new(
                "a layout with no seed cannot be simulated from memory: name the seed",
            ));
        }
    };
    Ok(PreparedSimulation {
        compiled,
        seed,
        seed_source,
    })
}

/// Simulates a validated [`mechcore_document::Layout`] against `catalog`,
/// streaming canonical ticks directly into `sink` on the calling thread without
/// buffering full recording history in memory.
///
/// # Errors
///
/// Returns an error for build mismatches, invalid static layouts, missing or
/// sentinel (`0`) seeds, unsupported mechanics, cancellation, or sink failures.
pub fn simulate_into<S: mechcore_frame::FrameSink>(
    catalog: &SimulationCatalog,
    layout: &mechcore_document::Layout,
    options: &SimulationOptions<'_>,
    sink: S,
) -> Result<StreamSimulationResult<S::Output>> {
    let prepared = match prepare_inputs(catalog, layout, options) {
        Ok(prepared) => prepared,
        Err(err) => {
            let reason = if err.is_cancelled() {
                mechcore_frame::AbortReason::Cancelled
            } else {
                mechcore_frame::AbortReason::ProducerFailed(err.to_string())
            };
            sink.on_abort(reason);
            return Err(err);
        }
    };
    fight::run_into_inline(
        &prepared.compiled,
        catalog,
        prepared.seed,
        prepared.seed_source,
        options.parallelism.clone(),
        options.cancel,
        sink,
    )
}

/// Simulates a validated [`mechcore_document::Layout`] against `catalog`,
/// streaming canonical ticks into a [`Send`] `sink` overlapped on a scoped
/// worker thread.
///
/// # Errors
///
/// Returns an error for build mismatches, invalid static layouts, missing or
/// sentinel (`0`) seeds, unsupported mechanics, cancellation, or sink failures.
pub fn simulate_into_pipelined<S: mechcore_frame::FrameSink + Send>(
    catalog: &SimulationCatalog,
    layout: &mechcore_document::Layout,
    options: &SimulationOptions<'_>,
    sink: S,
) -> Result<StreamSimulationResult<S::Output>> {
    let prepared = match prepare_inputs(catalog, layout, options) {
        Ok(prepared) => prepared,
        Err(err) => {
            let reason = if err.is_cancelled() {
                mechcore_frame::AbortReason::Cancelled
            } else {
                mechcore_frame::AbortReason::ProducerFailed(err.to_string())
            };
            sink.on_abort(reason);
            return Err(err);
        }
    };
    fight::run_into_pipelined(
        &prepared.compiled,
        catalog,
        prepared.seed,
        prepared.seed_source,
        options.parallelism.clone(),
        options.cancel,
        sink,
    )
}

/// Simulates a validated [`mechcore_document::Layout`] against `catalog`,
/// streaming canonical [`mechcore_frame::TickFrame`]s paired with authoritative
/// single-tick [`mechcore_frame::TickAnnotations`] directly into `sink` on the
/// calling thread.
///
/// Annotation capture is guaranteed transparent to RNG consumption, entity
/// numbering, canonical [`mechcore_frame::TickFrame`] output, and settlement.
///
/// # Errors
///
/// Returns an error for build mismatches, invalid static layouts, missing or
/// sentinel (`0`) seeds, unsupported mechanics, cancellation, or sink failures.
pub fn simulate_annotated_into<S: mechcore_frame::AnnotatedFrameSink>(
    catalog: &SimulationCatalog,
    layout: &mechcore_document::Layout,
    options: &SimulationOptions<'_>,
    sink: S,
) -> Result<StreamSimulationResult<S::Output>> {
    let prepared = match prepare_inputs(catalog, layout, options) {
        Ok(prepared) => prepared,
        Err(err) => {
            let reason = if err.is_cancelled() {
                mechcore_frame::AbortReason::Cancelled
            } else {
                mechcore_frame::AbortReason::ProducerFailed(err.to_string())
            };
            sink.on_abort(reason);
            return Err(err);
        }
    };
    fight::run_annotated_into_inline(
        &prepared.compiled,
        catalog,
        prepared.seed,
        prepared.seed_source,
        options.parallelism.clone(),
        options.cancel,
        sink,
    )
}

/// Simulates a validated [`mechcore_document::Layout`] against `catalog`,
/// streaming canonical [`mechcore_frame::TickFrame`]s paired with authoritative
/// single-tick [`mechcore_frame::TickAnnotations`] into a [`Send`] `sink`
/// overlapped on a scoped worker thread.
///
/// # Errors
///
/// Returns an error for build mismatches, invalid static layouts, missing or
/// sentinel (`0`) seeds, unsupported mechanics, cancellation, or sink failures.
pub fn simulate_annotated_into_pipelined<S: mechcore_frame::AnnotatedFrameSink + Send>(
    catalog: &SimulationCatalog,
    layout: &mechcore_document::Layout,
    options: &SimulationOptions<'_>,
    sink: S,
) -> Result<StreamSimulationResult<S::Output>> {
    let prepared = match prepare_inputs(catalog, layout, options) {
        Ok(prepared) => prepared,
        Err(err) => {
            let reason = if err.is_cancelled() {
                mechcore_frame::AbortReason::Cancelled
            } else {
                mechcore_frame::AbortReason::ProducerFailed(err.to_string())
            };
            sink.on_abort(reason);
            return Err(err);
        }
    };
    fight::run_annotated_into_pipelined(
        &prepared.compiled,
        catalog,
        prepared.seed,
        prepared.seed_source,
        options.parallelism.clone(),
        options.cancel,
        sink,
    )
}

fn generate_seed() -> Result<i32> {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| Error::new(format!("system clock cannot generate a seed: {error}")))?;
    let material = format!(
        "{}:{}:{}:{seq}",
        now.as_secs(),
        now.subsec_nanos(),
        process::id()
    );
    let hash = blake3::hash(material.as_bytes());
    let seed = i32::from_le_bytes(hash.as_bytes()[..4].try_into().unwrap());
    // A recording embeds its resolved seed, and a layout cannot carry 0, so a
    // generated seed must never land on the sentinel.
    Ok(if seed == 0 { 1 } else { seed })
}

#[cfg(test)]
mod tests {
    use super::{Arc, AtomicUsize, Error, Ordering, Parallelism, SimulationOptions};

    #[test]
    fn parallelism_requires_adaptive_policy_enough_work_and_spare_workers() {
        let default = SimulationOptions::default();
        assert!(!default.parallelism.should_parallelize(8, 8));

        let active_jobs = Arc::new(AtomicUsize::new(1));
        let policy = Parallelism::Adaptive {
            active_jobs: Arc::clone(&active_jobs),
            max_threads: 2,
        };
        assert!(!policy.should_parallelize(7, 8));
        assert!(policy.should_parallelize(8, 8));
        active_jobs.store(2, Ordering::Relaxed);
        assert!(!policy.should_parallelize(8, 8));
    }

    #[test]
    fn a_reason_keeps_where_it_was_raised_under_a_prefix() {
        let line = line!() + 1;
        let error = Error::new("not measured").context("side blue");
        assert_eq!(error.to_string(), "side blue: not measured");
        assert_eq!(error.sites(), [format!("{}:{line}", file!())]);
    }
}
