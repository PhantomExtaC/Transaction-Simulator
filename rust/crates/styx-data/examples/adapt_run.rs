//! Minimal runner example for invoking `styx-data` conversion before `styx-cli` wires `clap` in P7.3.
//!
//! Usage:
//! `cargo run --release --manifest-path rust/Cargo.toml -p styx-data --example adapt_run -- <raw.csv> <adapter.toml> <out_dir>`

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use styx_data::config::AdapterConfig;
use styx_data::engine::{DEFAULT_BATCH_SIZE, convert_csv};

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.len() != 4 {
        eprintln!(
            "Usage: {} <raw_csv_path> <adapter_toml_path> <output_dir>",
            args.first().map_or("adapt_run", String::as_str)
        );
        return ExitCode::FAILURE;
    }

    let csv_path = PathBuf::from(&args[1]);
    let cfg_path = PathBuf::from(&args[2]);
    let out_dir = PathBuf::from(&args[3]);

    let config = match AdapterConfig::from_path(&cfg_path) {
        Ok(c) => c,
        Err(err) => {
            eprintln!(
                "Failed to load adapter config {}: {err}",
                cfg_path.display()
            );
            return ExitCode::FAILURE;
        }
    };

    match convert_csv(&csv_path, &config, &out_dir, DEFAULT_BATCH_SIZE) {
        Ok(summary) => {
            println!("Conversion complete -> {}", out_dir.display());
            println!("  dataset:         {}", summary.meta.dataset_name);
            println!("  raw_file_sha256: {}", summary.meta.raw_file_sha256);
            println!("  raw_data_rows:   {}", summary.meta.raw_data_rows);
            println!("  accepted_rows:   {}", summary.meta.accepted_rows);
            println!("  rejected_rows:   {}", summary.meta.rejected_rows);
            println!("  dropped_rows:    {}", summary.meta.dropped_rows);
            println!("  unique_banks:    {}", summary.meta.unique_banks);
            println!("  unique_accounts: {}", summary.meta.unique_accounts);
            if summary.rejections.total_rejected > 0 {
                println!("  rejection breakdown:");
                for (reason, stats) in &summary.rejections.by_reason {
                    println!(
                        "    {reason:?}: count={} sample_rows={:?}",
                        stats.count, stats.sample_rows
                    );
                }
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("Adapter conversion failed: {err}");
            ExitCode::FAILURE
        }
    }
}
