//! Three-outcome counterparty selector: format-conditioned self-loops, bounded sticky
//! address-book reuse, and bank-routed degree-weighted preferential attachment
//! (`docs/MODEL_SPEC.md` Section 2.5).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use styx_core::format::PaymentFormat;
use styx_core::ids::{AccountId, BankId};

use crate::error::GeneratorError;
use crate::loader::ProfileBundle;
use crate::models::account::AccountAttributes;
use crate::models::categorical::{
    AliasTable, CategoricalModel, CategoricalParams, V1CategoricalModel,
};
use crate::rng::StreamRng;

/// Default cap on tracked counterparties per account (`<= 130 MB` for 515k accounts).
pub const DEFAULT_MAX_ADDRESS_BOOK: usize = 64;

/// Default preferential attachment exponent `(in_weight + 1)^gamma`.
pub const DEFAULT_ATTACHMENT_EXPONENT: f64 = 0.75;

/// Conditioning input for a single counterparty selection step.
#[derive(Debug, Clone, PartialEq)]
pub struct CounterpartyRequest {
    /// Originating account.
    pub source_account: AccountId,
    /// Originating bank.
    pub source_bank: BankId,
    /// Activity class of `source_account`.
    pub activity_class: u8,
    /// Transaction payment format.
    pub format: PaymentFormat,
}

/// Pure fitted parameters for [`V1CounterpartyModel`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CounterpartyParams {
    /// Fallback self-loop probability for formats not explicitly listed.
    pub default_self_loop_prob: f64,
    /// Format-conditioned self-loop probabilities calibrated to `self_loop_rate`.
    pub self_loop_prob_by_format: BTreeMap<String, f64>,
    /// Per-activity-class Chinese Restaurant Process stickiness `theta_c` (`u / (u + theta_c)`).
    pub repeat_stickiness_theta: Vec<f64>,
    /// Maximum tracked neighbors per account in the bounded address book.
    pub max_address_book: usize,
    /// Preferential attachment exponent `gamma` for new counterparty discovery.
    pub attachment_exponent: f64,
    /// Categorical parameters used for `P(destination_bank | source_bank)`.
    pub categorical: CategoricalParams,
}

/// Bounded per-account address book + bank-indexed candidate pools for $O(1)$ attachment.
#[derive(Debug, Clone, PartialEq)]
pub struct CounterpartyState {
    /// Dense slot index `0..V` keyed by `AccountId::get()`.
    id_to_slot: BTreeMap<u64, usize>,
    /// Active account IDs indexed by dense slot `0..V`.
    slot_to_id: Vec<AccountId>,
    /// Static home bank for each active account slot `0..V`.
    slot_to_bank: Vec<BankId>,
    /// Bounded neighbor list `(neighbor_slot, hit_count)` per dense account slot.
    address_books: Vec<Vec<(usize, u32)>>,
    /// Total prior non-self transactions per account (exact CRP customer count `j`).
    nonself_tx_count: Vec<u32>,
    /// Per-bank candidate samplers (`bank_id -> AliasTable<AccountId>`).
    bank_pools: BTreeMap<u32, AliasTable<AccountId>>,
    /// Global active account fallback pool when a destination bank has `<= 1` active account.
    global_pool: AliasTable<AccountId>,
}

/// Replaceable trait boundary for counterparty and destination-bank selection (`2.5`).
pub trait CounterpartyModel: Send + Sync {
    /// Fitted parameter representation.
    type Params: Clone + Send + Sync;
    /// Mutable per-simulation counterparty address-book state.
    type State: Clone + Send + Sync;

    /// Fits counterparty parameters purely from `bundle`.
    fn fit(&self, bundle: &ProfileBundle) -> Result<Self::Params, GeneratorError>;

    /// Initializes bounded address books and per-bank candidate pools from minted accounts.
    fn init_state(&self, params: &Self::Params, accounts: &[AccountAttributes]) -> Self::State;

    /// Selects `(destination_bank, destination_account)` for one transaction.
    fn sample(
        &self,
        params: &Self::Params,
        state: &mut Self::State,
        req: &CounterpartyRequest,
        rng: &mut dyn StreamRng,
    ) -> (BankId, AccountId);
}

/// Prototype v1 three-outcome counterparty selector.
#[derive(Debug, Clone, Copy, Default)]
pub struct V1CounterpartyModel;

impl CounterpartyModel for V1CounterpartyModel {
    type Params = CounterpartyParams;
    type State = CounterpartyState;

    fn fit(&self, bundle: &ProfileBundle) -> Result<Self::Params, GeneratorError> {
        let categorical = V1CategoricalModel.fit(bundle)?;
        let rel = &bundle.normal.relational;
        let cat = &bundle.normal.categorical;

        let self_loop_rate = rel.self_loop_rate.clamp(0.0, 0.99);
        let mut self_loop_prob_by_format = BTreeMap::new();

        // Calibrate format-conditioned self-loop probabilities so sum_f P(f) * p_self(f) == self_loop_rate.
        let reinv_prob = cat
            .payment_format
            .frequencies
            .get("Reinvestment")
            .map_or(0.0, |e| e.probability);

        let default_self_loop_prob = if reinv_prob > 0.0 && reinv_prob < 1.0 {
            let p_reinv = (self_loop_rate / reinv_prob).min(0.95);
            let residual = (self_loop_rate - reinv_prob * p_reinv).max(0.0);
            let p_other = (residual / (1.0 - reinv_prob)).clamp(0.0, 0.95);
            for fmt_name in cat.payment_format.frequencies.keys() {
                let p = if fmt_name == "Reinvestment" {
                    p_reinv
                } else {
                    p_other
                };
                self_loop_prob_by_format.insert(fmt_name.clone(), p);
            }
            p_other
        } else {
            for fmt_name in cat.payment_format.frequencies.keys() {
                self_loop_prob_by_format.insert(fmt_name.clone(), self_loop_rate);
            }
            self_loop_rate
        };

        // Solve exact Chinese Restaurant Process concentration theta_c per activity class
        // so E[K_m(theta_c)] = sum_{j=0}^{m-1} theta_c / (theta_c + j) matches target unique pairs.
        let rep_rate = rel.repeated_counterparty_rate.clamp(0.0, 0.99);
        let num_classes = usize::from(bundle.normal.account.num_activity_classes.max(1));
        let mut repeat_stickiness_theta = Vec::with_capacity(num_classes);

        for c_idx in 0..num_classes {
            // `tx_count_sum` in AccountProfile counts both incoming and outgoing participations (~2x out).
            let mean_out = bundle
                .normal
                .account
                .activity_classes
                .get(c_idx)
                .map_or(4.0, |c| {
                    if c.account_count > 0 {
                        (0.5 * (c.tx_count_sum as f64) / (c.account_count as f64)).max(1.0)
                    } else {
                        4.0
                    }
                });

            let m_nonself = (mean_out * (1.0 - self_loop_rate)).round().max(1.0) as usize;
            let expected_self_unique = 1.0 - (-mean_out * self_loop_rate).exp();
            let target_total_unique = mean_out * (1.0 - rep_rate);
            let k_nonself_target = (target_total_unique - expected_self_unique).max(1.0);

            let theta = solve_crp_theta(m_nonself, k_nonself_target);
            repeat_stickiness_theta.push(theta);
        }

        Ok(CounterpartyParams {
            default_self_loop_prob,
            self_loop_prob_by_format,
            repeat_stickiness_theta,
            max_address_book: DEFAULT_MAX_ADDRESS_BOOK,
            attachment_exponent: DEFAULT_ATTACHMENT_EXPONENT,
            categorical,
        })
    }

    fn init_state(&self, params: &Self::Params, accounts: &[AccountAttributes]) -> Self::State {
        let mut id_to_slot = BTreeMap::new();
        let mut slot_to_id = Vec::new();
        let mut slot_to_bank = Vec::new();
        let mut by_bank: BTreeMap<u32, Vec<(AccountId, f64)>> = BTreeMap::new();
        let mut global_items: Vec<(AccountId, f64)> = Vec::new();

        for acc in accounts {
            if acc.is_dormant {
                continue;
            }
            let slot = slot_to_id.len();
            id_to_slot.insert(acc.account_id.get(), slot);
            slot_to_id.push(acc.account_id);
            slot_to_bank.push(acc.home_bank);

            let weight = (acc.activity_weight.max(0.1) + 1.0).powf(params.attachment_exponent);
            by_bank
                .entry(acc.home_bank.get())
                .or_default()
                .push((acc.account_id, weight));
            global_items.push((acc.account_id, weight));
        }

        if slot_to_id.is_empty() {
            for acc in accounts {
                let slot = slot_to_id.len();
                id_to_slot.insert(acc.account_id.get(), slot);
                slot_to_id.push(acc.account_id);
                slot_to_bank.push(acc.home_bank);
                by_bank
                    .entry(acc.home_bank.get())
                    .or_default()
                    .push((acc.account_id, 1.0));
                global_items.push((acc.account_id, 1.0));
            }
        }

        let Ok(global_pool) = AliasTable::from_weighted(global_items) else {
            return CounterpartyState {
                id_to_slot: BTreeMap::new(),
                slot_to_id: Vec::new(),
                slot_to_bank: Vec::new(),
                address_books: Vec::new(),
                nonself_tx_count: Vec::new(),
                bank_pools: BTreeMap::new(),
                global_pool: AliasTable {
                    outcomes: Vec::new(),
                    prob: Vec::new(),
                    alias: Vec::new(),
                },
            };
        };

        let mut bank_pools = BTreeMap::new();
        for (bank_id, items) in by_bank {
            if let Ok(table) = AliasTable::from_weighted(items) {
                bank_pools.insert(bank_id, table);
            }
        }

        let n_slots = slot_to_id.len();
        CounterpartyState {
            id_to_slot,
            slot_to_id,
            slot_to_bank,
            address_books: vec![Vec::new(); n_slots],
            nonself_tx_count: vec![0_u32; n_slots],
            bank_pools,
            global_pool,
        }
    }

    fn sample(
        &self,
        params: &Self::Params,
        state: &mut Self::State,
        req: &CounterpartyRequest,
        rng: &mut dyn StreamRng,
    ) -> (BankId, AccountId) {
        if state.slot_to_id.is_empty() {
            return (req.source_bank, req.source_account);
        }

        // 1. Format-conditioned self-loop check
        let p_self = params
            .self_loop_prob_by_format
            .get(req.format.as_str())
            .copied()
            .unwrap_or(params.default_self_loop_prob);
        if rng.next_f64() < p_self {
            return (req.source_bank, req.source_account);
        }

        let src_slot = state.id_to_slot.get(&req.source_account.get()).copied();
        let theta = params
            .repeat_stickiness_theta
            .get(usize::from(req.activity_class))
            .copied()
            .unwrap_or(1.0);

        // 2. Sticky repeat counterparty via exact CRP probability j / (j + theta)
        if let Some(slot) = src_slot {
            let prior_nonself = state.nonself_tx_count.get(slot).copied().unwrap_or(0);
            if let Some(cnt) = state.nonself_tx_count.get_mut(slot) {
                *cnt = prior_nonself.saturating_add(1);
            }

            if prior_nonself > 0
                && let Some(book) = state.address_books.get(slot)
                && !book.is_empty()
            {
                let j = f64::from(prior_nonself);
                let p_reuse = j / (j + theta.max(0.0));
                if rng.next_f64() < p_reuse {
                    let total_hits: u64 = book.iter().map(|&(_, h)| u64::from(h)).sum();
                    let mut target = rng.gen_index(usize::try_from(total_hits).unwrap_or(1)) as u64;
                    let mut chosen_pos = 0;
                    for (pos, &(_, hits)) in book.iter().enumerate() {
                        let h = u64::from(hits);
                        if target < h {
                            chosen_pos = pos;
                            break;
                        }
                        target -= h;
                    }
                    let dst_slot = state.address_books[slot][chosen_pos].0;
                    state.address_books[slot][chosen_pos].1 =
                        state.address_books[slot][chosen_pos].1.saturating_add(1);
                    return (state.slot_to_bank[dst_slot], state.slot_to_id[dst_slot]);
                }
            }
        }

        // 3. New counterparty discovery via bank-routed degree-weighted attachment
        let mut dst_bank =
            V1CategoricalModel.sample_destination_bank(&params.categorical, req.source_bank, rng);
        let pool = state
            .bank_pools
            .get(&dst_bank.get())
            .unwrap_or(&state.global_pool);

        let mut dst_acc = *pool.sample(rng);
        if dst_acc == req.source_account && state.slot_to_id.len() > 1 {
            for _ in 0..4 {
                let cand = *pool.sample(rng);
                if cand != req.source_account {
                    dst_acc = cand;
                    break;
                }
            }
            if dst_acc == req.source_account {
                let cand = *state.global_pool.sample(rng);
                if cand != req.source_account {
                    dst_acc = cand;
                } else if let Some(s) = src_slot {
                    let alt = (s + 1) % state.slot_to_id.len();
                    dst_acc = state.slot_to_id[alt];
                }
            }
        }

        if let Some(&d_slot) = state.id_to_slot.get(&dst_acc.get()) {
            dst_bank = state.slot_to_bank[d_slot];
            if let Some(s_slot) = src_slot
                && s_slot != d_slot
                && params.max_address_book > 0
                && let Some(book) = state.address_books.get_mut(s_slot)
            {
                if let Some(existing) = book.iter_mut().find(|(nbr, _)| *nbr == d_slot) {
                    existing.1 = existing.1.saturating_add(1);
                } else if book.len() < params.max_address_book {
                    book.push((d_slot, 1));
                } else if let Some((min_idx, _)) =
                    book.iter().enumerate().min_by_key(|&(_, &(_, h))| h)
                {
                    book[min_idx] = (d_slot, 1);
                }
            }
        } else if dst_acc == req.source_account {
            dst_bank = req.source_bank;
        }

        (dst_bank, dst_acc)
    }
}

/// Solves `sum_{j=0}^{m-1} theta / (theta + j) = k_target` via bisection so the Chinese
/// Restaurant Process matches the target expected unique counterparty count `k_target`.
fn solve_crp_theta(m: usize, k_target: f64) -> f64 {
    if m <= 1 || k_target <= 1.0 {
        return 1e-4;
    }
    let max_k = m as f64;
    if k_target >= max_k - 1e-3 {
        return 1_000_000.0;
    }

    let expected_tables = |theta: f64| -> f64 {
        let mut sum = 0.0_f64;
        for j in 0..m {
            sum += theta / (theta + (j as f64));
        }
        sum
    };

    let mut lo = 1e-4_f64;
    let mut hi = 1_000_000.0_f64;
    for _ in 0..50 {
        let mid = 0.5 * (lo + hi);
        if expected_tables(mid) < k_target {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use styx_core::money::CurrencyCode;
    use styx_data::profile::account::{AccountProfile, ActivityClassSummary};
    use styx_data::profile::categorical::{CategoricalMarginal, CategoricalProfile, CategoryEntry};
    use styx_data::profile::model::{NormalProfile, ProfileHeader};
    use styx_data::profile::numeric::NumericProfile;
    use styx_data::profile::relational::RelationalProfile;
    use styx_data::profile::temporal::{
        ActiveSpanStats, DayOfWeekProfile, HourOfDayProfile, InterArrivalStats, TemporalProfile,
    };

    use super::*;
    use crate::rng::PhiloxRng;

    fn build_synthetic_bundle(
        num_accounts: u64,
        total_txs: u64,
        self_loop_rate: f64,
        repeated_counterparty_rate: f64,
    ) -> ProfileBundle {
        let mut fmt_freq = BTreeMap::new();
        fmt_freq.insert(
            "ACH".to_string(),
            CategoryEntry {
                count: total_txs,
                probability: 1.0,
            },
        );

        let mut curr_freq = BTreeMap::new();
        curr_freq.insert(
            "USD".to_string(),
            CategoryEntry {
                count: total_txs,
                probability: 1.0,
            },
        );

        let mut bank_freq = BTreeMap::new();
        bank_freq.insert(
            "1".to_string(),
            CategoryEntry {
                count: total_txs / 2,
                probability: 0.5,
            },
        );
        bank_freq.insert(
            "2".to_string(),
            CategoryEntry {
                count: total_txs / 2,
                probability: 0.5,
            },
        );

        let cat = CategoricalProfile {
            payment_format: CategoricalMarginal {
                total_count: total_txs,
                distinct_count: 1,
                frequencies: fmt_freq,
                rare_categories: Vec::new(),
            },
            currency_sent: CategoricalMarginal {
                total_count: total_txs,
                distinct_count: 1,
                frequencies: curr_freq.clone(),
                rare_categories: Vec::new(),
            },
            currency_received: CategoricalMarginal {
                total_count: total_txs,
                distinct_count: 1,
                frequencies: curr_freq,
                rare_categories: Vec::new(),
            },
            source_bank: CategoricalMarginal {
                total_count: total_txs,
                distinct_count: 2,
                frequencies: bank_freq.clone(),
                rare_categories: Vec::new(),
            },
            destination_bank: CategoricalMarginal {
                total_count: total_txs,
                distinct_count: 2,
                frequencies: bank_freq,
                rare_categories: Vec::new(),
            },
            ..CategoricalProfile::default()
        };

        let mean_out = (total_txs as f64) / (num_accounts as f64);
        let account = AccountProfile {
            active_account_count: num_accounts,
            num_activity_classes: 1,
            target_activity_classes: 1,
            activity_classes: vec![ActivityClassSummary {
                class_id: 0,
                min_count: mean_out as u64,
                max_count: mean_out as u64,
                account_count: num_accounts,
                account_share: 1.0,
                tx_count_sum: total_txs * 2,
                tx_share: 1.0,
            }],
            ..AccountProfile::default()
        };

        let relational = RelationalProfile {
            node_count: num_accounts,
            edge_multiset_count: total_txs,
            self_loop_rate,
            repeated_counterparty_rate,
            ..RelationalProfile::default()
        };

        let normal = NormalProfile {
            header: ProfileHeader {
                profile_schema_version: "1.0.0".to_string(),
                profiler_version: "0.1.0".to_string(),
                git_commit: "test".to_string(),
                dataset_name: "synthetic".to_string(),
                raw_file_sha256: "0".repeat(64),
                adapter_config_hash: "0".repeat(64),
                profile_config_hash: "0".repeat(64),
                companion_accounts_sha256: None,
                normal_row_count: total_txs,
                laundering_row_count: 0,
                time_resolution: "Minute".to_string(),
                subsampling_seed: 42,
                sidecar_hashes: BTreeMap::new(),
                profile_content_hash: "0".repeat(64),
            },
            numeric: NumericProfile::default(),
            categorical: cat,
            temporal: TemporalProfile {
                time_resolution: "Minute".to_string(),
                min_epoch_secs: Some(1_661_990_400),
                max_epoch_secs: Some(1_662_076_800),
                total_span_secs: Some(86_400),
                minute_resolution_caveat: String::new(),
                hour_buckets: 24,
                day_buckets: 1,
                hour_of_day: HourOfDayProfile {
                    counts: [0; 24],
                    probabilities: [1.0 / 24.0; 24],
                },
                day_of_week: DayOfWeekProfile {
                    counts: [0; 7],
                    probabilities: [1.0 / 7.0; 7],
                },
                global_inter_arrival: InterArrivalStats::default(),
                per_activity_class_inter_arrival: BTreeMap::new(),
                active_span: ActiveSpanStats::default(),
            },
            account,
            relational,
            companion_accounts: None,
        };

        ProfileBundle {
            normal,
            bank_transitions: Vec::new(),
            degree_distributions: Vec::new(),
        }
    }

    #[test]
    fn counterparty_selector_reproduces_self_loop_and_repeat_rates_at_one_million_draws() {
        let bank1 = BankId::new(1).unwrap();
        let bank2 = BankId::new(2).unwrap();
        let ach = PaymentFormat::new("ACH").unwrap();
        let usd = CurrencyCode::new("USD").unwrap();

        let num_accounts = 2_000_u64;
        let n = 1_000_000_u64;
        let target_self = 0.12_f64;
        let target_repeat = 0.80_f64;

        let bundle = build_synthetic_bundle(num_accounts, n, target_self, target_repeat);
        let model = V1CounterpartyModel;
        let params = model.fit(&bundle).unwrap();

        let mut accounts = Vec::with_capacity(usize::try_from(num_accounts).unwrap());
        for raw_id in 1..=num_accounts {
            accounts.push(AccountAttributes {
                account_id: AccountId::new(raw_id).unwrap(),
                activity_class: 0,
                activity_weight: 10.0,
                home_bank: if raw_id <= 1_000 { bank1 } else { bank2 },
                preferred_format: ach.clone(),
                preferred_currency: usd.clone(),
                is_dormant: false,
            });
        }

        let mut state = model.init_state(&params, &accounts);
        let mut rng = PhiloxRng::new(0x5759_5801, 5);

        let mut self_loops = 0_usize;
        let mut seen_pairs: BTreeSet<(u64, u64)> = BTreeSet::new();

        for i in 0..usize::try_from(n).unwrap() {
            let src = &accounts[i % accounts.len()];
            let req = CounterpartyRequest {
                source_account: src.account_id,
                source_bank: src.home_bank,
                activity_class: src.activity_class,
                format: ach.clone(),
            };
            let (_dst_bank, dst_acc) = model.sample(&params, &mut state, &req, &mut rng);
            if dst_acc == src.account_id {
                self_loops += 1;
            }
            seen_pairs.insert((src.account_id.get(), dst_acc.get()));
        }

        let self_hat = (self_loops as f64) / (n as f64);
        let tol_self = 5.0 * (target_self * (1.0 - target_self) / (n as f64)).sqrt() + 1e-6;
        assert!(
            (self_hat - target_self).abs() <= tol_self,
            "self_loop_rate: hat={self_hat:.6} vs target={target_self:.6} (tol={tol_self:.6})"
        );

        // Analytical tolerance for repeat_rate: CRP 5-sigma sampling dispersion + finite-pool
        // birthday-collision correction (~k^2 / (2 * V_bank) <= 0.012 across 1,000-account banks).
        let repeat_hat = 1.0 - (seen_pairs.len() as f64) / (n as f64);
        let crp_five_sigma = 5.0 * ((num_accounts as f64 * 100.0).sqrt() / (n as f64));
        let tol_repeat = crp_five_sigma + 0.012;
        assert!(
            (repeat_hat - target_repeat).abs() <= tol_repeat,
            "repeated_counterparty_rate: hat={repeat_hat:.6} vs target={target_repeat:.6} (tol={tol_repeat:.6})"
        );
    }
}
