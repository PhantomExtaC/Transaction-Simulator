//! Documented CLI exit codes and top-level error mapping.

use std::process::ExitCode;

use thiserror::Error;

/// Command completed successfully; all checks and hashes passed.
pub const EXIT_OK: u8 = 0;
/// I/O error, Parquet/CSV failure, generation failure, or unexpected runtime error.
pub const EXIT_RUNTIME_ERROR: u8 = 1;
/// Invalid CLI arguments, missing required path, or invalid `--config` TOML.
pub const EXIT_CONFIG_OR_USAGE: u8 = 2;
/// `styx check` found one or more `INV-T*` / `INV-A*` / `INV-S*` / `INV-E*` violations.
pub const EXIT_CHECK_FAILED: u8 = 3;
/// `styx verify` (or `styx check --verify`) detected tampering or manifest mismatch.
pub const EXIT_VERIFY_FAILED: u8 = 4;
/// Stub command not yet implemented (`styx validate` until Phase 8).
pub const EXIT_NOT_IMPLEMENTED: u8 = 5;

/// Unified error type returned by every subcommand handler.
#[derive(Debug, Error)]
pub enum CliError {
    /// Invalid CLI arguments or configuration file error (`exit 2`).
    #[error("configuration error: {0}")]
    Config(String),
    /// Runtime, I/O, ingestion, profiling, or generation error (`exit 1`).
    #[error("runtime error: {0}")]
    Runtime(String),
    /// Full-dataset invariant checker found violations (`exit 3`).
    #[error("invariant check failed: {0}")]
    CheckFailed(String),
    /// Manifest / SHA-256 tamper verification failed (`exit 4`).
    #[error("verification failed: {0}")]
    VerifyFailed(String),
    /// Command stub reserved for a later phase (`exit 5`).
    #[error("not implemented: {0}")]
    NotImplemented(String),
}

impl CliError {
    /// Maps this error to its documented numeric exit code.
    #[must_use]
    pub const fn code(&self) -> u8 {
        match self {
            Self::Runtime(_) => EXIT_RUNTIME_ERROR,
            Self::Config(_) => EXIT_CONFIG_OR_USAGE,
            Self::CheckFailed(_) => EXIT_CHECK_FAILED,
            Self::VerifyFailed(_) => EXIT_VERIFY_FAILED,
            Self::NotImplemented(_) => EXIT_NOT_IMPLEMENTED,
        }
    }

    /// Converts this error into a process [`ExitCode`].
    pub fn exit_code(&self) -> ExitCode {
        ExitCode::from(self.code())
    }
}
