//! Two-pass streaming full statistical profiler (`docs/PROFILE_SPEC.md`, `D08`, `D12`, `D14`).
//!
//! - **Pass 1:** Numeric (amounts, log moments, quantiles, Hill, rounding, FX) + Categorical
//!   (marginals, conditionals, `bank_transitions.parquet`), then drops Pass 1 buffers.
//! - **Pass 2:** Account (`account_summary.parquet`), Relational (`degree_distributions.parquet`,
//!   `pair_multiplicity.parquet`, `wcc_sizes.parquet`), Temporal (`temporal_series.parquet`,
//!   inter-arrivals, burstiness), plus optional companion parsers (`HI-Small_accounts.csv`,
//!   `HI-Small_Patterns.txt`).
//!
//! Keeps peak RSS under ~350 MB on 5.08M rows and 515k accounts.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use arrow_array::{
    ArrayRef, BooleanArray, Float64Array, Int64Array, RecordBatch, StringArray, UInt32Array,
    UInt64Array,
};
use arrow_schema::{DataType, Field, Schema};
use parquet::arrow::ArrowWriter;
use parquet::arrow::arrow_reader::{ParquetRecordBatchReader, ParquetRecordBatchReaderBuilder};
use parquet::basic::Compression;
use parquet::file::properties::WriterProperties;
use sha2::{Digest, Sha256};
use styx_core::build_info::BuildInfo;
use styx_core::money::CurrencyCode;
use tracing::{debug, info, info_span};

use crate::config::{AdapterConfig, canonicalize_json};
use crate::engine::{DEFAULT_BATCH_SIZE, DatasetMeta};
use crate::error::AdapterError;
use crate::profile::account::AccountTracker;
use crate::profile::categorical::{
    BankTransitionSummary, CategoricalMarginal, CategoricalProfile, ConditionalTable,
};
use crate::profile::companion::{
    parse_companion_accounts, parse_patterns_file, resolve_companion_file,
};
use crate::profile::config::ProfileConfig;
use crate::profile::model::{
    LaunderingProfile, NormalProfile, PROFILE_SCHEMA_VERSION, ProfileArtifacts, ProfileHeader,
    ProfileRunMeta,
};
use crate::profile::numeric::{
    FxDiagnostics, LegNumericProfile, NumericProfile, QuantileGrid, RoundingCounts,
    compute_fx_pair_stats, compute_numeric_stats_from_sorted_logs,
    compute_numeric_stats_from_sorted_minor, norm_zero,
};
use crate::profile::relational::finalize_relational_profile;
use crate::profile::temporal::finalize_temporal_profile;

/// Arrow schema for the sparse `bank_transitions.parquet` sidecar (`docs/PROFILE_SPEC.md` 4.2).
#[must_use]
pub fn bank_transitions_arrow_schema() -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new("source_bank", DataType::UInt32, false),
        Field::new("destination_bank", DataType::UInt32, false),
        Field::new("count", DataType::UInt64, false),
        Field::new("empirical_prob", DataType::Float64, false),
    ]))
}

#[derive(Default)]
struct StratumAccum {
    positive_minor: Vec<i64>,
    zero_count: u64,
    rounding: RoundingCounts,
}

#[derive(Default)]
struct FxPairAccum {
    zero_ratio_count: u64,
    non_zero_ratios: Vec<f64>,
}

#[derive(Default)]
struct SubsetAccumulator {
    row_count: u64,
    sent_strata: BTreeMap<(String, String), StratumAccum>,
    recv_strata: BTreeMap<(String, String), StratumAccum>,
    same_currency_count: u64,
    same_currency_exact_match_count: u64,
    fx_pairs: BTreeMap<(String, String), FxPairAccum>,
    currency_sent_counts: BTreeMap<String, u64>,
    currency_recv_counts: BTreeMap<String, u64>,
    format_counts: BTreeMap<String, u64>,
    source_bank_counts: BTreeMap<u32, u64>,
    dest_bank_counts: BTreeMap<u32, u64>,
    format_given_currency_sent: BTreeMap<String, BTreeMap<String, u64>>,
    currency_recv_given_sent: BTreeMap<String, BTreeMap<String, u64>>,
    bank_pairs: Vec<(u32, u32)>,
    same_bank_count: u64,
}

impl SubsetAccumulator {
    #[allow(clippy::too_many_arguments)]
    fn record_row(
        &mut self,
        source_bank: u32,
        dest_bank: u32,
        sent_minor: i64,
        curr_sent: &str,
        exp_sent: u8,
        recv_minor: i64,
        curr_recv: &str,
        exp_recv: u8,
        payment_format: &str,
    ) {
        self.row_count += 1;

        record_leg(
            &mut self.sent_strata,
            curr_sent,
            payment_format,
            sent_minor,
            exp_sent,
        );
        record_leg(
            &mut self.recv_strata,
            curr_recv,
            payment_format,
            recv_minor,
            exp_recv,
        );

        if curr_sent == curr_recv {
            self.same_currency_count += 1;
            if sent_minor == recv_minor {
                self.same_currency_exact_match_count += 1;
            }
        }
        if sent_minor > 0 && recv_minor > 0 {
            let pair_entry = self
                .fx_pairs
                .entry((curr_sent.to_string(), curr_recv.to_string()))
                .or_default();
            if curr_sent == curr_recv && sent_minor == recv_minor {
                pair_entry.zero_ratio_count += 1;
            } else {
                let log_sent =
                    (sent_minor as f64).ln() - f64::from(exp_sent) * std::f64::consts::LN_10;
                let log_recv =
                    (recv_minor as f64).ln() - f64::from(exp_recv) * std::f64::consts::LN_10;
                let ratio = log_recv - log_sent;
                if ratio == 0.0 {
                    pair_entry.zero_ratio_count += 1;
                } else {
                    pair_entry.non_zero_ratios.push(ratio);
                }
            }
        }

        *self
            .currency_sent_counts
            .entry(curr_sent.to_string())
            .or_insert(0) += 1;
        *self
            .currency_recv_counts
            .entry(curr_recv.to_string())
            .or_insert(0) += 1;
        *self
            .format_counts
            .entry(payment_format.to_string())
            .or_insert(0) += 1;
        *self.source_bank_counts.entry(source_bank).or_insert(0) += 1;
        *self.dest_bank_counts.entry(dest_bank).or_insert(0) += 1;

        *self
            .format_given_currency_sent
            .entry(curr_sent.to_string())
            .or_default()
            .entry(payment_format.to_string())
            .or_insert(0) += 1;
        *self
            .currency_recv_given_sent
            .entry(curr_sent.to_string())
            .or_default()
            .entry(curr_recv.to_string())
            .or_insert(0) += 1;

        if source_bank == dest_bank {
            self.same_bank_count += 1;
        }
        self.bank_pairs.push((source_bank, dest_bank));
    }

    fn finalize(
        mut self,
        exponents: &BTreeMap<String, u8>,
        profile_cfg: &ProfileConfig,
        bank_parquet_path: Option<&Path>,
    ) -> Result<(NumericProfile, CategoricalProfile), AdapterError> {
        let amount_sent = finalize_leg(self.sent_strata, exponents, profile_cfg.min_stratum_size);
        let amount_received =
            finalize_leg(self.recv_strata, exponents, profile_cfg.min_stratum_size);

        let same_currency_rate = if self.row_count == 0 {
            0.0
        } else {
            norm_zero(self.same_currency_count as f64 / self.row_count as f64)
        };
        let same_currency_exact_match_rate = if self.same_currency_count == 0 {
            None
        } else {
            Some(norm_zero(
                self.same_currency_exact_match_count as f64 / self.same_currency_count as f64,
            ))
        };
        let mut pair_log_ratios = BTreeMap::new();
        for ((cs, cr), mut acc) in self.fx_pairs {
            let total = acc
                .zero_ratio_count
                .saturating_add(u64::try_from(acc.non_zero_ratios.len()).unwrap_or(u64::MAX));
            if total >= profile_cfg.min_stratum_size
                && let Some(stats) =
                    compute_fx_pair_stats(acc.zero_ratio_count, &mut acc.non_zero_ratios)
            {
                pair_log_ratios.insert(format!("{cs}->{cr}"), stats);
            }
        }
        let fx = FxDiagnostics {
            same_currency_count: self.same_currency_count,
            same_currency_rate,
            same_currency_exact_match_count: self.same_currency_exact_match_count,
            same_currency_exact_match_rate,
            pair_log_ratios,
        };

        let numeric = NumericProfile {
            amount_sent,
            amount_received,
            fx,
        };

        let currency_sent = CategoricalMarginal::from_counts(
            &self.currency_sent_counts,
            profile_cfg.rare_prob_threshold,
            profile_cfg.rare_min_count,
        );
        let currency_received = CategoricalMarginal::from_counts(
            &self.currency_recv_counts,
            profile_cfg.rare_prob_threshold,
            profile_cfg.rare_min_count,
        );
        let payment_format = CategoricalMarginal::from_counts(
            &self.format_counts,
            profile_cfg.rare_prob_threshold,
            profile_cfg.rare_min_count,
        );
        let source_bank = CategoricalMarginal::from_u32_counts(
            &self.source_bank_counts,
            profile_cfg.rare_prob_threshold,
            profile_cfg.rare_min_count,
        );
        let destination_bank = CategoricalMarginal::from_u32_counts(
            &self.dest_bank_counts,
            profile_cfg.rare_prob_threshold,
            profile_cfg.rare_min_count,
        );
        let format_given_currency_sent = ConditionalTable::from_counts(
            &self.format_given_currency_sent,
            profile_cfg.dirichlet_alpha_categorical,
        );
        let currency_received_given_sent = ConditionalTable::from_counts(
            &self.currency_recv_given_sent,
            profile_cfg.dirichlet_alpha_categorical,
        );

        self.bank_pairs.sort_unstable();
        let bank_transitions = finalize_bank_transitions(
            &self.bank_pairs,
            &self.source_bank_counts,
            &self.dest_bank_counts,
            self.same_bank_count,
            self.row_count,
            profile_cfg.dirichlet_alpha_bank,
            bank_parquet_path,
        )?;

        let categorical = CategoricalProfile {
            currency_sent,
            currency_received,
            payment_format,
            source_bank,
            destination_bank,
            format_given_currency_sent,
            currency_received_given_sent,
            bank_transitions,
        };

        Ok((numeric, categorical))
    }
}

fn record_leg(
    strata: &mut BTreeMap<(String, String), StratumAccum>,
    currency: &str,
    format: &str,
    minor_units: i64,
    exponent: u8,
) {
    let entry = strata
        .entry((currency.to_string(), format.to_string()))
        .or_default();
    entry.rounding.record(minor_units, exponent);
    if minor_units == 0 {
        entry.zero_count += 1;
    } else if minor_units > 0 {
        entry.positive_minor.push(minor_units);
    }
}

fn finalize_leg(
    mut strata: BTreeMap<(String, String), StratumAccum>,
    exponents: &BTreeMap<String, u8>,
    min_stratum_size: u64,
) -> LegNumericProfile {
    let mut by_currency_format = BTreeMap::new();
    let mut currencies_present: BTreeSet<String> = BTreeSet::new();
    let mut global_zero_count = 0_u64;
    let mut global_rounding = RoundingCounts::default();

    for ((curr, fmt), acc) in &mut strata {
        currencies_present.insert(curr.clone());
        let exp = exponents.get(curr).copied().unwrap_or(2);
        acc.positive_minor.sort_unstable();
        let stats = compute_numeric_stats_from_sorted_minor(
            &acc.positive_minor,
            acc.zero_count,
            exp,
            acc.rounding,
            min_stratum_size,
        );
        global_zero_count += acc.zero_count;
        global_rounding.merge(&acc.rounding);
        by_currency_format.insert(format!("{curr}|{fmt}"), stats);
    }

    let mut by_currency = BTreeMap::new();
    let mut global_logs: Vec<f64> = Vec::new();

    for curr in currencies_present {
        let exp = exponents.get(&curr).copied().unwrap_or(2);
        let shift = f64::from(exp) * std::f64::consts::LN_10;

        let mut curr_minor: Vec<i64> = Vec::new();
        let mut curr_zeros = 0_u64;
        let mut curr_rounding = RoundingCounts::default();

        for ((c, _fmt), acc) in &strata {
            if c == &curr {
                curr_minor.extend_from_slice(&acc.positive_minor);
                curr_zeros += acc.zero_count;
                curr_rounding.merge(&acc.rounding);
            }
        }
        curr_minor.sort_unstable();

        let stats = compute_numeric_stats_from_sorted_minor(
            &curr_minor,
            curr_zeros,
            exp,
            curr_rounding,
            min_stratum_size,
        );
        by_currency.insert(curr, stats);

        global_logs.reserve(curr_minor.len());
        for m in curr_minor {
            global_logs.push((m as f64).ln() - shift);
        }
    }

    drop(strata);

    let global_major_unit = if global_logs.is_empty() && global_zero_count == 0 {
        None
    } else {
        global_logs.sort_by(f64::total_cmp);
        Some(compute_numeric_stats_from_sorted_logs(
            &global_logs,
            global_zero_count,
            global_rounding,
            min_stratum_size,
        ))
    };

    LegNumericProfile {
        by_currency_format,
        by_currency,
        global_major_unit,
    }
}

fn finalize_bank_transitions(
    sorted_pairs: &[(u32, u32)],
    source_bank_counts: &BTreeMap<u32, u64>,
    dest_bank_counts: &BTreeMap<u32, u64>,
    same_bank_count: u64,
    total_rows: u64,
    dirichlet_alpha: f64,
    parquet_path: Option<&Path>,
) -> Result<BankTransitionSummary, AdapterError> {
    let schema = bank_transitions_arrow_schema();
    let mut writer = match parquet_path {
        Some(path) => {
            let file = File::create(path)?;
            let props = WriterProperties::builder()
                .set_compression(Compression::SNAPPY)
                .build();
            Some(ArrowWriter::try_new(
                file,
                Arc::clone(&schema),
                Some(props),
            )?)
        }
        None => None,
    };

    let mut src_buf: Vec<u32> = Vec::with_capacity(DEFAULT_BATCH_SIZE);
    let mut dst_buf: Vec<u32> = Vec::with_capacity(DEFAULT_BATCH_SIZE);
    let mut cnt_buf: Vec<u64> = Vec::with_capacity(DEFAULT_BATCH_SIZE);
    let mut prob_buf: Vec<f64> = Vec::with_capacity(DEFAULT_BATCH_SIZE);

    let mut unique_directed_pairs = 0_u64;
    let mut same_count_by_bank: BTreeMap<u32, u64> = BTreeMap::new();

    let mut i = 0;
    while i < sorted_pairs.len() {
        let (src, dst) = sorted_pairs[i];
        let mut run_len = 1_u64;
        while i + usize::try_from(run_len).unwrap_or(0) < sorted_pairs.len()
            && sorted_pairs[i + usize::try_from(run_len).unwrap_or(0)] == (src, dst)
        {
            run_len += 1;
        }
        i += usize::try_from(run_len).unwrap_or(1);

        unique_directed_pairs += 1;
        if src == dst {
            *same_count_by_bank.entry(src).or_insert(0) += run_len;
        }

        let src_total = source_bank_counts.get(&src).copied().unwrap_or(run_len);
        let emp_prob = norm_zero(run_len as f64 / src_total as f64);

        if writer.is_some() {
            src_buf.push(src);
            dst_buf.push(dst);
            cnt_buf.push(run_len);
            prob_buf.push(emp_prob);

            if src_buf.len() >= DEFAULT_BATCH_SIZE {
                flush_bank_batch(
                    &mut writer,
                    &schema,
                    &mut src_buf,
                    &mut dst_buf,
                    &mut cnt_buf,
                    &mut prob_buf,
                )?;
            }
        }
    }

    if !src_buf.is_empty() {
        flush_bank_batch(
            &mut writer,
            &schema,
            &mut src_buf,
            &mut dst_buf,
            &mut cnt_buf,
            &mut prob_buf,
        )?;
    }
    if let Some(w) = writer {
        w.close()?;
    }

    let mut per_bank_same_rates: Vec<f64> = source_bank_counts
        .iter()
        .filter(|&(_, &cnt)| cnt > 0)
        .map(|(&bank, &cnt)| {
            let same = same_count_by_bank.get(&bank).copied().unwrap_or(0);
            norm_zero(same as f64 / cnt as f64)
        })
        .collect();
    per_bank_same_rates.sort_by(f64::total_cmp);

    let same_bank_rate = if total_rows == 0 {
        0.0
    } else {
        norm_zero(same_bank_count as f64 / total_rows as f64)
    };

    Ok(BankTransitionSummary {
        unique_source_banks: u64::try_from(source_bank_counts.len()).unwrap_or(u64::MAX),
        unique_dest_banks: u64::try_from(dest_bank_counts.len()).unwrap_or(u64::MAX),
        unique_directed_pairs,
        same_bank_count,
        same_bank_rate,
        dirichlet_alpha,
        per_bank_same_bank_rate_quantiles: QuantileGrid::from_sorted(&per_bank_same_rates),
    })
}

fn flush_bank_batch(
    writer: &mut Option<ArrowWriter<File>>,
    schema: &Arc<Schema>,
    src_buf: &mut Vec<u32>,
    dst_buf: &mut Vec<u32>,
    cnt_buf: &mut Vec<u64>,
    prob_buf: &mut Vec<f64>,
) -> Result<(), AdapterError> {
    if let Some(w) = writer.as_mut() {
        let cols: Vec<ArrayRef> = vec![
            Arc::new(UInt32Array::from(std::mem::take(src_buf))),
            Arc::new(UInt32Array::from(std::mem::take(dst_buf))),
            Arc::new(UInt64Array::from(std::mem::take(cnt_buf))),
            Arc::new(Float64Array::from(std::mem::take(prob_buf))),
        ];
        let batch = RecordBatch::try_new(Arc::clone(schema), cols)?;
        w.write(&batch)?;
    }
    Ok(())
}

/// Lockstep row cursor over `labels.parquet` enforcing `INV-S5` across arbitrary batch sizes.
struct LabelCursor {
    reader: ParquetRecordBatchReader,
    batch: Option<RecordBatch>,
    row_idx: usize,
}

impl LabelCursor {
    fn open(path: &Path) -> Result<Self, AdapterError> {
        let file = File::open(path)?;
        let reader = ParquetRecordBatchReaderBuilder::try_new(file)?
            .with_batch_size(DEFAULT_BATCH_SIZE)
            .build()?;
        Ok(Self {
            reader,
            batch: None,
            row_idx: 0,
        })
    }

    fn next_row(&mut self) -> Result<Option<(u64, u64, bool)>, AdapterError> {
        loop {
            if let Some(b) = &self.batch
                && self.row_idx < b.num_rows()
            {
                let row_col = downcast_u64(b, "source_row_index")?;
                let tx_col = downcast_u64(b, "transaction_id")?;
                let fraud_col = downcast_bool(b, "is_fraud")?;
                let i = self.row_idx;
                self.row_idx += 1;
                return Ok(Some((
                    row_col.value(i),
                    tx_col.value(i),
                    fraud_col.value(i),
                )));
            }
            match self.reader.next() {
                Some(Ok(next_batch)) => {
                    self.batch = Some(next_batch);
                    self.row_idx = 0;
                }
                Some(Err(err)) => return Err(AdapterError::Arrow(err)),
                None => return Ok(None),
            }
        }
    }
}

/// Convenience wrapper invoking [`run_full_profiler`] without optional companion raw files.
pub fn run_numeric_categorical_profiler(
    processed_dir: &Path,
    adapter_cfg: &AdapterConfig,
    profile_cfg: &ProfileConfig,
    out_dir: &Path,
) -> Result<ProfileArtifacts, AdapterError> {
    run_full_profiler(processed_dir, None, adapter_cfg, profile_cfg, out_dir)
}

/// Runs the complete two-pass statistical profiler (`docs/PROFILE_SPEC.md`) over `processed_dir`
/// (plus optional companion files in `raw_dir`) and writes deterministic artifacts into `out_dir`.
pub fn run_full_profiler(
    processed_dir: &Path,
    raw_dir: Option<&Path>,
    adapter_cfg: &AdapterConfig,
    profile_cfg: &ProfileConfig,
    out_dir: &Path,
) -> Result<ProfileArtifacts, AdapterError> {
    let start = Instant::now();
    adapter_cfg.validate()?;
    profile_cfg.validate()?;

    let meta_path = processed_dir.join("dataset_meta.json");
    let meta: DatasetMeta = serde_json::from_str(&fs::read_to_string(&meta_path)?)?;

    let span = info_span!(
        "profile_full",
        dataset = %meta.dataset_name,
        rows = meta.accepted_rows
    );
    let _enter = span.enter();

    let currency_table = adapter_cfg.currency_table()?;
    let mut exponents: BTreeMap<String, u8> = BTreeMap::new();
    for spec in adapter_cfg.currencies.values() {
        let code = CurrencyCode::new(&spec.code).map_err(|e| {
            AdapterError::ProfileAlignment(format!("invalid currency code in config: {e}"))
        })?;
        let exp = currency_table
            .get(&code)
            .map_or(spec.exponent, |c| c.exponent);
        exponents.insert(spec.code.clone(), exp);
    }

    let normal_dir = out_dir.join("normal");
    let laundering_dir = out_dir.join("laundering");
    fs::create_dir_all(&normal_dir)?;
    fs::create_dir_all(&laundering_dir)?;

    let tx_parquet = processed_dir.join("transactions.parquet");
    let lbl_parquet = processed_dir.join("labels.parquet");

    // --- PASS 1: Numeric + Categorical (freed before Pass 2 to cap peak RSS) ---
    info!(
        dataset = %meta.dataset_name,
        expected_rows = meta.accepted_rows,
        "pass 1/2: streaming numeric and categorical profiling"
    );
    let (
        normal_row_count,
        laundering_row_count,
        normal_numeric,
        normal_categorical,
        fraud_numeric,
        fraud_categorical,
    ) = run_pass1_numeric_categorical(
        &tx_parquet,
        &lbl_parquet,
        &exponents,
        profile_cfg,
        &normal_dir.join("bank_transitions.parquet"),
    )?;

    // --- PASS 2: Temporal + Account + Relational ---
    info!(
        normal_rows = normal_row_count,
        laundering_rows = laundering_row_count,
        "pass 2/2: streaming temporal, account, and relational profiling"
    );
    let all_formats: Vec<String> = adapter_cfg.payment_formats.values().cloned().collect();
    let all_currencies: Vec<String> = exponents.keys().cloned().collect();

    let mut tracker = AccountTracker::new(&all_formats, &all_currencies);
    let cap_normal = usize::try_from(normal_row_count).unwrap_or(0);
    let mut global_timestamps: Vec<i64> = Vec::with_capacity(cap_normal);
    let mut sender_timestamps: Vec<(u32, i64)> = Vec::with_capacity(cap_normal);
    let mut edges: Vec<(u32, u32)> = Vec::with_capacity(cap_normal);

    let mut fraud_self_loops = 0_u64;
    let mut fraud_same_bank = 0_u64;
    let mut fraud_accounts: BTreeSet<u64> = BTreeSet::new();

    let tx_reader = ParquetRecordBatchReaderBuilder::try_new(File::open(&tx_parquet)?)?
        .with_batch_size(DEFAULT_BATCH_SIZE)
        .build()?;
    let mut label_cursor = LabelCursor::open(&lbl_parquet)?;
    let mut processed_rows = 0_u64;

    for batch_res in tx_reader {
        let batch = batch_res?;
        let tx_ids = downcast_u64(&batch, "transaction_id")?;
        let src_rows = downcast_u64(&batch, "source_row_index")?;
        let timestamps = downcast_i64(&batch, "timestamp_epoch_secs")?;
        let src_banks = downcast_u32(&batch, "source_bank")?;
        let src_accs = downcast_u64(&batch, "source_account")?;
        let dst_banks = downcast_u32(&batch, "destination_bank")?;
        let dst_accs = downcast_u64(&batch, "destination_account")?;
        let sent_minor = downcast_i64(&batch, "amount_sent_minor")?;
        let curr_sent = downcast_utf8(&batch, "currency_sent")?;
        let recv_minor = downcast_i64(&batch, "amount_received_minor")?;
        let curr_recv = downcast_utf8(&batch, "currency_received")?;
        let pay_fmt = downcast_utf8(&batch, "payment_format")?;

        for i in 0..batch.num_rows() {
            let Some((lbl_row_idx, lbl_tx_id, is_fraud)) = label_cursor.next_row()? else {
                return Err(AdapterError::ProfileAlignment(format!(
                    "labels.parquet ended early in pass 2 at row {processed_rows}"
                )));
            };
            if tx_ids.value(i) != lbl_tx_id || src_rows.value(i) != lbl_row_idx {
                return Err(AdapterError::ProfileAlignment(format!(
                    "INV-S5 mismatch in pass 2 at row {processed_rows}"
                )));
            }

            let ts = timestamps.value(i);
            let sb = src_banks.value(i);
            let sa = src_accs.value(i);
            let db = dst_banks.value(i);
            let da = dst_accs.value(i);

            if is_fraud {
                if sa == da {
                    fraud_self_loops += 1;
                }
                if sb == db {
                    fraud_same_bank += 1;
                }
                fraud_accounts.insert(sa);
                fraud_accounts.insert(da);
            } else {
                let (u, v) = tracker.record_normal_tx(
                    ts,
                    sb,
                    sa,
                    db,
                    da,
                    sent_minor.value(i),
                    curr_sent.value(i),
                    recv_minor.value(i),
                    curr_recv.value(i),
                    pay_fmt.value(i),
                );
                global_timestamps.push(ts);
                sender_timestamps.push((u, ts));
                edges.push((u, v));
            }

            processed_rows += 1;
            if processed_rows.is_multiple_of(profile_cfg.progress_log_interval) {
                info!(processed_rows, "pass 2 profiling progress");
            }
        }
    }

    if label_cursor.next_row()?.is_some() {
        return Err(AdapterError::ProfileAlignment(
            "labels.parquet has extra trailing rows in pass 2".to_string(),
        ));
    }

    let deg_path = normal_dir.join("degree_distributions.parquet");
    let mult_path = normal_dir.join("pair_multiplicity.parquet");
    let wcc_path = normal_dir.join("wcc_sizes.parquet");
    let acc_path = normal_dir.join("account_summary.parquet");
    let ts_path = normal_dir.join("temporal_series.parquet");

    debug!("finalizing relational metrics and graph sidecars");
    let rel_out = finalize_relational_profile(
        &tracker.accounts,
        edges,
        profile_cfg.compute_clustering,
        profile_cfg.clustering_sample_size,
        profile_cfg.compute_communities,
        profile_cfg.subsampling_seed,
        &deg_path,
        &mult_path,
        &wcc_path,
    )?;

    debug!("finalizing account summaries and activity-class binning");
    let (account_profile, account_classes, active_spans) = tracker.finalize(
        &rel_out.distinct_out,
        &rel_out.distinct_in,
        &exponents,
        profile_cfg.num_activity_classes,
        &acc_path,
    )?;
    drop(tracker);

    debug!("finalizing temporal series, inter-arrivals, and burstiness");
    let temporal_profile = finalize_temporal_profile(
        meta.time_resolution.clone(),
        global_timestamps,
        sender_timestamps,
        &account_classes,
        active_spans,
        &ts_path,
    )?;

    // --- Optional companion files (accounts + patterns) ---
    let mut companion_accounts = None;
    let mut companion_accounts_sha256 = None;
    let mut patterns = None;

    if let Some(rdir) = raw_dir {
        if let Some(ref acc_filename) = adapter_cfg.companion.accounts_file
            && let Some(resolved) = resolve_companion_file(rdir, acc_filename)
        {
            info!(path = %resolved.display(), "parsing optional companion accounts file");
            let parsed = parse_companion_accounts(&resolved, meta.unique_accounts, profile_cfg)?;
            companion_accounts_sha256 = Some(parsed.file_sha256.clone());
            companion_accounts = Some(parsed);
        }
        if let Some(ref pat_filename) = adapter_cfg.companion.patterns_file
            && let Some(resolved) = resolve_companion_file(rdir, pat_filename)
        {
            info!(path = %resolved.display(), "parsing optional companion patterns file (D08)");
            patterns = Some(parse_patterns_file(
                &resolved,
                adapter_cfg,
                laundering_row_count,
            )?);
        }
    }

    // --- Sidecar hashes & deterministic JSON artifacts ---
    let mut normal_sidecars = BTreeMap::new();
    for filename in [
        "account_summary.parquet",
        "bank_transitions.parquet",
        "degree_distributions.parquet",
        "pair_multiplicity.parquet",
        "temporal_series.parquet",
        "wcc_sizes.parquet",
    ] {
        normal_sidecars.insert(
            filename.to_string(),
            sha256_file(&normal_dir.join(filename))?,
        );
    }

    let build = BuildInfo::current();
    let profile_config_hash = profile_cfg.canonical_hash()?;
    let total_tx_count = normal_row_count.saturating_add(laundering_row_count);

    let mut normal_profile = NormalProfile {
        header: ProfileHeader {
            profile_schema_version: PROFILE_SCHEMA_VERSION.to_string(),
            profiler_version: build.generator_version().to_string(),
            git_commit: build.git_commit().to_string(),
            dataset_name: meta.dataset_name.clone(),
            raw_file_sha256: meta.raw_file_sha256.clone(),
            adapter_config_hash: meta.config_canonical_hash.clone(),
            profile_config_hash: profile_config_hash.clone(),
            companion_accounts_sha256: companion_accounts_sha256.clone(),
            normal_row_count,
            laundering_row_count,
            time_resolution: meta.time_resolution.clone(),
            subsampling_seed: profile_cfg.subsampling_seed,
            sidecar_hashes: normal_sidecars,
            profile_content_hash: String::new(),
        },
        numeric: normal_numeric,
        categorical: normal_categorical,
        temporal: temporal_profile,
        account: account_profile,
        relational: rel_out.profile,
        companion_accounts,
    };
    normal_profile.header.profile_content_hash = canonical_struct_sha256(&normal_profile)?;

    let prevalence_rate = if total_tx_count == 0 {
        0.0
    } else {
        norm_zero(laundering_row_count as f64 / total_tx_count as f64)
    };
    let laundering_self_loop_rate = if laundering_row_count == 0 {
        0.0
    } else {
        norm_zero(fraud_self_loops as f64 / laundering_row_count as f64)
    };
    let laundering_same_bank_rate = if laundering_row_count == 0 {
        0.0
    } else {
        norm_zero(fraud_same_bank as f64 / laundering_row_count as f64)
    };

    let mut laundering_profile = LaunderingProfile {
        header: ProfileHeader {
            profile_schema_version: PROFILE_SCHEMA_VERSION.to_string(),
            profiler_version: build.generator_version().to_string(),
            git_commit: build.git_commit().to_string(),
            dataset_name: meta.dataset_name,
            raw_file_sha256: meta.raw_file_sha256,
            adapter_config_hash: meta.config_canonical_hash,
            profile_config_hash,
            companion_accounts_sha256,
            normal_row_count,
            laundering_row_count,
            time_resolution: meta.time_resolution,
            subsampling_seed: profile_cfg.subsampling_seed,
            sidecar_hashes: BTreeMap::new(),
            profile_content_hash: String::new(),
        },
        total_tx_count,
        prevalence_rate,
        numeric: fraud_numeric,
        categorical: fraud_categorical,
        laundering_self_loop_rate,
        laundering_same_bank_rate,
        unique_laundering_accounts: u64::try_from(fraud_accounts.len()).unwrap_or(u64::MAX),
        patterns,
    };
    laundering_profile.header.profile_content_hash = canonical_struct_sha256(&laundering_profile)?;

    fs::write(
        normal_dir.join("profile.json"),
        serde_json::to_string_pretty(&normal_profile)?,
    )?;
    fs::write(
        laundering_dir.join("laundering_profile.json"),
        serde_json::to_string_pretty(&laundering_profile)?,
    )?;

    let run_meta = ProfileRunMeta {
        computation_timestamp_utc: utc_now_rfc3339(),
        elapsed_ms: u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX),
        thread_count: 1,
    };
    let run_meta_json = serde_json::to_string_pretty(&run_meta)?;
    fs::write(normal_dir.join("profile_run_meta.json"), &run_meta_json)?;
    fs::write(
        laundering_dir.join("laundering_run_meta.json"),
        &run_meta_json,
    )?;

    info!(
        normal_rows = normal_row_count,
        laundering_rows = laundering_row_count,
        active_accounts = normal_profile.account.active_account_count,
        wcc_count = normal_profile.relational.wcc_count,
        elapsed_ms = run_meta.elapsed_ms,
        "full statistical profiling complete"
    );

    Ok(ProfileArtifacts {
        normal: normal_profile,
        laundering: laundering_profile,
    })
}

fn run_pass1_numeric_categorical(
    tx_parquet: &Path,
    lbl_parquet: &Path,
    exponents: &BTreeMap<String, u8>,
    profile_cfg: &ProfileConfig,
    normal_bank_path: &Path,
) -> Result<
    (
        u64,
        u64,
        NumericProfile,
        CategoricalProfile,
        NumericProfile,
        CategoricalProfile,
    ),
    AdapterError,
> {
    let tx_reader = ParquetRecordBatchReaderBuilder::try_new(File::open(tx_parquet)?)?
        .with_batch_size(DEFAULT_BATCH_SIZE)
        .build()?;
    let mut label_cursor = LabelCursor::open(lbl_parquet)?;

    let mut normal_acc = SubsetAccumulator::default();
    let mut fraud_acc = SubsetAccumulator::default();
    let mut processed_rows = 0_u64;

    for batch_res in tx_reader {
        let batch = batch_res?;
        let tx_ids = downcast_u64(&batch, "transaction_id")?;
        let src_rows = downcast_u64(&batch, "source_row_index")?;
        let src_banks = downcast_u32(&batch, "source_bank")?;
        let dst_banks = downcast_u32(&batch, "destination_bank")?;
        let sent_minor = downcast_i64(&batch, "amount_sent_minor")?;
        let curr_sent = downcast_utf8(&batch, "currency_sent")?;
        let recv_minor = downcast_i64(&batch, "amount_received_minor")?;
        let curr_recv = downcast_utf8(&batch, "currency_received")?;
        let pay_fmt = downcast_utf8(&batch, "payment_format")?;

        for i in 0..batch.num_rows() {
            let Some((lbl_row_idx, lbl_tx_id, is_fraud)) = label_cursor.next_row()? else {
                return Err(AdapterError::ProfileAlignment(format!(
                    "labels.parquet ended early in pass 1 at row {processed_rows}"
                )));
            };
            let tx_id = tx_ids.value(i);
            let row_idx = src_rows.value(i);
            if tx_id != lbl_tx_id || row_idx != lbl_row_idx {
                return Err(AdapterError::ProfileAlignment(format!(
                    "INV-S5 mismatch at row {processed_rows}: tx=({row_idx},{tx_id}) vs label=({lbl_row_idx},{lbl_tx_id})"
                )));
            }

            let cs = curr_sent.value(i);
            let cr = curr_recv.value(i);
            let exp_s = *exponents.get(cs).ok_or_else(|| {
                AdapterError::ProfileAlignment(format!("unregistered currency_sent `{cs}`"))
            })?;
            let exp_r = *exponents.get(cr).ok_or_else(|| {
                AdapterError::ProfileAlignment(format!("unregistered currency_received `{cr}`"))
            })?;

            let target = if is_fraud {
                &mut fraud_acc
            } else {
                &mut normal_acc
            };
            target.record_row(
                src_banks.value(i),
                dst_banks.value(i),
                sent_minor.value(i),
                cs,
                exp_s,
                recv_minor.value(i),
                cr,
                exp_r,
                pay_fmt.value(i),
            );

            processed_rows += 1;
            if processed_rows.is_multiple_of(profile_cfg.progress_log_interval) {
                info!(
                    processed_rows,
                    normal_rows = normal_acc.row_count,
                    laundering_rows = fraud_acc.row_count,
                    "pass 1 profiling progress"
                );
            }
        }
    }

    if label_cursor.next_row()?.is_some() {
        return Err(AdapterError::ProfileAlignment(
            "labels.parquet has extra trailing rows beyond transactions.parquet".to_string(),
        ));
    }

    let normal_row_count = normal_acc.row_count;
    let laundering_row_count = fraud_acc.row_count;

    debug!("finalizing normal numeric and categorical profile");
    let (normal_numeric, normal_categorical) =
        normal_acc.finalize(exponents, profile_cfg, Some(normal_bank_path))?;

    debug!("finalizing isolated laundering numeric and categorical profile");
    let (fraud_numeric, fraud_categorical) = fraud_acc.finalize(exponents, profile_cfg, None)?;

    Ok((
        normal_row_count,
        laundering_row_count,
        normal_numeric,
        normal_categorical,
        fraud_numeric,
        fraud_categorical,
    ))
}

fn downcast_u64<'a>(batch: &'a RecordBatch, name: &str) -> Result<&'a UInt64Array, AdapterError> {
    batch
        .column_by_name(name)
        .and_then(|c| c.as_any().downcast_ref::<UInt64Array>())
        .ok_or_else(|| AdapterError::ProfileAlignment(format!("missing UInt64 column `{name}`")))
}

fn downcast_u32<'a>(batch: &'a RecordBatch, name: &str) -> Result<&'a UInt32Array, AdapterError> {
    batch
        .column_by_name(name)
        .and_then(|c| c.as_any().downcast_ref::<UInt32Array>())
        .ok_or_else(|| AdapterError::ProfileAlignment(format!("missing UInt32 column `{name}`")))
}

fn downcast_i64<'a>(batch: &'a RecordBatch, name: &str) -> Result<&'a Int64Array, AdapterError> {
    batch
        .column_by_name(name)
        .and_then(|c| c.as_any().downcast_ref::<Int64Array>())
        .ok_or_else(|| AdapterError::ProfileAlignment(format!("missing Int64 column `{name}`")))
}

fn downcast_utf8<'a>(batch: &'a RecordBatch, name: &str) -> Result<&'a StringArray, AdapterError> {
    batch
        .column_by_name(name)
        .and_then(|c| c.as_any().downcast_ref::<StringArray>())
        .ok_or_else(|| AdapterError::ProfileAlignment(format!("missing Utf8 column `{name}`")))
}

fn downcast_bool<'a>(batch: &'a RecordBatch, name: &str) -> Result<&'a BooleanArray, AdapterError> {
    batch
        .column_by_name(name)
        .and_then(|c| c.as_any().downcast_ref::<BooleanArray>())
        .ok_or_else(|| AdapterError::ProfileAlignment(format!("missing Boolean column `{name}`")))
}

fn canonical_struct_sha256<T: serde::Serialize>(val: &T) -> Result<String, AdapterError> {
    let json_val = serde_json::to_value(val)?;
    let canonical = canonicalize_json(json_val);
    let bytes = serde_json::to_vec(&canonical)?;
    let digest = Sha256::digest(&bytes);
    Ok(format!("{digest:x}"))
}

fn sha256_file(path: &Path) -> Result<String, AdapterError> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0_u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn utc_now_rfc3339() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0_i64, |d| i64::try_from(d.as_secs()).unwrap_or(0));
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let hour = sod / 3_600;
    let minute = (sod % 3_600) / 60;
    let second = sod % 60;

    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use tempfile::TempDir;

    use super::*;
    use crate::engine::convert_csv;

    fn repo_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
    }

    fn write_hand_computed_fixture_csv(path: &Path) {
        // 8 normal rows + 2 laundering rows across 2 days & 2 weakly connected components:
        // Component 1: {A1, A2, A3, A4}
        //   - A1 -> A2 (x2, repeated pair), A1 -> A3, A3 -> A1 (reciprocal pair), A3 -> A2,
        //     A1 -> A4, A4 -> A1 (reciprocal), A1 -> A1 (self-loop)
        //   - A2 appears under B1 and B2 -> multi_bank_flag = true
        // Component 2: {A5, A6}
        //   - A5 -> A6 (day 2, 2022/09/02 = Friday -> dow=4)
        // Note: 2022/09/01 = Thursday -> dow=3
        let csv_body = "\
Timestamp,From Bank,Account,To Bank,Account,Amount Received,Receiving Currency,Amount Paid,Payment Currency,Payment Format,Is Laundering
2022/09/01 00:00,B1,A1,B1,A2,100.00,US Dollar,100.00,US Dollar,ACH,0
2022/09/01 00:05,B1,A1,B2,A3,10.00,US Dollar,10.00,US Dollar,ACH,0
2022/09/01 00:10,B2,A3,B1,A1,1000.00,US Dollar,1000.00,US Dollar,ACH,0
2022/09/01 00:15,B2,A3,B2,A2,1.00,US Dollar,1.00,US Dollar,ACH,0
2022/09/01 00:20,B1,A1,B3,A4,0.00,US Dollar,0.00,US Dollar,ACH,0
2022/09/01 00:25,B3,A4,B1,A1,120.50,US Dollar,100.00,Euro,Wire,0
2022/09/01 00:30,B1,A1,B1,A1,50.00,US Dollar,50.00,US Dollar,Reinvestment,0
2022/09/02 12:00,B4,A5,B4,A6,25.00,US Dollar,25.00,US Dollar,Cash,0
2022/09/01 00:35,B1,A1,B2,A3,999999.99,US Dollar,999999.99,US Dollar,ACH,1
2022/09/01 00:40,B2,A3,B2,A3,500.00,Euro,500.00,Euro,Wire,1
";
        fs::write(path, csv_body).unwrap();
    }

    #[test]
    fn full_profiler_matches_hand_computed_temporal_account_relational_and_is_byte_identical() {
        let root = repo_root();
        let adapter_cfg =
            AdapterConfig::from_path(&root.join("configs/adapters/ibm_aml_hi_small.toml")).unwrap();
        let mut profile_cfg = ProfileConfig::from_path(&root.join("configs/profile.toml")).unwrap();
        profile_cfg.min_stratum_size = 1;
        profile_cfg.rare_prob_threshold = 0.20;
        profile_cfg.rare_min_count = 2;
        profile_cfg.num_activity_classes = 3;

        let work = TempDir::new().unwrap();
        let raw_dir = work.path().join("raw");
        fs::create_dir_all(&raw_dir).unwrap();
        let raw_csv = raw_dir.join("fixture.csv");
        let processed = work.path().join("processed");
        let out_a = work.path().join("profile_a");
        let out_b = work.path().join("profile_b");

        write_hand_computed_fixture_csv(&raw_csv);
        let conv = convert_csv(&raw_csv, &adapter_cfg, &processed, 4).unwrap();
        assert_eq!(conv.meta.accepted_rows, 10);

        let res_a = run_full_profiler(
            &processed,
            Some(&raw_dir),
            &adapter_cfg,
            &profile_cfg,
            &out_a,
        )
        .unwrap();
        let res_b = run_full_profiler(
            &processed,
            Some(&raw_dir),
            &adapter_cfg,
            &profile_cfg,
            &out_b,
        )
        .unwrap();

        // 1. Strict D08 split + laundering summary
        assert_eq!(res_a.normal.header.normal_row_count, 8);
        assert_eq!(res_a.normal.header.laundering_row_count, 2);
        assert!((res_a.laundering.prevalence_rate - 0.2).abs() < 1e-12);
        assert!((res_a.laundering.laundering_self_loop_rate - 0.5).abs() < 1e-12);
        assert!((res_a.laundering.laundering_same_bank_rate - 0.5).abs() < 1e-12);
        assert_eq!(res_a.laundering.unique_laundering_accounts, 2);

        // 2. Temporal checks (7 txs on Thu 00:xx UTC, 1 tx on Fri 12:00 UTC)
        let t = &res_a.normal.temporal;
        assert_eq!(t.day_buckets, 2);
        assert_eq!(t.hour_buckets, 2);
        assert_eq!(t.hour_of_day.counts[0], 7);
        assert_eq!(t.hour_of_day.counts[12], 1);
        assert_eq!(t.day_of_week.counts[3], 7); // Thursday
        assert_eq!(t.day_of_week.counts[4], 1); // Friday
        assert_eq!(t.global_inter_arrival.count, 7);
        assert_eq!(t.global_inter_arrival.zero_dt_count, 0);

        // 3. Account checks (6 active normal accounts; A2 appears at B1 and B2 -> 1 multi-bank)
        let a = &res_a.normal.account;
        assert_eq!(a.active_account_count, 6);
        assert_eq!(a.multi_bank_account_count, 1);
        assert!((a.multi_bank_account_rate - 1.0 / 6.0).abs() < 1e-12);
        assert!(a.num_activity_classes >= 1 && a.num_activity_classes <= 3);
        let class_acc_sum: u64 = a.activity_classes.iter().map(|c| c.account_count).sum();
        assert_eq!(class_acc_sum, 6);

        // 4. Relational checks
        // Normal edges (8 total, 8 unique pairs: A1->A2, A1->A3, A3->A1, A3->A2, A1->A4, A4->A1, A1->A1, A5->A6)
        // Non-self unique = 7; reciprocal pairs: A1<->A3 (2) and A1<->A4 (2) => 4 / 7
        // WCCs: {A1,A2,A3,A4} (size 4) and {A5,A6} (size 2) => 2 components, giant = 4/6
        let r = &res_a.normal.relational;
        assert_eq!(r.node_count, 6);
        assert_eq!(r.edge_multiset_count, 8);
        assert_eq!(r.unique_directed_pairs, 8);
        assert_eq!(r.self_loop_count, 1);
        assert!((r.self_loop_rate - 1.0 / 8.0).abs() < 1e-12);
        assert_eq!(r.non_self_unique_edges, 7);
        assert_eq!(r.reciprocal_unique_edges, 4);
        assert!((r.edge_reciprocity.unwrap() - 4.0 / 7.0).abs() < 1e-12);
        assert!((r.volume_reciprocity.unwrap() - 4.0 / 7.0).abs() < 1e-12);
        assert_eq!(r.wcc_count, 2);
        assert_eq!(r.giant_component_size, 4);
        assert!((r.giant_component_fraction - 4.0 / 6.0).abs() < 1e-12);
        assert!(r.clustering.is_none());

        // 5. All 6 Parquet sidecars recorded and byte-identical across runs (D12)
        assert_eq!(res_a.normal.header.sidecar_hashes.len(), 6);
        assert_eq!(res_a, res_b);
        assert_eq!(
            fs::read(out_a.join("normal/profile.json")).unwrap(),
            fs::read(out_b.join("normal/profile.json")).unwrap()
        );
        assert_eq!(
            fs::read(out_a.join("laundering/laundering_profile.json")).unwrap(),
            fs::read(out_b.join("laundering/laundering_profile.json")).unwrap()
        );
        for sidecar in res_a.normal.header.sidecar_hashes.keys() {
            assert_eq!(
                fs::read(out_a.join("normal").join(sidecar)).unwrap(),
                fs::read(out_b.join("normal").join(sidecar)).unwrap()
            );
        }
    }
}
