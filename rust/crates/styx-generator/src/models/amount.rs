//! Stratified empirical inverse-CDF amount sampler with log-space smoothing,
//! integer rounding snap, currency fallback, and two-leg FX sampler
//! (`docs/MODEL_SPEC.md` Section 2.1).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use styx_core::format::PaymentFormat;
use styx_core::money::{CurrencyCode, CurrencyTable};
use styx_data::profile::model::NormalProfile;
use styx_data::profile::numeric::NumericStratumStats;

use crate::error::GeneratorError;
use crate::models::categorical::AliasTable;
use crate::rng::StreamRng;

/// Fixed 13-point cumulative probability grid matching `QuantileGrid` (`docs/PROFILE_SPEC.md` 3.4).
pub const KNOT_PROBS: [f64; 13] = [
    0.0, 0.001, 0.01, 0.05, 0.10, 0.25, 0.50, 0.75, 0.90, 0.95, 0.99, 0.999, 1.0,
];

/// Conditioning key `(currency, payment_format)` for [`AmountModel`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct AmountKey {
    /// Canonical currency code.
    pub currency: CurrencyCode,
    /// Canonical payment format.
    pub format: PaymentFormat,
}

/// Fitted empirical inverse-CDF parameters for a single stratum or currency fallback.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StratumAmountParams {
    /// Registered decimal exponent (`0..=8`).
    pub exponent: u8,
    /// Empirical probability of a `0`-minor-unit amount.
    pub zero_rate: f64,
    /// Observed minimum `minor_units` in the reference stratum.
    pub min_minor: i64,
    /// Observed maximum `minor_units` in the reference stratum.
    pub max_minor: i64,
    /// Ascending 13-point log-space quantile knots `ln(major_units)`.
    pub log_knots: [f64; 13],
    /// Fraction of reference amounts divisible by 1 major unit (`10^e`).
    pub frac_whole_unit: f64,
    /// Fraction divisible by 10 major units.
    pub frac_mult_10: f64,
    /// Fraction divisible by 100 major units.
    pub frac_mult_100: f64,
    /// Fraction divisible by 1,000 major units.
    pub frac_mult_1000: f64,
}

/// Pure fitted parameters for [`V1AmountModel`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AmountParams {
    /// Fractional intra-bin log-space jitter width in `[0.0, 1.0]` (`0.0` = exact inverse-CDF).
    pub jitter_scale: f64,
    /// Primary strata keyed by `(currency_code, payment_format)`.
    pub by_stratum: BTreeMap<(String, String), StratumAmountParams>,
    /// Currency-level fallback strata keyed by `currency_code`.
    pub by_currency: BTreeMap<String, StratumAmountParams>,
}

/// Replaceable trait boundary for primary leg amount generation (`docs/MODEL_SPEC.md` 2.1).
pub trait AmountModel: Send + Sync {
    /// Fitted parameter representation.
    type Params: Clone + Send + Sync;

    /// Fits amount parameters purely from `profile` and `currencies`.
    fn fit(
        &self,
        profile: &NormalProfile,
        currencies: &CurrencyTable,
        jitter_scale: f64,
    ) -> Result<Self::Params, GeneratorError>;

    /// Samples non-negative `minor_units` for `key`.
    fn sample(&self, params: &Self::Params, key: &AmountKey, rng: &mut dyn StreamRng) -> i64;
}

/// Prototype v1 stratified piecewise-linear inverse-CDF amount sampler with log smoothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct V1AmountModel;

impl AmountModel for V1AmountModel {
    type Params = AmountParams;

    fn fit(
        &self,
        profile: &NormalProfile,
        currencies: &CurrencyTable,
        jitter_scale: f64,
    ) -> Result<Self::Params, GeneratorError> {
        if !jitter_scale.is_finite() || !(0.0..=1.0).contains(&jitter_scale) {
            return Err(GeneratorError::InvalidModelData(format!(
                "jitter_scale must be finite and in [0.0, 1.0], got {jitter_scale}"
            )));
        }

        let leg = &profile.numeric.amount_sent;
        let mut by_currency = BTreeMap::new();
        for (curr_str, stats) in &leg.by_currency {
            if stats.total_count == 0 {
                continue;
            }
            let exp = lookup_exponent(curr_str, currencies)?;
            if let Some(p) = extract_stratum_params(stats, exp) {
                by_currency.insert(curr_str.clone(), p);
            }
        }

        if by_currency.is_empty() {
            return Err(GeneratorError::InvalidModelData(
                "profile contains no non-empty currency strata".to_string(),
            ));
        }

        let mut by_stratum = BTreeMap::new();
        for (key_str, stats) in &leg.by_currency_format {
            if stats.below_min_stratum_size || stats.total_count == 0 {
                continue;
            }
            let Some((curr_str, fmt_str)) = key_str.split_once('|') else {
                continue;
            };
            let exp = lookup_exponent(curr_str, currencies)?;
            if let Some(p) = extract_stratum_params(stats, exp) {
                by_stratum.insert((curr_str.to_string(), fmt_str.to_string()), p);
            }
        }

        Ok(AmountParams {
            jitter_scale,
            by_stratum,
            by_currency,
        })
    }

    fn sample(&self, params: &Self::Params, key: &AmountKey, rng: &mut dyn StreamRng) -> i64 {
        let stratum = params
            .by_stratum
            .get(&(
                key.currency.as_str().to_string(),
                key.format.as_str().to_string(),
            ))
            .or_else(|| params.by_currency.get(key.currency.as_str()))
            .or_else(|| params.by_currency.values().next());

        let Some(s) = stratum else {
            return 100;
        };

        sample_from_stratum(s, params.jitter_scale, rng)
    }
}

fn lookup_exponent(curr_str: &str, currencies: &CurrencyTable) -> Result<u8, GeneratorError> {
    let code = CurrencyCode::new(curr_str).map_err(|e| {
        GeneratorError::InvalidModelData(format!("invalid currency `{curr_str}`: {e}"))
    })?;
    currencies.get(&code).map(|c| c.exponent).ok_or_else(|| {
        GeneratorError::InvalidModelData(format!(
            "currency `{curr_str}` missing from CurrencyTable"
        ))
    })
}

fn extract_stratum_params(
    stats: &NumericStratumStats,
    exponent: u8,
) -> Option<StratumAmountParams> {
    let min_minor = stats.min_minor.unwrap_or(0).max(0);
    let max_minor = stats.max_minor.unwrap_or(min_minor).max(min_minor);
    let log_knots = match &stats.log_quantiles {
        Some(q) => q.as_array(),
        None => [0.0; 13],
    };

    Some(StratumAmountParams {
        exponent,
        zero_rate: stats.zero_rate.clamp(0.0, 1.0),
        min_minor,
        max_minor,
        log_knots,
        frac_whole_unit: stats.rounding.frac_whole_unit.clamp(0.0, 1.0),
        frac_mult_10: stats.rounding.frac_mult_10.clamp(0.0, 1.0),
        frac_mult_100: stats.rounding.frac_mult_100.clamp(0.0, 1.0),
        frac_mult_1000: stats.rounding.frac_mult_1000.clamp(0.0, 1.0),
    })
}

fn sample_from_stratum(s: &StratumAmountParams, jitter_scale: f64, rng: &mut dyn StreamRng) -> i64 {
    if s.max_minor == 0 || (s.zero_rate > 0.0 && rng.next_f64() < s.zero_rate) {
        return 0;
    }

    let min_positive = if s.zero_rate == 0.0 {
        s.min_minor.max(1)
    } else {
        1.min(s.max_minor)
    };
    if min_positive >= s.max_minor {
        return s.max_minor;
    }

    let u = rng.next_f64();
    let idx = KNOT_PROBS
        .partition_point(|&p| p <= u)
        .saturating_sub(1)
        .min(11);

    let p_lo = KNOT_PROBS[idx];
    let p_hi = KNOT_PROBS[idx + 1];
    let q_lo = s.log_knots[idx];
    let q_hi = s.log_knots[idx + 1];

    let t = if p_hi > p_lo {
        ((u - p_lo) / (p_hi - p_lo)).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let y_base = q_lo + t * (q_hi - q_lo);
    let y = if jitter_scale > 0.0 && q_hi > q_lo {
        let half = 0.5 * jitter_scale * (q_hi - q_lo);
        let eps = (2.0 * rng.next_f64() - 1.0) * half;
        (y_base + eps).clamp(s.log_knots[0], s.log_knots[12])
    } else {
        y_base
    };

    let scale = 10_f64.powi(i32::from(s.exponent));
    let raw_f = (y.exp() * scale).round();
    let mut minor = if !raw_f.is_finite() || raw_f >= s.max_minor as f64 {
        s.max_minor
    } else if raw_f <= min_positive as f64 {
        min_positive
    } else {
        raw_f as i64
    };

    // Empirical integer rounding snap (only when >= 1 major unit so sub-unit cents stay positive)
    let unit = 10_i64.pow(u32::from(s.exponent));
    if minor >= unit && s.frac_whole_unit > 0.0 {
        let u_r = rng.next_f64();
        let grid = if u_r < s.frac_mult_1000 {
            Some(unit.saturating_mul(1_000))
        } else if u_r < s.frac_mult_100 {
            Some(unit.saturating_mul(100))
        } else if u_r < s.frac_mult_10 {
            Some(unit.saturating_mul(10))
        } else if u_r < s.frac_whole_unit {
            Some(unit)
        } else {
            None
        };

        if let Some(step) = grid
            && step > 0
        {
            let snapped = ((minor + step / 2) / step).saturating_mul(step);
            if snapped >= min_positive && snapped <= s.max_minor {
                minor = snapped;
            }
        }
    }

    minor.clamp(min_positive, s.max_minor)
}

/// Fitted two-leg FX log-ratio parameters (`docs/MODEL_SPEC.md` Section 2.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FxParams {
    /// Probability that same-currency legs have identical `minor_units`.
    pub same_currency_exact_match_rate: f64,
    /// Per-currency decimal exponents.
    pub exponents: BTreeMap<String, u8>,
    /// Ordered pair `"{curr_sent}->{curr_recv}"` log-ratio quantile knots `[p05, median, p95]`.
    pub pair_log_ratio_knots: BTreeMap<String, [f64; 3]>,
}

/// Replaceable trait boundary for two-leg `amount_received` derivation (`docs/MODEL_SPEC.md` 2.1).
pub trait FxModel: Send + Sync {
    /// Fitted parameter representation.
    type Params: Clone + Send + Sync;

    /// Fits FX parameters purely from `profile` and `currencies`.
    fn fit(
        &self,
        profile: &NormalProfile,
        currencies: &CurrencyTable,
    ) -> Result<Self::Params, GeneratorError>;

    /// Samples `amount_received` in `currency_received` minor units given `sent_minor` in `currency_sent`.
    fn sample(
        &self,
        params: &Self::Params,
        sent_minor: i64,
        currency_sent: &CurrencyCode,
        currency_received: &CurrencyCode,
        rng: &mut dyn StreamRng,
    ) -> i64;
}

/// Prototype v1 two-leg FX model preserving exact same-currency equality and empirical cross-currency log-ratios.
#[derive(Debug, Clone, Copy, Default)]
pub struct V1FxModel;

impl FxModel for V1FxModel {
    type Params = FxParams;

    fn fit(
        &self,
        profile: &NormalProfile,
        currencies: &CurrencyTable,
    ) -> Result<Self::Params, GeneratorError> {
        let mut exponents = BTreeMap::new();
        for curr_str in profile.categorical.currency_sent.frequencies.keys() {
            let exp = lookup_exponent(curr_str, currencies)?;
            exponents.insert(curr_str.clone(), exp);
        }
        for curr_str in profile.categorical.currency_received.frequencies.keys() {
            let exp = lookup_exponent(curr_str, currencies)?;
            exponents.insert(curr_str.clone(), exp);
        }

        let mut pair_log_ratio_knots = BTreeMap::new();
        for (pair_key, stats) in &profile.numeric.fx.pair_log_ratios {
            pair_log_ratio_knots.insert(pair_key.clone(), [stats.p05, stats.median, stats.p95]);
        }

        Ok(FxParams {
            same_currency_exact_match_rate: profile
                .numeric
                .fx
                .same_currency_exact_match_rate
                .unwrap_or(1.0)
                .clamp(0.0, 1.0),
            exponents,
            pair_log_ratio_knots,
        })
    }

    fn sample(
        &self,
        params: &Self::Params,
        sent_minor: i64,
        currency_sent: &CurrencyCode,
        currency_received: &CurrencyCode,
        rng: &mut dyn StreamRng,
    ) -> i64 {
        if sent_minor <= 0 {
            return 0;
        }
        if currency_sent == currency_received
            && rng.next_f64() < params.same_currency_exact_match_rate
        {
            return sent_minor;
        }

        let pair_key = format!("{currency_sent}->{currency_received}");
        let log_ratio = if let Some(&[p05, med, p95]) = params.pair_log_ratio_knots.get(&pair_key) {
            let u = rng.next_f64();
            if u < 0.5 {
                p05 + (u / 0.5) * (med - p05)
            } else {
                med + ((u - 0.5) / 0.5) * (p95 - med)
            }
        } else {
            0.0
        };

        let exp_s = params
            .exponents
            .get(currency_sent.as_str())
            .copied()
            .unwrap_or(2);
        let exp_r = params
            .exponents
            .get(currency_received.as_str())
            .copied()
            .unwrap_or(2);

        let sent_major = (sent_minor as f64) / 10_f64.powi(i32::from(exp_s));
        let recv_major = sent_major * log_ratio.exp();
        let recv_minor = (recv_major * 10_f64.powi(i32::from(exp_r))).round();
        if !recv_minor.is_finite() || recv_minor <= 1.0 {
            1
        } else if recv_minor >= i64::MAX as f64 {
            i64::MAX
        } else {
            recv_minor as i64
        }
    }
}

/// Helper building an alias table for currencies used by population/categorical models.
#[allow(dead_code)]
pub(crate) fn _dummy_keep_alias_import(_: Option<AliasTable<u8>>) {}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::rng::PhiloxRng;

    fn sample_stratum() -> StratumAmountParams {
        // Uniform log-space knots from ln(1.00) = 0.0 to ln(10000.00) = 4 * ln(10)
        let max_log = 4.0 * std::f64::consts::LN_10;
        let mut knots = [0.0_f64; 13];
        for (i, &p) in KNOT_PROBS.iter().enumerate() {
            knots[i] = p * max_log;
        }
        StratumAmountParams {
            exponent: 2,
            zero_rate: 0.0,
            min_minor: 100,
            max_minor: 1_000_000,
            log_knots: knots,
            frac_whole_unit: 0.0,
            frac_mult_10: 0.0,
            frac_mult_100: 0.0,
            frac_mult_1000: 0.0,
        }
    }

    #[test]
    fn unjittered_inverse_cdf_satisfies_dkw_bound_at_one_million_draws() {
        let s = sample_stratum();
        let mut by_currency = BTreeMap::new();
        by_currency.insert("USD".to_string(), s.clone());
        let params = AmountParams {
            jitter_scale: 0.0,
            by_stratum: BTreeMap::new(),
            by_currency,
        };

        let model = V1AmountModel;
        let key = AmountKey {
            currency: CurrencyCode::new("USD").unwrap(),
            format: PaymentFormat::new("ACH").unwrap(),
        };
        let mut rng = PhiloxRng::new(0x5759_5801, 2);

        let n = 1_000_000_usize;
        let mut logs = Vec::with_capacity(n);
        for _ in 0..n {
            let minor = model.sample(&params, &key, &mut rng);
            assert!((s.min_minor..=s.max_minor).contains(&minor));
            logs.push(((minor as f64) / 100.0).ln());
        }

        // DKW epsilon at alpha = 1e-6 for N = 1e6: sqrt(ln(2e6) / (2e6)) = 0.002694
        let dkw_tol = (2.0_f64 * 1e6_f64).ln().sqrt() / (2.0_f64 * 1e6_f64).sqrt();
        for (idx, &p_target) in KNOT_PROBS.iter().enumerate().skip(1).take(11) {
            let knot = s.log_knots[idx];
            let emp_cdf = (logs.iter().filter(|&&y| y <= knot).count() as f64) / (n as f64);
            assert!(
                (emp_cdf - p_target).abs() <= dkw_tol,
                "knot p={p_target}: emp_cdf={emp_cdf:.5} vs target={p_target:.5} (dkw_tol={dkw_tol:.5})"
            );
        }
    }

    #[test]
    fn degenerate_zero_variance_and_all_zero_strata_behave_cleanly() {
        let mut zero_var = sample_stratum();
        zero_var.min_minor = 5_000;
        zero_var.max_minor = 5_000;
        zero_var.log_knots = [50.0_f64.ln(); 13];

        let mut all_zero = sample_stratum();
        all_zero.zero_rate = 1.0;
        all_zero.min_minor = 0;
        all_zero.max_minor = 0;

        let mut by_currency = BTreeMap::new();
        by_currency.insert("USD".to_string(), zero_var);
        by_currency.insert("EUR".to_string(), all_zero);

        let params = AmountParams {
            jitter_scale: 0.5,
            by_stratum: BTreeMap::new(),
            by_currency,
        };
        let model = V1AmountModel;
        let mut rng = PhiloxRng::new(11, 0);

        let usd_key = AmountKey {
            currency: CurrencyCode::new("USD").unwrap(),
            format: PaymentFormat::new("Wire").unwrap(),
        };
        let eur_key = AmountKey {
            currency: CurrencyCode::new("EUR").unwrap(),
            format: PaymentFormat::new("Wire").unwrap(),
        };

        for _ in 0..100 {
            assert_eq!(model.sample(&params, &usd_key, &mut rng), 5_000);
            assert_eq!(model.sample(&params, &eur_key, &mut rng), 0);
        }
    }

    proptest! {
        #[test]
        fn prop_sampled_amounts_stay_within_stratum_min_max(
            jitter in 0.0_f64..=1.0_f64,
            w_unit in 0.0_f64..=1.0_f64,
        ) {
            let mut s = sample_stratum();
            s.frac_whole_unit = w_unit;
            s.frac_mult_10 = w_unit * 0.5;
            s.frac_mult_100 = w_unit * 0.25;
            s.frac_mult_1000 = w_unit * 0.1;

            let mut by_currency = BTreeMap::new();
            by_currency.insert("USD".to_string(), s.clone());
            let params = AmountParams {
                jitter_scale: jitter,
                by_stratum: BTreeMap::new(),
                by_currency,
            };
            let model = V1AmountModel;
            let key = AmountKey {
                currency: CurrencyCode::new("USD").unwrap(),
                format: PaymentFormat::new("ACH").unwrap(),
            };
            let mut rng = PhiloxRng::new(909, 5);
            for _ in 0..300 {
                let amt = model.sample(&params, &key, &mut rng);
                prop_assert!(amt >= s.min_minor && amt <= s.max_minor);
            }
        }
    }
}
