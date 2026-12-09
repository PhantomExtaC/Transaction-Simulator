//! P7.2 acceptance tests: clean export verification and deliberately corrupted fixtures
//! triggering exact `INV-T*`, `INV-A*`, `INV-S*`, and `INV-E*` invariant IDs.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arrow_array::{BooleanArray, Int64Array, RecordBatch, StringArray, UInt32Array, UInt64Array};
use arrow_schema::{DataType, Field, Schema};
use parquet::arrow::ArrowWriter;
use styx_data::config::AdapterConfig;
use styx_data::engine::convert_csv;
use styx_data::profile::config::ProfileConfig;
use styx_data::profile::engine::run_full_profiler;
use styx_generator::engine::{GeneratorConfig, GeneratorSeeds, NormalTransactionGenerator};
use styx_generator::export::{ExportOptions, export_simulation};
use styx_generator::loader::ProfileBundle;
use styx_validation::{CheckConfig, check_export_dir};
use tempfile::TempDir;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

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

#[derive(Clone)]
struct SyntheticTxRow {
    tx_id: u64,
    ts: i64,
    from_bank: u32,
    from_acc: u64,
    to_bank: u32,
    to_acc: u64,
    amt_recv: i64,
    curr_recv: &'static str,
    amt_sent: i64,
    curr_sent: &'static str,
    fmt: &'static str,
}

#[derive(Clone)]
struct SyntheticTruthRow {
    tx_id: u64,
    is_laundering: bool,
    scenario_id: Option<&'static str>,
    typology: Option<&'static str>,
    role: Option<&'static str>,
}

fn write_tx_parquet(path: &Path, rows: &[SyntheticTxRow], leak_truth_col: bool) -> TestResult {
    let mut fields = vec![
        Field::new("transaction_id", DataType::UInt64, false),
        Field::new("timestamp_epoch", DataType::Int64, false),
        Field::new("from_bank", DataType::UInt32, false),
        Field::new("from_account", DataType::UInt64, false),
        Field::new("to_bank", DataType::UInt32, false),
        Field::new("to_account", DataType::UInt64, false),
        Field::new("amount_received_minor", DataType::Int64, false),
        Field::new("currency_received", DataType::Utf8, false),
        Field::new("amount_sent_minor", DataType::Int64, false),
        Field::new("currency_sent", DataType::Utf8, false),
        Field::new("payment_format", DataType::Utf8, false),
    ];
    if leak_truth_col {
        fields.push(Field::new("is_laundering", DataType::Boolean, false));
    }
    let schema = Arc::new(Schema::new(fields));

    let mut cols: Vec<Arc<dyn arrow_array::Array>> = vec![
        Arc::new(UInt64Array::from_iter_values(rows.iter().map(|r| r.tx_id))),
        Arc::new(Int64Array::from_iter_values(rows.iter().map(|r| r.ts))),
        Arc::new(UInt32Array::from_iter_values(
            rows.iter().map(|r| r.from_bank),
        )),
        Arc::new(UInt64Array::from_iter_values(
            rows.iter().map(|r| r.from_acc),
        )),
        Arc::new(UInt32Array::from_iter_values(
            rows.iter().map(|r| r.to_bank),
        )),
        Arc::new(UInt64Array::from_iter_values(rows.iter().map(|r| r.to_acc))),
        Arc::new(Int64Array::from_iter_values(
            rows.iter().map(|r| r.amt_recv),
        )),
        Arc::new(StringArray::from_iter_values(
            rows.iter().map(|r| r.curr_recv),
        )),
        Arc::new(Int64Array::from_iter_values(
            rows.iter().map(|r| r.amt_sent),
        )),
        Arc::new(StringArray::from_iter_values(
            rows.iter().map(|r| r.curr_sent),
        )),
        Arc::new(StringArray::from_iter_values(rows.iter().map(|r| r.fmt))),
    ];
    if leak_truth_col {
        cols.push(Arc::new(BooleanArray::from(vec![false; rows.len()])));
    }

    let rb = RecordBatch::try_new(Arc::clone(&schema), cols)?;
    let file = File::create(path)?;
    let mut writer = ArrowWriter::try_new(file, schema, None)?;
    writer.write(&rb)?;
    writer.close()?;
    Ok(())
}

fn write_truth_parquet(path: &Path, rows: &[SyntheticTruthRow]) -> TestResult {
    let schema = Arc::new(Schema::new(vec![
        Field::new("transaction_id", DataType::UInt64, false),
        Field::new("is_laundering", DataType::Boolean, false),
        Field::new("scenario_id", DataType::Utf8, true),
        Field::new("typology", DataType::Utf8, true),
        Field::new("role", DataType::Utf8, true),
    ]));
    let rb = RecordBatch::try_new(
        Arc::clone(&schema),
        vec![
            Arc::new(UInt64Array::from_iter_values(rows.iter().map(|r| r.tx_id))),
            Arc::new(BooleanArray::from_iter(
                rows.iter().map(|r| Some(r.is_laundering)),
            )),
            Arc::new(StringArray::from_iter(rows.iter().map(|r| r.scenario_id))),
            Arc::new(StringArray::from_iter(rows.iter().map(|r| r.typology))),
            Arc::new(StringArray::from_iter(rows.iter().map(|r| r.role))),
        ],
    )?;
    let file = File::create(path)?;
    let mut writer = ArrowWriter::try_new(file, schema, None)?;
    writer.write(&rb)?;
    writer.close()?;
    Ok(())
}

fn base_valid_rows(n: usize) -> (Vec<SyntheticTxRow>, Vec<SyntheticTruthRow>) {
    let mut txs = Vec::with_capacity(n);
    let mut truth = Vec::with_capacity(n);
    for i in 0..n {
        let id = (i as u64) + 1;
        txs.push(SyntheticTxRow {
            tx_id: id,
            ts: 1_700_000_040 + (i as i64) * 60,
            from_bank: 10,
            from_acc: 1001,
            to_bank: 20,
            to_acc: 2002,
            amt_recv: 5_000,
            curr_recv: "USD",
            amt_sent: 5_000,
            curr_sent: "USD",
            fmt: "ACH",
        });
        truth.push(SyntheticTruthRow {
            tx_id: id,
            is_laundering: false,
            scenario_id: None,
            typology: None,
            role: None,
        });
    }
    (txs, truth)
}

#[test]
fn clean_exported_simulation_passes_with_zero_violations() {
    let root = repo_root();
    let adapter_cfg =
        AdapterConfig::from_path(&root.join("configs/adapters/ibm_aml_hi_small.toml")).unwrap();
    let profile_cfg = ProfileConfig::from_path(&root.join("configs/profile.toml")).unwrap();

    let tmp = TempDir::new().unwrap();
    let raw_csv = tmp.path().join("clean_fixture.csv");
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
        population_seed: 701,
        behaviour_seed: 702,
    };
    let cfg = GeneratorConfig {
        target_tx_count: 1_000,
        batch_size: 250,
        num_threads: 2,
        ..GeneratorConfig::default()
    };

    let generator =
        NormalTransactionGenerator::new(&bundle, currencies, formats, seeds, cfg.clone()).unwrap();
    let opts = ExportOptions {
        export_csv: true,
        adapter_hash: "h_adapter".to_string(),
        profile_hash: "h_profile".to_string(),
        seeds,
        config: cfg,
    };
    export_simulation(generator, &export_dir, &opts).unwrap();

    let report = check_export_dir(&export_dir, &CheckConfig::default()).unwrap();
    assert!(report.passed, "{}", report.format_text());
    assert_eq!(report.rows_checked, 1_000);
    assert_eq!(report.total_violations, 0);
}

#[test]
fn duplicate_ids_trigger_inv_s1_and_inv_s2_with_five_example_cap() {
    let tmp = TempDir::new().unwrap();
    let (mut txs, mut truth) = base_valid_rows(12);
    // Repeat transaction_id=1 seven times (rows 2..9)
    for idx in 2..9 {
        txs[idx].tx_id = 1;
        truth[idx].tx_id = 1;
    }

    write_tx_parquet(&tmp.path().join("transactions.parquet"), &txs, false).unwrap();
    write_truth_parquet(&tmp.path().join("truth.parquet"), &truth).unwrap();

    let report = check_export_dir(tmp.path(), &CheckConfig::default()).unwrap();
    assert!(!report.passed);
    let s1 = report.violations.get("INV-S1").unwrap();
    assert_eq!(s1.total_count, 7);
    assert_eq!(s1.examples.len(), 5);

    let s2 = report.violations.get("INV-S2").unwrap();
    assert_eq!(s2.total_count, 7);
    assert_eq!(s2.examples.len(), 5);
}

#[test]
fn corrupted_timestamps_amounts_currencies_and_formats_trigger_exact_invariants() {
    let tmp = TempDir::new().unwrap();
    let (mut txs, truth) = base_valid_rows(5);

    // Row 1: off-grid timestamp (not divisible by 60) -> INV-T2
    txs[1].ts += 17;
    // Row 2: timestamp regresses earlier than row 1 -> INV-S3 + INV-A8
    txs[2].ts = txs[0].ts - 60;
    // Row 3: negative amount + unregistered currency + unregistered format -> INV-T3, INV-T4, INV-T5
    txs[3].amt_sent = -100;
    txs[3].curr_sent = "ZZZ";
    txs[3].fmt = "CarrierPigeon";
    // Row 4: same-currency normal amount mismatch -> INV-E4
    txs[4].amt_sent = 5_000;
    txs[4].amt_recv = 4_999;

    write_tx_parquet(&tmp.path().join("transactions.parquet"), &txs, false).unwrap();
    write_truth_parquet(&tmp.path().join("truth.parquet"), &truth).unwrap();

    let report = check_export_dir(tmp.path(), &CheckConfig::default()).unwrap();
    assert!(!report.passed);
    for expected_id in [
        "INV-T2", "INV-S3", "INV-A8", "INV-T3", "INV-T4", "INV-T5", "INV-E4",
    ] {
        assert!(
            report.violations.contains_key(expected_id),
            "expected {expected_id} in {:?}",
            report.violations.keys().collect::<Vec<_>>()
        );
    }
}

#[test]
fn d05_truth_column_leak_key_mismatch_and_bad_references_trigger_exact_invariants() {
    let tmp = TempDir::new().unwrap();
    let (mut txs, mut truth) = base_valid_rows(4);

    // Row 1: zero bank & zero account -> INV-T6, INV-T7, INV-A1, INV-A2
    txs[1].from_bank = 0;
    txs[1].from_acc = 0;
    txs[2].from_bank = 99;
    // Row 3: truth key mismatch + non-null typology on normal row -> INV-E2, INV-S5
    truth[3].tx_id = 999_999;
    truth[3].typology = Some("fan-in");

    // Leak `is_laundering` column into model-ready transactions.parquet -> INV-E1
    write_tx_parquet(&tmp.path().join("transactions.parquet"), &txs, true).unwrap();
    write_truth_parquet(&tmp.path().join("truth.parquet"), &truth).unwrap();

    let report = check_export_dir(tmp.path(), &CheckConfig::default()).unwrap();
    assert!(!report.passed);
    for expected_id in [
        "INV-E1", "INV-E2", "INV-S4", "INV-S5", "INV-T6", "INV-T7", "INV-A1", "INV-A2",
    ] {
        assert!(
            report.violations.contains_key(expected_id),
            "expected {expected_id} in {:?}",
            report.violations.keys().collect::<Vec<_>>()
        );
    }
}
