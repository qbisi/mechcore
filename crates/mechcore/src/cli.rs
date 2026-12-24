//! What every command shares: how a result leaves, and how a failure is named.
//!
//! `docs/spec/mechcore/cli.md` is the contract. A result is one JSON object on
//! standard output; a failure is one error object on standard error and an
//! exit code that says who has to fix it.

use std::{path::PathBuf, process::ExitCode, sync::Arc};

use mechcore_document::PackKind;
use mechcore_engine::MechEngine;
use serde::Serialize;

use crate::pack_store::resolve_pack_target;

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
    ///
    /// A prompt writes one and reads the next line; a command writes one and
    /// exits, and both say the same thing in the same place.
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
        Format::Yaml => yaml_serde::to_string(value)
            .map_err(|error| Failure::failed(format!("cannot write the result: {error}")))?,
        Format::Text => {
            return Err(Failure::usage("this operation has no text rendering"));
        }
    };
    println!("{}", written.trim_end());
    Ok(())
}

/// Global `--pack <path|id[@ver]>` / `--overlay <path|id[@ver]>...` /
/// `MECHCORE_PACK` specification.
#[derive(Clone, Debug, Default)]
pub(crate) struct PackSpec {
    pack_raw: Option<String>,
    overlay_raws: Vec<String>,
}

impl PackSpec {
    /// Extracts global `--pack` and repeatable `--overlay` flags from `args`,
    /// falling back to `MECHCORE_PACK` when `--pack` is not passed on the CLI.
    ///
    /// Note: when invoking the `pack` management subcommand (e.g.
    /// `mechcore pack remove --overlay foo`), `--overlay` is left untouched for
    /// the subcommand to parse as a boolean flag.
    ///
    /// # Errors
    ///
    /// Returns a usage failure if `--pack` is duplicated, an option is missing
    /// its value, or `--overlay` is supplied without `--pack` or `MECHCORE_PACK`.
    pub(crate) fn from_args(args: &mut Args) -> Result<Self, Failure> {
        if args.peek_command() == Some("pack") {
            return Ok(Self::default());
        }
        let cli_pack = args.value("--pack")?;
        let overlay_raws = args.values("--overlay")?;
        let pack_raw = match cli_pack {
            Some(raw) if raw.trim().is_empty() => {
                return Err(Failure::usage("--pack target must not be empty"));
            }
            Some(raw) => Some(raw),
            None => std::env::var("MECHCORE_PACK")
                .ok()
                .filter(|value| !value.trim().is_empty()),
        };
        if !overlay_raws.is_empty() && pack_raw.is_none() {
            return Err(Failure::usage(
                "--overlay requires --pack <path|id[@ver]> or MECHCORE_PACK",
            ));
        }
        Ok(Self {
            pack_raw,
            overlay_raws,
        })
    }

    /// Resolves the configured base pack (directory, `.mpack`, or local Pack
    /// Store `<id>[@<version>]`) and any ordered overlays into concrete paths.
    pub(crate) fn resolve_paths(&self) -> Result<Option<(PathBuf, Vec<PathBuf>)>, Failure> {
        let Some(raw) = &self.pack_raw else {
            return Ok(None);
        };
        let base = resolve_pack_target(raw, PackKind::Pack)?;
        let overlays = self
            .overlay_raws
            .iter()
            .map(|item| resolve_pack_target(item, PackKind::Overlay))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Some((base, overlays)))
    }

    /// Resolved path to the configured base pack, if any.
    pub(crate) fn resolved_pack_path(&self) -> Result<Option<PathBuf>, Failure> {
        self.pack_raw
            .as_deref()
            .map(|raw| resolve_pack_target(raw, PackKind::Pack))
            .transpose()
    }

    /// Loads the required [`MechEngine`] for commands that depend on a pack.
    ///
    /// # Errors
    ///
    /// Returns [`Kind::Usage`] when neither `--pack` nor `MECHCORE_PACK` is set
    /// (or when a logical Pack Store reference is not installed), or propagates
    /// pack-loading refusals.
    pub(crate) fn load_required(&self, command: &str) -> Result<Arc<MechEngine>, Failure> {
        let Some((pack, overlays)) = self.resolve_paths()? else {
            return Err(Failure::usage(format!(
                "{command} requires a ModPack: pass --pack <path|id[@ver]> or set MECHCORE_PACK"
            )));
        };
        let engine = MechEngine::load_pack_with_overlays(&pack, &overlays)?;
        Ok(Arc::new(engine))
    }

    /// Loads an optional [`MechEngine`] for commands that can run pack-free on
    /// self-contained MCFR recordings.
    ///
    /// # Errors
    ///
    /// Propagates Pack Store lookup failures or pack-loading refusals when a
    /// pack was explicitly configured.
    pub(crate) fn load_optional(&self) -> Result<Option<Arc<MechEngine>>, Failure> {
        let Some((pack, overlays)) = self.resolve_paths()? else {
            return Ok(None);
        };
        let engine = MechEngine::load_pack_with_overlays(&pack, &overlays)?;
        Ok(Some(Arc::new(engine)))
    }
}

/// A command line, read as the argument object the contract defines.
///
/// Options are taken out wherever they stand, so `--force` before an operand
/// and after it are the same command, and what is left over are the operands
/// in order.
pub(crate) struct Args {
    items: Vec<String>,
}

impl Args {
    pub(crate) fn new(items: impl IntoIterator<Item = String>) -> Self {
        Self {
            items: items.into_iter().collect(),
        }
    }

    /// Peeks the leading subcommand token if the first item is not an option.
    pub(crate) fn peek_command(&self) -> Option<&str> {
        match self.items.first() {
            Some(first) if !first.starts_with('-') => Some(first.as_str()),
            _ => None,
        }
    }

    /// Pops the subcommand token if the first remaining item is not an option.
    pub(crate) fn next_command(&mut self) -> Option<String> {
        match self.items.first() {
            Some(first) if !first.starts_with('-') => Some(self.items.remove(0)),
            _ => None,
        }
    }

    /// The next operand, which is never an option.
    pub(crate) fn operand(&mut self, what: &str) -> Result<String, Failure> {
        match self.items.first() {
            Some(first) if first.starts_with('-') => {
                Err(Failure::usage(format!("expected {what}, found {first:?}")))
            }
            Some(_) => Ok(self.items.remove(0)),
            None => Err(Failure::usage(format!("expected {what}"))),
        }
    }

    pub(crate) fn path(&mut self, what: &str) -> Result<PathBuf, Failure> {
        self.operand(what).map(PathBuf::from)
    }

    /// Every remaining operand, which leaves the options to be read first.
    pub(crate) fn operands(&mut self) -> Result<Vec<String>, Failure> {
        if let Some(option) = self.items.iter().find(|item| item.starts_with('-')) {
            return Err(Failure::usage(format!("unknown option {option:?}")));
        }
        Ok(std::mem::take(&mut self.items))
    }

    /// Whether a boolean option was given, taking it out of the line.
    pub(crate) fn flag(&mut self, name: &str) -> Result<bool, Failure> {
        let mut found = false;
        while let Some(at) = self.items.iter().position(|item| item == name) {
            if found {
                return Err(Failure::usage(format!("option {name} is duplicated")));
            }
            self.items.remove(at);
            found = true;
        }
        Ok(found)
    }

    /// An option's value, taking both out of the line.
    pub(crate) fn value(&mut self, name: &str) -> Result<Option<String>, Failure> {
        let Some(at) = self.items.iter().position(|item| item == name) else {
            return Ok(None);
        };
        self.items.remove(at);
        if self.items.len() <= at {
            return Err(Failure::usage(format!("option {name} requires a value")));
        }
        let value = self.items.remove(at);
        if self.items.iter().any(|item| item == name) {
            return Err(Failure::usage(format!("option {name} is duplicated")));
        }
        Ok(Some(value))
    }

    /// Every value of an option that may be given more than once, such as
    /// `--param a=1 --param b=2`, in the order given.
    pub(crate) fn values(&mut self, name: &str) -> Result<Vec<String>, Failure> {
        let mut values = Vec::new();
        while let Some(at) = self.items.iter().position(|item| item == name) {
            self.items.remove(at);
            if self.items.len() <= at {
                return Err(Failure::usage(format!("option {name} requires a value")));
            }
            values.push(self.items.remove(at));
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

    /// Whether anything is left to read.
    pub(crate) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Refuses whatever is left, so a mistyped option is never ignored.
    pub(crate) fn finish(self) -> Result<(), Failure> {
        match self.items.first() {
            Some(item) if item.starts_with('-') => {
                Err(Failure::usage(format!("unknown option {item:?}")))
            }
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
        let mut arguments = args(&["--seed", "7", "left.mcfr", "--force", "right.mcfr"]);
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
    fn a_duplicated_option_a_missing_value_and_a_stray_argument_are_usage() {
        assert!(args(&["--force", "--force"]).flag("--force").is_err());
        assert!(args(&["--seed"]).value("--seed").is_err());
        assert!(
            args(&["--seed", "1", "--seed", "2"])
                .value("--seed")
                .is_err()
        );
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
        assert_eq!(args(&["--format", "yaml"]).format().unwrap(), Format::Yaml);
        assert!(args(&["--format", "toml"]).format().is_err());
    }
}
