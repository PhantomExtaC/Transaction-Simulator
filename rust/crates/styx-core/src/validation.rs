//! Pure structural invariant validators (`INV-T1..T8`, `INV-A1..A8`, `INV-S1..S5`).

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::account::Account;
use crate::format::{PaymentFormat, PaymentFormatTable};
use crate::ids::{AccountId, BankId, TransactionId};
use crate::money::{CurrencyCode, CurrencyTable};
use crate::time::{MAX_EPOCH_SECS, MIN_EPOCH_SECS, TimeResolution};
use crate::transaction::Transaction;
use crate::truth::TransactionTruth;

/// Reserved extension keys that must never appear on model-visible `Transaction`s (`INV-T8`).
pub const RESERVED_TRUTH_KEYS: &[&str] = &[
    "is_fraud",
    "is_laundering",
    "typology_id",
    "scenario_id",
    "generation_source",
];

/// Machine-checkable invariant identifiers matching `docs/SCHEMA.md` and Lean 4.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum InvariantId {
    /// `tx.transaction_id >= 1`
    InvT1,
    /// Timestamp in range and aligned to `TimeResolution`.
    InvT2,
    /// Non-negative leg amounts (`amount_sent >= 0 && amount_received >= 0`).
    InvT3,
    /// Both leg currencies are registered in `CurrencyTable`.
    InvT4,
    /// Payment format is registered in `PaymentFormatTable`.
    InvT5,
    /// Source and destination banks resolve in `RegistryView`.
    InvT6,
    /// Source and destination accounts resolve in `RegistryView`.
    InvT7,
    /// No reserved truth keys in `Transaction.extensions`.
    InvT8,
    /// `acc.account_id >= 1`
    InvA1,
    /// `acc.home_bank >= 1` and resolves in `RegistryView`.
    InvA2,
    /// `acc.activity_class < num_activity_classes`.
    InvA3,
    /// `acc.preferred_format` is registered.
    InvA4,
    /// `acc.preferred_currency` is registered.
    InvA5,
    /// `acc.activity_rate` is finite and `>= 0.0`.
    InvA6,
    /// Sighting bounds (`first_seen`/`last_seen`) match zero vs non-zero tx counts.
    InvA7,
    /// `first_seen <= last_seen` when both are present.
    InvA8,
    /// Unique `TransactionId`s across stream.
    InvS1,
    /// Strictly monotone `TransactionId`s across stream.
    InvS2,
    /// Non-decreasing `timestamp` order across stream.
    InvS3,
    /// Every transaction in stream satisfies `INV-T1..T8`.
    InvS4,
    /// 1:1 `TransactionId` alignment between feature stream and truth stream.
    InvS5,
}

impl fmt::Display for InvariantId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::InvT1 => "INV-T1",
            Self::InvT2 => "INV-T2",
            Self::InvT3 => "INV-T3",
            Self::InvT4 => "INV-T4",
            Self::InvT5 => "INV-T5",
            Self::InvT6 => "INV-T6",
            Self::InvT7 => "INV-T7",
            Self::InvT8 => "INV-T8",
            Self::InvA1 => "INV-A1",
            Self::InvA2 => "INV-A2",
            Self::InvA3 => "INV-A3",
            Self::InvA4 => "INV-A4",
            Self::InvA5 => "INV-A5",
            Self::InvA6 => "INV-A6",
            Self::InvA7 => "INV-A7",
            Self::InvA8 => "INV-A8",
            Self::InvS1 => "INV-S1",
            Self::InvS2 => "INV-S2",
            Self::InvS3 => "INV-S3",
            Self::InvS4 => "INV-S4",
            Self::InvS5 => "INV-S5",
        };
        f.write_str(label)
    }
}

/// A single invariant violation reported by a validator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Violation {
    /// Violated invariant ID.
    pub invariant: InvariantId,
    /// Human-readable diagnostic detail.
    pub message: String,
}

impl Violation {
    fn new(invariant: InvariantId, message: impl Into<String>) -> Self {
        Self {
            invariant,
            message: message.into(),
        }
    }
}

/// Read-only view over simulation registries and tables used by pure validators.
pub trait RegistryView {
    /// Returns `true` if `bank_id` is registered.
    fn has_bank(&self, bank_id: BankId) -> bool;
    /// Returns `true` if `account_id` is registered.
    fn has_account(&self, account_id: AccountId) -> bool;
    /// Returns `true` if `code` is registered.
    fn has_currency(&self, code: &CurrencyCode) -> bool;
    /// Returns `true` if `format` is registered.
    fn has_payment_format(&self, format: &PaymentFormat) -> bool;
    /// Active simulation timestamp resolution.
    fn time_resolution(&self) -> TimeResolution;
    /// Number of configured activity classes (`>= 1`).
    fn num_activity_classes(&self) -> u8;
}

/// Deterministic in-memory [`RegistryView`] useful for tests, fixtures, and standalone checks.
#[derive(Debug, Clone)]
pub struct InMemoryRegistryView {
    /// Registered bank IDs.
    pub banks: BTreeSet<BankId>,
    /// Registered account IDs.
    pub accounts: BTreeSet<AccountId>,
    /// Registered currencies.
    pub currencies: CurrencyTable,
    /// Registered payment formats.
    pub formats: PaymentFormatTable,
    /// Active timestamp resolution.
    pub resolution: TimeResolution,
    /// Number of activity classes.
    pub num_activity_classes: u8,
}

impl RegistryView for InMemoryRegistryView {
    fn has_bank(&self, bank_id: BankId) -> bool {
        self.banks.contains(&bank_id)
    }

    fn has_account(&self, account_id: AccountId) -> bool {
        self.accounts.contains(&account_id)
    }

    fn has_currency(&self, code: &CurrencyCode) -> bool {
        self.currencies.contains(code)
    }

    fn has_payment_format(&self, format: &PaymentFormat) -> bool {
        self.formats.contains(format)
    }

    fn time_resolution(&self) -> TimeResolution {
        self.resolution
    }

    fn num_activity_classes(&self) -> u8 {
        self.num_activity_classes
    }
}

/// Validates all transaction invariants (`INV-T1` through `INV-T8`), returning every violation.
pub fn validate_transaction(
    tx: &Transaction,
    registry: &dyn RegistryView,
) -> Result<(), Vec<Violation>> {
    let mut violations = Vec::new();

    // INV-T1: Valid Transaction ID
    if tx.transaction_id.0 == 0 {
        violations.push(Violation::new(
            InvariantId::InvT1,
            "transaction_id must be >= 1",
        ));
    }

    // INV-T2: Valid Timestamp & Resolution Alignment
    let secs = tx.timestamp.epoch_secs;
    let step = registry.time_resolution().seconds();
    if !(MIN_EPOCH_SECS..=MAX_EPOCH_SECS).contains(&secs) || secs % step != 0 {
        violations.push(Violation::new(
            InvariantId::InvT2,
            format!("timestamp {secs} out of range or not aligned to {step}s"),
        ));
    }

    // INV-T3: Non-Negative Leg Amounts
    if tx.amount_sent.minor_units < 0 || tx.amount_received.minor_units < 0 {
        violations.push(Violation::new(
            InvariantId::InvT3,
            format!(
                "leg amounts must be >= 0 (sent={}, received={})",
                tx.amount_sent.minor_units, tx.amount_received.minor_units
            ),
        ));
    }

    // INV-T4: Registered Currencies
    if !registry.has_currency(&tx.amount_sent.currency)
        || !registry.has_currency(&tx.amount_received.currency)
    {
        violations.push(Violation::new(
            InvariantId::InvT4,
            format!(
                "unregistered currency (sent={}, received={})",
                tx.amount_sent.currency, tx.amount_received.currency
            ),
        ));
    }

    // INV-T5: Registered Payment Format
    if !registry.has_payment_format(&tx.payment_format) {
        violations.push(Violation::new(
            InvariantId::InvT5,
            format!("unregistered payment_format `{}`", tx.payment_format),
        ));
    }

    // INV-T6: Resolvable Banks
    if !registry.has_bank(tx.source_bank) || !registry.has_bank(tx.destination_bank) {
        violations.push(Violation::new(
            InvariantId::InvT6,
            format!(
                "unresolvable bank (source={}, destination={})",
                tx.source_bank, tx.destination_bank
            ),
        ));
    }

    // INV-T7: Resolvable Accounts
    if !registry.has_account(tx.source_account) || !registry.has_account(tx.destination_account) {
        violations.push(Violation::new(
            InvariantId::InvT7,
            format!(
                "unresolvable account (source={}, destination={})",
                tx.source_account, tx.destination_account
            ),
        ));
    }

    // INV-T8: No Reserved Truth Keys in Extensions
    if let Some(ext) = &tx.extensions {
        for key in ext.keys() {
            let lower = key.to_ascii_lowercase();
            if RESERVED_TRUTH_KEYS.contains(&lower.as_str()) {
                violations.push(Violation::new(
                    InvariantId::InvT8,
                    format!("reserved truth key `{key}` found in Transaction.extensions"),
                ));
            }
        }
    }

    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

/// Validates all account invariants (`INV-A1` through `INV-A8`), returning every violation.
pub fn validate_account(acc: &Account, registry: &dyn RegistryView) -> Result<(), Vec<Violation>> {
    let mut violations = Vec::new();

    // INV-A1: Valid Account ID
    if acc.account_id.0 == 0 {
        violations.push(Violation::new(
            InvariantId::InvA1,
            "account_id must be >= 1",
        ));
    }

    // INV-A2: Resolvable Home Bank
    if acc.home_bank.0 == 0 || !registry.has_bank(acc.home_bank) {
        violations.push(Violation::new(
            InvariantId::InvA2,
            format!("home_bank {} is invalid or not registered", acc.home_bank),
        ));
    }

    // INV-A3: Valid Activity Class
    let classes = registry.num_activity_classes();
    if classes == 0 || acc.activity_class >= classes {
        violations.push(Violation::new(
            InvariantId::InvA3,
            format!(
                "activity_class {} out of bounds (num_activity_classes={classes})",
                acc.activity_class
            ),
        ));
    }

    // INV-A4: Registered Preferred Format
    if !registry.has_payment_format(&acc.preferred_format) {
        violations.push(Violation::new(
            InvariantId::InvA4,
            format!("unregistered preferred_format `{}`", acc.preferred_format),
        ));
    }

    // INV-A5: Registered Preferred Currency
    if !registry.has_currency(&acc.preferred_currency) {
        violations.push(Violation::new(
            InvariantId::InvA5,
            format!(
                "unregistered preferred_currency `{}`",
                acc.preferred_currency
            ),
        ));
    }

    // INV-A6: Valid Activity Rate
    if !acc.activity_rate.is_finite() || acc.activity_rate < 0.0 {
        violations.push(Violation::new(
            InvariantId::InvA6,
            format!(
                "activity_rate {} must be finite and >= 0.0",
                acc.activity_rate
            ),
        ));
    }

    // INV-A7: Consistent Sighting Bounds
    let total_tx = acc.tx_out_count.saturating_add(acc.tx_in_count);
    let consistent = if total_tx == 0 {
        acc.first_seen.is_none() && acc.last_seen.is_none()
    } else {
        acc.first_seen.is_some() && acc.last_seen.is_some()
    };
    if !consistent {
        violations.push(Violation::new(
            InvariantId::InvA7,
            format!(
                "sighting bounds inconsistent with total_tx={total_tx} (first={:?}, last={:?})",
                acc.first_seen, acc.last_seen
            ),
        ));
    }

    // INV-A8: Monotone Sighting Order
    if let (Some(first), Some(last)) = (acc.first_seen, acc.last_seen)
        && first.epoch_secs > last.epoch_secs
    {
        violations.push(Violation::new(
            InvariantId::InvA8,
            format!(
                "first_seen ({}) > last_seen ({})",
                first.epoch_secs, last.epoch_secs
            ),
        ));
    }

    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

/// Validates stream invariants (`INV-S1` through `INV-S5`), returning every violation.
pub fn validate_stream(
    txs: &[Transaction],
    truth: Option<&[TransactionTruth]>,
    registry: &dyn RegistryView,
) -> Result<(), Vec<Violation>> {
    let mut violations = Vec::new();
    let mut seen_ids: BTreeSet<TransactionId> = BTreeSet::new();
    let mut prev: Option<&Transaction> = None;

    for (idx, tx) in txs.iter().enumerate() {
        // INV-S1: Unique Transaction IDs
        if !seen_ids.insert(tx.transaction_id) {
            violations.push(Violation::new(
                InvariantId::InvS1,
                format!(
                    "duplicate transaction_id {} at index {idx}",
                    tx.transaction_id
                ),
            ));
        }

        if let Some(p) = prev {
            // INV-S2: Strictly Monotone IDs
            if tx.transaction_id <= p.transaction_id {
                violations.push(Violation::new(
                    InvariantId::InvS2,
                    format!(
                        "non-monotone transaction_id at index {idx}: {} <= {}",
                        tx.transaction_id, p.transaction_id
                    ),
                ));
            }
            // INV-S3: Non-Decreasing Event-Time Order
            if tx.timestamp.epoch_secs < p.timestamp.epoch_secs {
                violations.push(Violation::new(
                    InvariantId::InvS3,
                    format!(
                        "decreasing timestamp at index {idx}: {} < {}",
                        tx.timestamp.epoch_secs, p.timestamp.epoch_secs
                    ),
                ));
            }
        }
        prev = Some(tx);

        // INV-S4: Referential Integrity (every tx passes INV-T1..T8)
        if let Err(tx_errs) = validate_transaction(tx, registry) {
            violations.push(Violation::new(
                InvariantId::InvS4,
                format!(
                    "transaction at index {idx} failed {} transaction invariant(s)",
                    tx_errs.len()
                ),
            ));
        }
    }

    // INV-S5: 1:1 Feature-Truth Alignment
    if let Some(truth_slice) = truth {
        if truth_slice.len() != txs.len() {
            violations.push(Violation::new(
                InvariantId::InvS5,
                format!(
                    "stream length mismatch: features={}, truth={}",
                    txs.len(),
                    truth_slice.len()
                ),
            ));
        } else {
            for (idx, (tx, tr)) in txs.iter().zip(truth_slice.iter()).enumerate() {
                if tx.transaction_id != tr.transaction_id {
                    violations.push(Violation::new(
                        InvariantId::InvS5,
                        format!(
                            "transaction_id mismatch at index {idx}: feature={}, truth={}",
                            tx.transaction_id, tr.transaction_id
                        ),
                    ));
                }
            }
        }
    }

    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use proptest::prelude::*;

    use super::*;
    use crate::money::{Currency, Money};
    use crate::time::SimTimestamp;
    use crate::transaction::ExtensionValue;
    use crate::truth::GenerationSource;

    fn sample_registry() -> InMemoryRegistryView {
        let mut currencies = CurrencyTable::new();
        currencies.insert(Currency::new(CurrencyCode::new("USD").unwrap(), 2).unwrap());
        currencies.insert(Currency::new(CurrencyCode::new("EUR").unwrap(), 2).unwrap());

        let mut formats = PaymentFormatTable::new();
        formats.insert(PaymentFormat::new("ACH").unwrap());
        formats.insert(PaymentFormat::new("Wire").unwrap());

        let mut banks = BTreeSet::new();
        banks.insert(BankId::new(1).unwrap());
        banks.insert(BankId::new(2).unwrap());

        let mut accounts = BTreeSet::new();
        accounts.insert(AccountId::new(10).unwrap());
        accounts.insert(AccountId::new(20).unwrap());

        InMemoryRegistryView {
            banks,
            accounts,
            currencies,
            formats,
            resolution: TimeResolution::Minute,
            num_activity_classes: 5,
        }
    }

    fn valid_tx(id: u64, epoch_secs: i64) -> Transaction {
        Transaction {
            transaction_id: TransactionId::new(id).unwrap(),
            timestamp: SimTimestamp::new(epoch_secs, TimeResolution::Minute).unwrap(),
            source_bank: BankId::new(1).unwrap(),
            source_account: AccountId::new(10).unwrap(),
            destination_bank: BankId::new(2).unwrap(),
            destination_account: AccountId::new(20).unwrap(),
            amount_sent: Money::new_non_negative(5_000, CurrencyCode::new("USD").unwrap()).unwrap(),
            amount_received: Money::new_non_negative(4_600, CurrencyCode::new("EUR").unwrap())
                .unwrap(),
            payment_format: PaymentFormat::new("ACH").unwrap(),
            extensions: None,
        }
    }

    fn valid_account() -> Account {
        Account {
            account_id: AccountId::new(10).unwrap(),
            home_bank: BankId::new(1).unwrap(),
            activity_class: 2,
            preferred_format: PaymentFormat::new("ACH").unwrap(),
            preferred_currency: CurrencyCode::new("USD").unwrap(),
            activity_rate: 1.5,
            tx_out_count: 1,
            tx_in_count: 0,
            first_seen: Some(SimTimestamp::new(1_662_000_000, TimeResolution::Minute).unwrap()),
            last_seen: Some(SimTimestamp::new(1_662_000_060, TimeResolution::Minute).unwrap()),
        }
    }

    fn valid_truth(id: u64) -> TransactionTruth {
        TransactionTruth {
            transaction_id: TransactionId::new(id).unwrap(),
            is_fraud: false,
            generation_source: GenerationSource::Normal,
            typology_id: None,
            scenario_id: None,
            parent_scenario_ref: None,
            injection_timestamp: None,
            injection_mode: None,
            rng_reference: None,
            kb_version: None,
            annotations: None,
        }
    }

    fn has_inv(res: Result<(), Vec<Violation>>, expected: InvariantId) -> bool {
        match res {
            Ok(()) => false,
            Err(vs) => vs.iter().any(|v| v.invariant == expected),
        }
    }

    // --- INV-T1..T8 unit tests (pass + fail) ---

    #[test]
    fn inv_t1_valid_transaction_id_pass_and_fail() {
        let reg = sample_registry();
        let mut tx = valid_tx(1, 60);
        assert!(validate_transaction(&tx, &reg).is_ok());
        tx.transaction_id = TransactionId(0);
        assert!(has_inv(validate_transaction(&tx, &reg), InvariantId::InvT1));
    }

    #[test]
    fn inv_t2_timestamp_range_and_alignment_pass_and_fail() {
        let reg = sample_registry();
        let mut tx = valid_tx(1, 120);
        assert!(validate_transaction(&tx, &reg).is_ok());
        tx.timestamp = SimTimestamp { epoch_secs: 125 }; // not minute-aligned
        assert!(has_inv(validate_transaction(&tx, &reg), InvariantId::InvT2));
    }

    #[test]
    fn inv_t3_non_negative_amounts_pass_and_fail() {
        let reg = sample_registry();
        let mut tx = valid_tx(1, 60);
        assert!(validate_transaction(&tx, &reg).is_ok());
        tx.amount_sent.minor_units = -100;
        assert!(has_inv(validate_transaction(&tx, &reg), InvariantId::InvT3));
    }

    #[test]
    fn inv_t4_registered_currencies_pass_and_fail() {
        let reg = sample_registry();
        let mut tx = valid_tx(1, 60);
        assert!(validate_transaction(&tx, &reg).is_ok());
        tx.amount_received.currency = CurrencyCode::new("JPY").unwrap();
        assert!(has_inv(validate_transaction(&tx, &reg), InvariantId::InvT4));
    }

    #[test]
    fn inv_t5_registered_payment_format_pass_and_fail() {
        let reg = sample_registry();
        let mut tx = valid_tx(1, 60);
        assert!(validate_transaction(&tx, &reg).is_ok());
        tx.payment_format = PaymentFormat::new("Cash").unwrap();
        assert!(has_inv(validate_transaction(&tx, &reg), InvariantId::InvT5));
    }

    #[test]
    fn inv_t6_resolvable_banks_pass_and_fail() {
        let reg = sample_registry();
        let mut tx = valid_tx(1, 60);
        assert!(validate_transaction(&tx, &reg).is_ok());
        tx.destination_bank = BankId::new(999).unwrap();
        assert!(has_inv(validate_transaction(&tx, &reg), InvariantId::InvT6));
    }

    #[test]
    fn inv_t7_resolvable_accounts_pass_and_fail() {
        let reg = sample_registry();
        let mut tx = valid_tx(1, 60);
        assert!(validate_transaction(&tx, &reg).is_ok());
        tx.source_account = AccountId::new(999).unwrap();
        assert!(has_inv(validate_transaction(&tx, &reg), InvariantId::InvT7));
    }

    #[test]
    fn inv_t8_no_reserved_truth_keys_in_extensions_pass_and_fail() {
        let reg = sample_registry();
        let mut tx = valid_tx(1, 60);
        let mut ok_ext = BTreeMap::new();
        ok_ext.insert("channel".to_string(), ExtensionValue::String("web".into()));
        tx.extensions = Some(ok_ext);
        assert!(validate_transaction(&tx, &reg).is_ok());

        let mut bad_ext = BTreeMap::new();
        bad_ext.insert("is_fraud".to_string(), ExtensionValue::Bool(true));
        tx.extensions = Some(bad_ext);
        assert!(has_inv(validate_transaction(&tx, &reg), InvariantId::InvT8));
    }

    // --- INV-A1..A8 unit tests (pass + fail) ---

    #[test]
    fn inv_a1_valid_account_id_pass_and_fail() {
        let reg = sample_registry();
        let mut acc = valid_account();
        assert!(validate_account(&acc, &reg).is_ok());
        acc.account_id = AccountId(0);
        assert!(has_inv(validate_account(&acc, &reg), InvariantId::InvA1));
    }

    #[test]
    fn inv_a2_resolvable_home_bank_pass_and_fail() {
        let reg = sample_registry();
        let mut acc = valid_account();
        assert!(validate_account(&acc, &reg).is_ok());
        acc.home_bank = BankId::new(77).unwrap();
        assert!(has_inv(validate_account(&acc, &reg), InvariantId::InvA2));
    }

    #[test]
    fn inv_a3_valid_activity_class_pass_and_fail() {
        let reg = sample_registry();
        let mut acc = valid_account();
        assert!(validate_account(&acc, &reg).is_ok());
        acc.activity_class = 5; // num_activity_classes == 5
        assert!(has_inv(validate_account(&acc, &reg), InvariantId::InvA3));
    }

    #[test]
    fn inv_a4_registered_preferred_format_pass_and_fail() {
        let reg = sample_registry();
        let mut acc = valid_account();
        assert!(validate_account(&acc, &reg).is_ok());
        acc.preferred_format = PaymentFormat::new("Bitcoin").unwrap();
        assert!(has_inv(validate_account(&acc, &reg), InvariantId::InvA4));
    }

    #[test]
    fn inv_a5_registered_preferred_currency_pass_and_fail() {
        let reg = sample_registry();
        let mut acc = valid_account();
        assert!(validate_account(&acc, &reg).is_ok());
        acc.preferred_currency = CurrencyCode::new("GBP").unwrap();
        assert!(has_inv(validate_account(&acc, &reg), InvariantId::InvA5));
    }

    #[test]
    fn inv_a6_valid_activity_rate_pass_and_fail() {
        let reg = sample_registry();
        let mut acc = valid_account();
        assert!(validate_account(&acc, &reg).is_ok());
        acc.activity_rate = f64::NAN;
        assert!(has_inv(validate_account(&acc, &reg), InvariantId::InvA6));
    }

    #[test]
    fn inv_a7_consistent_sighting_bounds_pass_and_fail() {
        let reg = sample_registry();
        let mut acc = valid_account();
        assert!(validate_account(&acc, &reg).is_ok());
        acc.tx_out_count = 0;
        acc.tx_in_count = 0;
        // Still has Some(first_seen) / Some(last_seen) -> violation
        assert!(has_inv(validate_account(&acc, &reg), InvariantId::InvA7));
    }

    #[test]
    fn inv_a8_monotone_sighting_order_pass_and_fail() {
        let reg = sample_registry();
        let mut acc = valid_account();
        assert!(validate_account(&acc, &reg).is_ok());
        acc.first_seen = Some(SimTimestamp::new(1_662_000_120, TimeResolution::Minute).unwrap());
        acc.last_seen = Some(SimTimestamp::new(1_662_000_060, TimeResolution::Minute).unwrap());
        assert!(has_inv(validate_account(&acc, &reg), InvariantId::InvA8));
    }

    // --- INV-S1..S5 unit tests (pass + fail) ---

    #[test]
    fn inv_s1_unique_transaction_ids_pass_and_fail() {
        let reg = sample_registry();
        let ok = vec![valid_tx(1, 60), valid_tx(2, 120)];
        assert!(validate_stream(&ok, None, &reg).is_ok());

        let bad = vec![valid_tx(1, 60), valid_tx(1, 120)];
        assert!(has_inv(
            validate_stream(&bad, None, &reg),
            InvariantId::InvS1
        ));
    }

    #[test]
    fn inv_s2_monotone_transaction_ids_pass_and_fail() {
        let reg = sample_registry();
        let ok = vec![valid_tx(1, 60), valid_tx(2, 120)];
        assert!(validate_stream(&ok, None, &reg).is_ok());

        let bad = vec![valid_tx(2, 60), valid_tx(1, 120)];
        assert!(has_inv(
            validate_stream(&bad, None, &reg),
            InvariantId::InvS2
        ));
    }

    #[test]
    fn inv_s3_non_decreasing_timestamps_pass_and_fail() {
        let reg = sample_registry();
        let ok = vec![valid_tx(1, 120), valid_tx(2, 120)];
        assert!(validate_stream(&ok, None, &reg).is_ok());

        let bad = vec![valid_tx(1, 180), valid_tx(2, 120)];
        assert!(has_inv(
            validate_stream(&bad, None, &reg),
            InvariantId::InvS3
        ));
    }

    #[test]
    fn inv_s4_referential_integrity_pass_and_fail() {
        let reg = sample_registry();
        let ok = vec![valid_tx(1, 60)];
        assert!(validate_stream(&ok, None, &reg).is_ok());

        let mut bad_tx = valid_tx(1, 60);
        bad_tx.amount_sent.minor_units = -5;
        assert!(has_inv(
            validate_stream(&[bad_tx], None, &reg),
            InvariantId::InvS4
        ));
    }

    #[test]
    fn inv_s5_feature_truth_alignment_pass_and_fail() {
        let reg = sample_registry();
        let txs = vec![valid_tx(1, 60), valid_tx(2, 120)];
        let ok_truth = vec![valid_truth(1), valid_truth(2)];
        assert!(validate_stream(&txs, Some(&ok_truth), &reg).is_ok());

        let bad_truth = vec![valid_truth(1), valid_truth(99)];
        assert!(has_inv(
            validate_stream(&txs, Some(&bad_truth), &reg),
            InvariantId::InvS5
        ));
    }

    // --- Proptest strategies for valid and deliberately-invalid transactions ---

    fn arb_valid_transaction() -> impl Strategy<Value = Transaction> {
        (
            1u64..1_000_000,
            0i64..10_000_000,
            prop::sample::select(vec![1u32, 2u32]),
            prop::sample::select(vec![10u64, 20u64]),
            prop::sample::select(vec![1u32, 2u32]),
            prop::sample::select(vec![10u64, 20u64]),
            0i64..10_000_000,
            0i64..10_000_000,
            prop::sample::select(vec!["USD", "EUR"]),
            prop::sample::select(vec!["USD", "EUR"]),
            prop::sample::select(vec!["ACH", "Wire"]),
        )
            .prop_map(|(id, min_idx, sb, sa, db, da, sent, recv, cs, cr, fmt)| {
                Transaction {
                    transaction_id: TransactionId(id),
                    timestamp: SimTimestamp {
                        epoch_secs: min_idx * 60,
                    },
                    source_bank: BankId(sb),
                    source_account: AccountId(sa),
                    destination_bank: BankId(db),
                    destination_account: AccountId(da),
                    amount_sent: Money::new(sent, CurrencyCode::new(cs).unwrap()),
                    amount_received: Money::new(recv, CurrencyCode::new(cr).unwrap()),
                    payment_format: PaymentFormat::new(fmt).unwrap(),
                    extensions: None,
                }
            })
    }

    proptest! {
        #[test]
        fn prop_valid_transactions_always_pass(tx in arb_valid_transaction()) {
            let reg = sample_registry();
            prop_assert!(validate_transaction(&tx, &reg).is_ok());
        }

        #[test]
        fn prop_negative_amount_always_triggers_inv_t3(
            mut tx in arb_valid_transaction(),
            neg in -1_000_000i64..-1i64
        ) {
            let reg = sample_registry();
            tx.amount_sent.minor_units = neg;
            let res = validate_transaction(&tx, &reg);
            prop_assert!(has_inv(res, InvariantId::InvT3));
        }

        #[test]
        fn prop_misaligned_timestamp_always_triggers_inv_t2(
            mut tx in arb_valid_transaction(),
            offset in 1i64..59i64
        ) {
            let reg = sample_registry();
            tx.timestamp.epoch_secs += offset;
            let res = validate_transaction(&tx, &reg);
            prop_assert!(has_inv(res, InvariantId::InvT2));
        }
    }
}
