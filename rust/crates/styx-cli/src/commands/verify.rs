//! Handler for `styx verify <DIR>`.

use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::json;
use styx_generator::export::manifest::verify_export_dir;

use crate::config::ExportDirCliConfig;
use crate::exit::CliError;
use crate::logging::{LogLevel, log_event};

/// Executes `styx verify` against `simulation_manifest.json`.
pub fn run(
    dir: Option<PathBuf>,
    global_config: Option<&Path>,
    as_json: bool,
) -> Result<(), CliError> {
    let started = Instant::now();
    let target_dir = resolve_dir(dir, global_config)?;

    log_event(
        LogLevel::Info,
        "verify",
        "start",
        &[("dir", json!(target_dir.display().to_string()))],
    );

    let report =
        verify_export_dir(&target_dir).map_err(|e| CliError::VerifyFailed(e.to_string()))?;

    if as_json {
        let payload = json!({
            "verified": true,
            "simulation_id": report.simulation_id,
            "verified_files": report.verified_files,
            "transaction_rows": report.transaction_rows,
            "dataset_sha256": report.dataset_sha256,
        });
        let formatted = serde_json::to_string_pretty(&payload)
            .map_err(|e| CliError::Runtime(format!("JSON serialization failed: {e}")))?;
        println!("{formatted}");
    } else {
        println!(
            "VERIFIED simulation_id={} files={} tx_rows={} dataset_sha256={}",
            report.simulation_id,
            report.verified_files,
            report.transaction_rows,
            report.dataset_sha256
        );
    }

    log_event(
        LogLevel::Info,
        "verify",
        "complete",
        &[
            ("simulation_id", json!(report.simulation_id)),
            ("verified_files", json!(report.verified_files)),
            ("elapsed_ms", json!(started.elapsed().as_millis())),
        ],
    );
    Ok(())
}

fn resolve_dir(dir: Option<PathBuf>, global_config: Option<&Path>) -> Result<PathBuf, CliError> {
    if let Some(d) = dir {
        return Ok(d);
    }
    if let Some(cfg_path) = global_config {
        let cfg = ExportDirCliConfig::from_path(cfg_path)?;
        if let Some(out) = cfg.output_dir {
            return Ok(out);
        }
    }
    Err(CliError::Config(
        "verify requires <DIR> or `output_dir` in --config".to_string(),
    ))
}
