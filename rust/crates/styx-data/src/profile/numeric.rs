//! Exact log-space numeric statistics, R Type 7 quantile grid, Hill tail estimator,
//! integer rounding diagnostics, and two-leg FX summaries (`docs/PROFILE_SPEC.md` Section 3).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Standard caveat embedded alongside every Hill tail diagnostic (`docs/PROFILE_SPEC.md` 3.5).
pub const HILL_CAVEAT: &str = "Hill estimator assumes a regularly varying upper tail and is sensitive to k; treat strictly as a comparative heavy-tail diagnostic, not proof of a power law.";

/// Exact 13-point percentage grid (R Type 7 / NumPy `linear` interpolation).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuantileGrid {
    /// 0.0th percentile (minimum).
    pub p0: f64,
    /// 0.1th percentile.
    pub p0_1: f64,
    /// 1.0th percentile.
    pub p1: f64,
    /// 5.0th percentile.
    pub p5: f64,
    /// 10.0th percentile.
    pub p10: f64,
    /// 25.0th percentile.
    pub p25: f64,
    /// 50.0th percentile (median).
    pub p50: f64,
    /// 75.0th percentile.
    pub p75: f64,
    /// 90.0th percentile.
    pub p90: f64,
    /// 95.0th percentile.
    pub p95: f64,
    /// 99.0th percentile.
    pub p99: f64,
    /// 99.9th percentile.
    pub p99_9: f64,
    /// 100.0th percentile (maximum).
    pub p100: f64,
}

impl QuantileGrid {
    /// Returns all 13 quantiles in strictly non-decreasing percentile order.
    #[must_use]
    pub const fn as_array(&self) -> [f64; 13] {
        [
            self.p0, self.p0_1, self.p1, self.p5, self.p10, self.p25, self.p50, self.p75, self.p90,
            self.p95, self.p99, self.p99_9, self.p100,
        ]
    }

    /// Computes the exact 13-point R Type 7 quantile grid from an ascending-sorted non-empty slice.
    #[must_use]
    pub fn from_sorted(sorted: &[f64]) -> Option<Self> {
        if sorted.is_empty() {
            return None;
        }
        Some(Self {
            p0: quantile_r_type7(sorted, 0.0),
            p0_1: quantile_r_type7(sorted, 0.001),
            p1: quantile_r_type7(sorted, 0.01),
            p5: quantile_r_type7(sorted, 0.05),
            p10: quantile_r_type7(sorted, 0.10),
            p25: quantile_r_type7(sorted, 0.25),
            p50: quantile_r_type7(sorted, 0.50),
            p75: quantile_r_type7(sorted, 0.75),
            p90: quantile_r_type7(sorted, 0.90),
            p95: quantile_r_type7(sorted, 0.95),
            p99: quantile_r_type7(sorted, 0.99),
            p99_9: quantile_r_type7(sorted, 0.999),
            p100: quantile_r_type7(sorted, 1.0),
        })
    }
}

/// Hill upper-tail estimator summary (`docs/PROFILE_SPEC.md` Section 3.5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HillTailStats {
    /// Number of upper order statistics used: `min(max(20, floor(0.01 * n)), n - 1)`.
    pub hill_k: u64,
    /// Estimated tail index `1 / gamma_k` (`None` if `gamma_k <= 0`).
    pub hill_alpha: Option<f64>,
    /// Order statistic threshold in minor units (`None` for cross-currency global summary).
    pub hill_threshold_minor: Option<i64>,
    /// Mandatory methodological caveat.
    pub caveat: String,
}

/// Exact integer divisibility counts used to compute [`RoundingStats`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RoundingCounts {
    /// Total rows examined (including zeros).
    pub total: u64,
    /// Count divisible by `10^e` (whole major unit).
    pub whole_unit: u64,
    /// Count divisible by `10 * 10^e`.
    pub mult_10: u64,
    /// Count divisible by `100 * 10^e`.
    pub mult_100: u64,
    /// Count divisible by `1000 * 10^e`.
    pub mult_1000: u64,
}

impl RoundingCounts {
    /// Records one `minor_units` observation for a currency with decimal `exponent`.
    pub fn record(&mut self, minor_units: i64, exponent: u8) {
        self.total += 1;
        let m = i128::from(minor_units);
        let unit = 10_i128.pow(u32::from(exponent));
        if m % unit == 0 {
            self.whole_unit += 1;
            if m % (10 * unit) == 0 {
                self.mult_10 += 1;
                if m % (100 * unit) == 0 {
                    self.mult_100 += 1;
                    if m % (1000 * unit) == 0 {
                        self.mult_1000 += 1;
                    }
                }
            }
        }
    }

    /// Merges another [`RoundingCounts`] accumulator into `self`.
    pub fn merge(&mut self, other: &Self) {
        self.total += other.total;
        self.whole_unit += other.whole_unit;
        self.mult_10 += other.mult_10;
        self.mult_100 += other.mult_100;
        self.mult_1000 += other.mult_1000;
    }

    /// Converts raw divisibility counts into exact proportions in `[0.0, 1.0]`.
    #[must_use]
    pub fn to_stats(self) -> RoundingStats {
        if self.total == 0 {
            return RoundingStats::default();
        }
        let denom = self.total as f64;
        RoundingStats {
            frac_whole_unit: norm_zero(self.whole_unit as f64 / denom),
            frac_mult_10: norm_zero(self.mult_10 as f64 / denom),
            frac_mult_100: norm_zero(self.mult_100 as f64 / denom),
            frac_mult_1000: norm_zero(self.mult_1000 as f64 / denom),
        }
    }
}

/// Fraction of amounts falling on exact round-number boundaries (`docs/PROFILE_SPEC.md` 3.6).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RoundingStats {
    /// Fraction divisible by 1 major unit (`10^e`).
    pub frac_whole_unit: f64,
    /// Fraction divisible by 10 major units.
    pub frac_mult_10: f64,
    /// Fraction divisible by 100 major units.
    pub frac_mult_100: f64,
    /// Fraction divisible by 1,000 major units.
    pub frac_mult_1000: f64,
}

/// Complete numeric summary for a single stratum, currency fallback, or global aggregate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NumericStratumStats {
    /// Total rows in this stratum (positive + zero).
    pub total_count: u64,
    /// Count of strictly positive (`minor_units > 0`) rows used for log-space stats.
    pub positive_count: u64,
    /// Count of zero-amount (`minor_units == 0`) rows.
    pub zero_count: u64,
    /// `zero_count / total_count`.
    pub zero_rate: f64,
    /// `true` iff `zero_count > 0`.
    pub zero_inflation_flag: bool,
    /// `true` if `positive_count < min_stratum_size` (signals generator to back off).
    pub below_min_stratum_size: bool,
    /// Minimum raw `minor_units` across all rows (`None` for cross-currency global summary).
    pub min_minor: Option<i64>,
    /// Maximum raw `minor_units` across all rows (`None` for cross-currency global summary).
    pub max_minor: Option<i64>,
    /// Minimum natural log major-unit amount `ln(x)`.
    pub log_min: Option<f64>,
    /// Maximum natural log major-unit amount `ln(x)`.
    pub log_max: Option<f64>,
    /// Sample mean in log space.
    pub log_mean: Option<f64>,
    /// Unbiased sample variance (`ddof = 1`) in log space (`None` if `positive_count < 2`).
    pub log_variance: Option<f64>,
    /// Sample standard deviation (`sqrt(log_variance)`) in log space.
    pub log_std: Option<f64>,
    /// 50th percentile in log space.
    pub log_median: Option<f64>,
    /// Adjusted Fisher-Pearson sample skewness `G_1` (`None` if `positive_count < 3` or zero variance).
    pub log_skew: Option<f64>,
    /// Excess sample kurtosis `G_2` (`None` if `positive_count < 4` or zero variance).
    pub log_kurtosis: Option<f64>,
    /// Exact 13-point R Type 7 quantile grid in log space.
    pub log_quantiles: Option<QuantileGrid>,
    /// Hill upper-tail estimator (`None` if `positive_count < 50`).
    pub hill: Option<HillTailStats>,
    /// Exact integer divisibility fractions.
    pub rounding: RoundingStats,
}

/// Summary of log-ratio `ln(x_recv) - ln(x_sent)` for one ordered currency pair.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FxPairStats {
    /// Count of strictly positive two-leg rows for this currency pair.
    pub count: u64,
    /// Mean log-ratio.
    pub mean: f64,
    /// Unbiased sample standard deviation (`ddof = 1`, `None` if `count < 2`).
    pub std: Option<f64>,
    /// Median log-ratio (R Type 7).
    pub median: f64,
    /// 5th percentile log-ratio (R Type 7).
    pub p05: f64,
    /// 95th percentile log-ratio (R Type 7).
    pub p95: f64,
}

/// Two-leg currency equality and FX log-ratio diagnostics (`docs/PROFILE_SPEC.md` 3.7).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FxDiagnostics {
    /// Rows where `currency_sent == currency_received`.
    pub same_currency_count: u64,
    /// Fraction of rows where `currency_sent == currency_received`.
    pub same_currency_rate: f64,
    /// Same-currency rows where `amount_sent.minor_units == amount_received.minor_units`.
    pub same_currency_exact_match_count: u64,
    /// Fraction of same-currency rows with exact minor-unit equality.
    pub same_currency_exact_match_rate: Option<f64>,
    /// Ordered pair `"CURR_SENT->CURR_RECV"` log-ratio summaries (`count >= min_stratum_size`).
    pub pair_log_ratios: BTreeMap<String, FxPairStats>,
}

/// Hierarchical numeric profile for one transaction leg (`amount_sent` or `amount_received`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LegNumericProfile {
    /// Primary strata keyed by `"{currency}|{payment_format}"`.
    pub by_currency_format: BTreeMap<String, NumericStratumStats>,
    /// Currency-level fallback strata keyed by `currency`.
    pub by_currency: BTreeMap<String, NumericStratumStats>,
    /// Global major-unit diagnostic summary across all currencies.
    pub global_major_unit: Option<NumericStratumStats>,
}

/// Combined numeric statistics across both transaction legs plus FX diagnostics.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NumericProfile {
    /// Outgoing payment leg (`amount_sent`).
    pub amount_sent: LegNumericProfile,
    /// Incoming payment leg (`amount_received`).
    pub amount_received: LegNumericProfile,
    /// Two-leg currency equality and FX ratio summaries.
    pub fx: FxDiagnostics,
}

/// Computes exact numeric statistics from an ascending-sorted slice of positive `minor_units`.
///
/// The caller must guarantee `sorted_positive_minor` is sorted ascending and every entry is `> 0`.
#[must_use]
pub fn compute_numeric_stats_from_sorted_minor(
    sorted_positive_minor: &[i64],
    zero_count: u64,
    exponent: u8,
    rounding: RoundingCounts,
    min_stratum_size: u64,
) -> NumericStratumStats {
    let n = sorted_positive_minor.len();
    let positive_count = u64::try_from(n).unwrap_or(u64::MAX);
    let total_count = positive_count.saturating_add(zero_count);
    let zero_rate = if total_count == 0 {
        0.0
    } else {
        norm_zero(zero_count as f64 / total_count as f64)
    };

    let min_minor = if zero_count > 0 {
        Some(0)
    } else {
        sorted_positive_minor.first().copied()
    };
    let max_minor = if let Some(&last) = sorted_positive_minor.last() {
        Some(last)
    } else if zero_count > 0 {
        Some(0)
    } else {
        None
    };

    let shift = f64::from(exponent) * std::f64::consts::LN_10;
    let sorted_logs: Vec<f64> = sorted_positive_minor
        .iter()
        .map(|&m| (m as f64).ln() - shift)
        .collect();

    let hill = compute_hill(&sorted_logs, Some(sorted_positive_minor));

    finish_stratum_stats(
        &sorted_logs,
        total_count,
        zero_count,
        zero_rate,
        min_minor,
        max_minor,
        hill,
        rounding.to_stats(),
        min_stratum_size,
    )
}

/// Computes exact numeric statistics from an ascending-sorted slice of positive log major amounts.
#[must_use]
pub fn compute_numeric_stats_from_sorted_logs(
    sorted_logs: &[f64],
    zero_count: u64,
    rounding: RoundingCounts,
    min_stratum_size: u64,
) -> NumericStratumStats {
    let positive_count = u64::try_from(sorted_logs.len()).unwrap_or(u64::MAX);
    let total_count = positive_count.saturating_add(zero_count);
    let zero_rate = if total_count == 0 {
        0.0
    } else {
        norm_zero(zero_count as f64 / total_count as f64)
    };
    let hill = compute_hill(sorted_logs, None);

    finish_stratum_stats(
        sorted_logs,
        total_count,
        zero_count,
        zero_rate,
        None,
        None,
        hill,
        rounding.to_stats(),
        min_stratum_size,
    )
}

/// Computes summary stats for an ordered currency pair's log-ratios, exploiting exact zero counts
/// to avoid allocating millions of zeros on same-currency exact-match transactions.
#[must_use]
pub fn compute_fx_pair_stats(
    zero_ratio_count: u64,
    non_zero_ratios: &mut [f64],
) -> Option<FxPairStats> {
    let nz_len = non_zero_ratios.len();
    let total = zero_ratio_count.saturating_add(u64::try_from(nz_len).unwrap_or(u64::MAX));
    if total == 0 {
        return None;
    }

    non_zero_ratios.sort_by(f64::total_cmp);

    // Count negative values so we know exact virtual index range of the `zero_ratio_count` zeros.
    let neg_count = non_zero_ratios.partition_point(|&v| v < 0.0);

    // Two-pass Neumaier sum over exact virtual ascending sequence: negs, then zeros, then pos.
    let sum = neumaier_sum_slice(non_zero_ratios);
    let n_f = total as f64;
    let mean = norm_zero(sum / n_f);

    let std = if total >= 2 {
        let mut s = NeumaierSum::default();
        for &v in &non_zero_ratios[..neg_count] {
            let d = v - mean;
            s.add(d * d);
        }
        if zero_ratio_count > 0 {
            s.add((zero_ratio_count as f64) * (mean * mean));
        }
        for &v in &non_zero_ratios[neg_count..] {
            let d = v - mean;
            s.add(d * d);
        }
        let var = (s.finish() / (total - 1) as f64).max(0.0);
        Some(norm_zero(var.sqrt()))
    } else {
        None
    };

    let get_virtual = |idx: u64| -> f64 {
        let neg_u64 = u64::try_from(neg_count).unwrap_or(u64::MAX);
        if idx < neg_u64 {
            non_zero_ratios[usize::try_from(idx).unwrap_or(0)]
        } else if idx < neg_u64.saturating_add(zero_ratio_count) {
            0.0
        } else {
            let offset = usize::try_from(idx - zero_ratio_count).unwrap_or(0);
            non_zero_ratios[offset]
        }
    };

    let virtual_q = |p: f64| -> f64 {
        let h = p * (total - 1) as f64;
        let lo = h.floor() as u64;
        let hi = (h.ceil() as u64).min(total - 1);
        let frac = h - lo as f64;
        let v_lo = get_virtual(lo);
        let v_hi = get_virtual(hi);
        norm_zero(v_lo + frac * (v_hi - v_lo))
    };

    Some(FxPairStats {
        count: total,
        mean,
        std,
        median: virtual_q(0.50),
        p05: virtual_q(0.05),
        p95: virtual_q(0.95),
    })
}

#[allow(clippy::too_many_arguments)]
fn finish_stratum_stats(
    sorted_logs: &[f64],
    total_count: u64,
    zero_count: u64,
    zero_rate: f64,
    min_minor: Option<i64>,
    max_minor: Option<i64>,
    hill: Option<HillTailStats>,
    rounding: RoundingStats,
    min_stratum_size: u64,
) -> NumericStratumStats {
    let n = sorted_logs.len();
    let positive_count = u64::try_from(n).unwrap_or(u64::MAX);
    let below_min_stratum_size = positive_count < min_stratum_size;

    if n == 0 {
        return NumericStratumStats {
            total_count,
            positive_count: 0,
            zero_count,
            zero_rate,
            zero_inflation_flag: zero_count > 0,
            below_min_stratum_size,
            min_minor,
            max_minor,
            log_min: None,
            log_max: None,
            log_mean: None,
            log_variance: None,
            log_std: None,
            log_median: None,
            log_skew: None,
            log_kurtosis: None,
            log_quantiles: None,
            hill: None,
            rounding,
        };
    }

    let n_f = n as f64;
    let mean = norm_zero(neumaier_sum_slice(sorted_logs) / n_f);

    let mut m2_sum = NeumaierSum::default();
    let mut m3_sum = NeumaierSum::default();
    let mut m4_sum = NeumaierSum::default();
    for &y in sorted_logs {
        let d = y - mean;
        let d2 = d * d;
        m2_sum.add(d2);
        m3_sum.add(d2 * d);
        m4_sum.add(d2 * d2);
    }
    let m2 = m2_sum.finish();
    let m3 = m3_sum.finish();
    let m4 = m4_sum.finish();

    let log_variance = if n >= 2 {
        Some(norm_zero((m2 / (n - 1) as f64).max(0.0)))
    } else {
        None
    };
    let log_std = log_variance.map(|v| norm_zero(v.sqrt()));

    let log_skew = if n >= 3 && m2 > 0.0 {
        let s2 = m2 / n_f;
        let g1 = ((n_f * (n_f - 1.0)).sqrt() / (n_f - 2.0)) * ((m3 / n_f) / s2.powf(1.5));
        g1.is_finite().then(|| norm_zero(g1))
    } else {
        None
    };

    let log_kurtosis = if n >= 4 && m2 > 0.0 {
        let s2 = m2 / n_f;
        let ratio = (m4 / n_f) / (s2 * s2);
        let g2 = ((n_f - 1.0) / ((n_f - 2.0) * (n_f - 3.0))) * ((n_f + 1.0) * (ratio - 3.0) + 6.0);
        g2.is_finite().then(|| norm_zero(g2))
    } else {
        None
    };

    let log_quantiles = QuantileGrid::from_sorted(sorted_logs);
    let log_median = log_quantiles.as_ref().map(|q| q.p50);

    NumericStratumStats {
        total_count,
        positive_count,
        zero_count,
        zero_rate,
        zero_inflation_flag: zero_count > 0,
        below_min_stratum_size,
        min_minor,
        max_minor,
        log_min: Some(norm_zero(sorted_logs[0])),
        log_max: Some(norm_zero(sorted_logs[n - 1])),
        log_mean: Some(mean),
        log_variance,
        log_std,
        log_median,
        log_skew,
        log_kurtosis,
        log_quantiles,
        hill,
        rounding,
    }
}

fn compute_hill(sorted_logs: &[f64], sorted_minor: Option<&[i64]>) -> Option<HillTailStats> {
    let n = sorted_logs.len();
    if n < 50 {
        return None;
    }
    let one_pct = n / 100;
    let k = one_pct.max(20).min(n - 1);
    let threshold_idx = n - 1 - k;
    let threshold_log = sorted_logs[threshold_idx];

    let mut diff_sum = NeumaierSum::default();
    for &y in &sorted_logs[(threshold_idx + 1)..] {
        diff_sum.add(y - threshold_log);
    }
    let gamma = diff_sum.finish() / k as f64;
    let hill_alpha = if gamma > 0.0 && gamma.is_finite() {
        let alpha = 1.0 / gamma;
        alpha.is_finite().then(|| norm_zero(alpha))
    } else {
        None
    };

    Some(HillTailStats {
        hill_k: u64::try_from(k).unwrap_or(u64::MAX),
        hill_alpha,
        hill_threshold_minor: sorted_minor.map(|m| m[threshold_idx]),
        caveat: HILL_CAVEAT.to_string(),
    })
}

/// R Type 7 / NumPy `linear` quantile interpolation on an ascending-sorted non-empty slice.
pub(crate) fn quantile_r_type7(sorted: &[f64], p: f64) -> f64 {
    let last = sorted.len().saturating_sub(1);
    let h = p.clamp(0.0, 1.0) * last as f64;
    let lo = (h.floor() as usize).min(last);
    let hi = (h.ceil() as usize).min(last);
    let frac = h - lo as f64;
    norm_zero(sorted[lo] + frac * (sorted[hi] - sorted[lo]))
}

/// Normalizes `-0.0` to `+0.0` for deterministic JSON serialization (`docs/PROFILE_SPEC.md` 9).
#[must_use]
pub(crate) fn norm_zero(v: f64) -> f64 {
    if v == 0.0 { 0.0 } else { v }
}

/// Neumaier compensated floating-point accumulator (deterministic for fixed-order inputs).
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct NeumaierSum {
    sum: f64,
    comp: f64,
}

impl NeumaierSum {
    pub(crate) fn add(&mut self, value: f64) {
        let t = self.sum + value;
        if self.sum.abs() >= value.abs() {
            self.comp += (self.sum - t) + value;
        } else {
            self.comp += (value - t) + self.sum;
        }
        self.sum = t;
    }

    pub(crate) fn finish(self) -> f64 {
        self.sum + self.comp
    }
}

pub(crate) fn neumaier_sum_slice(values: &[f64]) -> f64 {
    let mut acc = NeumaierSum::default();
    for &v in values {
        acc.add(v);
    }
    acc.finish()
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn hand_computed_log_moments_and_quantiles() {
        // Positive amounts: $1, $10, $100, $1000 (USD, exponent = 2) + 1 zero amount
        let mut minor = vec![100_i64, 1_000, 10_000, 100_000];
        minor.sort_unstable();
        let mut rounding = RoundingCounts::default();
        rounding.record(0, 2);
        for &m in &minor {
            rounding.record(m, 2);
        }

        let stats = compute_numeric_stats_from_sorted_minor(&minor, 1, 2, rounding, 30);
        let l = std::f64::consts::LN_10;

        assert_eq!(stats.total_count, 5);
        assert_eq!(stats.positive_count, 4);
        assert_eq!(stats.zero_count, 1);
        assert!((stats.zero_rate - 0.2).abs() < 1e-12);
        assert!(stats.zero_inflation_flag);
        assert!(stats.below_min_stratum_size);
        assert_eq!(stats.min_minor, Some(0));
        assert_eq!(stats.max_minor, Some(100_000));

        assert!((stats.log_mean.unwrap() - 1.5 * l).abs() < 1e-12);
        assert!((stats.log_variance.unwrap() - (5.0 / 3.0) * l * l).abs() < 1e-12);
        assert!((stats.log_std.unwrap() - ((5.0_f64 / 3.0).sqrt() * l)).abs() < 1e-12);
        assert!(stats.log_skew.unwrap().abs() < 1e-12);
        assert!((stats.log_kurtosis.unwrap() - (-1.2)).abs() < 1e-12);

        let q = stats.log_quantiles.unwrap();
        assert!((q.p0 - 0.0).abs() < 1e-12);
        assert!((q.p25 - 0.75 * l).abs() < 1e-12);
        assert!((q.p50 - 1.5 * l).abs() < 1e-12);
        assert!((q.p75 - 2.25 * l).abs() < 1e-12);
        assert!((q.p100 - 3.0 * l).abs() < 1e-12);
        assert!(stats.hill.is_none());

        // Rounding over 5 rows: 0, 100, 1000, 10000, 100000 (unit = 100)
        assert!((stats.rounding.frac_whole_unit - 1.0).abs() < 1e-12);
        assert!((stats.rounding.frac_mult_10 - 0.8).abs() < 1e-12);
        assert!((stats.rounding.frac_mult_100 - 0.6).abs() < 1e-12);
        assert!((stats.rounding.frac_mult_1000 - 0.4).abs() < 1e-12);
    }

    #[test]
    fn hill_estimator_activates_at_fifty_samples() {
        // Exact Pareto-like log values: y_i = i * 0.1 for i = 0..100
        let sorted_logs: Vec<f64> = (0..100).map(|i| i as f64 * 0.1).collect();
        let stats =
            compute_numeric_stats_from_sorted_logs(&sorted_logs, 0, RoundingCounts::default(), 30);
        let hill = stats.hill.unwrap();
        // n=100 -> k = max(20, 1) = 20; threshold_idx = 79 (y=7.9)
        // diffs are 0.1, 0.2, ..., 2.0 -> mean diff = 1.05 -> alpha = 1 / 1.05
        assert_eq!(hill.hill_k, 20);
        assert!((hill.hill_alpha.unwrap() - (1.0 / 1.05)).abs() < 1e-12);
    }

    proptest! {
        #[test]
        fn prop_quantiles_are_monotone_and_bounded(
            mut values in prop::collection::vec(1_i64..1_000_000_000_i64, 1..200),
            exponent in 0_u8..=8_u8,
        ) {
            values.sort_unstable();
            let mut rounding = RoundingCounts::default();
            for &v in &values {
                rounding.record(v, exponent);
            }
            let stats = compute_numeric_stats_from_sorted_minor(&values, 0, exponent, rounding, 30);
            let q = stats.log_quantiles.unwrap().as_array();
            for w in q.windows(2) {
                prop_assert!(w[0] <= w[1] + 1e-12);
            }
            prop_assert!((q[0] - stats.log_min.unwrap()).abs() < 1e-12);
            prop_assert!((q[12] - stats.log_max.unwrap()).abs() < 1e-12);

            let r = stats.rounding;
            prop_assert!((0.0..=1.0).contains(&r.frac_whole_unit));
            prop_assert!(r.frac_whole_unit >= r.frac_mult_10 - 1e-12);
            prop_assert!(r.frac_mult_10 >= r.frac_mult_100 - 1e-12);
            prop_assert!(r.frac_mult_100 >= r.frac_mult_1000 - 1e-12);
            prop_assert!(r.frac_mult_1000 >= 0.0);
        }
    }
}
