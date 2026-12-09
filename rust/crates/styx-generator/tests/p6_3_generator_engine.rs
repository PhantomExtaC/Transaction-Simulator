//! P6.3 integration & acceptance tests for [`NormalTransactionGenerator`]:
//! - Determinism across 1, 2, and 4 threads (transaction hash + registry fingerprint).
//! - Stage A index-range purity (`D12`).
//! - Strict `(timestamp, transaction_id)` ordering and zero `INV-T*` violations.
//! - 1,000,000-transaction acceptance run with measured throughput baseline.
#![allow(clippy::unwrap_used)]
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use sha2::{Digest, Sha256};
use styx_data::config::AdapterConfig;
use styx_data::engine::convert_csv;
use styx_data::profile::config::ProfileConfig;
use styx_data::profile::engine::run_full_profiler;
use styx_generator::engine::{
    GeneratorConfig, GeneratorSeeds, NormalTransactionGenerator, finalize_transaction_hasher,
    update_transaction_hasher,
};
use styx_generator::loader::ProfileBundle;
use tempfile::TempDir;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn write_fixture_csv(path: &Path) -> std::io::Result<()> {
    let mut body = String::from(
        "Timestamp,From Bank,Account,To Bank,Account,Amount Received,Receiving Currency,Amount Paid,Payment Currency,Payment Format,Is Laundering\n",
    );

    for i in 0..60_u64 {
        let hour = (i % 12) * 2;
        let cents = 13 + (i % 79);
        let dollars = 10 + i * 25;
        let src_acc = format!("A{}", (i % 15) + 1);
        let dst_acc = format!("A{}", ((i + 3) % 15) + 1);
        let src_bank = if i % 3 == 0 { "B1" } else { "B2" };
        let dst_bank = if i % 4 == 0 { "B1" } else { "B3" };
        body.push_str(&format!(
            "2022/09/01 {hour:02}:15,{src_bank},{src_acc},{dst_bank},{dst_acc},{dollars}.{cents:02},US Dollar,{dollars}.{cents:02},US Dollar,ACH,0\n"
        ));
    }

    for i in 0..35_u64 {
        let paid = 100 + i * 5;
        let recv = (paid as f64) * 1.10;
        body.push_str(&format!(
            "2022/09/01 14:00,B2,A4,B3,A5,{recv:.2},US Dollar,{paid}.00,Euro,Wire,0\n"
        ));
    }

    for i in 0..20_u64 {
        let acc = format!("A{}", (i % 10) + 1);
        body.push_str(&format!(
            "2022/09/01 18:45,B1,{acc},B1,{acc},250.37,US Dollar,250.37,US Dollar,Reinvestment,0\n"
        ));
    }

    fs::write(path, &body)
}

fn build_fixture_bundle(tmp: &TempDir) -> (ProfileBundle, AdapterConfig) {
    let root = repo_root();
    let adapter_cfg =
        AdapterConfig::from_path(&root.join("configs/adapters/ibm_aml_hi_small.toml")).unwrap();
    let profile_cfg = ProfileConfig::from_path(&root.join("configs/profile.toml")).unwrap();

    let raw_csv = tmp.path().join("p6_3_fixture.csv");
    let processed_dir = tmp.path().join("processed");
    let profile_dir = tmp.path().join("profile");

    write_fixture_csv(&raw_csv).unwrap();
    convert_csv(&raw_csv, &adapter_cfg, &processed_dir, 64).unwrap();
    run_full_profiler(
        &processed_dir,
        None,
        &adapter_cfg,
        &profile_cfg,
        &profile_dir,
    )
    .unwrap();

    let bundle = ProfileBundle::load_from_dir(&profile_dir).unwrap();
    (bundle, adapter_cfg)
}

fn run_and_hash(
    bundle: &ProfileBundle,
    adapter_cfg: &AdapterConfig,
    seeds: GeneratorSeeds,
    config: GeneratorConfig,
) -> (String, String, u64) {
    let currencies = adapter_cfg.currency_table().unwrap();
    let formats = adapter_cfg.payment_format_table().unwrap();
    let mut generator =
        NormalTransactionGenerator::new(bundle, currencies, formats, seeds, config).unwrap();

    let mut hasher = Sha256::new();
    let mut total = 0_u64;
    let mut prev_ts = i64::MIN;
    let mut prev_id = 0_u64;

    for batch_res in &mut generator {
        let batch = batch_res.unwrap();
        for tx in &batch.transactions {
            assert!(
                tx.timestamp.epoch_secs >= prev_ts,
                "INV-S3 violated: {} < {}",
                tx.timestamp.epoch_secs,
                prev_ts
            );
            assert!(
                tx.transaction_id.get() > prev_id,
                "INV-S2 violated: {} <= {}",
                tx.transaction_id.get(),
                prev_id
            );
            prev_ts = tx.timestamp.epoch_secs;
            prev_id = tx.transaction_id.get();
        }
        total += batch.transactions.len() as u64;
        update_transaction_hasher(&mut hasher, &batch.transactions);
    }

    let tx_hash = finalize_transaction_hasher(hasher);
    let reg_fp = generator.into_registry().fingerprint();
    (tx_hash, reg_fp, total)
}

#[test]
fn p6_3_determinism_across_1_2_and_4_threads_and_stage_a_range_purity() {
    let tmp = TempDir::new().unwrap();
    let (bundle, adapter_cfg) = build_fixture_bundle(&tmp);

    let seeds = GeneratorSeeds {
        population_seed: 0x5759_5803,
        behaviour_seed: 0x5759_5804,
    };

    let base_cfg = GeneratorConfig {
        target_tx_count: 20_000,
        batch_size: 4_000,
        num_threads: 1,
        ..GeneratorConfig::default()
    };

    let (hash_1t_a, fp_1t_a, count_1t) =
        run_and_hash(&bundle, &adapter_cfg, seeds, base_cfg.clone());
    let (hash_1t_b, fp_1t_b, _) = run_and_hash(&bundle, &adapter_cfg, seeds, base_cfg.clone());
    let (hash_2t, fp_2t, _) = run_and_hash(
        &bundle,
        &adapter_cfg,
        seeds,
        GeneratorConfig {
            num_threads: 2,
            ..base_cfg.clone()
        },
    );
    let (hash_4t, fp_4t, _) = run_and_hash(
        &bundle,
        &adapter_cfg,
        seeds,
        GeneratorConfig {
            num_threads: 4,
            ..base_cfg.clone()
        },
    );

    assert_eq!(count_1t, 20_000);
    assert_eq!(hash_1t_a, hash_1t_b);
    assert_eq!(hash_1t_a, hash_2t);
    assert_eq!(hash_1t_a, hash_4t);
    assert_eq!(fp_1t_a, fp_1t_b);
    assert_eq!(fp_1t_a, fp_2t);
    assert_eq!(fp_1t_a, fp_4t);

    // Stage A range purity: [0..1000) == [0..373) ++ [373..1000)
    let currencies = adapter_cfg.currency_table().unwrap();
    let formats = adapter_cfg.payment_format_table().unwrap();
    let generator =
        NormalTransactionGenerator::new(&bundle, currencies, formats, seeds, base_cfg).unwrap();
    let full = generator.synthesize_pre_batch(0, 1_000);
    let mut split = generator.synthesize_pre_batch(0, 373);
    split.extend(generator.synthesize_pre_batch(373, 1_000));
    assert_eq!(full, split);
}

#[test]
fn p6_3_one_million_transactions_acceptance_and_throughput_baseline() {
    let tmp = TempDir::new().unwrap();
    let (bundle, adapter_cfg) = build_fixture_bundle(&tmp);

    let seeds = GeneratorSeeds {
        population_seed: 0x5759_5803,
        behaviour_seed: 0x5759_5804,
    };
    let cfg = GeneratorConfig {
        target_tx_count: 1_000_000,
        batch_size: 25_000,
        num_threads: 4,
        ..GeneratorConfig::default()
    };

    let t0 = Instant::now();
    let (hash_1m, _fp, count) = run_and_hash(&bundle, &adapter_cfg, seeds, cfg);
    let elapsed = t0.elapsed().as_secs_f64().max(1e-6);
    let tx_per_sec = (count as f64) / elapsed;

    assert_eq!(count, 1_000_000);
    assert_eq!(hash_1m.len(), 64);
    eprintln!(
        "[P6.3 baseline] generated {count} normal txs in {elapsed:.2}s ({tx_per_sec:.0} tx/s, sha256={})",
        &hash_1m[..16]
    );
}
