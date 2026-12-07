//! Temporal series, UTC periodic profiles, inter-arrival distributions,
//! Goh-Barabasi burstiness, and active-span summaries (`docs/PROFILE_SPEC.md` Section 5).

use std::collections::BTreeMap;
use std::fs::File;
use std::path::Path;
use std::sync::Arc;

use arrow_array::{ArrayRef, Int64Array, RecordBatch, StringArray, UInt64Array};
use arrow_schema::{DataType, Field, Schema};
use parquet::arrow::ArrowWriter;
use parquet::basic::Compression;
use parquet::file::properties::WriterProperties;
use serde::{Deserialize, Serialize};

use crate::engine::DEFAULT_BATCH_SIZE;
use crate::error::AdapterError;
use crate::profile::numeric::{NeumaierSum, QuantileGrid, neumaier_sum_slice, norm_zero};

/// Explicit resolution caveat recorded in `profile.json` (`docs/PROFILE_SPEC.md` 5.3).
pub const MINUTE_RESOLUTION_CAVEAT: &str = "When source resolution is minute-level, global consecutive inter-arrival times are heavily censored at 0s and intra-minute ordering is unobservable; global arrival rates use hourly/daily series while per-account inter-arrivals calibrate burstiness.";

/// Arrow schema for `temporal_series.parquet` (`docs/PROFILE_SPEC.md` 5.1).
#[must_use]
pub fn temporal_series_arrow_schema() -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new("granularity", DataType::Utf8, false),
        Field::new("bucket_start_epoch_secs", DataType::Int64, false),
        Field::new("tx_count", DataType::UInt64, false),
    ]))
}

/// 24-bin UTC hour-of-day distribution (`0..=23`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HourOfDayProfile {
    /// Transaction counts for UTC hours `0..=23`.
    pub counts: [u64; 24],
    /// Normalized probabilities summing to `1.0` (or all `0.0` if empty).
    pub probabilities: [f64; 24],
}

/// 7-bin UTC day-of-week distribution (`0 = Monday .. 6 = Sunday`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DayOfWeekProfile {
    /// Transaction counts for `Mon=0..Sun=6`.
    pub counts: [u64; 7],
    /// Normalized probabilities summing to `1.0` (or all `0.0` if empty).
    pub probabilities: [f64; 7],
}

/// Inter-arrival time summary in seconds (preserving `0s` ties) plus Goh-Barabasi burstiness.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InterArrivalStats {
    /// Total inter-arrival intervals observed (`N - 1` globally, or sum of `k_a - 1` per class).
    pub count: u64,
    /// Number of zero-second intervals (`dt == 0`).
    pub zero_dt_count: u64,
    /// Fraction of intervals with `dt == 0`.
    pub zero_dt_rate: f64,
    /// Sample mean inter-arrival time in seconds.
    pub mean_secs: Option<f64>,
    /// Unbiased sample standard deviation (`ddof = 1`) in seconds.
    pub std_secs: Option<f64>,
    /// Goh-Barabasi burstiness `(std - mean) / (std + mean)` in `[-1, 1]`.
    pub burstiness: Option<f64>,
    /// Exact 13-point R Type 7 quantile grid in seconds.
    pub quantiles_secs: Option<QuantileGrid>,
}

/// Distribution of per-account active spans (`last_seen - first_seen` in seconds).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ActiveSpanStats {
    /// Total active accounts summarized.
    pub account_count: u64,
    /// Accounts whose `first_seen == last_seen` (single transaction or single minute).
    pub zero_span_count: u64,
    /// Fraction of accounts with `active_span_secs == 0`.
    pub zero_span_rate: f64,
    /// Mean active span in seconds.
    pub mean_secs: Option<f64>,
    /// Unbiased sample standard deviation (`ddof = 1`) in seconds.
    pub std_secs: Option<f64>,
    /// Exact 13-point R Type 7 quantile grid in seconds.
    pub quantiles_secs: Option<QuantileGrid>,
}

/// Complete temporal section of `normal/profile.json` (`docs/PROFILE_SPEC.md` Section 5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TemporalProfile {
    /// Dataset native time resolution (`"Minute"` or `"Second"`).
    pub time_resolution: String,
    /// Earliest normal transaction timestamp (epoch seconds).
    pub min_epoch_secs: Option<i64>,
    /// Latest normal transaction timestamp (epoch seconds).
    pub max_epoch_secs: Option<i64>,
    /// Total covered duration `max_epoch_secs - min_epoch_secs`.
    pub total_span_secs: Option<i64>,
    /// Explicit resolution caveat (`docs/PROFILE_SPEC.md` 5.3).
    pub minute_resolution_caveat: String,
    /// Number of non-empty hourly buckets written to `temporal_series.parquet`.
    pub hour_buckets: u64,
    /// Number of non-empty daily buckets written to `temporal_series.parquet`.
    pub day_buckets: u64,
    /// UTC hour-of-day profile (`0..=23`).
    pub hour_of_day: HourOfDayProfile,
    /// UTC day-of-week profile (`Mon=0..Sun=6`).
    pub day_of_week: DayOfWeekProfile,
    /// Global sorted-timestamp inter-arrival summary.
    pub global_inter_arrival: InterArrivalStats,
    /// Within-sender inter-arrival summaries pooled by account `activity_class`.
    pub per_activity_class_inter_arrival: BTreeMap<u8, InterArrivalStats>,
    /// Per-account active-span summary (`last_seen - first_seen`).
    pub active_span: ActiveSpanStats,
}

/// Computes [`InterArrivalStats`] from an arbitrary slice of non-negative intervals (sorts in place).
#[must_use]
pub fn compute_inter_arrival_stats(deltas_secs: &mut [i64]) -> InterArrivalStats {
    let n = deltas_secs.len();
    if n == 0 {
        return InterArrivalStats::default();
    }

    deltas_secs.sort_unstable();
    let count = u64::try_from(n).unwrap_or(u64::MAX);
    let zero_dt_count = u64::try_from(deltas_secs.partition_point(|&d| d == 0)).unwrap_or(0);
    let zero_dt_rate = norm_zero(zero_dt_count as f64 / count as f64);

    let sorted_f64: Vec<f64> = deltas_secs.iter().map(|&d| d as f64).collect();
    let (mean, std) = compensated_mean_std(&sorted_f64);
    let burstiness = match (mean, std) {
        (Some(mu), Some(sigma)) if (sigma + mu) > 0.0 => {
            let b = ((sigma - mu) / (sigma + mu)).clamp(-1.0, 1.0);
            b.is_finite().then(|| norm_zero(b))
        }
        _ => None,
    };

    InterArrivalStats {
        count,
        zero_dt_count,
        zero_dt_rate,
        mean_secs: mean,
        std_secs: std,
        burstiness,
        quantiles_secs: QuantileGrid::from_sorted(&sorted_f64),
    }
}

/// Computes [`ActiveSpanStats`] from per-account `active_span_secs` values (sorts in place).
#[must_use]
pub fn compute_active_span_stats(spans_secs: &mut [i64]) -> ActiveSpanStats {
    let n = spans_secs.len();
    if n == 0 {
        return ActiveSpanStats::default();
    }

    spans_secs.sort_unstable();
    let account_count = u64::try_from(n).unwrap_or(u64::MAX);
    let zero_span_count = u64::try_from(spans_secs.partition_point(|&s| s == 0)).unwrap_or(0);
    let zero_span_rate = norm_zero(zero_span_count as f64 / account_count as f64);

    let sorted_f64: Vec<f64> = spans_secs.iter().map(|&s| s as f64).collect();
    let (mean_secs, std_secs) = compensated_mean_std(&sorted_f64);

    ActiveSpanStats {
        account_count,
        zero_span_count,
        zero_span_rate,
        mean_secs,
        std_secs,
        quantiles_secs: QuantileGrid::from_sorted(&sorted_f64),
    }
}

/// Builds the full [`TemporalProfile`] and writes `temporal_series.parquet` deterministically.
#[allow(clippy::too_many_arguments)]
pub(crate) fn finalize_temporal_profile(
    time_resolution: String,
    mut global_timestamps: Vec<i64>,
    mut sender_timestamps: Vec<(u32, i64)>,
    account_classes: &[u8],
    mut account_active_spans: Vec<i64>,
    parquet_path: &Path,
) -> Result<TemporalProfile, AdapterError> {
    let total_rows = global_timestamps.len() as u64;

    let mut hour_counts: BTreeMap<i64, u64> = BTreeMap::new();
    let mut day_counts: BTreeMap<i64, u64> = BTreeMap::new();
    let mut hod_counts = [0_u64; 24];
    let mut dow_counts = [0_u64; 7];

    for &ts in &global_timestamps {
        let hour_bucket = ts - ts.rem_euclid(3_600);
        let day_bucket = ts - ts.rem_euclid(86_400);
        *hour_counts.entry(hour_bucket).or_insert(0) += 1;
        *day_counts.entry(day_bucket).or_insert(0) += 1;

        let hod = usize::try_from(ts.div_euclid(3_600).rem_euclid(24)).unwrap_or(0);
        hod_counts[hod] += 1;

        // 1970-01-01 was Thursday (index 3 in Mon=0..Sun=6)
        let dow = usize::try_from((ts.div_euclid(86_400) + 3).rem_euclid(7)).unwrap_or(0);
        dow_counts[dow] += 1;
    }

    write_temporal_series_parquet(&day_counts, &hour_counts, parquet_path)?;

    let mut hod_probs = [0.0_f64; 24];
    let mut dow_probs = [0.0_f64; 7];
    if total_rows > 0 {
        let denom = total_rows as f64;
        for (i, &c) in hod_counts.iter().enumerate() {
            hod_probs[i] = norm_zero(c as f64 / denom);
        }
        for (i, &c) in dow_counts.iter().enumerate() {
            dow_probs[i] = norm_zero(c as f64 / denom);
        }
    }

    // Global inter-arrivals (sort timestamps in place, compute deltas, then drop timestamps)
    global_timestamps.sort_unstable();
    let min_epoch_secs = global_timestamps.first().copied();
    let max_epoch_secs = global_timestamps.last().copied();
    let total_span_secs = match (min_epoch_secs, max_epoch_secs) {
        (Some(lo), Some(hi)) => Some(hi.saturating_sub(lo)),
        _ => None,
    };

    let mut global_deltas = if global_timestamps.len() >= 2 {
        let mut d = Vec::with_capacity(global_timestamps.len() - 1);
        for w in global_timestamps.windows(2) {
            d.push(w[1].saturating_sub(w[0]));
        }
        d
    } else {
        Vec::new()
    };
    drop(global_timestamps);
    let global_inter_arrival = compute_inter_arrival_stats(&mut global_deltas);
    drop(global_deltas);

    // Per-activity-class sender inter-arrivals
    sender_timestamps.sort_unstable();
    let mut deltas_by_class: BTreeMap<u8, Vec<i64>> = BTreeMap::new();
    for w in sender_timestamps.windows(2) {
        if w[0].0 == w[1].0 {
            let class_id = account_classes
                .get(usize::try_from(w[0].0).unwrap_or(usize::MAX))
                .copied()
                .unwrap_or(0);
            deltas_by_class
                .entry(class_id)
                .or_default()
                .push(w[1].1.saturating_sub(w[0].1));
        }
    }
    drop(sender_timestamps);

    let mut per_activity_class_inter_arrival = BTreeMap::new();
    for (class_id, mut deltas) in deltas_by_class {
        per_activity_class_inter_arrival.insert(class_id, compute_inter_arrival_stats(&mut deltas));
    }

    let active_span = compute_active_span_stats(&mut account_active_spans);

    Ok(TemporalProfile {
        time_resolution,
        min_epoch_secs,
        max_epoch_secs,
        total_span_secs,
        minute_resolution_caveat: MINUTE_RESOLUTION_CAVEAT.to_string(),
        hour_buckets: u64::try_from(hour_counts.len()).unwrap_or(u64::MAX),
        day_buckets: u64::try_from(day_counts.len()).unwrap_or(u64::MAX),
        hour_of_day: HourOfDayProfile {
            counts: hod_counts,
            probabilities: hod_probs,
        },
        day_of_week: DayOfWeekProfile {
            counts: dow_counts,
            probabilities: dow_probs,
        },
        global_inter_arrival,
        per_activity_class_inter_arrival,
        active_span,
    })
}

fn write_temporal_series_parquet(
    day_counts: &BTreeMap<i64, u64>,
    hour_counts: &BTreeMap<i64, u64>,
    parquet_path: &Path,
) -> Result<(), AdapterError> {
    let schema = temporal_series_arrow_schema();
    let file = File::create(parquet_path)?;
    let props = WriterProperties::builder()
        .set_compression(Compression::SNAPPY)
        .build();
    let mut writer = ArrowWriter::try_new(file, Arc::clone(&schema), Some(props))?;

    let mut gran_buf: Vec<String> = Vec::with_capacity(DEFAULT_BATCH_SIZE);
    let mut ts_buf: Vec<i64> = Vec::with_capacity(DEFAULT_BATCH_SIZE);
    let mut cnt_buf: Vec<u64> = Vec::with_capacity(DEFAULT_BATCH_SIZE);

    // Deterministic ascending order: ("day", ts) then ("hour", ts)
    for (granularity, map) in [("day", day_counts), ("hour", hour_counts)] {
        for (&bucket_ts, &count) in map {
            gran_buf.push(granularity.to_string());
            ts_buf.push(bucket_ts);
            cnt_buf.push(count);
            if gran_buf.len() >= DEFAULT_BATCH_SIZE {
                flush_temporal_batch(
                    &mut writer,
                    &schema,
                    &mut gran_buf,
                    &mut ts_buf,
                    &mut cnt_buf,
                )?;
            }
        }
    }
    if !gran_buf.is_empty() {
        flush_temporal_batch(
            &mut writer,
            &schema,
            &mut gran_buf,
            &mut ts_buf,
            &mut cnt_buf,
        )?;
    }
    writer.close()?;
    Ok(())
}

fn flush_temporal_batch(
    writer: &mut ArrowWriter<File>,
    schema: &Arc<Schema>,
    gran_buf: &mut Vec<String>,
    ts_buf: &mut Vec<i64>,
    cnt_buf: &mut Vec<u64>,
) -> Result<(), AdapterError> {
    let cols: Vec<ArrayRef> = vec![
        Arc::new(StringArray::from(std::mem::take(gran_buf))),
        Arc::new(Int64Array::from(std::mem::take(ts_buf))),
        Arc::new(UInt64Array::from(std::mem::take(cnt_buf))),
    ];
    let batch = RecordBatch::try_new(Arc::clone(schema), cols)?;
    writer.write(&batch)?;
    Ok(())
}

fn compensated_mean_std(sorted_values: &[f64]) -> (Option<f64>, Option<f64>) {
    let n = sorted_values.len();
    if n == 0 {
        return (None, None);
    }
    let mean = norm_zero(neumaier_sum_slice(sorted_values) / n as f64);
    let std = if n >= 2 {
        let mut s = NeumaierSum::default();
        for &v in sorted_values {
            let d = v - mean;
            s.add(d * d);
        }
        let var = (s.finish() / (n - 1) as f64).max(0.0);
        Some(norm_zero(var.sqrt()))
    } else {
        None
    };
    (Some(mean), std)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn regular_inter_arrivals_yield_burstiness_minus_one() {
        let mut deltas = vec![60_i64, 60, 60, 60, 60];
        let stats = compute_inter_arrival_stats(&mut deltas);
        assert_eq!(stats.count, 5);
        assert_eq!(stats.zero_dt_count, 0);
        assert!((stats.mean_secs.unwrap() - 60.0).abs() < 1e-12);
        assert!(stats.std_secs.unwrap().abs() < 1e-12);
        assert!((stats.burstiness.unwrap() - (-1.0)).abs() < 1e-12);
    }

    proptest! {
        #[test]
        fn prop_burstiness_in_bounds_and_quantiles_monotone(
            mut deltas in prop::collection::vec(0_i64..100_000_i64, 2..150)
        ) {
            let stats = compute_inter_arrival_stats(&mut deltas);
            if let Some(b) = stats.burstiness {
                prop_assert!((-1.0..=1.0).contains(&b));
            }
            let q = stats.quantiles_secs.unwrap().as_array();
            for w in q.windows(2) {
                prop_assert!(w[0] <= w[1] + 1e-12);
            }
        }
    }
}
