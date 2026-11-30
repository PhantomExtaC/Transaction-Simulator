//! Canonical synthetic `Account` and `Bank` entities.

use serde::{Deserialize, Serialize};

use crate::format::PaymentFormat;
use crate::ids::{AccountId, BankId};
use crate::money::CurrencyCode;
use crate::time::SimTimestamp;

/// Synthetic bank entity stored in the simulation registry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bank {
    /// Opaque synthetic bank identifier.
    pub bank_id: BankId,
    /// Number of registered accounts whose `home_bank == bank_id`.
    pub account_count: u64,
}

/// Synthetic account entity stored in the simulation registry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    /// Opaque synthetic account identifier.
    pub account_id: AccountId,
    /// Synthetic home bank identifier.
    pub home_bank: BankId,
    /// Quantile-bin activity class index.
    pub activity_class: u8,
    /// Preferred payment format sampled from the profile.
    pub preferred_format: PaymentFormat,
    /// Preferred currency sampled from the profile.
    pub preferred_currency: CurrencyCode,
    /// Expected transactions per simulated day (finite, `>= 0.0`).
    pub activity_rate: f64,
    /// Running count of outgoing transactions.
    pub tx_out_count: u64,
    /// Running count of incoming transactions.
    pub tx_in_count: u64,
    /// Timestamp of first observed transaction (`None` if zero transactions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_seen: Option<SimTimestamp>,
    /// Timestamp of last observed transaction (`None` if zero transactions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen: Option<SimTimestamp>,
}
