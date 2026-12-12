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
pub use compiled_catalog::{SimulationCatalog, SimulationCatalogRegistry};

use std::{
    fmt, fs,
    path::Path,
    process,
    sync::{Arc, atomic::AtomicUsize},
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

/// One random commander skill's planned strikes after native fight initialization.
/// Positions and radius are Q32.32 world metres; ticks are the planned ground
/// arrivals, before any battlefield shield intercepts a falling sub-effect.
#[derive(Debug, Clone)]
pub struct BattleSkillForecast {
    pub layout_ordinal: u32,
    pub team: u32,
    pub kind: String,
    pub radius: i64,
    pub points: Vec<(u64, mechcore_mcfr::QVec3)>,
}

/// Reconstructs random strike plans without advancing the fight. This uses
/// the same initialization and side streams as simulation, including release
/// order and the round-derived seeds, rather than a separate visual RNG.
///
/// # Errors
/// Returns an error if the embedded layout has no seed or cannot be initialized
/// by the current simulator. The plan does not predict shield interceptions.
pub fn battle_skill_forecasts(document: &[u8]) -> Result<Vec<BattleSkillForecast>> {
    let build = mechcore_document::layout::peek_build(document).map_err(Error::new)?;
    let catalog = SimulationCatalogRegistry::embedded()?.resolve(build.as_deref())?;
    battle_skill_forecasts_with_catalog(document, catalog)
}

/// Reconstructs random strike plans against an explicit [`SimulationCatalog`].
///
/// # Errors
/// Returns an error if the layout has no seed or cannot be initialized.
pub fn battle_skill_forecasts_with_catalog(
    document: &[u8],
    catalog: &SimulationCatalog,
) -> Result<Vec<BattleSkillForecast>> {
    catalog.document.scope_if_needed(|| {
        let (seed, layout) = layout::compile_with_seed(document, catalog)?;
        let seed =
            seed.ok_or_else(|| Error::new("a strike forecast needs an explicit layout seed"))?;
        fight::commander_forecasts(&layout, catalog, seed)
    })
}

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
        let catalog = SimulationCatalogRegistry::embedded()
            .and_then(|registry| registry.get(&self.layout.game_build))
            .map_err(context)?;
        catalog.document.scope_if_needed(|| {
            let loaded = layout::prepare(self.layout, catalog).map_err(context)?;
            run_loaded(loaded, catalog, record, seed, parallelism, || {
                generate_seed(self.path)
            })
        })
    }
}

/// Simulates a layout file against an explicit [`SimulationCatalog`].
///
/// # Errors
///
/// Returns an error for unsupported layout features, invalid files, an
/// existing requested output, simulation failure, or MCFR generation failure.
pub fn simulate_layout_with_catalog(
    layout_path: impl AsRef<Path>,
    catalog: &SimulationCatalog,
    record: Record<'_>,
    seed: Option<i32>,
) -> Result<SimulationResult> {
    let layout_path = layout_path.as_ref();
    catalog.document.scope_if_needed(|| {
        let loaded = layout::load(layout_path, catalog)?;
        run_loaded(loaded, catalog, record, seed, Parallelism::Serial, || {
            generate_seed(layout_path)
        })
    })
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
    let catalog = SimulationCatalogRegistry::embedded()?.resolve(build.as_deref())?;
    simulate_document_with_catalog(layout, catalog, record, seed)
}

/// Simulates an in-memory layout against an explicit [`SimulationCatalog`].
///
/// # Errors
///
/// Returns an error for unsupported layout features, an invalid document, an
/// existing requested output, simulation failure, or MCFR generation failure.
pub fn simulate_document_with_catalog(
    layout: &[u8],
    catalog: &SimulationCatalog,
    record: Record<'_>,
    seed: Option<i32>,
) -> Result<SimulationResult> {
    catalog.document.scope_if_needed(|| {
        let loaded = layout::read(layout, catalog)?;
        run_loaded(loaded, catalog, record, seed, Parallelism::Serial, || {
            Err(Error::new(
                "a layout with no seed cannot be simulated from memory: name the seed",
            ))
        })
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
pub fn compare_recording(recording: &mechcore_mcfr::McfrReader) -> Result<SimulationComparison> {
    let catalog = SimulationCatalogRegistry::embedded()?.get(recording.game_build())?;
    compare_recording_with_catalog(recording, catalog)
}

/// Compares an MCFR recording against an explicit [`SimulationCatalog`].
///
/// # Errors
///
/// Returns an error for an invalid layout or config, a build mismatch, or a
/// simulation/MCFR failure.
pub fn compare_recording_with_catalog(
    recording: &mechcore_mcfr::McfrReader,
    catalog: &SimulationCatalog,
) -> Result<SimulationComparison> {
    catalog.document.scope_if_needed(|| {
        let (seed, layout) = layout::compile_deployment(recording.layout().clone(), catalog, false)
            .map_err(|error| error.context("cannot simulate embedded layout"))?;
        let seed = seed.ok_or_else(|| {
            Error::new("embedded layout has no seed, so the recording cannot be reproduced")
        })?;
        fight::compare(&layout, catalog, seed, recording)
    })
}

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

#[cfg(test)]
mod tests {
    use super::Error;

    #[test]
    fn strike_forecasts_keep_side_streams_and_repeated_release_order() {
        let document = br"
kind: layout
seed: 4242
round: 1
blue:
  units:
  - {name: marksman, index: 0, position: {x: 0, y: -180}}
  battle_skills:
  - {name: orbital_bombardment, positions: [{x: 0, y: 30}]}
  - {name: orbital_bombardment, positions: [{x: 0, y: 30}]}
red:
  units:
  - {name: marksman, index: 0, position: {x: 0, y: -180}}
  battle_skills:
  - {name: lightning_storm, positions: [{x: 20, y: 40}]}
";
        let plans = super::battle_skill_forecasts(document).unwrap();
        assert_eq!(plans.len(), 3);
        assert_eq!(plans[0].points.len(), 15);
        assert_eq!(plans[1].points.len(), 15);
        assert_eq!(plans[2].points.len(), 30);
        assert_ne!(plans[0].points, plans[1].points);
        assert_eq!(plans[0].points[0].0, 63);
        assert_eq!(plans[2].points[0].0, 62);
        for (plan, (x, z)) in plans.iter().zip([(0, 30), (0, 30), (-20, -40)]) {
            assert_eq!(plan.radius, 30_i64 << 32);
            for (_, point) in &plan.points {
                let dx = i128::from(point.x) - (i128::from(x) << 32);
                let dz = i128::from(point.z) - (i128::from(z) << 32);
                assert!(dx * dx + dz * dz < (100_i128 << 32).pow(2));
            }
        }
        let mut changed: serde_yaml::Value = serde_yaml::from_slice(document).unwrap();
        changed["seed"] = 12345.into();
        let other_seed =
            super::battle_skill_forecasts(serde_yaml::to_string(&changed).unwrap().as_bytes())
                .unwrap();
        assert_eq!(
            plans.iter().map(|p| &p.points).collect::<Vec<_>>(),
            other_seed.iter().map(|p| &p.points).collect::<Vec<_>>()
        );
        changed["round"] = 2.into();
        let other_round =
            super::battle_skill_forecasts(serde_yaml::to_string(&changed).unwrap().as_bytes())
                .unwrap();
        assert_ne!(plans[0].points, other_round[0].points);
        changed["blue"]["battle_skills"]
            .as_sequence_mut()
            .unwrap()
            .push(
                serde_yaml::from_str(
                    "{name: shield_airdrop, standing: {position: {x: -80, y: -100}}}",
                )
                .unwrap(),
            );
        let standing =
            super::battle_skill_forecasts(serde_yaml::to_string(&changed).unwrap().as_bytes())
                .unwrap();
        assert_eq!(
            standing
                .iter()
                .map(|plan| plan.layout_ordinal)
                .collect::<Vec<_>>(),
            [1, 2, 0]
        );
    }

    #[test]
    fn a_reason_keeps_where_it_was_raised_under_a_prefix() {
        let line = line!() + 1;
        let error = Error::new("not measured").context("side blue");
        assert_eq!(error.to_string(), "side blue: not measured");
        assert_eq!(error.sites(), [format!("{}:{line}", file!())]);
    }
}
