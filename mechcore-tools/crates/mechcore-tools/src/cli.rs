//! Shared CLI argument parsing, output formatting, and error reporting.
//!
//! Mirrors `mechcore`'s contract: results go to standard output as JSON, YAML,
//! or text; failures write one `mechcore.error` JSON object to standard error
//! with the same exit codes.

use std::{path::PathBuf, process::ExitCode};

use serde::Serialize;

/// Why an operation did not happen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Usage,
    Refused,
    Unavailable,
    Failed,
}

impl Kind {
    const fn code(self) -> u8 {
        match self {
            Self::Usage => 2,
            Self::Refused => 3,
            Self::Unavailable => 4,
            Self::Failed => 5,
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Usage => "usage",
            Self::Refused => "refused",
            Self::Unavailable => "unavailable",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug)]
pub(crate) struct Failure {
    kind: Kind,
    reason: String,
    operation: Option<String>,
}

impl Failure {
    pub(crate) fn usage(reason: impl Into<String>) -> Self {
        Self::new(Kind::Usage, reason)
    }

    pub(crate) fn refused(reason: impl Into<String>) -> Self {
        Self::new(Kind::Refused, reason)
    }

    pub(crate) fn unavailable(reason: impl Into<String>) -> Self {
        Self::new(Kind::Unavailable, reason)
    }

    pub(crate) fn failed(reason: impl Into<String>) -> Self {
        Self::new(Kind::Failed, reason)
    }

    fn new(kind: Kind, reason: impl Into<String>) -> Self {
        Self {
            kind,
            reason: reason.into(),
            operation: None,
        }
    }

    pub(crate) fn at(mut self, operation: impl Into<String>) -> Self {
        self.operation.get_or_insert_with(|| operation.into());
        self
    }

    pub(crate) fn reason(&self) -> &str {
        &self.reason
    }

    fn write(&self, operation: &str) {
        let error = serde_json::json!({
            "schema": "mechcore.error",
            "kind": self.kind.name(),
            "operation": self.operation.as_deref().unwrap_or(operation),
            "reason": self.reason,
        });
        eprintln!("{error}");
    }

    fn report(&self, operation: &str) -> ExitCode {
        self.write(operation);
        ExitCode::from(self.kind.code())
    }
}

impl From<mechcore_mcfr::Error> for Failure {
    fn from(error: mechcore_mcfr::Error) -> Self {
        match error {
            mechcore_mcfr::Error::Invalid(reason) => Self::refused(reason),
            other => Self::failed(other.to_string()),
        }
    }
}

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

pub(crate) fn exit(operation: &str, outcome: Outcome) -> ExitCode {
    match outcome {
        Ok(Verdict::Yes) => ExitCode::SUCCESS,
        Ok(Verdict::No) => ExitCode::FAILURE,
        Err(failure) => failure.report(operation),
    }
}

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

pub(crate) struct Args {
    items: Vec<String>,
}

impl Args {
    pub(crate) fn new(items: impl IntoIterator<Item = String>) -> Self {
        Self {
            items: items.into_iter().collect(),
        }
    }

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

    pub(crate) fn operands(&mut self) -> Result<Vec<String>, Failure> {
        if let Some(option) = self.items.iter().find(|item| item.starts_with('-')) {
            return Err(Failure::usage(format!("unknown option {option:?}")));
        }
        Ok(std::mem::take(&mut self.items))
    }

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

    pub(crate) fn values(&mut self, name: &str) -> Result<Vec<String>, Failure> {
        let mut out = Vec::new();
        while let Some(at) = self.items.iter().position(|item| item == name) {
            self.items.remove(at);
            if self.items.len() <= at {
                return Err(Failure::usage(format!("option {name} requires a value")));
            }
            out.push(self.items.remove(at));
        }
        Ok(out)
    }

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
