//! P7.1 acceptance tests: separate model-ready & ground-truth Parquet/CSV export,
//! D05 schema isolation, manifest verification, and 1-byte tamper detection.
#![allow(clippy::unwrap_used, clippy::panic)]
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use parquet::file::reader::{FileReader, SerializedFileReader};
use styx_data::config::AdapterConfig;
use styx_data::engine::convert_csv;
use styx_data::profile::config::ProfileConfig;
use styx_data::profile::engine::run_full_profiler;
use styx_generator::engine::{GeneratorConfig, GeneratorSeeds, NormalTransactionGenerator};
use styx_generator::export::manifest::{MANIFEST_FILENAME, VerifyError, verify_export_dir};
use styx_generator::export::{ExportOptions, export_simulation};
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
        let src_acc = format!("A{}", (i % 15) + 1);
        let dst_acc = format!("A{}", ((i + 3) % 15) + 1);
        body.push_str(&format!(
            "2022/09/01 {hour:02}:15,B1,{src_acc},B2,{dst_acc},125.50,US Dollar,125.50,US Dollar,ACH,0\n"
        ));
    }
    fs::write(path, &body)
}

fn flip_one_byte(path: &Path, offset: u64) -> std::io::Result<()> {
    let mut f = OpenOptions::new().read(true).write(true).open(path)?;
    f.seek(SeekFrom::Start(offset))?;
    let mut b = [0_u8; 1];
    f.read_exact(&mut b)?;
    b[0] ^= 0x01;
    f.seek(SeekFrom::Start(offset))?;
    f.write_all(&b)?;
    f.flush()
}

#[test]
fn p7_1_export_verifies_cleanly_enforces_d05_and_catches_one_byte_tamper() {
    let root = repo_root();
    let adapter_cfg =
        AdapterConfig::from_path(&root.join("configs/adapters/ibm_aml_hi_small.toml")).unwrap();
    let profile_cfg = ProfileConfig::from_path(&root.join("configs/profile.toml")).unwrap();

    let tmp = TempDir::new().unwrap();
    let raw_csv = tmp.path().join("p7_1_fixture.csv");
    let processed_dir = tmp.path().join("processed");
    let profile_dir = tmp.path().join("profile");
    let export_dir = tmp.path().join("export");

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
    let currencies = adapter_cfg.currency_table().unwrap();
    let formats = adapter_cfg.payment_format_table().unwrap();

    let seeds = GeneratorSeeds {
        population_seed: 0x5759_5807,
        behaviour_seed: 0x5759_5808,
    };
    let config = GeneratorConfig {
        target_tx_count: 1_500,
        batch_size: 500,
        num_threads: 2,
        ..GeneratorConfig::default()
    };

    let generator =
        NormalTransactionGenerator::new(&bundle, currencies, formats, seeds, config.clone())
            .unwrap();
    let opts = ExportOptions {
        export_csv: true,
        adapter_hash: "adapter_test_hash".to_string(),
        profile_hash: "profile_test_hash".to_string(),
        seeds,
        config,
    };

    let manifest = export_simulation(generator, &export_dir, &opts).unwrap();
    assert_eq!(manifest.kb_version, "none");
    assert_eq!(manifest.row_counts.transactions, 1_500);
    assert_eq!(manifest.row_counts.truth, 1_500);
    assert_eq!(manifest.row_counts.edges, 1_500);
    assert_eq!(manifest.files.len(), 6); // 3 parquet + 3 csv

    // 1. D05 check: model-ready transactions.parquet contains zero truth/label columns
    let tx_file = fs::File::open(export_dir.join("transactions.parquet")).unwrap();
    let tx_reader = SerializedFileReader::new(tx_file).unwrap();
    let col_names: Vec<&str> = tx_reader
        .metadata()
        .file_metadata()
        .schema_descr()
        .columns()
        .iter()
        .map(|c| c.name())
        .collect();
    for forbidden in ["is_laundering", "scenario_id", "typology", "role"] {
        assert!(
            !col_names.contains(&forbidden),
            "D05 violated: model-ready transactions.parquet contains `{forbidden}`"
        );
    }

    // 2. Clean verification passes
    let report = verify_export_dir(&export_dir).unwrap();
    assert_eq!(report.verified_files, 6);
    assert_eq!(report.transaction_rows, 1_500);

    // 3. Acceptance: flip 1 byte in transactions.parquet -> precise Sha256Mismatch
    let tx_path = export_dir.join("transactions.parquet");
    flip_one_byte(&tx_path, 16).unwrap();
    let err = verify_export_dir(&export_dir).unwrap_err();
    match err {
        VerifyError::Sha256Mismatch { file, .. } => assert_eq!(file, "transactions.parquet"),
        other => panic!("expected Sha256Mismatch for transactions.parquet, got {other:?}"),
    }
    // Restore the flipped byte
    flip_one_byte(&tx_path, 16).unwrap();
    assert!(verify_export_dir(&export_dir).is_ok());

    // 4. Tamper with 1 byte in truth.parquet -> precise Sha256Mismatch
    let truth_path = export_dir.join("truth.parquet");
    flip_one_byte(&truth_path, 16).unwrap();
    let err = verify_export_dir(&export_dir).unwrap_err();
    match err {
        VerifyError::Sha256Mismatch { file, .. } => assert_eq!(file, "truth.parquet"),
        other => panic!("expected Sha256Mismatch for truth.parquet, got {other:?}"),
    }
    flip_one_byte(&truth_path, 16).unwrap();

    // 5. Tamper with dataset_sha256 in simulation_manifest.json -> DatasetHashMismatch
    let manifest_path = export_dir.join(MANIFEST_FILENAME);
    let raw = fs::read_to_string(&manifest_path).unwrap();
    let tampered = raw.replace(&manifest.dataset_sha256, &"0".repeat(64));
    fs::write(&manifest_path, tampered).unwrap();
    let err = verify_export_dir(&export_dir).unwrap_err();
    assert!(matches!(err, VerifyError::DatasetHashMismatch { .. }));
}
