//! Bounded-memory streaming CSV-to-Parquet ingestion engine (`D05`, `D06`, `D12`, `D14`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::path::Path;
use std::sync::Arc;

use arrow_array::{
    ArrayRef, BooleanArray, Int64Array, RecordBatch, StringArray, UInt32Array, UInt64Array,
};
use arrow_schema::{DataType, Field, Schema};
use jiff::civil::DateTime;
use jiff::tz::Offset;
use parquet::arrow::ArrowWriter;
use parquet::basic::Compression;
use parquet::file::properties::WriterProperties;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use styx_core::build_info::BuildInfo;
use styx_core::format::{PaymentFormat, PaymentFormatTable};
use styx_core::ids::{AccountId, BankId, TransactionId};
use styx_core::money::{CurrencyCode, CurrencyTable, Money};
use styx_core::time::{SimTimestamp, TimeResolution};
use styx_core::transaction::Transaction;
use styx_core::validation::{InMemoryRegistryView, validate_transaction};

use crate::config::{AdapterConfig, MissingPolicy, TargetField};
use crate::decimal::{RejectionReason, parse_decimal_to_minor_units};
use crate::error::{AdapterError, SchemaIssue};

/// Default Arrow/Parquet streaming batch size (keeps peak memory bounded on 5M+ rows).
pub const DEFAULT_BATCH_SIZE: usize = 65_536;

const MAX_SAMPLE_ROWS_PER_REASON: usize = 5;

/// Per-reason rejection statistics written to `rejection_report.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasonStats {
    /// Total rejected rows for this reason.
    pub count: u64,
    /// Up to 5 sample 1-based data row numbers where this failure occurred.
    pub sample_rows: Vec<u64>,
}

/// Complete row-level rejection summary (`rejection_report.json`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RejectionReport {
    /// Sum of counts across all rejection reasons.
    pub total_rejected: u64,
    /// Deterministic map from rejection reason to count and sample row indices.
    pub by_reason: BTreeMap<RejectionReason, ReasonStats>,
}

impl RejectionReport {
    fn record(&mut self, reason: RejectionReason, row_num: u64) {
        self.total_rejected += 1;
        let entry = self.by_reason.entry(reason).or_default();
        entry.count += 1;
        if entry.sample_rows.len() < MAX_SAMPLE_ROWS_PER_REASON {
            entry.sample_rows.push(row_num);
        }
    }
}

/// Provenance and fingerprint metadata written to `dataset_meta.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatasetMeta {
    /// Dataset identifier from adapter config.
    pub dataset_name: String,
    /// Lowercase hex SHA-256 digest of the raw input CSV file.
    pub raw_file_sha256: String,
    /// Lowercase hex SHA-256 digest of the canonicalized adapter TOML config.
    pub config_canonical_hash: String,
    /// Ordered raw CSV header names.
    pub raw_headers: Vec<String>,
    /// Total data rows read (excluding header).
    pub raw_data_rows: u64,
    /// Total rows accepted and written to `transactions.parquet` & `labels.parquet`.
    pub accepted_rows: u64,
    /// Total rows rejected (`accepted_rows + rejected_rows == raw_data_rows` when `dropped_rows == 0`).
    pub rejected_rows: u64,
    /// Rows intentionally dropped via `missing_policy = "drop_row"`.
    pub dropped_rows: u64,
    /// Active dataset timestamp resolution (`"Minute"` or `"Second"`).
    pub time_resolution: String,
    /// Count of distinct synthetic banks interned.
    pub unique_banks: u64,
    /// Count of distinct synthetic accounts interned.
    pub unique_accounts: u64,
    /// SemVer of the `styx` workspace that produced this artifact.
    pub generator_version: String,
    /// Git commit embedded at compile time.
    pub git_commit: String,
}

/// Combined summary returned by [`convert_csv`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversionSummary {
    /// Dataset fingerprint and row reconciliation metadata.
    pub meta: DatasetMeta,
    /// Detailed per-reason rejection breakdown.
    pub rejections: RejectionReport,
}

struct HashingReader<R> {
    inner: R,
    hasher: Sha256,
}

impl<R: Read> HashingReader<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            hasher: Sha256::new(),
        }
    }

    fn finalize_hex(self) -> String {
        let digest = self.hasher.finalize();
        format!("{digest:x}")
    }
}

impl<R: Read> Read for HashingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n > 0 {
            self.hasher.update(&buf[..n]);
        }
        Ok(n)
    }
}

struct IdInterner {
    banks: BTreeMap<String, BankId>,
    accounts: BTreeMap<String, AccountId>,
    next_bank: u32,
    next_account: u64,
}

impl IdInterner {
    fn new() -> Self {
        Self {
            banks: BTreeMap::new(),
            accounts: BTreeMap::new(),
            next_bank: 1,
            next_account: 1,
        }
    }

    fn intern_bank(&mut self, raw: &str) -> Result<BankId, RejectionReason> {
        if let Some(&id) = self.banks.get(raw) {
            return Ok(id);
        }
        let id = BankId::new(self.next_bank).map_err(|_| RejectionReason::OverflowAmount)?;
        self.next_bank = self
            .next_bank
            .checked_add(1)
            .ok_or(RejectionReason::OverflowAmount)?;
        self.banks.insert(raw.to_string(), id);
        Ok(id)
    }

    fn intern_account(&mut self, raw: &str) -> Result<AccountId, RejectionReason> {
        if let Some(&id) = self.accounts.get(raw) {
            return Ok(id);
        }
        let id = AccountId::new(self.next_account).map_err(|_| RejectionReason::OverflowAmount)?;
        self.next_account = self
            .next_account
            .checked_add(1)
            .ok_or(RejectionReason::OverflowAmount)?;
        self.accounts.insert(raw.to_string(), id);
        Ok(id)
    }
}

struct BatchBuffers {
    tx_ids: Vec<u64>,
    source_rows: Vec<u64>,
    timestamps: Vec<i64>,
    source_banks: Vec<u32>,
    source_accounts: Vec<u64>,
    dest_banks: Vec<u32>,
    dest_accounts: Vec<u64>,
    amount_sent_minor: Vec<i64>,
    currency_sent: Vec<String>,
    amount_recv_minor: Vec<i64>,
    currency_recv: Vec<String>,
    payment_formats: Vec<String>,
    labels: Vec<bool>,
}

impl BatchBuffers {
    fn with_capacity(cap: usize) -> Self {
        Self {
            tx_ids: Vec::with_capacity(cap),
            source_rows: Vec::with_capacity(cap),
            timestamps: Vec::with_capacity(cap),
            source_banks: Vec::with_capacity(cap),
            source_accounts: Vec::with_capacity(cap),
            dest_banks: Vec::with_capacity(cap),
            dest_accounts: Vec::with_capacity(cap),
            amount_sent_minor: Vec::with_capacity(cap),
            currency_sent: Vec::with_capacity(cap),
            amount_recv_minor: Vec::with_capacity(cap),
            currency_recv: Vec::with_capacity(cap),
            payment_formats: Vec::with_capacity(cap),
            labels: Vec::with_capacity(cap),
        }
    }

    fn len(&self) -> usize {
        self.tx_ids.len()
    }

    fn is_empty(&self) -> bool {
        self.tx_ids.is_empty()
    }

    fn push(&mut self, tx: &Transaction, source_row_index: u64, is_fraud: bool) {
        self.tx_ids.push(tx.transaction_id.get());
        self.source_rows.push(source_row_index);
        self.timestamps.push(tx.timestamp.epoch_secs);
        self.source_banks.push(tx.source_bank.get());
        self.source_accounts.push(tx.source_account.get());
        self.dest_banks.push(tx.destination_bank.get());
        self.dest_accounts.push(tx.destination_account.get());
        self.amount_sent_minor.push(tx.amount_sent.minor_units);
        self.currency_sent
            .push(tx.amount_sent.currency.as_str().to_string());
        self.amount_recv_minor.push(tx.amount_received.minor_units);
        self.currency_recv
            .push(tx.amount_received.currency.as_str().to_string());
        self.payment_formats
            .push(tx.payment_format.as_str().to_string());
        self.labels.push(is_fraud);
    }

    fn clear(&mut self) {
        self.tx_ids.clear();
        self.source_rows.clear();
        self.timestamps.clear();
        self.source_banks.clear();
        self.source_accounts.clear();
        self.dest_banks.clear();
        self.dest_accounts.clear();
        self.amount_sent_minor.clear();
        self.currency_sent.clear();
        self.amount_recv_minor.clear();
        self.currency_recv.clear();
        self.payment_formats.clear();
        self.labels.clear();
    }
}

/// Arrow schema for model-visible `transactions.parquet` (contains zero label fields, per `D05`).
#[must_use]
pub fn transactions_arrow_schema() -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new("transaction_id", DataType::UInt64, false),
        Field::new("source_row_index", DataType::UInt64, false),
        Field::new("timestamp_epoch_secs", DataType::Int64, false),
        Field::new("source_bank", DataType::UInt32, false),
        Field::new("source_account", DataType::UInt64, false),
        Field::new("destination_bank", DataType::UInt32, false),
        Field::new("destination_account", DataType::UInt64, false),
        Field::new("amount_sent_minor", DataType::Int64, false),
        Field::new("currency_sent", DataType::Utf8, false),
        Field::new("amount_received_minor", DataType::Int64, false),
        Field::new("currency_received", DataType::Utf8, false),
        Field::new("payment_format", DataType::Utf8, false),
    ]))
}

/// Arrow schema for separate `labels.parquet` ground-truth file (`D05`).
#[must_use]
pub fn labels_arrow_schema() -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new("source_row_index", DataType::UInt64, false),
        Field::new("transaction_id", DataType::UInt64, false),
        Field::new("is_fraud", DataType::Boolean, false),
    ]))
}

/// Streams `csv_path` through `config` and writes `transactions.parquet`, `labels.parquet`,
/// `dataset_meta.json`, and `rejection_report.json` into `out_dir`.
pub fn convert_csv(
    csv_path: &Path,
    config: &AdapterConfig,
    out_dir: &Path,
    batch_size: usize,
) -> Result<ConversionSummary, AdapterError> {
    config.validate()?;
    if batch_size == 0 {
        return Err(AdapterError::SchemaValidation(vec![SchemaIssue::new(
            "ZERO_BATCH_SIZE",
            "batch_size must be >= 1",
        )]));
    }

    let currency_table = config.currency_table()?;
    let format_table = config.payment_format_table()?;
    let resolution: TimeResolution = config.dataset.time_resolution.into();
    let config_canonical_hash = config.canonical_hash()?;

    fs::create_dir_all(out_dir)?;

    let delimiter_byte = config.dataset.delimiter.as_bytes()[0];
    let file = File::open(csv_path)?;
    let hashing_reader = HashingReader::new(file);
    let mut csv_reader = csv::ReaderBuilder::new()
        .delimiter(delimiter_byte)
        .has_headers(config.dataset.has_header)
        .flexible(true)
        .from_reader(BufReader::new(hashing_reader));

    let raw_headers: Vec<String> = if config.dataset.has_header {
        csv_reader
            .headers()?
            .iter()
            .map(|h| h.trim().to_string())
            .collect()
    } else {
        Vec::new()
    };

    if config.dataset.has_header {
        config.validate_headers(&raw_headers)?;
    }

    let expected_cols = raw_headers.len();
    let mut col_lookup: BTreeMap<TargetField, (usize, MissingPolicy, Option<&str>)> =
        BTreeMap::new();
    for col in &config.columns {
        col_lookup.insert(
            col.target_field,
            (
                col.source_index,
                col.missing_policy,
                col.default_value.as_deref(),
            ),
        );
    }

    let tx_schema = transactions_arrow_schema();
    let lbl_schema = labels_arrow_schema();
    let writer_props = WriterProperties::builder()
        .set_compression(Compression::SNAPPY)
        .build();

    let tx_file = File::create(out_dir.join("transactions.parquet"))?;
    let lbl_file = File::create(out_dir.join("labels.parquet"))?;
    let mut tx_writer =
        ArrowWriter::try_new(tx_file, Arc::clone(&tx_schema), Some(writer_props.clone()))?;
    let mut lbl_writer =
        ArrowWriter::try_new(lbl_file, Arc::clone(&lbl_schema), Some(writer_props))?;

    let mut buffers = BatchBuffers::with_capacity(batch_size);
    let mut interner = IdInterner::new();
    let mut rejections = RejectionReport::default();

    let mut raw_data_rows = 0_u64;
    let mut accepted_rows = 0_u64;
    let mut dropped_rows = 0_u64;
    let mut next_tx_id = 1_u64;

    let mut record = csv::StringRecord::new();
    while csv_reader.read_record(&mut record)? {
        raw_data_rows += 1;
        let source_row_index = raw_data_rows;

        if expected_cols > 0 && record.len() != expected_cols {
            rejections.record(RejectionReason::ColumnCountMismatch, source_row_index);
            continue;
        }

        match parse_row(
            &record,
            &col_lookup,
            config,
            &currency_table,
            &format_table,
            resolution,
            &mut interner,
            next_tx_id,
        ) {
            Ok(RowOutcome::Accepted { tx, is_fraud }) => {
                next_tx_id += 1;
                accepted_rows += 1;
                buffers.push(&tx, source_row_index, is_fraud);
                if buffers.len() >= batch_size {
                    flush_batches(
                        &mut buffers,
                        &tx_schema,
                        &lbl_schema,
                        &mut tx_writer,
                        &mut lbl_writer,
                    )?;
                }
            }
            Ok(RowOutcome::DropRow) => {
                dropped_rows += 1;
            }
            Err(reason) => {
                rejections.record(reason, source_row_index);
            }
        }
    }

    if !buffers.is_empty() {
        flush_batches(
            &mut buffers,
            &tx_schema,
            &lbl_schema,
            &mut tx_writer,
            &mut lbl_writer,
        )?;
    }
    tx_writer.close()?;
    lbl_writer.close()?;

    // Drain any trailing bytes so SHA-256 covers the entire raw file.
    let mut inner_reader = csv_reader.into_inner();
    let _ = std::io::copy(&mut inner_reader, &mut std::io::sink())?;
    let raw_file_sha256 = inner_reader.into_inner().finalize_hex();

    let build = BuildInfo::current();
    let meta = DatasetMeta {
        dataset_name: config.dataset.name.clone(),
        raw_file_sha256,
        config_canonical_hash,
        raw_headers,
        raw_data_rows,
        accepted_rows,
        rejected_rows: rejections.total_rejected,
        dropped_rows,
        time_resolution: format!("{resolution:?}"),
        unique_banks: u64::try_from(interner.banks.len()).unwrap_or(u64::MAX),
        unique_accounts: u64::try_from(interner.accounts.len()).unwrap_or(u64::MAX),
        generator_version: build.generator_version().to_string(),
        git_commit: build.git_commit().to_string(),
    };

    fs::write(
        out_dir.join("dataset_meta.json"),
        serde_json::to_string_pretty(&meta)?,
    )?;
    fs::write(
        out_dir.join("rejection_report.json"),
        serde_json::to_string_pretty(&rejections)?,
    )?;

    Ok(ConversionSummary { meta, rejections })
}

enum RowOutcome {
    Accepted { tx: Transaction, is_fraud: bool },
    DropRow,
}

#[allow(clippy::too_many_arguments)]
fn parse_row(
    record: &csv::StringRecord,
    col_lookup: &BTreeMap<TargetField, (usize, MissingPolicy, Option<&str>)>,
    config: &AdapterConfig,
    currency_table: &CurrencyTable,
    format_table: &PaymentFormatTable,
    resolution: TimeResolution,
    interner: &mut IdInterner,
    next_tx_id: u64,
) -> Result<RowOutcome, RejectionReason> {
    let extract = |field: TargetField| -> Result<Option<&str>, RejectionReason> {
        let &(idx, policy, default_val) = col_lookup
            .get(&field)
            .ok_or(RejectionReason::MissingRequiredField)?;
        let cell = record.get(idx).unwrap_or("").trim();
        if cell.is_empty() {
            match policy {
                MissingPolicy::Reject => Err(RejectionReason::MissingRequiredField),
                MissingPolicy::DropRow => Ok(None),
                MissingPolicy::Default => Ok(Some(
                    default_val.ok_or(RejectionReason::MissingRequiredField)?,
                )),
            }
        } else {
            Ok(Some(cell))
        }
    };

    let Some(ts_str) = extract(TargetField::Timestamp)? else {
        return Ok(RowOutcome::DropRow);
    };
    let Some(src_bank_str) = extract(TargetField::SourceBank)? else {
        return Ok(RowOutcome::DropRow);
    };
    let Some(src_acc_str) = extract(TargetField::SourceAccount)? else {
        return Ok(RowOutcome::DropRow);
    };
    let Some(dst_bank_str) = extract(TargetField::DestinationBank)? else {
        return Ok(RowOutcome::DropRow);
    };
    let Some(dst_acc_str) = extract(TargetField::DestinationAccount)? else {
        return Ok(RowOutcome::DropRow);
    };
    let Some(amt_sent_str) = extract(TargetField::AmountSent)? else {
        return Ok(RowOutcome::DropRow);
    };
    let Some(curr_sent_str) = extract(TargetField::CurrencySent)? else {
        return Ok(RowOutcome::DropRow);
    };
    let Some(amt_recv_str) = extract(TargetField::AmountReceived)? else {
        return Ok(RowOutcome::DropRow);
    };
    let Some(curr_recv_str) = extract(TargetField::CurrencyReceived)? else {
        return Ok(RowOutcome::DropRow);
    };
    let Some(fmt_str) = extract(TargetField::PaymentFormat)? else {
        return Ok(RowOutcome::DropRow);
    };

    // Label extraction
    let lbl_cell = record.get(config.label.source_index).unwrap_or("").trim();
    let is_fraud = if lbl_cell.is_empty() {
        match config.label.missing_policy {
            MissingPolicy::Reject => return Err(RejectionReason::MissingRequiredField),
            MissingPolicy::DropRow => return Ok(RowOutcome::DropRow),
            MissingPolicy::Default => return Err(RejectionReason::InvalidLabel),
        }
    } else if config.label.positive_values.iter().any(|v| v == lbl_cell) {
        true
    } else if config.label.negative_values.iter().any(|v| v == lbl_cell) {
        false
    } else {
        return Err(RejectionReason::InvalidLabel);
    };

    // Timestamp parse + range & resolution alignment
    // Timestamp parse + range & resolution alignment
    let civil_dt = DateTime::strptime(&config.dataset.timestamp_format, ts_str)
        .map_err(|_| RejectionReason::InvalidTimestamp)?;
    let epoch_secs = Offset::UTC
        .to_timestamp(civil_dt)
        .map_err(|_| RejectionReason::InvalidTimestamp)?
        .as_second();
    let timestamp =
        SimTimestamp::new(epoch_secs, resolution).map_err(|_| RejectionReason::InvalidTimestamp)?;

    // Currency lookup + exact decimal minor-unit conversion (zero f64)
    let sent_spec = config
        .currencies
        .get(curr_sent_str)
        .ok_or(RejectionReason::UnknownCurrency)?;
    let sent_code =
        CurrencyCode::new(&sent_spec.code).map_err(|_| RejectionReason::UnknownCurrency)?;
    let sent_minor = parse_decimal_to_minor_units(amt_sent_str, sent_spec.exponent)?;
    let amount_sent = Money::new_non_negative(sent_minor, sent_code)
        .map_err(|_| RejectionReason::NegativeAmount)?;

    let recv_spec = config
        .currencies
        .get(curr_recv_str)
        .ok_or(RejectionReason::UnknownCurrency)?;
    let recv_code =
        CurrencyCode::new(&recv_spec.code).map_err(|_| RejectionReason::UnknownCurrency)?;
    let recv_minor = parse_decimal_to_minor_units(amt_recv_str, recv_spec.exponent)?;
    let amount_received = Money::new_non_negative(recv_minor, recv_code)
        .map_err(|_| RejectionReason::NegativeAmount)?;

    // Payment format normalization
    let canonical_fmt_str = config
        .payment_formats
        .get(fmt_str)
        .ok_or(RejectionReason::UnknownPaymentFormat)?;
    let payment_format =
        PaymentFormat::new(canonical_fmt_str).map_err(|_| RejectionReason::UnknownPaymentFormat)?;

    // Synthetic ID interning (D14: raw IDs never leave ingestion)
    let source_bank = interner.intern_bank(src_bank_str)?;
    let destination_bank = interner.intern_bank(dst_bank_str)?;
    let source_account = interner.intern_account(src_acc_str)?;
    let destination_account = interner.intern_account(dst_acc_str)?;

    let transaction_id =
        TransactionId::new(next_tx_id).map_err(|_| RejectionReason::OverflowAmount)?;

    let tx = Transaction {
        transaction_id,
        timestamp,
        source_bank,
        source_account,
        destination_bank,
        destination_account,
        amount_sent,
        amount_received,
        payment_format,
        extensions: None,
    };

    // Final canonical invariant check (INV-T1..T8)
    let mut banks = BTreeSet::new();
    banks.insert(source_bank);
    banks.insert(destination_bank);
    let mut accounts = BTreeSet::new();
    accounts.insert(source_account);
    accounts.insert(destination_account);

    let reg_view = InMemoryRegistryView {
        banks,
        accounts,
        currencies: currency_table.clone(),
        formats: format_table.clone(),
        resolution,
        num_activity_classes: 1,
    };
    validate_transaction(&tx, &reg_view).map_err(|_| RejectionReason::InvariantViolation)?;

    Ok(RowOutcome::Accepted { tx, is_fraud })
}

fn flush_batches(
    buffers: &mut BatchBuffers,
    tx_schema: &Arc<Schema>,
    lbl_schema: &Arc<Schema>,
    tx_writer: &mut ArrowWriter<File>,
    lbl_writer: &mut ArrowWriter<File>,
) -> Result<(), AdapterError> {
    let tx_cols: Vec<ArrayRef> = vec![
        Arc::new(UInt64Array::from(std::mem::take(&mut buffers.tx_ids))),
        Arc::new(UInt64Array::from(buffers.source_rows.clone())),
        Arc::new(Int64Array::from(std::mem::take(&mut buffers.timestamps))),
        Arc::new(UInt32Array::from(std::mem::take(&mut buffers.source_banks))),
        Arc::new(UInt64Array::from(std::mem::take(
            &mut buffers.source_accounts,
        ))),
        Arc::new(UInt32Array::from(std::mem::take(&mut buffers.dest_banks))),
        Arc::new(UInt64Array::from(std::mem::take(
            &mut buffers.dest_accounts,
        ))),
        Arc::new(Int64Array::from(std::mem::take(
            &mut buffers.amount_sent_minor,
        ))),
        Arc::new(StringArray::from(std::mem::take(
            &mut buffers.currency_sent,
        ))),
        Arc::new(Int64Array::from(std::mem::take(
            &mut buffers.amount_recv_minor,
        ))),
        Arc::new(StringArray::from(std::mem::take(
            &mut buffers.currency_recv,
        ))),
        Arc::new(StringArray::from(std::mem::take(
            &mut buffers.payment_formats,
        ))),
    ];
    let tx_batch = RecordBatch::try_new(Arc::clone(tx_schema), tx_cols)?;
    tx_writer.write(&tx_batch)?;

    // Note: transaction_id in labels.parquet matches tx_ids (1..=accepted_rows)
    let accepted_tx_ids: Vec<u64> = tx_batch
        .column(0)
        .as_any()
        .downcast_ref::<UInt64Array>()
        .map(|arr| arr.values().to_vec())
        .unwrap_or_default();

    let lbl_cols: Vec<ArrayRef> = vec![
        Arc::new(UInt64Array::from(std::mem::take(&mut buffers.source_rows))),
        Arc::new(UInt64Array::from(accepted_tx_ids)),
        Arc::new(BooleanArray::from(std::mem::take(&mut buffers.labels))),
    ];
    let lbl_batch = RecordBatch::try_new(Arc::clone(lbl_schema), lbl_cols)?;
    lbl_writer.write(&lbl_batch)?;

    buffers.clear();
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use arrow_array::RecordBatchReader;
    use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
    use tempfile::TempDir;

    use super::*;
    use crate::inspect::inspect_csv;

    fn repo_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
    }

    #[test]
    fn inspect_detects_duplicate_account_headers() {
        let sample = repo_root().join("fixtures/tiny_ibm_sample.csv");
        let report = inspect_csv(&sample, 50).unwrap();
        assert_eq!(report.columns.len(), 11);
        assert_eq!(report.columns[2].name, "Account");
        assert!(report.columns[2].is_duplicate_name);
        assert_eq!(report.columns[4].name, "Account");
        assert!(report.columns[4].is_duplicate_name);
        assert!(report.to_toml_skeleton().contains("source_index = 4"));
    }

    #[test]
    fn canonical_config_hash_ignores_comments_and_whitespace() {
        let cfg_path = repo_root().join("configs/adapters/ibm_aml_hi_small.toml");
        let raw = fs::read_to_string(&cfg_path).unwrap();
        let cfg_a = AdapterConfig::from_toml_str(&raw).unwrap();
        let cfg_b = AdapterConfig::from_toml_str(&format!("# extra comment\n\n{raw}\n")).unwrap();
        assert_eq!(
            cfg_a.canonical_hash().unwrap(),
            cfg_b.canonical_hash().unwrap()
        );
    }

    #[test]
    fn end_to_end_fixture_conversion_writes_separate_parquets_and_reports_rejections() {
        let root = repo_root();
        let cfg =
            AdapterConfig::from_path(&root.join("configs/adapters/ibm_aml_hi_small.toml")).unwrap();
        let sample = root.join("fixtures/tiny_ibm_sample.csv");
        let out_dir = TempDir::new().unwrap();

        // Use small batch_size = 2 to exercise multi-batch Parquet flushing.
        let summary = convert_csv(&sample, &cfg, out_dir.path(), 2).unwrap();

        // 8 raw rows: 4 valid (including 1 self-transfer), 4 rejected.
        assert_eq!(summary.meta.raw_data_rows, 8);
        assert_eq!(summary.meta.accepted_rows, 4);
        assert_eq!(summary.meta.rejected_rows, 4);
        assert_eq!(
            summary.meta.accepted_rows + summary.rejections.total_rejected,
            summary.meta.raw_data_rows
        );
        assert_eq!(summary.meta.raw_file_sha256.len(), 64);

        // Verify exact rejection breakdown
        assert_eq!(
            summary.rejections.by_reason[&RejectionReason::UnknownCurrency].count,
            1
        );
        assert_eq!(
            summary.rejections.by_reason[&RejectionReason::InvalidTimestamp].count,
            1
        );
        assert_eq!(
            summary.rejections.by_reason[&RejectionReason::NegativeAmount].count,
            1
        );
        assert_eq!(
            summary.rejections.by_reason[&RejectionReason::DecimalPrecisionExceeded].count,
            1
        );

        // Read back transactions.parquet and confirm NO is_fraud column exists (D05).
        let tx_file = File::open(out_dir.path().join("transactions.parquet")).unwrap();
        let tx_reader = ParquetRecordBatchReaderBuilder::try_new(tx_file)
            .unwrap()
            .build()
            .unwrap();
        assert!(tx_reader.schema().field_with_name("is_fraud").is_err());

        let mut total_tx_rows = 0usize;
        let mut self_transfers = 0usize;
        for batch in tx_reader {
            let b = batch.unwrap();
            total_tx_rows += b.num_rows();
            let src_acc = b
                .column_by_name("source_account")
                .unwrap()
                .as_any()
                .downcast_ref::<UInt64Array>()
                .unwrap();
            let dst_acc = b
                .column_by_name("destination_account")
                .unwrap()
                .as_any()
                .downcast_ref::<UInt64Array>()
                .unwrap();
            for i in 0..b.num_rows() {
                if src_acc.value(i) == dst_acc.value(i) {
                    self_transfers += 1;
                }
            }
        }
        assert_eq!(total_tx_rows, 4);
        assert_eq!(self_transfers, 1);

        // Read back labels.parquet and confirm 1:1 alignment with accepted rows.
        let lbl_file = File::open(out_dir.path().join("labels.parquet")).unwrap();
        let lbl_reader = ParquetRecordBatchReaderBuilder::try_new(lbl_file)
            .unwrap()
            .build()
            .unwrap();
        let mut fraud_flags = Vec::new();
        for batch in lbl_reader {
            let b = batch.unwrap();
            let col = b
                .column_by_name("is_fraud")
                .unwrap()
                .as_any()
                .downcast_ref::<BooleanArray>()
                .unwrap();
            for i in 0..b.num_rows() {
                fraud_flags.push(col.value(i));
            }
        }
        assert_eq!(fraud_flags, vec![false, true, false, false]);
    }
}
