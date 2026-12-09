//! Handlers for `styx adapt inspect` and `styx adapt convert`.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::json;
use styx_data::config::AdapterConfig;
use styx_data::engine::convert_csv;

use crate::cli::AdaptCommands;
use crate::exit::CliError;
use crate::logging::{LogLevel, log_event};

/// Executes `styx adapt <inspect|convert>`.
pub fn run(action: AdaptCommands, global_config: Option<&Path>) -> Result<(), CliError> {
    match action {
        AdaptCommands::Inspect {
            input,
            adapter,
            sample_rows,
            json,
        } => run_inspect(
            &input,
            adapter.as_deref().or(global_config),
            sample_rows,
            json,
        ),
        AdaptCommands::Convert {
            input,
            output,
            adapter,
            batch_size,
        } => run_convert(
            &input,
            &output,
            adapter.as_deref().or(global_config),
            batch_size,
        ),
    }
}

fn run_inspect(
    input: &Path,
    adapter_path: Option<&Path>,
    sample_rows: usize,
    as_json: bool,
) -> Result<(), CliError> {
    let started = Instant::now();
    log_event(
        LogLevel::Info,
        "adapt.inspect",
        "start",
        &[
            ("input", json!(input.display().to_string())),
            ("sample_rows", json!(sample_rows)),
        ],
    );

    if let Some(cfg_path) = adapter_path {
        let _ = AdapterConfig::from_path(cfg_path)
            .map_err(|e| CliError::Config(format!("invalid adapter config: {e}")))?;
    }

    let file = File::open(input)
        .map_err(|e| CliError::Runtime(format!("failed to open CSV '{}': {e}", input.display())))?;
    let mut reader = BufReader::new(file);
    let mut header_line = String::new();
    let bytes = reader
        .read_line(&mut header_line)
        .map_err(|e| CliError::Runtime(format!("failed to read CSV header: {e}")))?;
    if bytes == 0 {
        return Err(CliError::Runtime(format!(
            "CSV file '{}' is empty",
            input.display()
        )));
    }

    let columns: Vec<String> = header_line
        .trim_end_matches(&['\r', '\n'][..])
        .split(',')
        .map(|c| c.trim().to_string())
        .collect();

    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for col in &columns {
        *counts.entry(col.clone()).or_insert(0) += 1;
    }
    let duplicate_headers: Vec<String> = counts
        .into_iter()
        .filter_map(|(k, v)| (v > 1).then_some(k))
        .collect();

    let mut sampled = 0_usize;
    let mut buf = String::new();
    while sampled < sample_rows {
        buf.clear();
        let n = reader
            .read_line(&mut buf)
            .map_err(|e| CliError::Runtime(format!("failed reading CSV row: {e}")))?;
        if n == 0 {
            break;
        }
        if !buf.trim().is_empty() {
            sampled += 1;
        }
    }

    let summary = json!({
        "input": input.display().to_string(),
        "column_count": columns.len(),
        "columns": columns,
        "duplicate_headers": duplicate_headers,
        "sampled_rows": sampled,
        "adapter_validated": adapter_path.is_some(),
    });

    if as_json {
        let formatted = serde_json::to_string_pretty(&summary)
            .map_err(|e| CliError::Runtime(format!("JSON serialization failed: {e}")))?;
        println!("{formatted}");
    } else {
        println!(
            "INSPECTED input={} columns={} duplicate_headers={:?} sampled_rows={}",
            input.display(),
            summary["column_count"],
            summary["duplicate_headers"],
            sampled
        );
    }

    log_event(
        LogLevel::Info,
        "adapt.inspect",
        "complete",
        &[
            ("sampled_rows", json!(sampled)),
            ("elapsed_ms", json!(started.elapsed().as_millis())),
        ],
    );
    Ok(())
}

fn run_convert(
    input: &Path,
    output: &Path,
    adapter_path: Option<&Path>,
    batch_size: usize,
) -> Result<(), CliError> {
    let started = Instant::now();
    let cfg_path: &Path = adapter_path.ok_or_else(|| {
        CliError::Config(
            "adapt convert requires --config <ADAPTER_TOML> or --adapter <ADAPTER_TOML>"
                .to_string(),
        )
    })?;

    if batch_size == 0 {
        return Err(CliError::Config(
            "--batch-size must be greater than 0".to_string(),
        ));
    }

    let adapter_cfg = AdapterConfig::from_path(cfg_path).map_err(|e| {
        CliError::Config(format!(
            "failed to load adapter config '{}': {e}",
            cfg_path.display()
        ))
    })?;

    log_event(
        LogLevel::Info,
        "adapt.convert",
        "start",
        &[
            ("input", json!(input.display().to_string())),
            ("output", json!(output.display().to_string())),
            ("adapter", json!(cfg_path.display().to_string())),
            ("batch_size", json!(batch_size)),
        ],
    );

    let _summary = convert_csv(input, &adapter_cfg, output, batch_size)
        .map_err(|e| CliError::Runtime(format!("CSV conversion failed: {e}")))?;

    let elapsed_ms = started.elapsed().as_millis();
    println!(
        "CONVERTED input={} output={} elapsed_ms={}",
        input.display(),
        output.display(),
        elapsed_ms
    );

    log_event(
        LogLevel::Info,
        "adapt.convert",
        "complete",
        &[
            ("output", json!(PathBuf::from(output).display().to_string())),
            ("elapsed_ms", json!(elapsed_ms)),
        ],
    );
    Ok(())
}
