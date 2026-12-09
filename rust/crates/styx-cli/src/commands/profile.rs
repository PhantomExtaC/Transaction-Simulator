//! Handlers for `styx profile run` and `styx profile report`.

use std::path::Path;
use std::time::Instant;

use serde_json::json;
use styx_data::config::AdapterConfig;
use styx_data::profile::config::ProfileConfig;
use styx_data::profile::engine::run_full_profiler;

use crate::cli::ProfileCommands;
use crate::exit::CliError;
use crate::logging::{LogLevel, log_event};

/// Executes `styx profile <run|report>`.
pub fn run(action: ProfileCommands, global_config: Option<&Path>) -> Result<(), CliError> {
    match action {
        ProfileCommands::Run {
            input,
            output,
            adapter,
        } => run_profiler(&input, &output, &adapter, global_config),
        ProfileCommands::Report { input, output } => run_report(&input, &output),
    }
}

fn run_profiler(
    input: &Path,
    output: &Path,
    adapter_path: &Path,
    profile_cfg_path: Option<&Path>,
) -> Result<(), CliError> {
    let started = Instant::now();
    let cfg_path = profile_cfg_path.ok_or_else(|| {
        CliError::Config("profile run requires --config <PROFILE_TOML>".to_string())
    })?;

    let adapter_cfg = AdapterConfig::from_path(adapter_path).map_err(|e| {
        CliError::Config(format!(
            "failed to load adapter config '{}': {e}",
            adapter_path.display()
        ))
    })?;
    let profile_cfg = ProfileConfig::from_path(cfg_path).map_err(|e| {
        CliError::Config(format!(
            "failed to load profile config '{}': {e}",
            cfg_path.display()
        ))
    })?;

    log_event(
        LogLevel::Info,
        "profile.run",
        "start",
        &[
            ("input", json!(input.display().to_string())),
            ("output", json!(output.display().to_string())),
            ("config", json!(cfg_path.display().to_string())),
        ],
    );

    run_full_profiler(input, None, &adapter_cfg, &profile_cfg, output)
        .map_err(|e| CliError::Runtime(format!("profiler failed: {e}")))?;

    let elapsed_ms = started.elapsed().as_millis();
    println!(
        "PROFILED input={} output={} elapsed_ms={}",
        input.display(),
        output.display(),
        elapsed_ms
    );

    log_event(
        LogLevel::Info,
        "profile.run",
        "complete",
        &[
            ("output", json!(output.display().to_string())),
            ("elapsed_ms", json!(elapsed_ms)),
        ],
    );
    Ok(())
}

fn run_report(input: &Path, output: &Path) -> Result<(), CliError> {
    let started = Instant::now();
    let profile_json = input.join("normal/profile.json");
    if !profile_json.exists() {
        return Err(CliError::Config(format!(
            "profile artifact not found: '{}'",
            profile_json.display()
        )));
    }

    log_event(
        LogLevel::Info,
        "profile.report",
        "start",
        &[
            ("input", json!(input.display().to_string())),
            ("output", json!(output.display().to_string())),
        ],
    );

    crate::report::generate_profile_report(input, output)
        .map_err(|e| CliError::Runtime(format!("failed to render profile report: {e}")))?;

    let elapsed_ms = started.elapsed().as_millis();
    println!("Rendered profile report -> {}", output.display());

    log_event(
        LogLevel::Info,
        "profile.report",
        "complete",
        &[("elapsed_ms", json!(elapsed_ms))],
    );
    Ok(())
}
