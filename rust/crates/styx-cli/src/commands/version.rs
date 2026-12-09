//! Handler for `styx version [--json]`.

use std::path::Path;

use serde_json::json;
use styx_core::build_info::BuildInfo;

use crate::exit::CliError;
use crate::logging::{LogLevel, log_event};

/// Prints generator version, CLI crate version, and build git commit.
pub fn run(global_config: Option<&Path>, as_json: bool) -> Result<(), CliError> {
    let info = BuildInfo::current();
    let payload = json!({
        "cli_version": env!("CARGO_PKG_VERSION"),
        "generator_version": info.generator_version(),
        "git_commit": info.git_commit(),
        "config": global_config.map(|p| p.display().to_string()),
    });

    if as_json {
        let formatted = serde_json::to_string_pretty(&payload)
            .map_err(|e| CliError::Runtime(format!("JSON serialization failed: {e}")))?;
        println!("{formatted}");
    } else {
        println!(
            "styx {} (core {}, commit {})",
            env!("CARGO_PKG_VERSION"),
            info.generator_version(),
            info.git_commit()
        );
    }

    log_event(
        LogLevel::Debug,
        "version",
        "complete",
        &[("git_commit", json!(info.git_commit()))],
    );
    Ok(())
}
