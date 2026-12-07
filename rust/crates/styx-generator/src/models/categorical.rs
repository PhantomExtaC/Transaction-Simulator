//! $O(1)$ Vose/Walker alias method and Dirichlet-smoothed conditional categorical models
//! (`docs/MODEL_SPEC.md` Section 2.2).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use styx_core::format::PaymentFormat;
use styx_core::ids::BankId;
use styx_core::money::CurrencyCode;
use styx_data::profile::categorical::{CategoricalMarginal, ConditionalTable};

use crate::error::GeneratorError;
use crate::loader::ProfileBundle;
use crate::rng::StreamRng;

/// $O(1)$ discrete sampler using Vose's Alias Method.
///
/// Scales $K$ weights so their mean is $1.0$ and pairs outcomes below $1.0$ (`small`)
/// with outcomes at or above $1.0$ (`large`) into $K$ uniform buckets, each holding
/// a primary threshold `prob[i]` and fallback index `alias[i]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AliasTable<T> {
    /// Outcome values indexed `0..K`.
    pub outcomes: Vec<T>,
    /// Primary outcome threshold `prob[i] in [0.0, 1.0]` for bucket `i`.
    pub prob: Vec<f64>,
    /// Fallback outcome index when `rng.next_f64() >= prob[i]`.
    pub alias: Vec<usize>,
}

impl<T: Clone> AliasTable<T> {
    /// Constructs an [`AliasTable`] deterministically from `(outcome, weight)` pairs.
    /// Zero-weight entries are filtered out unless all entries have zero weight.
    pub fn from_weighted(items: Vec<(T, f64)>) -> Result<Self, GeneratorError> {
        let mut filtered: Vec<(T, f64)> = Vec::with_capacity(items.len());
        let mut total = 0.0_f64;

        for (item, w) in items {
            if !w.is_finite() || w < 0.0 {
                return Err(GeneratorError::InvalidModelData(format!(
                    "invalid negative or non-finite alias weight: {w}"
                )));
            }
            if w > 0.0 {
                total += w;
                filtered.push((item, w));
            }
        }

        if filtered.is_empty() || total <= 0.0 {
            return Err(GeneratorError::InvalidModelData(
                "cannot build AliasTable from empty or zero-total weights".to_string(),
            ));
        }

        let k = filtered.len();
        if k == 1 {
            return Ok(Self {
                outcomes: vec![filtered.remove(0).0],
                prob: vec![1.0],
                alias: vec![0],
            });
        }

        let scale = (k as f64) / total;
        let mut scaled = Vec::with_capacity(k);
        let mut outcomes = Vec::with_capacity(k);
        let mut small = Vec::with_capacity(k);
        let mut large = Vec::with_capacity(k);

        for (idx, (item, w)) in filtered.into_iter().enumerate() {
            let q = w * scale;
            outcomes.push(item);
            scaled.push(q);
            if q < 1.0 {
                small.push(idx);
            } else {
                large.push(idx);
            }
        }

        let mut prob = vec![1.0_f64; k];
        let mut alias: Vec<usize> = (0..k).collect();

        while let (Some(l), Some(g)) = (small.pop(), large.pop()) {
            prob[l] = scaled[l].clamp(0.0, 1.0);
            alias[l] = g;
            scaled[g] = (scaled[g] + scaled[l]) - 1.0;
            if scaled[g] < 1.0 {
                small.push(g);
            } else {
                large.push(g);
            }
        }

        Ok(Self {
            outcomes,
            prob,
            alias,
        })
    }

    /// Samples one outcome in $O(1)$ time using 1 index draw and 1 uniform `[0, 1)` draw.
    #[must_use]
    pub fn sample<'a>(&'a self, rng: &mut dyn StreamRng) -> &'a T {
        let len = self.outcomes.len();
        if len == 1 {
            return &self.outcomes[0];
        }
        let idx = rng.gen_index(len);
        if rng.next_f64() < self.prob[idx] {
            &self.outcomes[idx]
        } else {
            &self.outcomes[self.alias[idx]]
        }
    }
}

/// Sparse outgoing bank transition row paired with its total empirical observation count.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SparseBankRow {
    /// Total normal outgoing transactions from this source bank.
    pub total_count: u64,
    /// Empirical destination bank sampler for this source bank.
    pub edges: AliasTable<BankId>,
}

/// Pure fitted parameters for [`V1CategoricalModel`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CategoricalParams {
    /// Global marginal `P(payment_format)`.
    pub format_marginal: AliasTable<PaymentFormat>,
    /// Global marginal `P(currency_sent)`.
    pub currency_sent_marginal: AliasTable<CurrencyCode>,
    /// Conditional `P(currency_sent | payment_format)` derived via Bayes' rule + Dirichlet smoothing.
    pub currency_sent_given_format: BTreeMap<String, AliasTable<CurrencyCode>>,
    /// Conditional `P(currency_received | currency_sent)` with Dirichlet smoothing.
    pub currency_recv_given_sent: BTreeMap<String, AliasTable<CurrencyCode>>,
    /// Global marginal `P(destination_bank)` used as Dirichlet backoff prior.
    pub dest_bank_global: AliasTable<BankId>,
    /// Per-source-bank empirical outgoing bank transitions.
    pub dest_bank_by_source: BTreeMap<u32, SparseBankRow>,
    /// Empirical Bayes / Dirichlet smoothing prior strength `alpha_bank`.
    pub dirichlet_alpha_bank: f64,
}

/// Replaceable trait boundary for categorical attribute sampling (`docs/MODEL_SPEC.md` 2.2).
pub trait CategoricalModel: Send + Sync {
    /// Fitted parameter representation.
    type Params: Clone + Send + Sync;

    /// Fits categorical and bank-transition samplers purely from `bundle`.
    fn fit(&self, bundle: &ProfileBundle) -> Result<Self::Params, GeneratorError>;

    /// Samples a `PaymentFormat`, respecting `preferred` with probability `preference_affinity`.
    fn sample_format(
        &self,
        params: &Self::Params,
        preferred: Option<&PaymentFormat>,
        preference_affinity: f64,
        rng: &mut dyn StreamRng,
    ) -> PaymentFormat;

    /// Samples `currency_sent` conditioned on `format` (and optional account preference).
    fn sample_currency_sent(
        &self,
        params: &Self::Params,
        format: &PaymentFormat,
        preferred: Option<&CurrencyCode>,
        preference_affinity: f64,
        rng: &mut dyn StreamRng,
    ) -> CurrencyCode;

    /// Samples `currency_received` conditioned on `currency_sent`.
    fn sample_currency_received(
        &self,
        params: &Self::Params,
        currency_sent: &CurrencyCode,
        rng: &mut dyn StreamRng,
    ) -> CurrencyCode;

    /// Samples `destination_bank` conditioned on `source_bank` with Dirichlet backoff.
    fn sample_destination_bank(
        &self,
        params: &Self::Params,
        source_bank: BankId,
        rng: &mut dyn StreamRng,
    ) -> BankId;
}

/// Prototype v1 Dirichlet-smoothed conditional categorical model using $O(1)$ alias tables.
#[derive(Debug, Clone, Copy, Default)]
pub struct V1CategoricalModel;

impl CategoricalModel for V1CategoricalModel {
    type Params = CategoricalParams;

    fn fit(&self, bundle: &ProfileBundle) -> Result<Self::Params, GeneratorError> {
        let cat = &bundle.normal.categorical;

        let format_marginal = build_format_alias(&cat.payment_format)?;
        let currency_sent_marginal = build_currency_alias(&cat.currency_sent)?;
        let currency_recv_marginal = build_currency_alias(&cat.currency_received)?;

        // Invert P(format | currency_sent) via Bayes' rule:
        // P(currency_sent = c | format = f) proportional to P_smoothed(f | c) * P(c)
        let alpha_cat = cat.format_given_currency_sent.dirichlet_alpha;
        let mut currency_sent_given_format = BTreeMap::new();
        for fmt in &format_marginal.outcomes {
            let mut weights = Vec::with_capacity(cat.currency_sent.frequencies.len());
            for (curr_str, curr_entry) in &cat.currency_sent.frequencies {
                let Ok(code) = CurrencyCode::new(curr_str) else {
                    continue;
                };
                let p_f_given_c = smoothed_cell(
                    &cat.format_given_currency_sent,
                    curr_str,
                    fmt.as_str(),
                    &cat.payment_format,
                    alpha_cat,
                );
                let joint = p_f_given_c * curr_entry.probability;
                weights.push((code, joint));
            }
            let table = AliasTable::from_weighted(weights)
                .unwrap_or_else(|_| currency_sent_marginal.clone());
            currency_sent_given_format.insert(fmt.as_str().to_string(), table);
        }

        // Build P(currency_received | currency_sent)
        let alpha_recv = cat.currency_received_given_sent.dirichlet_alpha;
        let mut currency_recv_given_sent = BTreeMap::new();
        for cs_str in cat.currency_sent.frequencies.keys() {
            let mut weights = Vec::with_capacity(cat.currency_received.frequencies.len());
            for cr_str in cat.currency_received.frequencies.keys() {
                let Ok(code) = CurrencyCode::new(cr_str) else {
                    continue;
                };
                let prob = smoothed_cell(
                    &cat.currency_received_given_sent,
                    cs_str,
                    cr_str,
                    &cat.currency_received,
                    alpha_recv,
                );
                weights.push((code, prob));
            }
            let table = AliasTable::from_weighted(weights)
                .unwrap_or_else(|_| currency_recv_marginal.clone());
            currency_recv_given_sent.insert(cs_str.clone(), table);
        }

        // Global destination bank fallback (prefer destination_bank marginal, else source_bank)
        let bank_marginal = if cat.destination_bank.frequencies.is_empty() {
            &cat.source_bank
        } else {
            &cat.destination_bank
        };
        let dest_bank_global = build_bank_alias(bank_marginal)?;

        // Group sparse bank transitions by source_bank
        let mut grouped: BTreeMap<u32, Vec<(BankId, f64)>> = BTreeMap::new();
        let mut totals: BTreeMap<u32, u64> = BTreeMap::new();
        for edge in &bundle.bank_transitions {
            let Ok(dst_id) = BankId::new(edge.destination_bank) else {
                continue;
            };
            grouped
                .entry(edge.source_bank)
                .or_default()
                .push((dst_id, edge.count as f64));
            *totals.entry(edge.source_bank).or_insert(0) += edge.count;
        }

        let mut dest_bank_by_source = BTreeMap::new();
        for (src_id, items) in grouped {
            let total_count = totals.get(&src_id).copied().unwrap_or(0);
            if total_count > 0
                && let Ok(edges) = AliasTable::from_weighted(items)
            {
                dest_bank_by_source.insert(src_id, SparseBankRow { total_count, edges });
            }
        }

        Ok(CategoricalParams {
            format_marginal,
            currency_sent_marginal,
            currency_sent_given_format,
            currency_recv_given_sent,
            dest_bank_global,
            dest_bank_by_source,
            dirichlet_alpha_bank: cat.bank_transitions.dirichlet_alpha,
        })
    }

    fn sample_format(
        &self,
        params: &Self::Params,
        preferred: Option<&PaymentFormat>,
        preference_affinity: f64,
        rng: &mut dyn StreamRng,
    ) -> PaymentFormat {
        if let Some(pref) = preferred
            && preference_affinity > 0.0
            && rng.next_f64() < preference_affinity.clamp(0.0, 1.0)
        {
            return pref.clone();
        }
        params.format_marginal.sample(rng).clone()
    }

    fn sample_currency_sent(
        &self,
        params: &Self::Params,
        format: &PaymentFormat,
        preferred: Option<&CurrencyCode>,
        preference_affinity: f64,
        rng: &mut dyn StreamRng,
    ) -> CurrencyCode {
        let table = params
            .currency_sent_given_format
            .get(format.as_str())
            .unwrap_or(&params.currency_sent_marginal);

        // Only apply account currency preference if that currency has support under `format`
        // (prevents assigning USD to a "Bitcoin" transaction).
        if let Some(pref) = preferred
            && preference_affinity > 0.0
            && table.outcomes.contains(pref)
            && rng.next_f64() < preference_affinity.clamp(0.0, 1.0)
        {
            return pref.clone();
        }
        table.sample(rng).clone()
    }

    fn sample_currency_received(
        &self,
        params: &Self::Params,
        currency_sent: &CurrencyCode,
        rng: &mut dyn StreamRng,
    ) -> CurrencyCode {
        match params.currency_recv_given_sent.get(currency_sent.as_str()) {
            Some(table) => table.sample(rng).clone(),
            None => params.currency_sent_marginal.sample(rng).clone(),
        }
    }

    fn sample_destination_bank(
        &self,
        params: &Self::Params,
        source_bank: BankId,
        rng: &mut dyn StreamRng,
    ) -> BankId {
        if let Some(row) = params.dest_bank_by_source.get(&source_bank.get()) {
            let n = row.total_count as f64;
            let p_emp = n / (n + params.dirichlet_alpha_bank.max(0.0));
            if rng.next_f64() < p_emp {
                return *row.edges.sample(rng);
            }
        }
        *params.dest_bank_global.sample(rng)
    }
}

fn smoothed_cell(
    table: &ConditionalTable,
    cond: &str,
    outcome: &str,
    global_marginal: &CategoricalMarginal,
    alpha: f64,
) -> f64 {
    let g_prob = global_marginal
        .frequencies
        .get(outcome)
        .map_or(0.0, |e| e.probability);
    let Some(row) = table.rows.get(cond) else {
        return g_prob;
    };
    let n = row.total_count as f64;
    let obs = row.outcomes.get(outcome).map_or(0.0, |e| e.count as f64);
    let denom = n + alpha.max(0.0);
    if denom <= 0.0 {
        g_prob
    } else {
        (obs + alpha.max(0.0) * g_prob) / denom
    }
}

pub(crate) fn build_format_alias(
    marginal: &CategoricalMarginal,
) -> Result<AliasTable<PaymentFormat>, GeneratorError> {
    let mut items = Vec::with_capacity(marginal.frequencies.len());
    for (k, entry) in &marginal.frequencies {
        let fmt = PaymentFormat::new(k)
            .map_err(|e| GeneratorError::InvalidModelData(format!("invalid format `{k}`: {e}")))?;
        items.push((fmt, entry.probability));
    }
    AliasTable::from_weighted(items)
}

pub(crate) fn build_currency_alias(
    marginal: &CategoricalMarginal,
) -> Result<AliasTable<CurrencyCode>, GeneratorError> {
    let mut items = Vec::with_capacity(marginal.frequencies.len());
    for (k, entry) in &marginal.frequencies {
        let code = CurrencyCode::new(k).map_err(|e| {
            GeneratorError::InvalidModelData(format!("invalid currency `{k}`: {e}"))
        })?;
        items.push((code, entry.probability));
    }
    AliasTable::from_weighted(items)
}

pub(crate) fn build_bank_alias(
    marginal: &CategoricalMarginal,
) -> Result<AliasTable<BankId>, GeneratorError> {
    let mut items = Vec::with_capacity(marginal.frequencies.len());
    for (k, entry) in &marginal.frequencies {
        let raw: u32 = k
            .parse()
            .map_err(|_| GeneratorError::InvalidModelData(format!("invalid BankId `{k}`")))?;
        let id = BankId::new(raw)
            .map_err(|e| GeneratorError::InvalidModelData(format!("invalid BankId `{k}`: {e}")))?;
        items.push((id, entry.probability));
    }
    AliasTable::from_weighted(items)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::rng::PhiloxRng;

    #[test]
    fn alias_table_reproduces_marginal_within_five_sigma_at_one_million_draws() {
        let weights = vec![
            ("A", 0.50),
            ("B", 0.30),
            ("C", 0.15),
            ("D", 0.049),
            ("E", 0.001),
        ];
        let table = AliasTable::from_weighted(weights.clone()).unwrap();
        let mut rng = PhiloxRng::new(0x5759_5801, 1);

        let n = 1_000_000_usize;
        let mut counts = BTreeMap::new();
        for _ in 0..n {
            let v = *table.sample(&mut rng);
            *counts.entry(v).or_insert(0_usize) += 1;
        }

        for (label, p_true) in weights {
            let p_hat = (*counts.get(label).unwrap_or(&0) as f64) / (n as f64);
            let tol = 5.0 * (p_true * (1.0 - p_true) / (n as f64)).sqrt() + 1e-6;
            assert!(
                (p_hat - p_true).abs() <= tol,
                "category {label}: p_hat={p_hat:.6} vs p_true={p_true:.6} (tol={tol:.6})"
            );
        }
    }

    #[test]
    fn alias_table_handles_single_category_and_zero_weights() {
        let single = AliasTable::from_weighted(vec![("ONLY", 3.5)]).unwrap();
        let mut rng = PhiloxRng::new(99, 0);
        for _ in 0..100 {
            assert_eq!(*single.sample(&mut rng), "ONLY");
        }

        let with_zero = AliasTable::from_weighted(vec![("ZERO", 0.0), ("ONE", 1.0)]).unwrap();
        for _ in 0..100 {
            assert_eq!(*with_zero.sample(&mut rng), "ONE");
        }
    }

    proptest! {
        #[test]
        fn prop_alias_table_always_returns_valid_outcomes(
            weights in prop::collection::vec(0.0001_f64..100.0_f64, 1..25)
        ) {
            let items: Vec<(usize, f64)> = weights.into_iter().enumerate().collect();
            let k = items.len();
            let table = AliasTable::from_weighted(items).unwrap();
            let mut rng = PhiloxRng::new(777, 3);
            for _ in 0..200 {
                let idx = *table.sample(&mut rng);
                prop_assert!(idx < k);
            }
        }
    }
}
