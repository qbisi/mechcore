//! `--profile`: where a conversion's time goes, as a flame graph.
//!
//! The phases a computation reports say how its duration splits between
//! building the scene, stepping, reading and recording; this says which
//! functions inside them the time is spent in. The conversion's call stacks are
//! sampled while it runs and drawn as an SVG flame graph (opt-in via the
//! `profile` Cargo feature). A release build strips its symbols, so its graph
//! names addresses; the `profiling` profile is the release build with them kept
//! (`cargo build --profile profiling --features profile`).

use std::path::Path;

use crate::cli::Failure;

/// How often the call stacks are sampled, per second.
#[cfg(all(unix, feature = "profile"))]
const FREQUENCY: i32 = 1000;

/// Runs `conversion`, sampling it into a flame graph at `destination` when one
/// is named, and refusing an existing one unless `force` replaces it.
///
/// # Errors
///
/// Returns a refusal for an existing destination without `force`, on non-Unix
/// platforms, or when built without the `profile` feature; returns a failure
/// when the sampler cannot start or the graph cannot be written; and propagates
/// whatever `conversion` returns.
pub(crate) fn sampled<T>(
    destination: Option<&Path>,
    force: bool,
    conversion: impl FnOnce() -> Result<T, Failure>,
) -> Result<T, Failure> {
    let Some(destination) = destination else {
        return conversion();
    };
    sample_to(destination, force, conversion)
}

#[cfg(all(unix, feature = "profile"))]
fn sample_to<T>(
    destination: &Path,
    force: bool,
    conversion: impl FnOnce() -> Result<T, Failure>,
) -> Result<T, Failure> {
    if destination.exists() && !force {
        return Err(Failure::refused(format!(
            "{} already exists; pass --force to replace it",
            destination.display()
        )));
    }
    let guard = pprof::ProfilerGuardBuilder::default()
        .frequency(FREQUENCY)
        .blocklist(&["libc", "libgcc", "pthread", "vdso"])
        .build()
        .map_err(|error| Failure::failed(format!("cannot start the sampler: {error}")))?;
    let converted = conversion()?;
    let report = guard
        .report()
        .build()
        .map_err(|error| Failure::failed(format!("cannot read the samples: {error}")))?;
    let file = std::fs::File::create(destination).map_err(|error| {
        Failure::failed(format!("cannot write {}: {error}", destination.display()))
    })?;
    report.flamegraph(file).map_err(|error| {
        Failure::failed(format!(
            "cannot draw the flame graph into {}: {error}",
            destination.display()
        ))
    })?;
    Ok(converted)
}

#[cfg(not(all(unix, feature = "profile")))]
fn sample_to<T>(
    _destination: &Path,
    _force: bool,
    _conversion: impl FnOnce() -> Result<T, Failure>,
) -> Result<T, Failure> {
    if cfg!(not(unix)) {
        Err(Failure::refused(
            "--profile is only supported on Unix platforms",
        ))
    } else {
        Err(Failure::refused(
            "--profile requires building mechcore with the `profile` Cargo feature",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::sampled;

    #[test]
    fn none_destination_runs_conversion_without_sampling() {
        let value = sampled(None, false, || Ok(42)).unwrap();
        assert_eq!(value, 42);
    }

    #[cfg(not(all(unix, feature = "profile")))]
    #[test]
    fn profiling_without_feature_refuses_cleanly() {
        use crate::cli::Kind;
        use std::path::Path;

        let error = sampled(Some(Path::new("out.svg")), false, || Ok(())).unwrap_err();
        assert_eq!(error.kind(), Kind::Refused);
        assert!(error.reason().contains("--profile"));
    }
}
