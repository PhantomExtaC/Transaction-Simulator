//! Table-driven currencies and overflow-checked integer minor-unit `Money`.
//! Floating-point representations of money are intentionally absent.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::MoneyError;

/// Validated ASCII uppercase currency code (1–12 characters, e.g., `"USD"`, `"BTC"`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CurrencyCode(String);

impl CurrencyCode {
    /// Constructs a validated `CurrencyCode`.
    pub fn new(code: impl Into<String>) -> Result<Self, MoneyError> {
        let code = code.into();
        let valid_len = !code.is_empty() && code.len() <= 12;
        let valid_chars = code.bytes().all(|b| b.is_ascii_uppercase());
        if !valid_len || !valid_chars {
            return Err(MoneyError::InvalidCurrencyCode(code));
        }
        Ok(Self(code))
    }

    /// Returns the currency code as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CurrencyCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Currency metadata registered in a [`CurrencyTable`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Currency {
    /// Canonical currency code.
    pub code: CurrencyCode,
    /// Decimal exponent in `0..=8` (e.g., `JPY = 0`, `USD = 2`, `BTC = 8`).
    pub exponent: u8,
}

impl Currency {
    /// Constructs a validated `Currency`.
    pub fn new(code: CurrencyCode, exponent: u8) -> Result<Self, MoneyError> {
        if exponent > 8 {
            return Err(MoneyError::InvalidExponent(exponent));
        }
        Ok(Self { code, exponent })
    }
}

/// Deterministic registry of valid currencies for a dataset or simulation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurrencyTable {
    currencies: BTreeMap<CurrencyCode, Currency>,
}

impl CurrencyTable {
    /// Creates an empty `CurrencyTable`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a currency in the table.
    pub fn insert(&mut self, currency: Currency) {
        self.currencies.insert(currency.code.clone(), currency);
    }

    /// Returns `true` if `code` is registered.
    #[must_use]
    pub fn contains(&self, code: &CurrencyCode) -> bool {
        self.currencies.contains_key(code)
    }

    /// Looks up currency metadata by code.
    #[must_use]
    pub fn get(&self, code: &CurrencyCode) -> Option<&Currency> {
        self.currencies.get(code)
    }
}

/// Exact monetary value stored as signed 64-bit integer minor units plus currency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Money {
    /// Integer minor units (e.g., `$12.34` with exponent 2 is `1234`).
    pub minor_units: i64,
    /// Registered currency code.
    pub currency: CurrencyCode,
}

impl Money {
    /// Constructs a `Money` value (may be negative for intermediate accounting).
    #[must_use]
    pub const fn new(minor_units: i64, currency: CurrencyCode) -> Self {
        Self {
            minor_units,
            currency,
        }
    }

    /// Constructs a non-negative `Money` value suitable for transaction legs (`INV-T3`).
    pub fn new_non_negative(minor_units: i64, currency: CurrencyCode) -> Result<Self, MoneyError> {
        if minor_units < 0 {
            return Err(MoneyError::NegativeAmount(minor_units));
        }
        Ok(Self {
            minor_units,
            currency,
        })
    }

    /// Overflow-checked addition requiring identical currencies.
    pub fn checked_add(&self, other: &Self) -> Result<Self, MoneyError> {
        if self.currency != other.currency {
            return Err(MoneyError::CurrencyMismatch {
                left: self.currency.to_string(),
                right: other.currency.to_string(),
            });
        }
        let sum = self
            .minor_units
            .checked_add(other.minor_units)
            .ok_or_else(|| MoneyError::Overflow {
                currency: self.currency.to_string(),
            })?;
        Ok(Self::new(sum, self.currency.clone()))
    }

    /// Overflow-checked subtraction requiring identical currencies.
    pub fn checked_sub(&self, other: &Self) -> Result<Self, MoneyError> {
        if self.currency != other.currency {
            return Err(MoneyError::CurrencyMismatch {
                left: self.currency.to_string(),
                right: other.currency.to_string(),
            });
        }
        let diff = self
            .minor_units
            .checked_sub(other.minor_units)
            .ok_or_else(|| MoneyError::Overflow {
                currency: self.currency.to_string(),
            })?;
        Ok(Self::new(diff, self.currency.clone()))
    }

    /// Overflow-checked scalar multiplication.
    pub fn checked_mul(&self, factor: i64) -> Result<Self, MoneyError> {
        let prod = self
            .minor_units
            .checked_mul(factor)
            .ok_or_else(|| MoneyError::Overflow {
                currency: self.currency.to_string(),
            })?;
        Ok(Self::new(prod, self.currency.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn money_checked_arithmetic_and_errors() {
        let usd = CurrencyCode::new("USD").unwrap();
        let eur = CurrencyCode::new("EUR").unwrap();

        let a = Money::new_non_negative(1_000, usd.clone()).unwrap();
        let b = Money::new_non_negative(250, usd.clone()).unwrap();
        let c = Money::new_non_negative(500, eur).unwrap();

        assert_eq!(a.checked_add(&b).unwrap().minor_units, 1_250);
        assert_eq!(a.checked_sub(&b).unwrap().minor_units, 750);
        assert_eq!(b.checked_mul(3).unwrap().minor_units, 750);

        assert!(matches!(
            a.checked_add(&c),
            Err(MoneyError::CurrencyMismatch { .. })
        ));
        assert!(matches!(
            Money::new(i64::MAX, usd).checked_add(&b),
            Err(MoneyError::Overflow { .. })
        ));
        assert!(matches!(
            Money::new_non_negative(-1, CurrencyCode::new("USD").unwrap()),
            Err(MoneyError::NegativeAmount(-1))
        ));
    }
}
