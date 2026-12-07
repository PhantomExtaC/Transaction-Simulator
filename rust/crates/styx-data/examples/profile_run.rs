//! Release runner example invoking `styx_data::profile::engine::run_full_profiler`.
//!
//! Usage:
//! `cargo run --release --manifest-path rust/Cargo.toml -p styx-data --example profile_run -- <processed_dir> <adapter.toml> <profile.toml> <out_dir> [raw_dir]`

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use styx_data::config::AdapterConfig;
use styx_data::profile::config::ProfileConfig;
use styx_data::profile::engine::run_full_profiler;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.len() != 5 && args.len() != 6 {
        eprintln!(
            "Usage: {} <processed_dir> <adapter_toml> <profile_toml> <out_dir> [raw_dir]",
            args.first().map_or("profile_run", String::as_str)
        );
        return ExitCode::FAILURE;
    }

    let processed_dir = PathBuf::from(&args[1]);
    let adapter_path = PathBuf::from(&args[2]);
    let profile_path = PathBuf::from(&args[3]);
    let out_dir = PathBuf::from(&args[4]);
    let raw_dir = args.get(5).map(PathBuf::from);

    let adapter_cfg = match AdapterConfig::from_path(&adapter_path) {
        Ok(c) => c,
        Err(err) => {
            eprintln!(
                "Failed to load adapter config {}: {err}",
                adapter_path.display()
            );
            return ExitCode::FAILURE;
        }
    };
    let profile_cfg = match ProfileConfig::from_path(&profile_path) {
        Ok(c) => c,
        Err(err) => {
            eprintln!(
                "Failed to load profile config {}: {err}",
                profile_path.display()
            );
            return ExitCode::FAILURE;
        }
    };

    match run_full_profiler(
        &processed_dir,
        raw_dir.as_deref(),
        &adapter_cfg,
        &profile_cfg,
        &out_dir,
    ) {
        Ok(artifacts) => {
            let n = &artifacts.normal;
            let l = &artifacts.laundering;
            println!("Full profiling complete -> {}", out_dir.display());
            println!("  dataset:             {}", n.header.dataset_name);
            println!("  normal_rows:         {}", n.header.normal_row_count);
            println!(
                "  laundering_rows:     {} ({:.4}%)",
                l.header.laundering_row_count,
                l.prevalence_rate * 100.0
            );
            println!(
                "  active_accounts:     {} (multi-bank: {})",
                n.account.active_account_count, n.account.multi_bank_account_count
            );
            println!(
                "  activity_classes:    {} (cutpoints: {:?})",
                n.account.num_activity_classes, n.account.activity_class_cutpoints
            );
            println!(
                "  unique_pairs:        {} (repeated rate: {:.4})",
                n.relational.unique_directed_pairs, n.relational.repeated_counterparty_rate
            );
            println!("  self_loop_rate:      {:.4}", n.relational.self_loop_rate);
            println!("  edge_reciprocity:    {:?}", n.relational.edge_reciprocity);
            println!(
                "  wcc_count:           {} (giant: {} = {:.4})",
                n.relational.wcc_count,
                n.relational.giant_component_size,
                n.relational.giant_component_fraction
            );
            println!("  profile_hash:        {}", n.header.profile_content_hash);
            println!("  sidecars ({}):", n.header.sidecar_hashes.len());
            for (name, hash) in &n.header.sidecar_hashes {
                println!("    {name:32} {hash}");
            }
            if let Some(ca) = &n.companion_accounts {
                println!(
                    "  companion_accounts:  registered={}, dormant_est={}, entity_types={}",
                    ca.total_registered_accounts,
                    ca.dormant_account_estimate,
                    ca.entity_type_distribution.distinct_count
                );
            }
            if let Some(pat) = &l.patterns {
                println!(
                    "  patterns_file:       attempts={}, rows={}, diff_vs_labels={}, typologies={}",
                    pat.total_attempts,
                    pat.total_pattern_tx_rows,
                    pat.laundering_row_diff,
                    pat.by_typology.len()
                );
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("Profiling failed: {err}");
            ExitCode::FAILURE
        }
    }
}
