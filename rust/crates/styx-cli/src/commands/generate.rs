//! Handler for `styx generate --config <TOML>`.

use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::json;
use styx_data::config::AdapterConfig;
use styx_generator::engine::NormalTransactionGenerator;
use styx_generator::export::{ExportOptions, export_simulation};
use styx_generator::loader::ProfileBundle;

use crate::config::{GenerateCliConfig, canonical_toml_hash, file_sha256};
use crate::exit::CliError;
use crate::logging::{LogLevel, log_event};

/// Executes `styx generate` from a TOML config file with optional CLI overrides.
pub fn run(
    global_config: Option<&Path>,
    output_override: Option<PathBuf>,
    tx_count_override: Option<u64>,
    threads_override: Option<usize>,
    csv_override: bool,
) -> Result<(), CliError> {
    let started = Instant::now();
    let cfg_path = global_config.ok_or_else(|| {
        CliError::Config("generate requires --config <GENERATE_TOML>".to_string())
    })?;

    let mut cli_cfg = GenerateCliConfig::from_path(cfg_path)?;
    if let Some(out) = output_override {
        cli_cfg.output_dir = out;
    }
    if let Some(n) = tx_count_override {
        cli_cfg.generator.target_tx_count = n;
    }
    if let Some(t) = threads_override {
        cli_cfg.generator.num_threads = t;
    }
    if csv_override {
        cli_cfg.export_csv = true;
    }

    let adapter_cfg = AdapterConfig::from_path(&cli_cfg.adapter_config).map_err(|e| {
        CliError::Config(format!(
            "failed to load adapter config '{}': {e}",
            cli_cfg.adapter_config.display()
        ))
    })?;
    let currencies = adapter_cfg
        .currency_table()
        .map_err(|e| CliError::Config(format!("invalid currency table: {e}")))?;
    let formats = adapter_cfg
        .payment_format_table()
        .map_err(|e| CliError::Config(format!("invalid format table: {e}")))?;

    let bundle = ProfileBundle::load_from_dir(&cli_cfg.profile_dir).map_err(|e| {
        CliError::Runtime(format!(
            "failed to load profile bundle '{}': {e}",
            cli_cfg.profile_dir.display()
        ))
    })?;

    let adapter_hash = canonical_toml_hash(&cli_cfg.adapter_config)?;
    let profile_hash = file_sha256(&cli_cfg.profile_dir.join("normal/profile.json"))?;
    let seeds = cli_cfg.generator_seeds();
    let gen_cfg = cli_cfg.generator_config();

    log_event(
        LogLevel::Info,
        "generate",
        "start",
        &[
            ("config", json!(cfg_path.display().to_string())),
            (
                "output_dir",
                json!(cli_cfg.output_dir.display().to_string()),
            ),
            ("target_tx_count", json!(gen_cfg.target_tx_count)),
            ("num_threads", json!(gen_cfg.num_threads)),
            ("export_csv", json!(cli_cfg.export_csv)),
        ],
    );

    let generator =
        NormalTransactionGenerator::new(&bundle, currencies, formats, seeds, gen_cfg.clone())
            .map_err(|e| CliError::Runtime(format!("generator initialization failed: {e}")))?;

    let export_opts = ExportOptions {
        export_csv: cli_cfg.export_csv,
        adapter_hash,
        profile_hash,
        seeds,
        config: gen_cfg,
    };

    let manifest = export_simulation(generator, &cli_cfg.output_dir, &export_opts)
        .map_err(|e| CliError::Runtime(format!("simulation export failed: {e}")))?;

    let elapsed_ms = started.elapsed().as_millis();
    println!(
        "GENERATED simulation_id={} tx_rows={} accounts={} files={} dataset_sha256={} output={}",
        manifest.simulation_id,
        manifest.row_counts.transactions,
        manifest.row_counts.accounts,
        manifest.files.len(),
        manifest.dataset_sha256,
        cli_cfg.output_dir.display()
    );

    log_event(
        LogLevel::Info,
        "generate",
        "complete",
        &[
            ("simulation_id", json!(manifest.simulation_id)),
            ("tx_rows", json!(manifest.row_counts.transactions)),
            ("files", json!(manifest.files.len())),
            ("elapsed_ms", json!(elapsed_ms)),
        ],
    );
    Ok(())
}
