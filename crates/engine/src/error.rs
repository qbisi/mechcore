//! Structured error classification shared across `mechcore-engine` operations.
//!
//! Callers map [`ErrorKind`] onto CLI exit codes, JSON-RPC error codes, or
//! desktop IPC responses without parsing error message strings.

use std::fmt;

use serde_json::Value;

/// Why an engine operation did not succeed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// Invalid arguments, malformed JSON/action operands, or illegal parameters.
    Usage,
    /// Rules refusal: unsupported document kind, build mismatch, illegal action,
    /// unmodeled simulator mechanic, or invalid match transition.
    Refused,
    /// The caller triggered cancellation via its [`std::sync::atomic::AtomicBool`].
    Cancelled,
    /// Unexpected I/O, serialization, or internal configuration failure.
    Failed,
}

impl ErrorKind {
    /// Stable lowercase identifier for wire protocols and UI error handlers.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Usage => "usage",
            Self::Refused => "refused",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }
}

/// A structured failure returned by any `mechcore-engine` operation.
#[derive(Clone, Debug)]
pub struct Error {
    kind: ErrorKind,
    reason: String,
    sites: Vec<String>,
    details: Option<Box<Value>>,
}

/// Convenience result alias for `mechcore-engine` operations.
pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    #[must_use]
    pub fn usage(reason: impl Into<String>) -> Self {
        Self::new(ErrorKind::Usage, reason)
    }

    #[must_use]
    pub fn refused(reason: impl Into<String>) -> Self {
        Self::new(ErrorKind::Refused, reason)
    }

    #[must_use]
    pub fn cancelled(reason: impl Into<String>) -> Self {
        Self::new(ErrorKind::Cancelled, reason)
    }

    #[must_use]
    pub fn failed(reason: impl Into<String>) -> Self {
        Self::new(ErrorKind::Failed, reason)
    }

    /// Wraps a simulator refusal, preserving source `sites` and cancellation.
    #[must_use]
    pub fn from_simulation(error: &mechcore_simulation::Error) -> Self {
        if error.is_cancelled() {
            return Self::cancelled("request cancelled");
        }
        Self {
            sites: error.sites(),
            ..Self::refused(error.to_string())
        }
    }

    /// Maps an MCFR recording or outcome extraction error onto [`ErrorKind`].
    #[must_use]
    pub fn from_mcfr(error: &mechcore_mcfr::Error) -> Self {
        match error {
            mechcore_mcfr::Error::Invalid(message) => Self::refused(message.clone()),
            mechcore_mcfr::Error::Cancelled(message) => Self::cancelled(message.clone()),
            _ => Self::failed(error.to_string()),
        }
    }

    #[must_use]
    pub const fn kind(&self) -> ErrorKind {
        self.kind
    }

    #[must_use]
    pub fn reason(&self) -> &str {
        &self.reason
    }

    #[must_use]
    pub fn sites(&self) -> &[String] {
        &self.sites
    }

    #[must_use]
    pub fn details(&self) -> Option<&Value> {
        self.details.as_deref()
    }

    #[must_use]
    pub fn with_sites(mut self, sites: Vec<String>) -> Self {
        self.sites = sites;
        self
    }

    #[must_use]
    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(Box::new(details));
        self
    }

    /// Consumes this error into `(kind, reason, sites, details)`.
    #[must_use]
    pub fn into_parts(self) -> (ErrorKind, String, Vec<String>, Option<Value>) {
        (self.kind, self.reason, self.sites, self.details.map(|v| *v))
    }

    fn new(kind: ErrorKind, reason: impl Into<String>) -> Self {
        Self {
            kind,
            reason: reason.into(),
            sites: Vec::new(),
            details: None,
        }
    }
}

impl From<mechcore_mcfr::Error> for Error {
    fn from(error: mechcore_mcfr::Error) -> Self {
        Self::from_mcfr(&error)
    }
}

impl From<mechcore_document::ProfileError> for Error {
    fn from(error: mechcore_document::ProfileError) -> Self {
        match error.kind {
            mechcore_document::ProfileErrorKind::Usage => Self::usage(error.message),
            mechcore_document::ProfileErrorKind::Refused => Self::refused(error.message),
            mechcore_document::ProfileErrorKind::Failed => Self::failed(error.message),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.reason)
    }
}

impl std::error::Error for Error {}
