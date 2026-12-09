//! Handler for `styx check <DIR> [--verify] [--resolution minute|second] [--json]`.

use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::json;
use styx_core::time::TimeResolution;
use styx_generator::export::manifest::verify_export_dir;
use styx_validation::{CheckConfig, check_export_dir};

use crate::config::ExportDirCliConfig;
use crate::exit::CliError;
use crate::logging::{LogLevel, log_event};

/// Executes whole-dataset invariant validation (and optional manifest hash verification).
pub fn run(
    dir: Option<PathBuf>,
    global_config: Option<&Path>,
    resolution_override: Option<String>,
    run_verify: bool,
    as_json: bool,
) -> Result<(), CliError> {
    let started = Instant::now();
    let cfg_file = match global_config {
        Some(p) => Some(ExportDirCliConfig::from_path(p)?),
        None => None,
    };

    let target_dir = dir
        .or_else(|| cfg_file.as_ref().and_then(|c| c.output_dir.clone()))
        .ok_or_else(|| {
            CliError::Config("check requires <DIR> or `output_dir` in --config".to_string())
        })?;

    let res_str = resolution_override
        .or_else(|| cfg_file.as_ref().and_then(|c| c.resolution.clone()))
        .unwrap_or_else(|| "minute".to_string());

    let time_resolution = match res_str.to_ascii_lowercase().as_str() {
        "minute" => TimeResolution::Minute,
        "second" => TimeResolution::Second,
        other => {
            return Err(CliError::Config(format!(
                "invalid --resolution `{other}`: expected `minute` or `second`"
            )));
        }
    };

    log_event(
        LogLevel::Info,
        "check",
        "start",
        &[
            ("dir", json!(target_dir.display().to_string())),
            ("resolution", json!(res_str)),
            ("verify", json!(run_verify)),
        ],
    );

    if run_verify {
        let verify_report =
            verify_export_dir(&target_dir).map_err(|e| CliError::VerifyFailed(e.to_string()))?;
        log_event(
            LogLevel::Info,
            "check",
            "manifest_verified",
            &[
                ("simulation_id", json!(verify_report.simulation_id)),
                ("verified_files", json!(verify_report.verified_files)),
            ],
        );
    }

    let check_cfg = CheckConfig {
        time_resolution,
        ..CheckConfig::default()
    };
    let report = check_export_dir(&target_dir, &check_cfg)
        .map_err(|e| CliError::Runtime(format!("invariant checker error: {e}")))?;

    if as_json {
        let formatted = serde_json::to_string_pretty(&report)
            .map_err(|e| CliError::Runtime(format!("JSON serialization failed: {e}")))?;
        println!("{formatted}");
    } else if report.passed {
        println!("{}", report.format_text());
    } else {
        eprintln!("{}", report.format_text());
    }

    let elapsed_ms = started.elapsed().as_millis();
    log_event(
        if report.passed {
            LogLevel::Info
        } else {
            LogLevel::Error
        },
        "check",
        "complete",
        &[
            ("passed", json!(report.passed)),
            ("rows_checked", json!(report.rows_checked)),
            ("accounts_checked", json!(report.accounts_checked)),
            ("total_violations", json!(report.total_violations)),
            ("elapsed_ms", json!(elapsed_ms)),
        ],
    );

    if report.passed {
        Ok(())
    } else {
        Err(CliError::CheckFailed(format!(
            "{} violation(s) across {} invariant(s)",
            report.total_violations,
            report.violations.len()
        )))
    }
}
