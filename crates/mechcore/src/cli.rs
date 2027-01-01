//! What every command shares: how a result leaves, how a failure is named,
//! how arguments are parsed, and how the active `ModPack` profile is resolved.
//!
//! `docs/spec/mechcore/cli.md` is the contract. A result is one JSON object on
//! standard output; a failure is one error object on standard error and an
//! exit code that says who has to fix it.

use std::{path::PathBuf, process::ExitCode, sync::Arc};

use mechcore_engine::MechEngine;
use mechcore_modpack::pack_profile::{
    ProfileError, ProfileErrorKind, ResolvedProfile, resolve_effective_profile,
};
use serde::Serialize;

/// Why an operation did not happen.
///
/// The kind is what a caller acts on: a command it must rewrite, a request the
/// rules refuse, an environment it may wait for, or a failure that is neither.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Usage,
    Refused,
    Failed,
}

impl Kind {
    const fn code(self) -> u8 {
        match self {
            Self::Usage => 2,
            Self::Refused => 3,
            Self::Failed => 5,
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Usage => "usage",
            Self::Refused => "refused",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug)]
pub(crate) struct Failure {
    kind: Kind,
    reason: String,
    /// Where in the simulator each reason of a refused fight was raised.
    sites: Vec<String>,
    /// Structured context supplied by the operation that failed.
    details: Option<Box<serde_json::Value>>,
}

impl Failure {
    pub(crate) fn usage(reason: impl Into<String>) -> Self {
        Self::new(Kind::Usage, reason)
    }

    pub(crate) fn refused(reason: impl Into<String>) -> Self {
        Self::new(Kind::Refused, reason)
    }

    pub(crate) fn failed(reason: impl Into<String>) -> Self {
        Self::new(Kind::Failed, reason)
    }

    pub(crate) const fn kind(&self) -> Kind {
        self.kind
    }

    pub(crate) fn with_sites(mut self, sites: Vec<String>) -> Self {
        self.sites = sites;
        self
    }

    fn new(kind: Kind, reason: impl Into<String>) -> Self {
        Self {
            kind,
            reason: reason.into(),
            sites: Vec::new(),
            details: None,
        }
    }

    /// Adds operation-specific context without changing the failure's kind.
    pub(crate) fn with_details(mut self, details: serde_json::Value) -> Self {
        self.details = Some(Box::new(details));
        self
    }

    /// Why the operation did not happen, for a caller that carries the reason
    /// into a failure of its own.
    pub(crate) fn reason(&self) -> &str {
        &self.reason
    }

    /// Writes the failure as the contract's error object.
    pub(crate) fn write(&self, operation: &str) {
        eprintln!("{}", self.object(operation));
    }

    /// The contract's error object, which a request stream answers in place
    /// of a result.
    pub(crate) fn object(&self, operation: &str) -> serde_json::Value {
        let mut error = serde_json::json!({
            "schema": "mechcore.error",
            "kind": self.kind.name(),
            "operation": operation,
            "reason": self.reason,
        });
        if !self.sites.is_empty() {
            error["sites"] = serde_json::json!(self.sites);
        }
        if let Some(details) = &self.details {
            error["details"] = (**details).clone();
        }
        error
    }

    /// Writes the failure and answers the exit code its kind decides.
    fn report(&self, operation: &str) -> ExitCode {
        self.write(operation);
        ExitCode::from(self.kind.code())
    }
}

impl From<ProfileError> for Failure {
    fn from(error: ProfileError) -> Self {
        match error.kind {
            ProfileErrorKind::Usage => Self::usage(error.message),
            ProfileErrorKind::Refused => Self::refused(error.message),
            ProfileErrorKind::Failed => Self::failed(error.message),
        }
    }
}

impl From<mechcore_engine::Error> for Failure {
    fn from(error: mechcore_engine::Error) -> Self {
        let (kind, reason, sites, details) = error.into_parts();
        let mapped = match kind {
            mechcore_engine::ErrorKind::Usage => Kind::Usage,
            mechcore_engine::ErrorKind::Refused | mechcore_engine::ErrorKind::Cancelled => {
                Kind::Refused
            }
            mechcore_engine::ErrorKind::Failed => Kind::Failed,
        };
        let mut failure = Self::new(mapped, reason);
        if !sites.is_empty() {
            failure = failure.with_sites(sites);
        }
        if let Some(details) = details {
            failure = failure.with_details(details);
        }
        failure
    }
}

/// What an operation answered, when the answer itself may be no.
///
/// A no is an answer rather than a failure: a document that does not verify
/// and two recordings that differ are both reported, and the exit code carries
/// the verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Yes,
    No,
}

impl From<bool> for Verdict {
    fn from(yes: bool) -> Self {
        if yes { Self::Yes } else { Self::No }
    }
}

pub(crate) type Outcome = Result<Verdict, Failure>;

/// Turns an operation's outcome into the process's exit code.
pub(crate) fn exit(operation: &str, outcome: Outcome) -> ExitCode {
    match outcome {
        Ok(Verdict::Yes) => ExitCode::SUCCESS,
        Ok(Verdict::No) => ExitCode::FAILURE,
        Err(failure) => failure.report(operation),
    }
}

/// How a result is written.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Format {
    #[default]
    Json,
    Yaml,
    Text,
}

impl Format {
    fn parse(value: &str) -> Result<Self, Failure> {
        match value {
            "json" => Ok(Self::Json),
            "yaml" => Ok(Self::Yaml),
            "text" => Ok(Self::Text),
            other => Err(Failure::usage(format!(
                "format {other:?} is not json, yaml or text"
            ))),
        }
    }
}

/// Writes one result, in the format the caller asked for.
///
/// `text` belongs to the operation that has a rendering for it; an operation
/// that has none refuses it here rather than inventing one.
pub(crate) fn emit<T: Serialize>(value: &T, format: Format) -> Result<(), Failure> {
    let written = match format {
        Format::Json => serde_json::to_string_pretty(value)
            .map_err(|error| Failure::failed(format!("cannot write the result: {error}")))?,
        Format::Yaml => {
            // Normalize nested JSON numbers before crossing the YAML boundary.
            let tree = serde_json::to_value(value)
                .and_then(serde_json::from_value::<yaml_serde::Value>)
                .map_err(|error| Failure::failed(format!("cannot convert the result: {error}")))?;
            yaml_serde::to_string(&tree)
                .map_err(|error| Failure::failed(format!("cannot write the result: {error}")))?
        }
        Format::Text => {
            return Err(Failure::usage("this operation has no text rendering"));
        }
    };
    println!("{}", written.trim_end());
    Ok(())
}

/// Global `--profile <target>` / `MECHCORE_PROFILE` / `<pack_home>/active-profile`
/// specification.
#[derive(Clone, Debug, Default)]
pub(crate) struct ProfileSpec {
    cli_profile: Option<String>,
}

impl ProfileSpec {
    /// Extracts global `--profile <target>` from `args`.
    ///
    /// # Errors
    ///
    /// Returns a usage failure if `--profile` is duplicated, missing its value,
    /// or empty.
    pub(crate) fn from_args(args: &mut Args) -> Result<Self, Failure> {
        let cli_profile = match args.value("--profile")? {
            Some(raw) if raw.trim().is_empty() => {
                return Err(Failure::usage("--profile target must not be empty"));
            }
            other => other,
        };
        Ok(Self { cli_profile })
    }

    /// Resolves the effective profile according to precedence:
    /// `--profile` > `MECHCORE_PROFILE` > `<pack_home>/active-profile` > CLI default.
    pub(crate) fn target(&self, override_target: Option<&str>) -> Result<ResolvedProfile, Failure> {
        if override_target.is_some() && self.cli_profile.is_some() {
            return Err(Failure::usage("choose a target or --profile, not both"));
        }
        if let Some(profile) =
            resolve_effective_profile(override_target.or(self.cli_profile.as_deref()))?
        {
            return Ok(profile);
        }
        Ok(mechcore_modpack::pack_profile::resolve_profile_target(
            crate::github::DEFAULT_PROFILE,
        )?)
    }

    pub(crate) fn resolve_required(&self) -> Result<ResolvedProfile, Failure> {
        let mut profile = self.target(None)?;
        crate::github::profile(&mut profile, false)?;
        Ok(profile)
    }

    pub(crate) fn load_engine(resolved: &ResolvedProfile) -> Result<Arc<MechEngine>, Failure> {
        MechEngine::load_resolved_profile(resolved)
            .map(Arc::new)
            .map_err(Failure::from)
    }

    /// Loads the required [`MechEngine`] together with the resolved
    /// `MECHCORE_PROFILE` path to propagate to child Bot processes in one
    /// profile resolution.
    pub(crate) fn load_required_with_env_path(
        &self,
    ) -> Result<(Arc<MechEngine>, PathBuf), Failure> {
        let resolved = self.resolve_required()?;
        let env_path = resolved.env_value();
        let engine = Self::load_engine(&resolved)?;
        Ok((engine, env_path))
    }

    /// Loads the required [`MechEngine`] for commands that depend on a `ModPack` profile.
    ///
    /// # Errors
    ///
    /// Propagates resolution and pack-loading failures.
    pub(crate) fn load_required(&self) -> Result<Arc<MechEngine>, Failure> {
        let resolved = self.resolve_required()?;
        Self::load_engine(&resolved)
    }

    /// Loads an optional [`MechEngine`] for commands that can run pack-free on
    /// self-contained MCFR recordings.
    ///
    /// # Errors
    ///
    /// Propagates resolution or pack-loading errors when a profile is configured.
    pub(crate) fn load_optional(&self) -> Result<Option<Arc<MechEngine>>, Failure> {
        let Some(mut resolved) = resolve_effective_profile(self.cli_profile.as_deref())? else {
            return Ok(None);
        };
        crate::github::profile(&mut resolved, false)?;
        let engine = MechEngine::load_resolved_profile(&resolved)?;
        Ok(Some(Arc::new(engine)))
    }
}

/// A command line, read as the argument object the contract defines.
///
/// Options are taken out wherever they stand before `--`, supporting both
/// `--opt value` and `--opt=value`, while everything after `--` is preserved
/// verbatim as positional operands.
pub(crate) struct Args {
    items: Vec<String>,
    /// Index of the first `--` separator, or `items.len()` if none is present.
    options_end: usize,
}

impl Args {
    pub(crate) fn new(items: impl IntoIterator<Item = String>) -> Self {
        let items: Vec<String> = items.into_iter().collect();
        let options_end = items
            .iter()
            .position(|item| item == "--")
            .unwrap_or(items.len());
        Self { items, options_end }
    }

    /// Returns whether `-h` or `--help` appears in the option region.
    pub(crate) fn has_help_flag(&self) -> bool {
        self.items[..self.options_end]
            .iter()
            .any(|item| item == "-h" || item == "--help")
    }

    /// Returns whether the entire argument list is `-V` or `--version`.
    pub(crate) fn is_version_only(&self) -> bool {
        self.options_end == 1
            && self.items.len() == 1
            && matches!(self.items[0].as_str(), "-V" | "--version")
    }

    /// Returns the leading non-option tokens (up to `max`) without consuming
    /// them, used to select subcommand help pages when `--help` is present.
    pub(crate) fn peek_commands(&self, max: usize) -> Vec<String> {
        let mut out = Vec::new();
        for item in &self.items[..self.options_end] {
            if item.starts_with('-') {
                continue;
            }
            out.push(item.clone());
            if out.len() >= max {
                break;
            }
        }
        out
    }

    /// Pops the leading subcommand token if the first remaining item is not an option.
    pub(crate) fn next_command(&mut self) -> Option<String> {
        if self.options_end == 0 {
            return None;
        }
        match self.items.first() {
            Some(first) if !first.starts_with('-') => {
                self.options_end -= 1;
                Some(self.items.remove(0))
            }
            _ => None,
        }
    }

    /// Drops a leading `--` separator if present at position 0.
    fn strip_leading_separator(&mut self) {
        if self.options_end == 0 && self.items.first().is_some_and(|item| item == "--") {
            self.items.remove(0);
        }
    }

    /// The next positional operand, which is never an unescaped option.
    pub(crate) fn operand(&mut self, what: &str) -> Result<String, Failure> {
        self.strip_leading_separator();
        if self.options_end > 0 {
            if let Some(first) = self.items.first()
                && first.starts_with('-')
            {
                return Err(Failure::usage(format!("expected {what}, found {first:?}")));
            }
            self.options_end -= 1;
            return Ok(self.items.remove(0));
        }
        match self.items.first() {
            Some(_) => Ok(self.items.remove(0)),
            None => Err(Failure::usage(format!("expected {what}"))),
        }
    }

    pub(crate) fn path(&mut self, what: &str) -> Result<PathBuf, Failure> {
        self.operand(what).map(PathBuf::from)
    }

    /// Every remaining operand, which leaves the options to be read first.
    pub(crate) fn operands(&mut self) -> Result<Vec<String>, Failure> {
        if let Some(option) = self.items[..self.options_end]
            .iter()
            .find(|item| item.starts_with('-'))
        {
            return Err(Failure::usage(format!("unknown option {option:?}")));
        }
        if self.options_end < self.items.len() && self.items[self.options_end] == "--" {
            self.items.remove(self.options_end);
        }
        self.options_end = 0;
        Ok(std::mem::take(&mut self.items))
    }

    /// Whether a boolean option was given, taking it out of the line.
    pub(crate) fn flag(&mut self, name: &str) -> Result<bool, Failure> {
        let mut found = false;
        let mut idx = 0;
        while idx < self.options_end {
            let item = &self.items[idx];
            if item == name {
                if found {
                    return Err(Failure::usage(format!("option {name} is duplicated")));
                }
                self.items.remove(idx);
                self.options_end -= 1;
                found = true;
                continue;
            }
            if name.starts_with("--")
                && item
                    .strip_prefix(name)
                    .is_some_and(|rest| rest.starts_with('='))
            {
                return Err(Failure::usage(format!("flag {name} does not take a value")));
            }
            idx += 1;
        }
        Ok(found)
    }

    /// An option's value, taking both out of the line (supports `--opt val` and
    /// `--opt=val`).
    pub(crate) fn value(&mut self, name: &str) -> Result<Option<String>, Failure> {
        let mut values = self.values(name)?;
        match values.len() {
            0 => Ok(None),
            1 => Ok(values.pop()),
            _ => Err(Failure::usage(format!("option {name} is duplicated"))),
        }
    }

    /// Every value of an option that may be given more than once, such as
    /// `--param a=1 --param=b=2`, in the order given.
    pub(crate) fn values(&mut self, name: &str) -> Result<Vec<String>, Failure> {
        let mut values = Vec::new();
        let mut idx = 0;
        while idx < self.options_end {
            if self.items[idx] == name {
                self.items.remove(idx);
                self.options_end -= 1;
                if idx >= self.options_end {
                    return Err(Failure::usage(format!("option {name} requires a value")));
                }
                values.push(self.items.remove(idx));
                self.options_end -= 1;
                continue;
            }
            if name.starts_with("--")
                && let Some(inline) = self.items[idx]
                    .strip_prefix(name)
                    .and_then(|rest| rest.strip_prefix('='))
            {
                values.push(inline.to_owned());
                self.items.remove(idx);
                self.options_end -= 1;
                continue;
            }
            idx += 1;
        }
        Ok(values)
    }

    /// An option's value, read as whatever it names.
    pub(crate) fn parsed<T: std::str::FromStr>(
        &mut self,
        name: &str,
        what: &str,
    ) -> Result<Option<T>, Failure> {
        self.value(name)?
            .map(|value| {
                value
                    .parse()
                    .map_err(|_| Failure::usage(format!("{name} {value:?} is not {what}")))
            })
            .transpose()
    }

    pub(crate) fn format(&mut self) -> Result<Format, Failure> {
        match self.value("--format")? {
            Some(value) => Format::parse(&value),
            None => Ok(Format::default()),
        }
    }

    /// Whether anything is left to read (ignoring a lone trailing `--`).
    pub(crate) fn is_empty(&self) -> bool {
        self.items.is_empty() || (self.options_end == 0 && self.items == ["--"])
    }

    /// Refuses whatever is left, so a mistyped option is never ignored.
    pub(crate) fn finish(mut self) -> Result<(), Failure> {
        if self.options_end < self.items.len() && self.items[self.options_end] == "--" {
            self.items.remove(self.options_end);
        }
        if let Some(option) = self.items[..self.options_end]
            .iter()
            .find(|item| item.starts_with('-'))
        {
            return Err(Failure::usage(format!("unknown option {option:?}")));
        }
        match self.items.first() {
            Some(item) => Err(Failure::usage(format!("unexpected argument {item:?}"))),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Args, Format};

    fn args(items: &[&str]) -> Args {
        Args::new(items.iter().map(|item| (*item).to_owned()))
    }

    /// An option is read wherever it stands, and the operands keep their order.
    #[test]
    fn options_are_taken_out_wherever_they_stand() {
        let mut arguments = args(&["--seed=7", "left.mcfr", "--force", "right.mcfr"]);
        assert_eq!(
            arguments.parsed::<i32>("--seed", "an integer").unwrap(),
            Some(7)
        );
        assert!(arguments.flag("--force").unwrap());
        assert!(!arguments.flag("--write").unwrap());
        assert_eq!(
            arguments.path("left").unwrap().display().to_string(),
            "left.mcfr"
        );
        assert_eq!(arguments.operands().unwrap(), vec!["right.mcfr".to_owned()]);
    }

    #[test]
    fn equals_syntax_and_double_dash_separator_work() {
        let mut arguments = args(&[
            "--param=a=1",
            "--param",
            "b=2",
            "--",
            "--not-a-flag.yaml",
            "-other.yaml",
        ]);
        assert_eq!(
            arguments.values("--param").unwrap(),
            vec!["a=1".to_owned(), "b=2".to_owned()]
        );
        assert!(!arguments.flag("--not-a-flag.yaml").unwrap());
        assert_eq!(
            arguments.operands().unwrap(),
            vec!["--not-a-flag.yaml".to_owned(), "-other.yaml".to_owned()]
        );
    }

    #[test]
    fn a_duplicated_option_a_missing_value_and_a_stray_argument_are_usage() {
        assert!(args(&["--force", "--force"]).flag("--force").is_err());
        assert!(args(&["--force=true"]).flag("--force").is_err());
        assert!(args(&["--seed"]).value("--seed").is_err());
        assert!(args(&["--seed", "--", "1"]).value("--seed").is_err());
        assert!(args(&["--seed", "1", "--seed=2"]).value("--seed").is_err());
        assert!(
            args(&["--seed", "x"])
                .parsed::<i32>("--seed", "an integer")
                .is_err()
        );
        assert!(args(&["--typo"]).finish().is_err());
        assert!(args(&["extra"]).finish().is_err());
        assert!(args(&["--typo"]).operand("a path").is_err());
    }

    #[test]
    fn a_format_is_one_of_three() {
        assert_eq!(args(&[]).format().unwrap(), Format::Json);
        assert_eq!(args(&["--format=yaml"]).format().unwrap(), Format::Yaml);
        assert_eq!(args(&["--format", "text"]).format().unwrap(), Format::Text);
        assert!(args(&["--format", "toml"]).format().is_err());
    }
}
