use std::{fmt, io};

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Json(serde_json::Error),
    #[cfg(feature = "archive")]
    Arrow(arrow_schema::ArrowError),
    #[cfg(feature = "archive")]
    Parquet(parquet::errors::ParquetError),
    #[cfg(feature = "archive")]
    Zip(zip::result::ZipError),
    Invalid(String),
    Cancelled(String),
    Internal(String),
}

impl Error {
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }

    pub fn cancelled(message: impl Into<String>) -> Self {
        Self::Cancelled(message.into())
    }

    pub(crate) fn internal(message: impl Into<String>) -> Self {
        Self::Internal(message.into())
    }

    pub(crate) fn into_frame_error(self) -> mechcore_frame::Error {
        match self {
            Self::Invalid(message) => mechcore_frame::Error::Invalid(message),
            Self::Cancelled(message) => mechcore_frame::Error::Cancelled(message),
            other => mechcore_frame::Error::Internal(other.to_string()),
        }
    }
}

impl From<mechcore_frame::Error> for Error {
    fn from(error: mechcore_frame::Error) -> Self {
        match error {
            mechcore_frame::Error::Invalid(message) => Self::Invalid(message),
            mechcore_frame::Error::Cancelled(message) => Self::Cancelled(message),
            mechcore_frame::Error::Internal(message) => Self::Internal(message),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "I/O error: {error}"),
            Self::Json(error) => write!(formatter, "JSON error: {error}"),
            #[cfg(feature = "archive")]
            Self::Arrow(error) => write!(formatter, "Arrow error: {error}"),
            #[cfg(feature = "archive")]
            Self::Parquet(error) => write!(formatter, "Parquet error: {error}"),
            #[cfg(feature = "archive")]
            Self::Zip(error) => write!(formatter, "ZIP error: {error}"),
            Self::Invalid(message) | Self::Cancelled(message) | Self::Internal(message) => {
                formatter.write_str(message)
            }
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

#[cfg(feature = "archive")]
impl From<parquet::errors::ParquetError> for Error {
    fn from(error: parquet::errors::ParquetError) -> Self {
        Self::Parquet(error)
    }
}

#[cfg(feature = "archive")]
impl From<arrow_schema::ArrowError> for Error {
    fn from(error: arrow_schema::ArrowError) -> Self {
        Self::Arrow(error)
    }
}

#[cfg(feature = "archive")]
impl From<zip::result::ZipError> for Error {
    fn from(error: zip::result::ZipError) -> Self {
        Self::Zip(error)
    }
}

pub type Result<T> = std::result::Result<T, Error>;
