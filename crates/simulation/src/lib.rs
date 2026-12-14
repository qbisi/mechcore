//! Deterministic single-round layout simulation with MCFR recording or streaming observation.
//!
//! Unsupported layout mechanisms fail closed.

mod catalog;
mod compiled_catalog;
mod data;
mod fight;
mod layout;
mod modifier;
mod module;
mod rules;

pub use catalog::{combat_catalog, combat_catalog_for, combat_catalog_with};
pub use compiled_catalog::SimulationCatalog;

use std::{
    fmt,
    path::Path,
    sync::{Arc, atomic::AtomicUsize},
};
#[cfg(not(target_arch = "wasm32"))]
use std::{
    fs, process,
    time::{SystemTime, UNIX_EPOCH},
};

pub use fight::observe::{
    CreatedUnitEvidence, ExpandedEvidence, MissileEvidence, Observation, ObservationPlan,
    SettlementEvidence,
};
pub use fight::{
    DivergentTick, Phases, SimulationComparison, SimulationProfile, SimulationResult, SlowestStep,
    TimelineSummary,
};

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
    #[cfg(feature = "parallel")]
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
                    && active_jobs.load(std::sync::atomic::Ordering::Relaxed) < *max_threads
            }
        }
    }
}

/// Where a fight's timeline goes.
#[derive(Clone, Copy, Debug)]
pub enum Record<'a> {
    /// Nowhere: only its hash is kept.
    Hash,
    /// An MCFR written at this path, which must not exist yet.
    /// Requires the `archive` Cargo feature; rejected at runtime without it.
    File(&'a Path),
    /// Kept in memory and handed back as [`SimulationResult::recording`], for
    /// a reader that has no use for the file.
    Memory,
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

impl From<mechcore_mcfr::Error> for Error {
    #[track_caller]
    fn from(error: mechcore_mcfr::Error) -> Self {
        Self::new(error.to_string())
    }
}

type Result<T> = std::result::Result<T, Error>;

/// Simulates a supported layout, recording its timeline where `record` says.
///
/// A supplied `seed` overrides `layout.seed`. An effective seed of zero asks
/// the simulator to generate and report a system-random seed.
///
/// # Errors
///
/// Returns an error for unsupported layout features, invalid files, an
/// existing requested output, simulation failure, or MCFR generation failure.
pub fn simulate_layout(
    layout_path: impl AsRef<Path>,
    record: Record<'_>,
    seed: Option<i32>,
) -> Result<SimulationResult> {
    let path = layout_path.as_ref();
    SimulationInput::from_yaml(path, &layout::read_file(path)?)?.run(
        record,
        seed,
        Parallelism::Serial,
    )
}

/// A validated layout and the original file used for diagnostics and seed generation.
pub struct SimulationInput<'a> {
    path: &'a Path,
    layout: mechcore_document::Layout,
}

impl<'a> SimulationInput<'a> {
    /// Uses the bytes already read when identifying a layout file.
    ///
    /// # Errors
    /// Returns an error naming the file when the layout is invalid.
    pub fn from_yaml(path: &'a Path, bytes: &[u8]) -> Result<Self> {
        let layout = mechcore_document::parse_yaml(bytes).map_err(|error| {
            Error::new(error).context(format!("cannot simulate layout {}", path.display()))
        })?;
        Ok(Self { path, layout })
    }

    /// Takes ownership of a projected layout and checks it before normalization.
    ///
    /// # Errors
    /// Returns an error if the projection violates the shared layout rules.
    pub fn from_projection(path: &'a Path, layout: mechcore_document::Layout) -> Result<Self> {
        mechcore_document::compile_layout(layout.clone()).map_err(Error::new)?;
        Ok(Self { path, layout })
    }

    /// Simulates this input with the caller's intra-fight scheduling policy.
    ///
    /// # Errors
    /// Returns the same simulation and recording errors as [`simulate_layout`].
    pub fn run(
        self,
        record: Record<'_>,
        seed: Option<i32>,
        parallelism: Parallelism,
    ) -> Result<SimulationResult> {
        let context =
            |error: Error| error.context(format!("cannot simulate layout {}", self.path.display()));
        mechcore_document::economy::require_current_build(Some(&self.layout.game_build))
            .map_err(|error| context(Error::new(error)))?;
        let catalog = SimulationCatalog::embedded().map_err(context)?;
        let loaded = layout::prepare(self.layout, catalog).map_err(context)?;
        run_loaded(loaded, catalog, record, seed, parallelism, || {
            generate_seed(self.path)
        })
    }
}

/// Simulates a layout held in memory, which is what a match does with the
/// position a round ends in.
///
/// # Errors
///
/// Returns an error for unsupported layout features, an invalid document, an
/// existing requested output, simulation failure, or MCFR generation failure.
pub fn simulate_document(
    layout: &[u8],
    record: Record<'_>,
    seed: Option<i32>,
) -> Result<SimulationResult> {
    let build = mechcore_document::layout::peek_build(layout).map_err(Error::new)?;
    mechcore_document::economy::require_current_build(build.as_deref()).map_err(Error::new)?;
    let catalog = SimulationCatalog::embedded()?;
    let loaded = layout::read(layout, catalog)?;
    run_loaded(loaded, catalog, record, seed, Parallelism::Serial, || {
        Err(Error::new(
            "a layout with no seed cannot be simulated from memory: name the seed",
        ))
    })
}

/// Runs a compiled layout, whichever way it was read.
fn run_loaded(
    (layout_seed, layout, replay_layout): (
        Option<i32>,
        layout::CompiledLayout,
        mechcore_document::Layout,
    ),
    catalog: &SimulationCatalog,
    record: Record<'_>,
    seed: Option<i32>,
    parallelism: Parallelism,
    generate: impl FnOnce() -> Result<i32>,
) -> Result<SimulationResult> {
    let (seed, source) = match (seed, layout_seed) {
        (Some(0), _) => {
            return Err(Error::new(
                "seed 0 is the system-random request, not a match seed: omit the seed to generate one",
            ));
        }
        (Some(seed), _) => (seed, "external"),
        (None, Some(seed)) => (seed, "layout"),
        (None, None) => (generate()?, "generated"),
    };
    fight::run(
        &layout,
        catalog,
        seed,
        source,
        record,
        &replay_layout,
        parallelism,
    )
}

/// Simulates the layout embedded in an MCFR and compares canonical ticks
/// directly without creating another recording.
///
/// Comparison stops after the first unequal or missing tick. The recording and
/// simulation must have the same game build.
///
/// # Errors
///
/// Returns an error for an invalid layout or config, a build mismatch, or a
/// simulation/MCFR failure.
#[cfg(feature = "archive")]
pub fn compare_recording(recording: &mechcore_mcfr::McfrReader) -> Result<SimulationComparison> {
    mechcore_document::economy::require_current_build(Some(recording.game_build()))
        .map_err(Error::new)?;
    let catalog = SimulationCatalog::embedded()?;
    let (seed, layout) = layout::compile_deployment(recording.layout().clone(), catalog, false)
        .map_err(|error| error.context("cannot simulate embedded layout"))?;
    let seed = seed.ok_or_else(|| {
        Error::new("embedded layout has no seed, so the recording cannot be reproduced")
    })?;
    fight::compare(&layout, catalog, seed, recording)
}

#[cfg(not(target_arch = "wasm32"))]
fn generate_seed(layout_path: &Path) -> Result<i32> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| Error::new(format!("system clock cannot generate a seed: {error}")))?;
    let metadata = fs::metadata(layout_path).map_err(|error| {
        Error::new(format!("cannot inspect {}: {error}", layout_path.display()))
    })?;
    let material = format!(
        "{}:{}:{}:{}:{}",
        now.as_secs(),
        now.subsec_nanos(),
        process::id(),
        metadata.len(),
        layout_path.display()
    );
    let hash = blake3::hash(material.as_bytes());
    let seed = i32::from_le_bytes(hash.as_bytes()[..4].try_into().unwrap());
    // A recording embeds its resolved seed, and a layout cannot carry 0, so a
    // generated seed must never land on the sentinel.
    Ok(if seed == 0 { 1 } else { seed })
}

#[cfg(target_arch = "wasm32")]
#[allow(clippy::unnecessary_wraps)]
fn generate_seed(layout_path: &Path) -> Result<i32> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let material = format!("wasm:{seq}:{}", layout_path.display());
    let hash = blake3::hash(material.as_bytes());
    let seed = i32::from_le_bytes(hash.as_bytes()[..4].try_into().unwrap());
    Ok(if seed == 0 { 1 } else { seed })
}

#[cfg(test)]
mod tests {
    use super::Error;

    #[test]
    fn a_reason_keeps_where_it_was_raised_under_a_prefix() {
        let line = line!() + 1;
        let error = Error::new("not measured").context("side blue");
        assert_eq!(error.to_string(), "side blue: not measured");
        assert_eq!(error.sites(), [format!("{}:{line}", file!())]);
    }
}
