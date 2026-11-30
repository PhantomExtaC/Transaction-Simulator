//! Opaque, simulation-scoped identifier newtypes.
//! Display formats carry zero information about fraud status, account origin, or order class.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::IdError;

/// Monotone, simulation-scoped transaction identifier (`>= 1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TransactionId(pub u64);

impl TransactionId {
    /// Constructs a validated `TransactionId`, rejecting `0`.
    pub fn new(raw: u64) -> Result<Self, IdError> {
        if raw == 0 {
            return Err(IdError::ZeroId {
                kind: "TransactionId",
            });
        }
        Ok(Self(raw))
    }

    /// Returns the underlying `u64`.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for TransactionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "TX-{:012}", self.0)
    }
}

/// Opaque synthetic account identifier (`>= 1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AccountId(pub u64);

impl AccountId {
    /// Constructs a validated `AccountId`, rejecting `0`.
    pub fn new(raw: u64) -> Result<Self, IdError> {
        if raw == 0 {
            return Err(IdError::ZeroId { kind: "AccountId" });
        }
        Ok(Self(raw))
    }

    /// Returns the underlying `u64`.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for AccountId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ACC-{:08}", self.0)
    }
}

/// Opaque synthetic bank identifier (`>= 1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BankId(pub u32);

impl BankId {
    /// Constructs a validated `BankId`, rejecting `0`.
    pub fn new(raw: u32) -> Result<Self, IdError> {
        if raw == 0 {
            return Err(IdError::ZeroId { kind: "BankId" });
        }
        Ok(Self(raw))
    }

    /// Returns the underlying `u32`.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl fmt::Display for BankId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "BNK-{:06}", self.0)
    }
}

/// Research-only scenario identifier (`>= 1`). Never referenced in model-visible features.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ScenarioId(pub u64);

impl ScenarioId {
    /// Constructs a validated `ScenarioId`, rejecting `0`.
    pub fn new(raw: u64) -> Result<Self, IdError> {
        if raw == 0 {
            return Err(IdError::ZeroId { kind: "ScenarioId" });
        }
        Ok(Self(raw))
    }

    /// Returns the underlying `u64`.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for ScenarioId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SCN-{:06}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_display_formats_are_opaque_and_fixed_width() {
        assert_eq!(
            TransactionId::new(1).unwrap().to_string(),
            "TX-000000000001"
        );
        assert_eq!(AccountId::new(42).unwrap().to_string(), "ACC-00000042");
        assert_eq!(BankId::new(7).unwrap().to_string(), "BNK-000007");
        assert_eq!(ScenarioId::new(99).unwrap().to_string(), "SCN-000099");
    }

    #[test]
    fn zero_ids_are_rejected() {
        assert!(TransactionId::new(0).is_err());
        assert!(AccountId::new(0).is_err());
        assert!(BankId::new(0).is_err());
        assert!(ScenarioId::new(0).is_err());
    }
}
