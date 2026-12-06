//! Marginal categorical distributions, rare-category detection, conditional probability
//! tables, and Empirical Bayes / Dirichlet smoothing (`docs/PROFILE_SPEC.md` Section 4).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::profile::numeric::{QuantileGrid, norm_zero};

/// Frequency and empirical probability for a single category value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CategoryEntry {
    /// Exact observation count.
    pub count: u64,
    /// Empirical probability `count / total_count`.
    pub probability: f64,
}

/// Marginal categorical distribution with configurable rare-category list.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CategoricalMarginal {
    /// Total observations counted.
    pub total_count: u64,
    /// Number of distinct observed categories.
    pub distinct_count: u64,
    /// Deterministic ascending map of category -> `{ count, probability }`.
    pub frequencies: BTreeMap<String, CategoryEntry>,
    /// Sorted list of categories with `probability < rare_prob_threshold || count < rare_min_count`.
    pub rare_categories: Vec<String>,
}

impl CategoricalMarginal {
    /// Builds a [`CategoricalMarginal`] from raw counts and rare-category thresholds.
    #[must_use]
    pub fn from_counts(
        counts: &BTreeMap<String, u64>,
        rare_prob_threshold: f64,
        rare_min_count: u64,
    ) -> Self {
        let total_count: u64 = counts.values().copied().sum();
        let distinct_count = u64::try_from(counts.len()).unwrap_or(u64::MAX);
        let mut frequencies = BTreeMap::new();
        let mut rare_categories = Vec::new();

        for (key, &count) in counts {
            let probability = if total_count == 0 {
                0.0
            } else {
                norm_zero(count as f64 / total_count as f64)
            };
            if probability < rare_prob_threshold || count < rare_min_count {
                rare_categories.push(key.clone());
            }
            frequencies.insert(key.clone(), CategoryEntry { count, probability });
        }

        Self {
            total_count,
            distinct_count,
            frequencies,
            rare_categories,
        }
    }

    /// Builds a [`CategoricalMarginal`] from `u32` ID counts (e.g., synthetic `BankId`s).
    #[must_use]
    pub fn from_u32_counts(
        counts: &BTreeMap<u32, u64>,
        rare_prob_threshold: f64,
        rare_min_count: u64,
    ) -> Self {
        let string_counts: BTreeMap<String, u64> =
            counts.iter().map(|(&k, &v)| (k.to_string(), v)).collect();
        Self::from_counts(&string_counts, rare_prob_threshold, rare_min_count)
    }
}

/// One conditioning row in a [`ConditionalTable`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ConditionalRow {
    /// Total observations for this conditioning value `c(a)`.
    pub total_count: u64,
    /// Empirical conditional distribution `P(b | a) = c(a, b) / c(a)`.
    pub outcomes: BTreeMap<String, CategoryEntry>,
}

/// Conditional probability table `P(outcome | condition)` with Dirichlet smoothing metadata.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ConditionalTable {
    /// Dirichlet prior strength `alpha` toward the global outcome marginal (`Section 4.3`).
    pub dirichlet_alpha: f64,
    /// Conditioning value `a` -> empirical outcome row.
    pub rows: BTreeMap<String, ConditionalRow>,
}

impl ConditionalTable {
    /// Builds a [`ConditionalTable`] from nested `(condition -> (outcome -> count))` maps.
    #[must_use]
    pub fn from_counts(
        counts: &BTreeMap<String, BTreeMap<String, u64>>,
        dirichlet_alpha: f64,
    ) -> Self {
        let mut rows = BTreeMap::new();
        for (cond, outcome_counts) in counts {
            let total_count: u64 = outcome_counts.values().copied().sum();
            let mut outcomes = BTreeMap::new();
            for (outcome, &count) in outcome_counts {
                let probability = if total_count == 0 {
                    0.0
                } else {
                    norm_zero(count as f64 / total_count as f64)
                };
                outcomes.insert(outcome.clone(), CategoryEntry { count, probability });
            }
            rows.insert(
                cond.clone(),
                ConditionalRow {
                    total_count,
                    outcomes,
                },
            );
        }
        Self {
            dirichlet_alpha,
            rows,
        }
    }

    /// Evaluates the Empirical Bayes / Dirichlet-smoothed distribution `P_hat(b | a)` over
    /// the support of `global_marginal` (`docs/PROFILE_SPEC.md` Section 4.3).
    #[must_use]
    pub fn smoothed_distribution(
        &self,
        condition: &str,
        global_marginal: &CategoricalMarginal,
    ) -> BTreeMap<String, f64> {
        let row = self.rows.get(condition);
        let row_total = row.map_or(0_u64, |r| r.total_count) as f64;
        let denom = row_total + self.dirichlet_alpha;
        let mut smoothed = BTreeMap::new();

        for (outcome, global_entry) in &global_marginal.frequencies {
            let obs = row
                .and_then(|r| r.outcomes.get(outcome))
                .map_or(0_u64, |e| e.count) as f64;
            let prob = if denom <= 0.0 {
                global_entry.probability
            } else {
                norm_zero((obs + self.dirichlet_alpha * global_entry.probability) / denom)
            };
            smoothed.insert(outcome.clone(), prob);
        }
        smoothed
    }
}

/// Summary statistics for the sparse bank-to-bank transition sidecar (`bank_transitions.parquet`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BankTransitionSummary {
    /// Distinct originating banks observed.
    pub unique_source_banks: u64,
    /// Distinct destination banks observed.
    pub unique_dest_banks: u64,
    /// Distinct directed `(source_bank, destination_bank)` rows written to `bank_transitions.parquet`.
    pub unique_directed_pairs: u64,
    /// Count of transactions with `source_bank == destination_bank`.
    pub same_bank_count: u64,
    /// Fraction of transactions with `source_bank == destination_bank`.
    pub same_bank_rate: f64,
    /// Dirichlet smoothing prior strength recorded for downstream generators.
    pub dirichlet_alpha: f64,
    /// Quantile grid of per-bank `p_same_bank(b)` across all active source banks.
    pub per_bank_same_bank_rate_quantiles: Option<QuantileGrid>,
}

/// Complete categorical and conditional section of `profile.json` (`docs/PROFILE_SPEC.md` 4).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CategoricalProfile {
    /// Marginal distribution of `currency_sent`.
    pub currency_sent: CategoricalMarginal,
    /// Marginal distribution of `currency_received`.
    pub currency_received: CategoricalMarginal,
    /// Marginal distribution of `payment_format`.
    pub payment_format: CategoricalMarginal,
    /// Marginal distribution of synthetic `source_bank` IDs.
    pub source_bank: CategoricalMarginal,
    /// Marginal distribution of synthetic `destination_bank` IDs.
    pub destination_bank: CategoricalMarginal,
    /// Conditional `P(payment_format | currency_sent)`.
    pub format_given_currency_sent: ConditionalTable,
    /// Conditional `P(currency_received | currency_sent)`.
    pub currency_received_given_sent: ConditionalTable,
    /// Sparse bank-to-bank transition summary (full edges live in `bank_transitions.parquet`).
    pub bank_transitions: BankTransitionSummary,
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    proptest! {
        #[test]
        fn prop_marginal_and_conditional_probabilities_sum_to_one(
            pairs in prop::collection::vec(
                (
                    prop::sample::select(vec!["USD", "EUR", "JPY", "BTC"]),
                    prop::sample::select(vec!["ACH", "Wire", "Cash", "Cheque"]),
                ),
                1..200
            ),
            alpha in 0.0_f64..20.0_f64,
        ) {
            let mut global_fmt: BTreeMap<String, u64> = BTreeMap::new();
            let mut cond: BTreeMap<String, BTreeMap<String, u64>> = BTreeMap::new();
            for (c, f) in &pairs {
                *global_fmt.entry((*f).to_string()).or_insert(0) += 1;
                *cond
                    .entry((*c).to_string())
                    .or_default()
                    .entry((*f).to_string())
                    .or_insert(0) += 1;
            }

            let marginal = CategoricalMarginal::from_counts(&global_fmt, 0.05, 2);
            let marginal_sum: f64 = marginal.frequencies.values().map(|e| e.probability).sum();
            prop_assert!((marginal_sum - 1.0).abs() < 1e-12);

            let table = ConditionalTable::from_counts(&cond, alpha);
            for (c, row) in &table.rows {
                let row_sum: f64 = row.outcomes.values().map(|e| e.probability).sum();
                prop_assert!((row_sum - 1.0).abs() < 1e-12);

                let smoothed = table.smoothed_distribution(c, &marginal);
                let smoothed_sum: f64 = smoothed.values().sum();
                prop_assert!((smoothed_sum - 1.0).abs() < 1e-12);
            }
        }
    }
}
