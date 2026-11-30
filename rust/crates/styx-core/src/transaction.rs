//! Model-visible canonical `Transaction` record.
//! Strictly separated from `crate::truth`: no ground-truth fields may ever exist here.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::format::PaymentFormat;
use crate::ids::{AccountId, BankId, TransactionId};
use crate::money::Money;
use crate::time::SimTimestamp;

/// Typed value allowed inside optional dataset-specific [`ExtensionMap`]s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ExtensionValue {
    /// UTF-8 string attribute.
    String(String),
    /// Signed 64-bit integer attribute.
    Int(i64),
    /// Boolean attribute.
    Bool(bool),
}

/// Deterministic map of optional dataset-specific attributes.
/// Never read by `styx-generator` and never permitted to carry truth/label keys (`INV-T8`).
pub type ExtensionMap = BTreeMap<String, ExtensionValue>;

/// Model-visible canonical financial transaction (two-leg amounts, opaque synthetic IDs).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transaction {
    /// Simulation-scoped monotone transaction ID.
    pub transaction_id: TransactionId,
    /// Naive UTC simulated timestamp.
    pub timestamp: SimTimestamp,
    /// Synthetic originating bank ID.
    pub source_bank: BankId,
    /// Synthetic originating account ID.
    pub source_account: AccountId,
    /// Synthetic receiving bank ID.
    pub destination_bank: BankId,
    /// Synthetic receiving account ID.
    pub destination_account: AccountId,
    /// Outgoing payment leg (amount + currency).
    pub amount_sent: Money,
    /// Incoming payment leg (amount + currency).
    pub amount_received: Money,
    /// Normalized payment format.
    pub payment_format: PaymentFormat,
    /// Optional dataset-specific attributes (never truth/labels).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extensions: Option<ExtensionMap>,
}

impl Transaction {
    /// Derived attribute: `true` if source and destination banks are identical.
    #[must_use]
    pub const fn is_same_bank(&self) -> bool {
        self.source_bank.0 == self.destination_bank.0
    }

    /// Derived attribute: `true` if source and destination accounts are identical.
    #[must_use]
    pub const fn is_self_transfer(&self) -> bool {
        self.source_account.0 == self.destination_account.0
    }
}
