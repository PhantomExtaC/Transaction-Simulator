//! Typed errors for profile loading, model fitting, and deterministic generation.

use thiserror::Error;

/// Top-level error returned by `styx-generator` loaders and model fitters.
#[derive(Debug, Error)]
pub enum GeneratorError {
    /// Filesystem I/O failure.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// JSON profile deserialization failure.
    #[error("profile JSON parse error: {0}")]
    Json(#[from] serde_json::Error),

    /// Apache Arrow batch inspection error.
    #[error("Arrow error: {0}")]
    Arrow(#[from] arrow_schema::ArrowError),

    /// Apache Parquet reader error.
    #[error("Parquet error: {0}")]
    Parquet(#[from] parquet::errors::ParquetError),

    /// Invalid or empty distribution weights or profile parameters.
    #[error("invalid model configuration or profile data: {0}")]
    InvalidModelData(String),
}
