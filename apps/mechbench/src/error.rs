//! Unified error type for the `mechbench` RPC shell and HTTP/MCP adapters.

use serde_json::Value;

/// Structured error category aligned with `mechcore` and `/api/*` HTTP status mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    Usage,
    Refused,
    Cancelled,
    Failed,
}

impl ErrorKind {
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

/// Structured workbench error with optional refusal sites and details.
#[derive(Clone, Debug)]
pub struct WorkbenchError {
    kind: ErrorKind,
    reason: String,
    sites: Vec<String>,
    details: Option<Value>,
}

impl WorkbenchError {
    #[must_use]
    pub fn usage(reason: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Usage,
            reason: reason.into(),
            sites: Vec::new(),
            details: None,
        }
    }

    #[must_use]
    pub fn refused(reason: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Refused,
            reason: reason.into(),
            sites: Vec::new(),
            details: None,
        }
    }

    #[must_use]
    pub fn cancelled(reason: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Cancelled,
            reason: reason.into(),
            sites: Vec::new(),
            details: None,
        }
    }

    #[must_use]
    pub fn failed(reason: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Failed,
            reason: reason.into(),
            sites: Vec::new(),
            details: None,
        }
    }

    #[must_use]
    pub fn with_sites(mut self, sites: Vec<String>) -> Self {
        self.sites = sites;
        self
    }

    #[must_use]
    pub fn with_details(mut self, details: Option<Value>) -> Self {
        self.details = details;
        self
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
    pub fn into_parts(self) -> (ErrorKind, String, Vec<String>, Option<Value>) {
        (self.kind, self.reason, self.sites, self.details)
    }
}

impl std::fmt::Display for WorkbenchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.kind.name(), self.reason)
    }
}

impl std::error::Error for WorkbenchError {}

pub type Result<T> = std::result::Result<T, WorkbenchError>;
