//! Stub handler for `styx validate` (implemented in Phase 8).

use std::path::{Path, PathBuf};

use serde_json::json;

use crate::exit::CliError;
use crate::logging::{LogLevel, log_event};

/// Returns `EXIT_NOT_IMPLEMENTED` (exit code 5) until Phase 8 statistical validation lands.
pub fn run(
    dir: Option<PathBuf>,
    profile: Option<PathBuf>,
    global_config: Option<&Path>,
) -> Result<(), CliError> {
    log_event(
        LogLevel::Warn,
        "validate",
        "not_implemented",
        &[
            ("dir", json!(dir.map(|p| p.display().to_string()))),
            ("profile", json!(profile.map(|p| p.display().to_string()))),
            (
                "config",
                json!(global_config.map(|p| p.display().to_string())),
            ),
        ],
    );
    Err(CliError::NotImplemented(
        "`styx validate` is scheduled for Phase 8 (statistical validation suite); use `styx check` and `styx verify` for Milestone 1."
            .to_string(),
    ))
}
