//! Memory-efficient per-account accumulator, deterministic activity-class quantile binning,
//! `account_summary.parquet` writer, and per-currency account volume distributions
//! (`docs/PROFILE_SPEC.md` Section 6).

use std::collections::BTreeMap;
use std::fs::File;
use std::path::Path;
use std::sync::Arc;

use arrow_array::{
    ArrayRef, BooleanArray, Int64Array, RecordBatch, StringArray, UInt8Array, UInt32Array,
    UInt64Array,
};
use arrow_schema::{DataType, Field, Schema};
use parquet::arrow::ArrowWriter;
use parquet::basic::Compression;
use parquet::file::properties::WriterProperties;
use serde::{Deserialize, Serialize};

use crate::engine::DEFAULT_BATCH_SIZE;
use crate::error::AdapterError;
use crate::profile::numeric::{
    NeumaierSum, QuantileGrid, neumaier_sum_slice, norm_zero, quantile_r_type7,
};

/// Arrow schema for `account_summary.parquet` (`docs/PROFILE_SPEC.md` Section 6.1).
#[must_use]
pub fn account_summary_arrow_schema() -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new("account_id", DataType::UInt64, false),
        Field::new("home_bank", DataType::UInt32, false),
        Field::new("multi_bank_flag", DataType::Boolean, false),
        Field::new("tx_out_count", DataType::UInt64, false),
        Field::new("tx_in_count", DataType::UInt64, false),
        Field::new("total_tx_count", DataType::UInt64, false),
        Field::new("distinct_out_counterparties", DataType::UInt64, false),
        Field::new("distinct_in_counterparties", DataType::UInt64, false),
        Field::new("first_seen_epoch_secs", DataType::Int64, false),
        Field::new("last_seen_epoch_secs", DataType::Int64, false),
        Field::new("active_span_secs", DataType::Int64, false),
        Field::new("preferred_format", DataType::Utf8, false),
        Field::new("preferred_currency", DataType::Utf8, false),
        Field::new("activity_class", DataType::UInt8, false),
    ]))
}

/// Summary of one quantile-binned account activity class (`docs/PROFILE_SPEC.md` 6.3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActivityClassSummary {
    /// Zero-based class index `0..num_activity_classes`.
    pub class_id: u8,
    /// Minimum observed `total_tx_count` among accounts in this class.
    pub min_count: u64,
    /// Maximum observed `total_tx_count` among accounts in this class.
    pub max_count: u64,
    /// Number of active accounts assigned to this class.
    pub account_count: u64,
    /// Fraction of active accounts assigned to this class.
    pub account_share: f64,
    /// Sum of `total_tx_count` across accounts in this class.
    pub tx_count_sum: u64,
    /// Fraction of total account-transaction participations in this class.
    pub tx_share: f64,
}

/// Distributional summary of per-account total volume in major units for one currency (`6.2`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountVolumeStats {
    /// Accounts with strictly positive total volume in this currency.
    pub active_account_count: u64,
    /// Mean per-account total major-unit volume.
    pub mean_major: f64,
    /// Unbiased sample standard deviation (`ddof = 1`) in major units.
    pub std_major: Option<f64>,
    /// Exact 13-point R Type 7 quantile grid in major units.
    pub quantiles_major: QuantileGrid,
}

/// Complete account-level section of `normal/profile.json` (`docs/PROFILE_SPEC.md` Section 6).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AccountProfile {
    /// Total distinct active normal accounts written to `account_summary.parquet`.
    pub active_account_count: u64,
    /// Accounts observed under more than one distinct bank ID.
    pub multi_bank_account_count: u64,
    /// Fraction of active accounts observed under more than one bank ID.
    pub multi_bank_account_rate: f64,
    /// Requested number of activity classes from `configs/profile.toml`.
    pub target_activity_classes: u8,
    /// Effective number of activity classes after deduplicating tied quantile cutpoints.
    pub num_activity_classes: u8,
    /// Strictly increasing upper-bound cutpoints separating adjacent activity classes.
    pub activity_class_cutpoints: Vec<u64>,
    /// Per-class account counts, bounds, and transaction shares.
    pub activity_classes: Vec<ActivityClassSummary>,
    /// Per-currency distribution of per-account total outgoing major-unit volumes.
    pub per_currency_out_volume: BTreeMap<String, AccountVolumeStats>,
    /// Per-currency distribution of per-account total incoming major-unit volumes.
    pub per_currency_in_volume: BTreeMap<String, AccountVolumeStats>,
}

/// Inline single-key frequency counter avoiding heap allocation for ~95%+ of accounts.
#[derive(Debug, Clone, Default)]
enum SmallCountMap<K: Ord + Copy> {
    #[default]
    Empty,
    Single(K, u64),
    Multi(BTreeMap<K, u64>),
}

impl<K: Ord + Copy> SmallCountMap<K> {
    fn inc(&mut self, key: K) {
        match self {
            Self::Empty => *self = Self::Single(key, 1),
            Self::Single(k, cnt) => {
                if *k == key {
                    *cnt += 1;
                } else {
                    let mut map = BTreeMap::new();
                    map.insert(*k, *cnt);
                    map.insert(key, 1);
                    *self = Self::Multi(map);
                }
            }
            Self::Multi(map) => {
                *map.entry(key).or_insert(0) += 1;
            }
        }
    }

    fn distinct_len(&self) -> usize {
        match self {
            Self::Empty => 0,
            Self::Single(_, _) => 1,
            Self::Multi(map) => map.len(),
        }
    }

    /// Returns the modal key; ties break by smallest key (`Ord`).
    fn mode(&self) -> Option<K> {
        match self {
            Self::Empty => None,
            Self::Single(k, _) => Some(*k),
            Self::Multi(map) => {
                let mut best: Option<(K, u64)> = None;
                for (&k, &cnt) in map {
                    match best {
                        None => best = Some((k, cnt)),
                        Some((_, best_cnt)) if cnt > best_cnt => best = Some((k, cnt)),
                        _ => {}
                    }
                }
                best.map(|(k, _)| k)
            }
        }
    }
}

/// Inline single-currency minor-unit sum accumulator (`i128` avoids overflow across 5M rows).
#[derive(Debug, Clone, Default)]
enum SmallAmountMap {
    #[default]
    Empty,
    Single(u16, i128),
    Multi(BTreeMap<u16, i128>),
}

impl SmallAmountMap {
    fn add(&mut self, curr_idx: u16, minor: i64) {
        let delta = i128::from(minor);
        match self {
            Self::Empty => *self = Self::Single(curr_idx, delta),
            Self::Single(k, sum) => {
                if *k == curr_idx {
                    *sum += delta;
                } else {
                    let mut map = BTreeMap::new();
                    map.insert(*k, *sum);
                    map.insert(curr_idx, delta);
                    *self = Self::Multi(map);
                }
            }
            Self::Multi(map) => {
                *map.entry(curr_idx).or_insert(0) += delta;
            }
        }
    }

    fn for_each<F: FnMut(u16, i128)>(&self, mut f: F) {
        match self {
            Self::Empty => {}
            Self::Single(k, sum) => f(*k, *sum),
            Self::Multi(map) => {
                for (&k, &sum) in map {
                    f(k, sum);
                }
            }
        }
    }
}

/// Per-account compact accumulator indexed by dense vertex index `0..V`.
#[derive(Debug, Clone)]
pub(crate) struct AccountAccum {
    banks: SmallCountMap<u32>,
    out_formats: SmallCountMap<u16>,
    in_formats: SmallCountMap<u16>,
    out_currencies: SmallCountMap<u16>,
    in_currencies: SmallCountMap<u16>,
    out_amounts: SmallAmountMap,
    in_amounts: SmallAmountMap,
    pub(crate) tx_out_count: u64,
    pub(crate) tx_in_count: u64,
    pub(crate) first_seen: i64,
    pub(crate) last_seen: i64,
}

impl AccountAccum {
    fn new(first_ts: i64) -> Self {
        Self {
            banks: SmallCountMap::Empty,
            out_formats: SmallCountMap::Empty,
            in_formats: SmallCountMap::Empty,
            out_currencies: SmallCountMap::Empty,
            in_currencies: SmallCountMap::Empty,
            out_amounts: SmallAmountMap::Empty,
            in_amounts: SmallAmountMap::Empty,
            tx_out_count: 0,
            tx_in_count: 0,
            first_seen: first_ts,
            last_seen: first_ts,
        }
    }

    fn touch_ts(&mut self, ts: i64) {
        if ts < self.first_seen {
            self.first_seen = ts;
        }
        if ts > self.last_seen {
            self.last_seen = ts;
        }
    }

    #[must_use]
    pub(crate) const fn total_tx_count(&self) -> u64 {
        self.tx_out_count.saturating_add(self.tx_in_count)
    }

    #[must_use]
    pub(crate) const fn active_span_secs(&self) -> i64 {
        self.last_seen.saturating_sub(self.first_seen)
    }
}

/// Dense interner for active normal accounts, currencies, and payment formats.
/// Pre-sorting string tables guarantees `u16` indices preserve exact lexicographic tie-breaking.
pub(crate) struct AccountTracker {
    id_to_idx: BTreeMap<u64, u32>,
    pub(crate) accounts: Vec<AccountAccum>,
    format_names: Vec<String>,
    format_to_idx: BTreeMap<String, u16>,
    currency_names: Vec<String>,
    currency_to_idx: BTreeMap<String, u16>,
}

impl AccountTracker {
    pub(crate) fn new(formats: &[String], currencies: &[String]) -> Self {
        let mut format_names = formats.to_vec();
        format_names.sort();
        format_names.dedup();
        let format_to_idx = format_names
            .iter()
            .enumerate()
            .map(|(i, s)| (s.clone(), u16::try_from(i).unwrap_or(u16::MAX)))
            .collect();

        let mut currency_names = currencies.to_vec();
        currency_names.sort();
        currency_names.dedup();
        let currency_to_idx = currency_names
            .iter()
            .enumerate()
            .map(|(i, s)| (s.clone(), u16::try_from(i).unwrap_or(u16::MAX)))
            .collect();

        Self {
            id_to_idx: BTreeMap::new(),
            accounts: Vec::new(),
            format_names,
            format_to_idx,
            currency_names,
            currency_to_idx,
        }
    }

    fn get_or_insert(&mut self, account_id: u64, ts: i64) -> u32 {
        if let Some(&idx) = self.id_to_idx.get(&account_id) {
            return idx;
        }
        let idx = u32::try_from(self.accounts.len()).unwrap_or(u32::MAX);
        self.accounts.push(AccountAccum::new(ts));
        self.id_to_idx.insert(account_id, idx);
        idx
    }

    fn format_idx(&self, fmt: &str) -> u16 {
        self.format_to_idx.get(fmt).copied().unwrap_or(0)
    }

    fn currency_idx(&self, curr: &str) -> u16 {
        self.currency_to_idx.get(curr).copied().unwrap_or(0)
    }

    /// Records one normal transaction and returns dense vertex indices `(src_idx, dst_idx)`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_normal_tx(
        &mut self,
        ts: i64,
        src_bank: u32,
        src_account: u64,
        dst_bank: u32,
        dst_account: u64,
        sent_minor: i64,
        curr_sent: &str,
        recv_minor: i64,
        curr_recv: &str,
        payment_format: &str,
    ) -> (u32, u32) {
        let fmt_idx = self.format_idx(payment_format);
        let cs_idx = self.currency_idx(curr_sent);
        let cr_idx = self.currency_idx(curr_recv);

        let u = self.get_or_insert(src_account, ts);
        if let Some(acc) = self
            .accounts
            .get_mut(usize::try_from(u).unwrap_or(usize::MAX))
        {
            acc.touch_ts(ts);
            acc.tx_out_count += 1;
            acc.banks.inc(src_bank);
            acc.out_formats.inc(fmt_idx);
            acc.out_currencies.inc(cs_idx);
            acc.out_amounts.add(cs_idx, sent_minor);
        }

        let v = self.get_or_insert(dst_account, ts);
        if let Some(acc) = self
            .accounts
            .get_mut(usize::try_from(v).unwrap_or(usize::MAX))
        {
            acc.touch_ts(ts);
            acc.tx_in_count += 1;
            acc.banks.inc(dst_bank);
            acc.in_formats.inc(fmt_idx);
            acc.in_currencies.inc(cr_idx);
            acc.in_amounts.add(cr_idx, recv_minor);
        }

        (u, v)
    }

    /// Computes deterministic activity classes (`Section 6.3`), writes `account_summary.parquet`
    /// sorted ascending by `account_id`, and returns `(AccountProfile, classes_by_dense_idx, spans)`.
    pub(crate) fn finalize(
        &self,
        distinct_out: &[u64],
        distinct_in: &[u64],
        exponents: &BTreeMap<String, u8>,
        target_activity_classes: u8,
        parquet_path: &Path,
    ) -> Result<(AccountProfile, Vec<u8>, Vec<i64>), AdapterError> {
        let num_accounts = self.accounts.len();
        if num_accounts == 0 {
            write_empty_account_summary_parquet(parquet_path)?;
            return Ok((
                AccountProfile {
                    target_activity_classes,
                    ..AccountProfile::default()
                },
                Vec::new(),
                Vec::new(),
            ));
        }

        // 1. Compute deterministic quantile cutpoints over total_tx_count (Section 6.3)
        let mut counts_f64: Vec<f64> = self
            .accounts
            .iter()
            .map(|a| a.total_tx_count() as f64)
            .collect();
        counts_f64.sort_by(f64::total_cmp);
        let max_total = counts_f64.last().copied().unwrap_or(0.0) as u64;

        let mut cutpoints: Vec<u64> = Vec::new();
        for j in 1..target_activity_classes {
            let p = f64::from(j) / f64::from(target_activity_classes);
            let q = quantile_r_type7(&counts_f64, p).floor() as u64;
            if q < max_total && cutpoints.last().copied() != Some(q) {
                cutpoints.push(q);
            }
        }
        drop(counts_f64);

        let num_classes = u8::try_from(cutpoints.len() + 1).unwrap_or(u8::MAX);
        let mut classes_by_dense_idx = vec![0_u8; num_accounts];
        let mut active_spans = Vec::with_capacity(num_accounts);

        // Class aggregate trackers
        let mut class_min = vec![u64::MAX; usize::from(num_classes)];
        let mut class_max = vec![0_u64; usize::from(num_classes)];
        let mut class_acc_cnt = vec![0_u64; usize::from(num_classes)];
        let mut class_tx_sum = vec![0_u64; usize::from(num_classes)];
        let mut total_participations = 0_u64;
        let mut multi_bank_account_count = 0_u64;

        // Per-currency positive account volume accumulators
        let mut out_vols_by_curr: BTreeMap<u16, Vec<f64>> = BTreeMap::new();
        let mut in_vols_by_curr: BTreeMap<u16, Vec<f64>> = BTreeMap::new();

        let currency_scales: Vec<f64> = self
            .currency_names
            .iter()
            .map(|c| {
                let exp = exponents.get(c).copied().unwrap_or(2);
                10_f64.powi(i32::from(exp))
            })
            .collect();

        for (dense_idx, acc) in self.accounts.iter().enumerate() {
            let total = acc.total_tx_count();
            let class_usize = cutpoints.partition_point(|&cut| total > cut);
            let class_id = u8::try_from(class_usize).unwrap_or(num_classes.saturating_sub(1));
            classes_by_dense_idx[dense_idx] = class_id;
            active_spans.push(acc.active_span_secs());

            if acc.banks.distinct_len() > 1 {
                multi_bank_account_count += 1;
            }

            let c_slot = usize::from(class_id);
            if total < class_min[c_slot] {
                class_min[c_slot] = total;
            }
            if total > class_max[c_slot] {
                class_max[c_slot] = total;
            }
            class_acc_cnt[c_slot] += 1;
            class_tx_sum[c_slot] = class_tx_sum[c_slot].saturating_add(total);
            total_participations = total_participations.saturating_add(total);

            acc.out_amounts.for_each(|c_idx, minor_sum| {
                if minor_sum > 0 {
                    let scale = currency_scales
                        .get(usize::from(c_idx))
                        .copied()
                        .unwrap_or(100.0);
                    out_vols_by_curr
                        .entry(c_idx)
                        .or_default()
                        .push(minor_sum as f64 / scale);
                }
            });
            acc.in_amounts.for_each(|c_idx, minor_sum| {
                if minor_sum > 0 {
                    let scale = currency_scales
                        .get(usize::from(c_idx))
                        .copied()
                        .unwrap_or(100.0);
                    in_vols_by_curr
                        .entry(c_idx)
                        .or_default()
                        .push(minor_sum as f64 / scale);
                }
            });
        }

        // 2. Write account_summary.parquet sorted ascending by account_id (id_to_idx is a BTreeMap)
        self.write_account_summary_parquet(
            distinct_out,
            distinct_in,
            &classes_by_dense_idx,
            parquet_path,
        )?;

        let active_account_count = u64::try_from(num_accounts).unwrap_or(u64::MAX);
        let multi_bank_account_rate =
            norm_zero(multi_bank_account_count as f64 / active_account_count as f64);

        let mut activity_classes = Vec::with_capacity(usize::from(num_classes));
        for c in 0..usize::from(num_classes) {
            let acc_c = class_acc_cnt[c];
            let tx_c = class_tx_sum[c];
            activity_classes.push(ActivityClassSummary {
                class_id: u8::try_from(c).unwrap_or(0),
                min_count: if acc_c == 0 { 0 } else { class_min[c] },
                max_count: class_max[c],
                account_count: acc_c,
                account_share: norm_zero(acc_c as f64 / active_account_count as f64),
                tx_count_sum: tx_c,
                tx_share: if total_participations == 0 {
                    0.0
                } else {
                    norm_zero(tx_c as f64 / total_participations as f64)
                },
            });
        }

        let per_currency_out_volume =
            summarize_currency_volumes(&self.currency_names, out_vols_by_curr);
        let per_currency_in_volume =
            summarize_currency_volumes(&self.currency_names, in_vols_by_curr);

        let profile = AccountProfile {
            active_account_count,
            multi_bank_account_count,
            multi_bank_account_rate,
            target_activity_classes,
            num_activity_classes: num_classes,
            activity_class_cutpoints: cutpoints,
            activity_classes,
            per_currency_out_volume,
            per_currency_in_volume,
        };

        Ok((profile, classes_by_dense_idx, active_spans))
    }

    fn write_account_summary_parquet(
        &self,
        distinct_out: &[u64],
        distinct_in: &[u64],
        classes_by_dense_idx: &[u8],
        parquet_path: &Path,
    ) -> Result<(), AdapterError> {
        let schema = account_summary_arrow_schema();
        let file = File::create(parquet_path)?;
        let props = WriterProperties::builder()
            .set_compression(Compression::SNAPPY)
            .build();
        let mut writer = ArrowWriter::try_new(file, Arc::clone(&schema), Some(props))?;

        let mut account_ids = Vec::with_capacity(DEFAULT_BATCH_SIZE);
        let mut home_banks = Vec::with_capacity(DEFAULT_BATCH_SIZE);
        let mut multi_bank_flags = Vec::with_capacity(DEFAULT_BATCH_SIZE);
        let mut tx_out_counts = Vec::with_capacity(DEFAULT_BATCH_SIZE);
        let mut tx_in_counts = Vec::with_capacity(DEFAULT_BATCH_SIZE);
        let mut total_tx_counts = Vec::with_capacity(DEFAULT_BATCH_SIZE);
        let mut dist_out_counts = Vec::with_capacity(DEFAULT_BATCH_SIZE);
        let mut dist_in_counts = Vec::with_capacity(DEFAULT_BATCH_SIZE);
        let mut first_seens = Vec::with_capacity(DEFAULT_BATCH_SIZE);
        let mut last_seens = Vec::with_capacity(DEFAULT_BATCH_SIZE);
        let mut active_spans = Vec::with_capacity(DEFAULT_BATCH_SIZE);
        let mut pref_formats = Vec::with_capacity(DEFAULT_BATCH_SIZE);
        let mut pref_currencies = Vec::with_capacity(DEFAULT_BATCH_SIZE);
        let mut activity_classes = Vec::with_capacity(DEFAULT_BATCH_SIZE);

        for (&acc_id, &dense_u32) in &self.id_to_idx {
            let dense = usize::try_from(dense_u32).unwrap_or(0);
            let Some(acc) = self.accounts.get(dense) else {
                continue;
            };

            let home_bank = acc.banks.mode().unwrap_or(1);
            let fmt_idx = acc
                .out_formats
                .mode()
                .or_else(|| acc.in_formats.mode())
                .unwrap_or(0);
            let curr_idx = acc
                .out_currencies
                .mode()
                .or_else(|| acc.in_currencies.mode())
                .unwrap_or(0);

            let pref_fmt = self
                .format_names
                .get(usize::from(fmt_idx))
                .cloned()
                .unwrap_or_default();
            let pref_curr = self
                .currency_names
                .get(usize::from(curr_idx))
                .cloned()
                .unwrap_or_default();

            account_ids.push(acc_id);
            home_banks.push(home_bank);
            multi_bank_flags.push(acc.banks.distinct_len() > 1);
            tx_out_counts.push(acc.tx_out_count);
            tx_in_counts.push(acc.tx_in_count);
            total_tx_counts.push(acc.total_tx_count());
            dist_out_counts.push(distinct_out.get(dense).copied().unwrap_or(0));
            dist_in_counts.push(distinct_in.get(dense).copied().unwrap_or(0));
            first_seens.push(acc.first_seen);
            last_seens.push(acc.last_seen);
            active_spans.push(acc.active_span_secs());
            pref_formats.push(pref_fmt);
            pref_currencies.push(pref_curr);
            activity_classes.push(classes_by_dense_idx.get(dense).copied().unwrap_or(0));

            if account_ids.len() >= DEFAULT_BATCH_SIZE {
                flush_account_batch(
                    &mut writer,
                    &schema,
                    &mut account_ids,
                    &mut home_banks,
                    &mut multi_bank_flags,
                    &mut tx_out_counts,
                    &mut tx_in_counts,
                    &mut total_tx_counts,
                    &mut dist_out_counts,
                    &mut dist_in_counts,
                    &mut first_seens,
                    &mut last_seens,
                    &mut active_spans,
                    &mut pref_formats,
                    &mut pref_currencies,
                    &mut activity_classes,
                )?;
            }
        }

        if !account_ids.is_empty() {
            flush_account_batch(
                &mut writer,
                &schema,
                &mut account_ids,
                &mut home_banks,
                &mut multi_bank_flags,
                &mut tx_out_counts,
                &mut tx_in_counts,
                &mut total_tx_counts,
                &mut dist_out_counts,
                &mut dist_in_counts,
                &mut first_seens,
                &mut last_seens,
                &mut active_spans,
                &mut pref_formats,
                &mut pref_currencies,
                &mut activity_classes,
            )?;
        }

        writer.close()?;
        Ok(())
    }
}

fn summarize_currency_volumes(
    currency_names: &[String],
    vols_by_curr: BTreeMap<u16, Vec<f64>>,
) -> BTreeMap<String, AccountVolumeStats> {
    let mut out = BTreeMap::new();
    for (c_idx, mut vals) in vols_by_curr {
        if vals.is_empty() {
            continue;
        }
        vals.sort_by(f64::total_cmp);
        let n = vals.len();
        let mean_major = norm_zero(neumaier_sum_slice(&vals) / n as f64);
        let std_major = if n >= 2 {
            let mut s = NeumaierSum::default();
            for &v in &vals {
                let d = v - mean_major;
                s.add(d * d);
            }
            Some(norm_zero((s.finish() / (n - 1) as f64).max(0.0).sqrt()))
        } else {
            None
        };
        if let Some(quantiles_major) = QuantileGrid::from_sorted(&vals) {
            let name = currency_names
                .get(usize::from(c_idx))
                .cloned()
                .unwrap_or_default();
            out.insert(
                name,
                AccountVolumeStats {
                    active_account_count: u64::try_from(n).unwrap_or(u64::MAX),
                    mean_major,
                    std_major,
                    quantiles_major,
                },
            );
        }
    }
    out
}

fn write_empty_account_summary_parquet(parquet_path: &Path) -> Result<(), AdapterError> {
    let schema = account_summary_arrow_schema();
    let file = File::create(parquet_path)?;
    let props = WriterProperties::builder()
        .set_compression(Compression::SNAPPY)
        .build();
    let writer = ArrowWriter::try_new(file, schema, Some(props))?;
    writer.close()?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn flush_account_batch(
    writer: &mut ArrowWriter<File>,
    schema: &Arc<Schema>,
    account_ids: &mut Vec<u64>,
    home_banks: &mut Vec<u32>,
    multi_bank_flags: &mut Vec<bool>,
    tx_out_counts: &mut Vec<u64>,
    tx_in_counts: &mut Vec<u64>,
    total_tx_counts: &mut Vec<u64>,
    dist_out_counts: &mut Vec<u64>,
    dist_in_counts: &mut Vec<u64>,
    first_seens: &mut Vec<i64>,
    last_seens: &mut Vec<i64>,
    active_spans: &mut Vec<i64>,
    pref_formats: &mut Vec<String>,
    pref_currencies: &mut Vec<String>,
    activity_classes: &mut Vec<u8>,
) -> Result<(), AdapterError> {
    let cols: Vec<ArrayRef> = vec![
        Arc::new(UInt64Array::from(std::mem::take(account_ids))),
        Arc::new(UInt32Array::from(std::mem::take(home_banks))),
        Arc::new(BooleanArray::from(std::mem::take(multi_bank_flags))),
        Arc::new(UInt64Array::from(std::mem::take(tx_out_counts))),
        Arc::new(UInt64Array::from(std::mem::take(tx_in_counts))),
        Arc::new(UInt64Array::from(std::mem::take(total_tx_counts))),
        Arc::new(UInt64Array::from(std::mem::take(dist_out_counts))),
        Arc::new(UInt64Array::from(std::mem::take(dist_in_counts))),
        Arc::new(Int64Array::from(std::mem::take(first_seens))),
        Arc::new(Int64Array::from(std::mem::take(last_seens))),
        Arc::new(Int64Array::from(std::mem::take(active_spans))),
        Arc::new(StringArray::from(std::mem::take(pref_formats))),
        Arc::new(StringArray::from(std::mem::take(pref_currencies))),
        Arc::new(UInt8Array::from(std::mem::take(activity_classes))),
    ];
    let batch = RecordBatch::try_new(Arc::clone(schema), cols)?;
    writer.write(&batch)?;
    Ok(())
}
