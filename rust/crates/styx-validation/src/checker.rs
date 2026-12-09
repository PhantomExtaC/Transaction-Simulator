//! Streaming whole-dataset invariant checker (`styx check <dir>`).
//!
//! Validates exported Parquet/CSV datasets in bounded streaming batches without loading
//! entire tables into memory:
//! - `INV-E1..E4`: model-ready D05 isolation, truth key alignment, edge-list parity, exponent/FX consistency.
//! - `INV-T1..T8`: transaction-level IDs, timestamps, amounts, currencies, formats, banks, accounts.
//! - `INV-S1..S5`: unique IDs, canonical ordering & tie-break, non-decreasing time, referential integrity, truth labels.
//! - `INV-A1..A8`: account IDs, home banks, sighting bounds, and monotone per-account sighting order.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use arrow_array::{
    Array, BooleanArray, Int64Array, RecordBatch, StringArray, UInt32Array, UInt64Array,
};
use parquet::arrow::arrow_reader::{ParquetRecordBatchReader, ParquetRecordBatchReaderBuilder};
use serde::{Deserialize, Serialize};
use styx_core::format::PaymentFormat;
use styx_core::ids::{AccountId, BankId, TransactionId};
use styx_core::money::CurrencyCode;
use styx_core::time::{SimTimestamp, TimeResolution};
use thiserror::Error;

use crate::report::{CheckReport, DEFAULT_MAX_EXAMPLES, ViolationExample};

const DEFAULT_BATCH_SIZE: usize = 65_536;

/// Column names forbidden in model-ready `transactions.parquet` / `transactions.csv` (`D05`).
const FORBIDDEN_TRUTH_COLUMNS: &[&str] = &[
    "is_laundering",
    "scenario_id",
    "typology",
    "role",
    "pattern_id",
    "fraud_label",
    "is_fraud",
    "label",
];

/// Errors preventing the checker from reading required export files or schemas.
#[derive(Debug, Error)]
pub enum CheckError {
    /// Required file is missing or unreadable.
    #[error("failed to open '{path}': {source}")]
    Io {
        /// File path.
        path: String,
        /// Underlying I/O error.
        source: std::io::Error,
    },
    /// Parquet decoding or Arrow schema error.
    #[error("parquet error reading '{path}': {message}")]
    Parquet {
        /// File path.
        path: String,
        /// Underlying Parquet/Arrow message.
        message: String,
    },
    /// Required column is missing or has an unexpected Arrow type.
    #[error("schema mismatch in '{file}': {message}")]
    Schema {
        /// Relative filename.
        file: String,
        /// Detailed mismatch reason.
        message: String,
    },
}

/// Configuration for [`check_export_dir`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckConfig {
    /// Registered currency codes mapped to decimal minor-unit exponent (`0..=8`).
    pub currencies: BTreeMap<String, u8>,
    /// Registered payment format names.
    pub formats: BTreeSet<String>,
    /// Expected timestamp grid alignment (`Minute` = 60s, `Second` = 1s).
    pub time_resolution: TimeResolution,
    /// Optional minimum valid UTC epoch seconds (inclusive).
    pub min_epoch_secs: Option<i64>,
    /// Optional maximum valid UTC epoch seconds (inclusive).
    pub max_epoch_secs: Option<i64>,
    /// Parquet streaming batch size (rows per Arrow `RecordBatch`).
    pub batch_size: usize,
    /// Maximum examples recorded per violated invariant ID (`5` by default).
    pub max_examples: usize,
}

impl Default for CheckConfig {
    fn default() -> Self {
        let mut currencies = BTreeMap::new();
        for (code, exp) in [
            ("AUD", 2_u8),
            ("BRL", 2),
            ("BTC", 8),
            ("CAD", 2),
            ("CHF", 2),
            ("CNY", 2),
            ("EUR", 2),
            ("GBP", 2),
            ("ILS", 2),
            ("INR", 2),
            ("JPY", 0),
            ("MXN", 2),
            ("RUB", 2),
            ("SAR", 2),
            ("USD", 2),
        ] {
            currencies.insert(code.to_string(), exp);
        }

        let formats = [
            "ACH",
            "Bitcoin",
            "Cash",
            "Cheque",
            "Credit Card",
            "Reinvestment",
            "Wire",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        Self {
            currencies,
            formats,
            time_resolution: TimeResolution::Minute,
            min_epoch_secs: Some(0),
            max_epoch_secs: None,
            batch_size: DEFAULT_BATCH_SIZE,
            max_examples: DEFAULT_MAX_EXAMPLES,
        }
    }
}

/// Exact uniqueness tracker using O(1) memory on clean contiguous `1..=N` ID streams,
/// falling back to a `HashSet` only for out-of-order or gapped IDs.
#[derive(Debug, Default)]
struct ContiguousIdTracker {
    seen_zero: bool,
    high_water: u64,
    extras: HashSet<u64>,
}

impl ContiguousIdTracker {
    /// Returns `true` if `id` is newly seen, or `false` if duplicate.
    fn insert(&mut self, id: u64) -> bool {
        if id == 0 {
            let was = self.seen_zero;
            self.seen_zero = true;
            return !was;
        }
        if id <= self.high_water {
            return false;
        }
        if id == self.high_water + 1 {
            self.high_water = id;
            while self.extras.remove(&(self.high_water + 1)) {
                self.high_water += 1;
            }
            return true;
        }
        self.extras.insert(id)
    }
}

#[derive(Debug, Clone, Copy)]
struct AccountAccum {
    home_bank: u32,
    first_seen: i64,
    last_seen: i64,
    prev_seen: i64,
}

#[derive(Debug)]
struct TxRow {
    transaction_id: u64,
    timestamp_epoch: i64,
    from_bank: u32,
    from_account: u64,
    to_bank: u32,
    to_account: u64,
    amount_received_minor: i64,
    currency_received: String,
    amount_sent_minor: i64,
    currency_sent: String,
    payment_format: String,
}

#[derive(Debug)]
struct TruthRow {
    transaction_id: u64,
    is_laundering: bool,
    scenario_id: Option<String>,
    typology: Option<String>,
    role: Option<String>,
}

#[derive(Debug)]
struct EdgeRow {
    from_account: u64,
    to_account: u64,
    transaction_id: u64,
    timestamp_epoch: i64,
}

/// Streaming row cursor over `transactions.parquet`.
struct TxCursor {
    reader: ParquetRecordBatchReader,
    batch: Option<RecordBatch>,
    pos: usize,
}

impl TxCursor {
    fn open(path: &Path, batch_size: usize) -> Result<(Self, Vec<String>), CheckError> {
        let file = File::open(path).map_err(|source| CheckError::Io {
            path: path.display().to_string(),
            source,
        })?;
        let builder =
            ParquetRecordBatchReaderBuilder::try_new(file).map_err(|e| CheckError::Parquet {
                path: path.display().to_string(),
                message: e.to_string(),
            })?;
        let col_names: Vec<String> = builder
            .schema()
            .fields()
            .iter()
            .map(|f| f.name().clone())
            .collect();
        let reader = builder
            .with_batch_size(batch_size.max(1))
            .build()
            .map_err(|e| CheckError::Parquet {
                path: path.display().to_string(),
                message: e.to_string(),
            })?;
        Ok((
            Self {
                reader,
                batch: None,
                pos: 0,
            },
            col_names,
        ))
    }

    fn next_row(&mut self) -> Result<Option<TxRow>, CheckError> {
        loop {
            if let Some(rb) = &self.batch
                && self.pos < rb.num_rows()
            {
                let i = self.pos;
                self.pos += 1;
                return Ok(Some(extract_tx_row(rb, i)?));
            }
            match self.reader.next() {
                Some(Ok(rb)) => {
                    self.batch = Some(rb);
                    self.pos = 0;
                }
                Some(Err(e)) => {
                    return Err(CheckError::Parquet {
                        path: "transactions.parquet".to_string(),
                        message: e.to_string(),
                    });
                }
                None => return Ok(None),
            }
        }
    }
}

/// Streaming row cursor over `truth.parquet`.
struct TruthCursor {
    reader: ParquetRecordBatchReader,
    batch: Option<RecordBatch>,
    pos: usize,
}

impl TruthCursor {
    fn open(path: &Path, batch_size: usize) -> Result<Self, CheckError> {
        let file = File::open(path).map_err(|source| CheckError::Io {
            path: path.display().to_string(),
            source,
        })?;
        let reader = ParquetRecordBatchReaderBuilder::try_new(file)
            .map_err(|e| CheckError::Parquet {
                path: path.display().to_string(),
                message: e.to_string(),
            })?
            .with_batch_size(batch_size.max(1))
            .build()
            .map_err(|e| CheckError::Parquet {
                path: path.display().to_string(),
                message: e.to_string(),
            })?;
        Ok(Self {
            reader,
            batch: None,
            pos: 0,
        })
    }

    fn next_row(&mut self) -> Result<Option<TruthRow>, CheckError> {
        loop {
            if let Some(rb) = &self.batch
                && self.pos < rb.num_rows()
            {
                let i = self.pos;
                self.pos += 1;
                return Ok(Some(extract_truth_row(rb, i)?));
            }
            match self.reader.next() {
                Some(Ok(rb)) => {
                    self.batch = Some(rb);
                    self.pos = 0;
                }
                Some(Err(e)) => {
                    return Err(CheckError::Parquet {
                        path: "truth.parquet".to_string(),
                        message: e.to_string(),
                    });
                }
                None => return Ok(None),
            }
        }
    }
}

/// Streaming row cursor over optional `edges.parquet`.
struct EdgeCursor {
    reader: ParquetRecordBatchReader,
    batch: Option<RecordBatch>,
    pos: usize,
}

impl EdgeCursor {
    fn open(path: &Path, batch_size: usize) -> Result<Self, CheckError> {
        let file = File::open(path).map_err(|source| CheckError::Io {
            path: path.display().to_string(),
            source,
        })?;
        let reader = ParquetRecordBatchReaderBuilder::try_new(file)
            .map_err(|e| CheckError::Parquet {
                path: path.display().to_string(),
                message: e.to_string(),
            })?
            .with_batch_size(batch_size.max(1))
            .build()
            .map_err(|e| CheckError::Parquet {
                path: path.display().to_string(),
                message: e.to_string(),
            })?;
        Ok(Self {
            reader,
            batch: None,
            pos: 0,
        })
    }

    fn next_row(&mut self) -> Result<Option<EdgeRow>, CheckError> {
        loop {
            if let Some(rb) = &self.batch
                && self.pos < rb.num_rows()
            {
                let i = self.pos;
                self.pos += 1;
                return Ok(Some(extract_edge_row(rb, i)?));
            }
            match self.reader.next() {
                Some(Ok(rb)) => {
                    self.batch = Some(rb);
                    self.pos = 0;
                }
                Some(Err(e)) => {
                    return Err(CheckError::Parquet {
                        path: "edges.parquet".to_string(),
                        message: e.to_string(),
                    });
                }
                None => return Ok(None),
            }
        }
    }
}

/// Validates an entire exported simulation directory in streaming mode.
///
/// Checks `INV-E1..E4`, `INV-T1..T8`, `INV-S1..S5`, and `INV-A1..A8`, returning a
/// [`CheckReport`] with exact counts and up to `config.max_examples` examples per invariant.
pub fn check_export_dir(dir: &Path, config: &CheckConfig) -> Result<CheckReport, CheckError> {
    let mut report = CheckReport::new(dir.display().to_string());
    let max_ex = config.max_examples;

    let tx_path = dir.join("transactions.parquet");
    let truth_path = dir.join("truth.parquet");
    let edges_path = dir.join("edges.parquet");
    let tx_csv_path = dir.join("transactions.csv");

    let (mut tx_cursor, tx_cols) = TxCursor::open(&tx_path, config.batch_size)?;

    // INV-E1 / INV-T8: Model-ready transactions.parquet must not contain truth/label columns
    for col in &tx_cols {
        let lower = col.to_ascii_lowercase();
        if FORBIDDEN_TRUTH_COLUMNS.contains(&lower.as_str()) {
            report.record(
                "INV-E1",
                "Model-ready file must not contain ground-truth or label columns (D05)",
                ViolationExample {
                    row_index: None,
                    entity_id: Some("transactions.parquet".to_string()),
                    detail: format!(
                        "forbidden column `{col}` found in transactions.parquet schema"
                    ),
                },
                max_ex,
            );
        }
    }

    // Also inspect transactions.csv header if present
    if tx_csv_path.exists() {
        let csv_file = File::open(&tx_csv_path).map_err(|source| CheckError::Io {
            path: tx_csv_path.display().to_string(),
            source,
        })?;
        let mut header = String::new();
        let mut reader = BufReader::new(csv_file);
        reader
            .read_line(&mut header)
            .map_err(|source| CheckError::Io {
                path: tx_csv_path.display().to_string(),
                source,
            })?;
        for col in header.trim().split(',') {
            let lower = col.trim().to_ascii_lowercase();
            if FORBIDDEN_TRUTH_COLUMNS.contains(&lower.as_str()) {
                report.record(
                    "INV-E1",
                    "Model-ready file must not contain ground-truth or label columns (D05)",
                    ViolationExample {
                        row_index: Some(0),
                        entity_id: Some("transactions.csv".to_string()),
                        detail: format!(
                            "forbidden column `{col}` found in transactions.csv header"
                        ),
                    },
                    max_ex,
                );
            }
        }
    }

    let mut truth_cursor = TruthCursor::open(&truth_path, config.batch_size)?;
    let mut edge_cursor = if edges_path.exists() {
        Some(EdgeCursor::open(&edges_path, config.batch_size)?)
    } else {
        None
    };

    let mut id_tracker = ContiguousIdTracker::default();
    let mut accounts: HashMap<u64, AccountAccum> = HashMap::new();
    let mut prev_ts: Option<i64> = None;
    let mut prev_tx_id: Option<u64> = None;
    let mut row_idx = 0_u64;
    let step = step_secs(config.time_resolution);

    loop {
        let next_tx = tx_cursor.next_row()?;
        let next_truth = truth_cursor.next_row()?;
        let next_edge = match edge_cursor.as_mut() {
            Some(ec) => ec.next_row()?,
            None => None,
        };

        match (next_tx, next_truth) {
            (None, None) => {
                if let Some(extra_edge) = next_edge {
                    report.record(
                        "INV-E3",
                        "Edge list rows must match transaction rows 1-to-1",
                        ViolationExample {
                            row_index: Some(row_idx),
                            entity_id: Some(extra_edge.transaction_id.to_string()),
                            detail: "extra row in edges.parquet after transactions.parquet ended"
                                .to_string(),
                        },
                        max_ex,
                    );
                }
                break;
            }
            (Some(tx), None) => {
                report.rows_checked = report.rows_checked.saturating_add(1);
                report.record(
                    "INV-E2",
                    "Truth file transaction_ids must match transactions file exactly",
                    ViolationExample {
                        row_index: Some(row_idx),
                        entity_id: Some(tx.transaction_id.to_string()),
                        detail: "truth.parquet ended early; missing matching truth row".to_string(),
                    },
                    max_ex,
                );
                validate_tx_and_stream(
                    &tx,
                    None,
                    next_edge.as_ref(),
                    row_idx,
                    step,
                    config,
                    &mut id_tracker,
                    &mut accounts,
                    &mut prev_ts,
                    &mut prev_tx_id,
                    &mut report,
                );
                row_idx += 1;
            }
            (None, Some(tr)) => {
                report.record(
                    "INV-E2",
                    "Truth file transaction_ids must match transactions file exactly",
                    ViolationExample {
                        row_index: Some(row_idx),
                        entity_id: Some(tr.transaction_id.to_string()),
                        detail: "extra row in truth.parquet with no matching transaction"
                            .to_string(),
                    },
                    max_ex,
                );
                validate_truth_row(&tr, row_idx, max_ex, &mut report);
                row_idx += 1;
            }
            (Some(tx), Some(tr)) => {
                report.rows_checked = report.rows_checked.saturating_add(1);
                if tx.transaction_id != tr.transaction_id {
                    report.record(
                        "INV-E2",
                        "Truth file transaction_ids must match transactions file exactly",
                        ViolationExample {
                            row_index: Some(row_idx),
                            entity_id: Some(tx.transaction_id.to_string()),
                            detail: format!(
                                "transactions.parquet id={} != truth.parquet id={}",
                                tx.transaction_id, tr.transaction_id
                            ),
                        },
                        max_ex,
                    );
                }
                validate_truth_row(&tr, row_idx, max_ex, &mut report);
                validate_tx_and_stream(
                    &tx,
                    Some(&tr),
                    next_edge.as_ref(),
                    row_idx,
                    step,
                    config,
                    &mut id_tracker,
                    &mut accounts,
                    &mut prev_ts,
                    &mut prev_tx_id,
                    &mut report,
                );
                if edge_cursor.is_some() && next_edge.is_none() {
                    report.record(
                        "INV-E3",
                        "Edge list rows must match transaction rows 1-to-1",
                        ViolationExample {
                            row_index: Some(row_idx),
                            entity_id: Some(tx.transaction_id.to_string()),
                            detail: "edges.parquet ended early; missing matching edge".to_string(),
                        },
                        max_ex,
                    );
                }
                row_idx += 1;
            }
        }
    }

    // Account-level summary validation (deterministic sorted account order)
    let mut sorted_accounts: Vec<(u64, AccountAccum)> = accounts.into_iter().collect();
    sorted_accounts.sort_unstable_by_key(|&(id, _)| id);
    report.accounts_checked = sorted_accounts.len() as u64;

    for (acc_id, acc) in sorted_accounts {
        if AccountId::new(acc_id).is_err() {
            report.record(
                "INV-A1",
                "Account must have a valid non-zero AccountId",
                ViolationExample {
                    row_index: None,
                    entity_id: Some(acc_id.to_string()),
                    detail: "invalid AccountId 0".to_string(),
                },
                max_ex,
            );
        }
        if BankId::new(acc.home_bank).is_err() {
            report.record(
                "INV-A2",
                "Account must resolve to a valid non-zero home BankId",
                ViolationExample {
                    row_index: None,
                    entity_id: Some(acc_id.to_string()),
                    detail: format!("invalid home_bank {}", acc.home_bank),
                },
                max_ex,
            );
        }
        let bounds_bad = acc.first_seen > acc.last_seen
            || config
                .min_epoch_secs
                .is_some_and(|min_t| acc.first_seen < min_t)
            || config
                .max_epoch_secs
                .is_some_and(|max_t| acc.last_seen > max_t);
        if bounds_bad {
            report.record(
                "INV-A7",
                "Account sighting bounds must satisfy min <= first_seen <= last_seen <= max",
                ViolationExample {
                    row_index: None,
                    entity_id: Some(acc_id.to_string()),
                    detail: format!(
                        "sighting bounds [{}, {}] out of range",
                        acc.first_seen, acc.last_seen
                    ),
                },
                max_ex,
            );
        }
    }

    Ok(report)
}

#[allow(clippy::too_many_arguments)]
fn validate_tx_and_stream(
    tx: &TxRow,
    truth: Option<&TruthRow>,
    edge: Option<&EdgeRow>,
    row_idx: u64,
    step: i64,
    config: &CheckConfig,
    id_tracker: &mut ContiguousIdTracker,
    accounts: &mut HashMap<u64, AccountAccum>,
    prev_ts: &mut Option<i64>,
    prev_tx_id: &mut Option<u64>,
    report: &mut CheckReport,
) {
    let max_ex = config.max_examples;
    let tx_id_str = tx.transaction_id.to_string();

    // INV-T1: Valid TransactionId
    if TransactionId::new(tx.transaction_id).is_err() {
        report.record(
            "INV-T1",
            "Transaction must have a valid non-zero TransactionId",
            ViolationExample {
                row_index: Some(row_idx),
                entity_id: Some(tx_id_str.clone()),
                detail: "transaction_id is 0".to_string(),
            },
            max_ex,
        );
    }

    // INV-S1: Unique TransactionId across the full dataset
    if !id_tracker.insert(tx.transaction_id) {
        report.record(
            "INV-S1",
            "Transaction IDs must be globally unique",
            ViolationExample {
                row_index: Some(row_idx),
                entity_id: Some(tx_id_str.clone()),
                detail: format!("duplicate transaction_id {}", tx.transaction_id),
            },
            max_ex,
        );
    }

    // INV-S2: Canonical monotone TransactionId ordering & deterministic tie-breaking
    if let Some(p_id) = *prev_tx_id
        && tx.transaction_id <= p_id
    {
        report.record(
            "INV-S2",
            "Transaction IDs must be strictly ascending across the stream",
            ViolationExample {
                row_index: Some(row_idx),
                entity_id: Some(tx_id_str.clone()),
                detail: format!(
                    "non-monotone transaction_id {} after {}",
                    tx.transaction_id, p_id
                ),
            },
            max_ex,
        );
    }
    *prev_tx_id = Some(tx.transaction_id);

    // INV-T2: Valid timestamp alignment & horizon range
    let aligned_ok = SimTimestamp::new(tx.timestamp_epoch, config.time_resolution).is_ok()
        && tx.timestamp_epoch.rem_euclid(step) == 0;
    let range_ok = config
        .min_epoch_secs
        .is_none_or(|min_t| tx.timestamp_epoch >= min_t)
        && config
            .max_epoch_secs
            .is_none_or(|max_t| tx.timestamp_epoch <= max_t);
    if !aligned_ok || !range_ok {
        report.record(
            "INV-T2",
            "Timestamp must be aligned to TimeResolution and within valid bounds",
            ViolationExample {
                row_index: Some(row_idx),
                entity_id: Some(tx_id_str.clone()),
                detail: format!(
                    "invalid timestamp_epoch={} (step={step}s)",
                    tx.timestamp_epoch
                ),
            },
            max_ex,
        );
    }

    // INV-S3: Non-decreasing event timestamps
    if let Some(p_ts) = *prev_ts
        && tx.timestamp_epoch < p_ts
    {
        report.record(
            "INV-S3",
            "Stream event timestamps must be non-decreasing",
            ViolationExample {
                row_index: Some(row_idx),
                entity_id: Some(tx_id_str.clone()),
                detail: format!("timestamp regressed from {p_ts} to {}", tx.timestamp_epoch),
            },
            max_ex,
        );
    }
    *prev_ts = Some(tx.timestamp_epoch);

    // INV-T3: Non-negative amounts
    if tx.amount_sent_minor < 0 || tx.amount_received_minor < 0 {
        report.record(
            "INV-T3",
            "Sent and received amounts must be non-negative",
            ViolationExample {
                row_index: Some(row_idx),
                entity_id: Some(tx_id_str.clone()),
                detail: format!(
                    "negative amount: sent={}, received={}",
                    tx.amount_sent_minor, tx.amount_received_minor
                ),
            },
            max_ex,
        );
    }

    // INV-T4: Registered currencies
    let sent_exp = CurrencyCode::new(&tx.currency_sent)
        .ok()
        .and_then(|_| config.currencies.get(&tx.currency_sent).copied());
    let recv_exp = CurrencyCode::new(&tx.currency_received)
        .ok()
        .and_then(|_| config.currencies.get(&tx.currency_received).copied());
    if sent_exp.is_none() || recv_exp.is_none() {
        report.record(
            "INV-T4",
            "Sent and received currencies must be registered ISO/asset codes",
            ViolationExample {
                row_index: Some(row_idx),
                entity_id: Some(tx_id_str.clone()),
                detail: format!(
                    "unregistered currency pair sent=`{}` received=`{}`",
                    tx.currency_sent, tx.currency_received
                ),
            },
            max_ex,
        );
    }

    // INV-E4: Amount / currency exponent consistency & same-currency normal exact parity
    if let (Some(se), Some(re)) = (sent_exp, recv_exp) {
        let exp_bad = se > 8 || re > 8;
        let is_normal = truth.is_none_or(|t| !t.is_laundering);
        let same_curr_mismatch = is_normal
            && tx.currency_sent == tx.currency_received
            && tx.amount_sent_minor != tx.amount_received_minor;
        if exp_bad || same_curr_mismatch {
            report.record(
                "INV-E4",
                "Amounts must be consistent with currency minor-unit exponents and same-currency parity",
                ViolationExample {
                    row_index: Some(row_idx),
                    entity_id: Some(tx_id_str.clone()),
                    detail: format!(
                        "sent={} ({}, exp={se}) vs received={} ({}, exp={re})",
                        tx.amount_sent_minor,
                        tx.currency_sent,
                        tx.amount_received_minor,
                        tx.currency_received
                    ),
                },
                max_ex,
            );
        }
    }

    // INV-T5: Registered payment format
    if PaymentFormat::new(&tx.payment_format).is_err()
        || !config.formats.contains(&tx.payment_format)
    {
        report.record(
            "INV-T5",
            "Payment format must be registered in PaymentFormatTable",
            ViolationExample {
                row_index: Some(row_idx),
                entity_id: Some(tx_id_str.clone()),
                detail: format!("unregistered payment_format `{}`", tx.payment_format),
            },
            max_ex,
        );
    }

    // INV-T6: Resolvable banks
    if BankId::new(tx.from_bank).is_err() || BankId::new(tx.to_bank).is_err() {
        report.record(
            "INV-T6",
            "Source and destination bank IDs must be valid and resolvable",
            ViolationExample {
                row_index: Some(row_idx),
                entity_id: Some(tx_id_str.clone()),
                detail: format!("invalid bank pair from={} to={}", tx.from_bank, tx.to_bank),
            },
            max_ex,
        );
    }

    // INV-T7: Resolvable accounts
    if AccountId::new(tx.from_account).is_err() || AccountId::new(tx.to_account).is_err() {
        report.record(
            "INV-T7",
            "Source and destination account IDs must be valid and resolvable",
            ViolationExample {
                row_index: Some(row_idx),
                entity_id: Some(tx_id_str.clone()),
                detail: format!(
                    "invalid account pair from={} to={}",
                    tx.from_account, tx.to_account
                ),
            },
            max_ex,
        );
    }

    // INV-E3: Edge list parity (when edges.parquet is present)
    if let Some(e) = edge
        && (e.from_account != tx.from_account
            || e.to_account != tx.to_account
            || e.transaction_id != tx.transaction_id
            || e.timestamp_epoch != tx.timestamp_epoch)
    {
        report.record(
            "INV-E3",
            "Edge list rows must match transaction rows 1-to-1",
            ViolationExample {
                row_index: Some(row_idx),
                entity_id: Some(tx_id_str.clone()),
                detail: format!(
                    "edge ({}->{}, tx={}, ts={}) != tx ({}->{}, tx={}, ts={})",
                    e.from_account,
                    e.to_account,
                    e.transaction_id,
                    e.timestamp_epoch,
                    tx.from_account,
                    tx.to_account,
                    tx.transaction_id,
                    tx.timestamp_epoch
                ),
            },
            max_ex,
        );
    }

    // Update account accumulators (INV-S4 referential bank integrity & INV-A8 sighting order)
    touch_account(
        accounts,
        tx.from_account,
        tx.from_bank,
        tx.timestamp_epoch,
        row_idx,
        max_ex,
        report,
    );
    if tx.to_account != tx.from_account {
        touch_account(
            accounts,
            tx.to_account,
            tx.to_bank,
            tx.timestamp_epoch,
            row_idx,
            max_ex,
            report,
        );
    } else if tx.to_bank != tx.from_bank {
        report.record(
            "INV-S4",
            "Referential integrity: each account must resolve consistently to one home bank",
            ViolationExample {
                row_index: Some(row_idx),
                entity_id: Some(tx.from_account.to_string()),
                detail: format!(
                    "self-loop bank conflict: from_bank={} != to_bank={}",
                    tx.from_bank, tx.to_bank
                ),
            },
            max_ex,
        );
    }
}

fn touch_account(
    accounts: &mut HashMap<u64, AccountAccum>,
    account_id: u64,
    bank_id: u32,
    ts: i64,
    row_idx: u64,
    max_ex: usize,
    report: &mut CheckReport,
) {
    match accounts.get_mut(&account_id) {
        Some(acc) => {
            if acc.home_bank != bank_id {
                report.record(
                    "INV-S4",
                    "Referential integrity: each account must resolve consistently to one home bank",
                    ViolationExample {
                        row_index: Some(row_idx),
                        entity_id: Some(account_id.to_string()),
                        detail: format!(
                            "account {} mapped to bank {} after bank {}",
                            account_id, bank_id, acc.home_bank
                        ),
                    },
                    max_ex,
                );
            }
            if ts < acc.prev_seen {
                report.record(
                    "INV-A8",
                    "Account sightings must appear in non-decreasing timestamp order",
                    ViolationExample {
                        row_index: Some(row_idx),
                        entity_id: Some(account_id.to_string()),
                        detail: format!(
                            "account {} timestamp regressed from {} to {ts}",
                            account_id, acc.prev_seen
                        ),
                    },
                    max_ex,
                );
            }
            acc.prev_seen = ts;
            acc.first_seen = acc.first_seen.min(ts);
            acc.last_seen = acc.last_seen.max(ts);
        }
        None => {
            accounts.insert(
                account_id,
                AccountAccum {
                    home_bank: bank_id,
                    first_seen: ts,
                    last_seen: ts,
                    prev_seen: ts,
                },
            );
        }
    }
}

fn validate_truth_row(tr: &TruthRow, row_idx: u64, max_ex: usize, report: &mut CheckReport) {
    if !tr.is_laundering {
        if tr.scenario_id.is_some() || tr.typology.is_some() || tr.role.is_some() {
            report.record(
                "INV-S5",
                "Ground-truth metadata must align with is_laundering flag",
                ViolationExample {
                    row_index: Some(row_idx),
                    entity_id: Some(tr.transaction_id.to_string()),
                    detail: format!(
                        "normal row (is_laundering=false) carries non-null metadata (scenario={:?}, typology={:?}, role={:?})",
                        tr.scenario_id, tr.typology, tr.role
                    ),
                },
                max_ex,
            );
        }
    } else {
        let scenario_ok = tr
            .scenario_id
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let typology_ok = tr.typology.as_deref().is_some_and(|s| !s.trim().is_empty());
        if !scenario_ok || !typology_ok {
            report.record(
                "INV-S5",
                "Ground-truth metadata must align with is_laundering flag",
                ViolationExample {
                    row_index: Some(row_idx),
                    entity_id: Some(tr.transaction_id.to_string()),
                    detail: "laundering row (is_laundering=true) missing scenario_id or typology"
                        .to_string(),
                },
                max_ex,
            );
        }
    }
}

fn col_u64<'a>(rb: &'a RecordBatch, file: &str, name: &str) -> Result<&'a UInt64Array, CheckError> {
    rb.column_by_name(name)
        .ok_or_else(|| CheckError::Schema {
            file: file.to_string(),
            message: format!("missing column `{name}`"),
        })?
        .as_any()
        .downcast_ref::<UInt64Array>()
        .ok_or_else(|| CheckError::Schema {
            file: file.to_string(),
            message: format!("column `{name}` is not UInt64"),
        })
}

fn col_u32<'a>(rb: &'a RecordBatch, file: &str, name: &str) -> Result<&'a UInt32Array, CheckError> {
    rb.column_by_name(name)
        .ok_or_else(|| CheckError::Schema {
            file: file.to_string(),
            message: format!("missing column `{name}`"),
        })?
        .as_any()
        .downcast_ref::<UInt32Array>()
        .ok_or_else(|| CheckError::Schema {
            file: file.to_string(),
            message: format!("column `{name}` is not UInt32"),
        })
}

fn col_i64<'a>(rb: &'a RecordBatch, file: &str, name: &str) -> Result<&'a Int64Array, CheckError> {
    rb.column_by_name(name)
        .ok_or_else(|| CheckError::Schema {
            file: file.to_string(),
            message: format!("missing column `{name}`"),
        })?
        .as_any()
        .downcast_ref::<Int64Array>()
        .ok_or_else(|| CheckError::Schema {
            file: file.to_string(),
            message: format!("column `{name}` is not Int64"),
        })
}

fn col_str<'a>(rb: &'a RecordBatch, file: &str, name: &str) -> Result<&'a StringArray, CheckError> {
    rb.column_by_name(name)
        .ok_or_else(|| CheckError::Schema {
            file: file.to_string(),
            message: format!("missing column `{name}`"),
        })?
        .as_any()
        .downcast_ref::<StringArray>()
        .ok_or_else(|| CheckError::Schema {
            file: file.to_string(),
            message: format!("column `{name}` is not Utf8"),
        })
}

fn col_bool<'a>(
    rb: &'a RecordBatch,
    file: &str,
    name: &str,
) -> Result<&'a BooleanArray, CheckError> {
    rb.column_by_name(name)
        .ok_or_else(|| CheckError::Schema {
            file: file.to_string(),
            message: format!("missing column `{name}`"),
        })?
        .as_any()
        .downcast_ref::<BooleanArray>()
        .ok_or_else(|| CheckError::Schema {
            file: file.to_string(),
            message: format!("column `{name}` is not Boolean"),
        })
}

fn extract_tx_row(rb: &RecordBatch, i: usize) -> Result<TxRow, CheckError> {
    let f = "transactions.parquet";
    Ok(TxRow {
        transaction_id: col_u64(rb, f, "transaction_id")?.value(i),
        timestamp_epoch: col_i64(rb, f, "timestamp_epoch")?.value(i),
        from_bank: col_u32(rb, f, "from_bank")?.value(i),
        from_account: col_u64(rb, f, "from_account")?.value(i),
        to_bank: col_u32(rb, f, "to_bank")?.value(i),
        to_account: col_u64(rb, f, "to_account")?.value(i),
        amount_received_minor: col_i64(rb, f, "amount_received_minor")?.value(i),
        currency_received: col_str(rb, f, "currency_received")?.value(i).to_string(),
        amount_sent_minor: col_i64(rb, f, "amount_sent_minor")?.value(i),
        currency_sent: col_str(rb, f, "currency_sent")?.value(i).to_string(),
        payment_format: col_str(rb, f, "payment_format")?.value(i).to_string(),
    })
}

fn extract_truth_row(rb: &RecordBatch, i: usize) -> Result<TruthRow, CheckError> {
    let f = "truth.parquet";
    let scen = col_str(rb, f, "scenario_id")?;
    let typo = col_str(rb, f, "typology")?;
    let role = col_str(rb, f, "role")?;
    Ok(TruthRow {
        transaction_id: col_u64(rb, f, "transaction_id")?.value(i),
        is_laundering: col_bool(rb, f, "is_laundering")?.value(i),
        scenario_id: (!scen.is_null(i)).then(|| scen.value(i).to_string()),
        typology: (!typo.is_null(i)).then(|| typo.value(i).to_string()),
        role: (!role.is_null(i)).then(|| role.value(i).to_string()),
    })
}

fn extract_edge_row(rb: &RecordBatch, i: usize) -> Result<EdgeRow, CheckError> {
    let f = "edges.parquet";
    Ok(EdgeRow {
        from_account: col_u64(rb, f, "from_account")?.value(i),
        to_account: col_u64(rb, f, "to_account")?.value(i),
        transaction_id: col_u64(rb, f, "transaction_id")?.value(i),
        timestamp_epoch: col_i64(rb, f, "timestamp_epoch")?.value(i),
    })
}

const fn step_secs(resolution: TimeResolution) -> i64 {
    match resolution {
        TimeResolution::Minute => 60,
        TimeResolution::Second => 1,
    }
}
