//! Typed error definitions for `styx-data` adapter configuration, inspection, and ingestion.

use std::fmt;

use thiserror::Error;

/// Schema or mapping validation error discovered prior to streaming ingestion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaIssue {
    /// Machine-readable issue category.
    pub code: &'static str,
    /// Human-readable description of the mismatch.
    pub detail: String,
}

impl SchemaIssue {
    /// Creates a new [`SchemaIssue`].
    #[must_use]
    pub fn new(code: &'static str, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
        }
    }
}

impl fmt::Display for SchemaIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}", self.code, self.detail)
    }
}

/// Top-level error returned by `styx-data` adapter operations.
#[derive(Debug, Error)]
pub enum AdapterError {
    /// Filesystem I/O failure.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// CSV framing or reader failure.
    #[error("CSV error: {0}")]
    Csv(#[from] csv::Error),

    /// TOML adapter configuration syntax or type error.
    #[error("TOML config parse error: {0}")]
    TomlParse(#[from] toml::de::Error),

    /// JSON metadata or canonical hashing error.
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    /// Apache Arrow batch construction error.
    #[error("Arrow error: {0}")]
    Arrow(#[from] arrow_schema::ArrowError),

    /// Apache Parquet writer or reader error.
    #[error("Parquet error: {0}")]
    Parquet(#[from] parquet::errors::ParquetError),

    /// Invalid configuration value or missing/incompatible header mapping.
    #[error("schema/config validation failed with {} issue(s)", .0.len())]
    SchemaValidation(Vec<SchemaIssue>),

    /// Processed Parquet input schema or feature-label alignment (`INV-S5`) failure.
    #[error("profile input alignment error: {0}")]
    ProfileAlignment(String),
}
