//! Hierarchical account population model with sublinear Heaps' scaling (`docs/MODEL_SPEC.md` 2.4).

use serde::{Deserialize, Serialize};
use styx_core::format::PaymentFormat;
use styx_core::ids::{AccountId, BankId};
use styx_core::money::CurrencyCode;
use styx_data::profile::model::NormalProfile;

use crate::error::GeneratorError;
use crate::models::categorical::{
    AliasTable, build_bank_alias, build_currency_alias, build_format_alias,
};
use crate::rng::StreamRng;

/// Synthesized attributes for a single account minted at simulation initialization.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountAttributes {
    /// Synthetic opaque `AccountId` (`1..=total_accounts`).
    pub account_id: AccountId,
    /// Assigned activity class (`0..num_activity_classes`).
    pub activity_class: u8,
    /// Relative event-initiation weight (`0.0` for dormant accounts).
    pub activity_weight: f64,
    /// Static home `BankId` (`99.9984%` single-bank binding in HI-Small).
    pub home_bank: BankId,
    /// Account's modal payment format preference.
    pub preferred_format: PaymentFormat,
    /// Account's modal currency preference.
    pub preferred_currency: CurrencyCode,
    /// `true` if this account is a registered dormant account (`0` normal transactions).
    pub is_dormant: bool,
}

/// Inclusive activity bounds and mean participation count for one activity class.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClassRateSpec {
    /// Class identifier `0..K`.
    pub class_id: u8,
    /// Minimum `total_tx_count` in this class (`>= 1`).
    pub min_count: u64,
    /// Maximum `total_tx_count` in this class (`>= min_count`).
    pub max_count: u64,
    /// Empirical mean `total_tx_count` per account in this class.
    pub mean_count: f64,
}

/// Pure fitted parameters for [`V1AccountPopulationModel`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountPopulationParams {
    /// Reference normal transaction count (`N_ref`).
    pub reference_tx_count: u64,
    /// Reference active account count (`V_active,ref`).
    pub reference_active_accounts: u64,
    /// Sublinear Heaps' scaling exponent `beta in (0.0, 1.0]` (default `0.85`).
    pub scaling_exponent: f64,
    /// Ratio of dormant registered accounts to active accounts (`V_dormant / V_active`).
    pub dormant_ratio: f64,
    /// $O(1)$ alias table over `activity_class` weighted by `account_share`.
    pub class_table: AliasTable<u8>,
    /// Per-class transaction count bounds indexed by `class_id`.
    pub class_specs: Vec<ClassRateSpec>,
    /// $O(1)$ alias table over `home_bank`.
    pub bank_table: AliasTable<BankId>,
    /// $O(1)$ alias table over `preferred_format`.
    pub format_table: AliasTable<PaymentFormat>,
    /// $O(1)$ alias table over `preferred_currency`.
    pub currency_table: AliasTable<CurrencyCode>,
}

/// Replaceable trait boundary for synthetic account population minting (`docs/MODEL_SPEC.md` 2.4).
pub trait AccountPopulationModel: Send + Sync {
    /// Fitted parameter representation.
    type Params: Clone + Send + Sync;

    /// Fits hierarchical account parameters purely from `profile`.
    fn fit(
        &self,
        profile: &NormalProfile,
        scaling_exponent: f64,
    ) -> Result<Self::Params, GeneratorError>;

    /// Mints `V_active(target_tx_count) + V_dormant(target_tx_count)` accounts deterministically.
    fn sample_population(
        &self,
        params: &Self::Params,
        target_tx_count: u64,
        rng: &mut dyn StreamRng,
    ) -> Vec<AccountAttributes>;
}

/// Prototype v1 hierarchical account population generator with Heaps' sublinear scaling.
#[derive(Debug, Clone, Copy, Default)]
pub struct V1AccountPopulationModel;

impl AccountPopulationModel for V1AccountPopulationModel {
    type Params = AccountPopulationParams;

    fn fit(
        &self,
        profile: &NormalProfile,
        scaling_exponent: f64,
    ) -> Result<Self::Params, GeneratorError> {
        if !scaling_exponent.is_finite() || scaling_exponent <= 0.0 || scaling_exponent > 1.5 {
            return Err(GeneratorError::InvalidModelData(format!(
                "scaling_exponent must be finite and in (0.0, 1.5], got {scaling_exponent}"
            )));
        }

        let acc = &profile.account;
        if acc.activity_classes.is_empty() {
            return Err(GeneratorError::InvalidModelData(
                "profile.account.activity_classes must not be empty".to_string(),
            ));
        }

        let reference_tx_count = profile.header.normal_row_count.max(1);
        let reference_active_accounts = acc.active_account_count.max(2);
        let dormant_ratio = profile.companion_accounts.as_ref().map_or(0.0, |c| {
            (c.dormant_account_estimate as f64) / (reference_active_accounts as f64)
        });

        let mut class_weights = Vec::with_capacity(acc.activity_classes.len());
        let mut class_specs = Vec::with_capacity(acc.activity_classes.len());
        for c in &acc.activity_classes {
            let w = if c.account_share > 0.0 {
                c.account_share
            } else {
                c.account_count as f64
            };
            class_weights.push((c.class_id, w));
            let min_c = c.min_count.max(1);
            let max_c = c.max_count.max(min_c);
            let mean_c = if c.account_count > 0 {
                (c.tx_count_sum as f64 / c.account_count as f64).max(min_c as f64)
            } else {
                min_c as f64
            };
            class_specs.push(ClassRateSpec {
                class_id: c.class_id,
                min_count: min_c,
                max_count: max_c,
                mean_count: mean_c,
            });
        }

        let class_table = AliasTable::from_weighted(class_weights)?;
        let bank_table = build_bank_alias(&profile.categorical.source_bank)?;
        let format_table = build_format_alias(&profile.categorical.payment_format)?;
        let currency_table = build_currency_alias(&profile.categorical.currency_sent)?;

        Ok(AccountPopulationParams {
            reference_tx_count,
            reference_active_accounts,
            scaling_exponent,
            dormant_ratio,
            class_table,
            class_specs,
            bank_table,
            format_table,
            currency_table,
        })
    }

    fn sample_population(
        &self,
        params: &Self::Params,
        target_tx_count: u64,
        rng: &mut dyn StreamRng,
    ) -> Vec<AccountAttributes> {
        let ratio = (target_tx_count.max(1) as f64) / (params.reference_tx_count as f64);
        let active_count = ((params.reference_active_accounts as f64)
            * ratio.powf(params.scaling_exponent))
        .round()
        .max(2.0) as u64;
        let dormant_count = ((active_count as f64) * params.dormant_ratio.max(0.0)).round() as u64;
        let total_accounts = active_count.saturating_add(dormant_count);

        let mut accounts = Vec::with_capacity(usize::try_from(total_accounts).unwrap_or(0));
        for raw_id in 1..=total_accounts {
            let is_dormant = raw_id > active_count;
            let Ok(account_id) = AccountId::new(raw_id) else {
                continue;
            };
            let activity_class = if is_dormant {
                0
            } else {
                *params.class_table.sample(rng)
            };

            let activity_weight = if is_dormant {
                0.0
            } else if let Some(spec) = params.class_specs.get(usize::from(activity_class)) {
                // Log-uniform draw inside [min_count, max_count] preserves within-class skewness
                let lo = (spec.min_count as f64).ln();
                let hi = (spec.max_count as f64).ln();
                if hi > lo {
                    (lo + rng.next_f64() * (hi - lo)).exp()
                } else {
                    spec.mean_count.max(1.0)
                }
            } else {
                1.0
            };

            let home_bank = *params.bank_table.sample(rng);
            let preferred_format = params.format_table.sample(rng).clone();
            let preferred_currency = params.currency_table.sample(rng).clone();

            accounts.push(AccountAttributes {
                account_id,
                activity_class,
                activity_weight,
                home_bank,
                preferred_format,
                preferred_currency,
                is_dormant,
            });
        }

        accounts
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::PhiloxRng;

    #[test]
    fn heaps_scaling_matches_reference_at_reference_tx_count_and_reproduces_class_shares() {
        let specs = vec![
            ClassRateSpec {
                class_id: 0,
                min_count: 1,
                max_count: 2,
                mean_count: 1.5,
            },
            ClassRateSpec {
                class_id: 1,
                min_count: 3,
                max_count: 10,
                mean_count: 5.0,
            },
            ClassRateSpec {
                class_id: 2,
                min_count: 11,
                max_count: 100,
                mean_count: 30.0,
            },
        ];
        let class_shares = vec![(0_u8, 0.50), (1_u8, 0.30), (2_u8, 0.20)];

        let params = AccountPopulationParams {
            reference_tx_count: 5_000_000,
            reference_active_accounts: 1_000_000,
            scaling_exponent: 0.85,
            dormant_ratio: 0.01,
            class_table: AliasTable::from_weighted(class_shares.clone()).unwrap(),
            class_specs: specs,
            bank_table: AliasTable::from_weighted(vec![(BankId::new(1).unwrap(), 1.0)]).unwrap(),
            format_table: AliasTable::from_weighted(vec![(
                PaymentFormat::new("ACH").unwrap(),
                1.0,
            )])
            .unwrap(),
            currency_table: AliasTable::from_weighted(vec![(
                CurrencyCode::new("USD").unwrap(),
                1.0,
            )])
            .unwrap(),
        };

        let model = V1AccountPopulationModel;
        let mut rng = PhiloxRng::new(0x5759_5801, 4);
        let pop = model.sample_population(&params, 5_000_000, &mut rng);

        // 1,000,000 active + 10,000 dormant
        assert_eq!(pop.len(), 1_010_000);
        let active: Vec<&AccountAttributes> = pop.iter().filter(|a| !a.is_dormant).collect();
        assert_eq!(active.len(), 1_000_000);
        assert_eq!(pop.iter().filter(|a| a.is_dormant).count(), 10_000);

        let mut counts = [0_usize; 3];
        for a in &active {
            assert!(a.activity_weight > 0.0);
            counts[usize::from(a.activity_class)] += 1;
        }
        for (cid, p_true) in class_shares {
            let p_hat = (counts[usize::from(cid)] as f64) / 1_000_000.0;
            let tol = 5.0 * (p_true * (1.0 - p_true) / 1_000_000.0).sqrt() + 1e-6;
            assert!((p_hat - p_true).abs() <= tol);
        }
    }
}
