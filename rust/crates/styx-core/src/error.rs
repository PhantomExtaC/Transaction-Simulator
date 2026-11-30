//! Typed error definitions for `styx-core` domain types.

use thiserror::Error;

/// Errors returned when constructing opaque identifier newtypes.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum IdError {
    /// Identifier value was zero; all simulation IDs must be `>= 1`.
    #[error("{kind} must be >= 1, got 0")]
    ZeroId {
        /// Name of the identifier type.
        kind: &'static str,
    },
}

/// Errors returned when constructing or operating on currencies and `Money`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MoneyError {
    /// Currency code did not satisfy `1..=12` ASCII uppercase characters.
    #[error("invalid currency code `{0}`: must be 1..=12 ASCII uppercase letters")]
    InvalidCurrencyCode(String),

    /// Currency exponent exceeded the allowed range `0..=8`.
    #[error("invalid currency exponent {0}: must be in 0..=8")]
    InvalidExponent(u8),

    /// Negative minor-unit amount supplied where non-negative is required.
    #[error("amount minor_units must be >= 0, got {0}")]
    NegativeAmount(i64),

    /// Attempted arithmetic between two `Money` values with different currencies.
    #[error("currency mismatch: cannot combine `{left}` and `{right}`")]
    CurrencyMismatch {
        /// Left-hand currency code.
        left: String,
        /// Right-hand currency code.
        right: String,
    },

    /// Checked integer arithmetic overflowed `i64`.
    #[error("minor-unit arithmetic overflow for currency `{currency}`")]
    Overflow {
        /// Currency code of the overflowing value.
        currency: String,
    },
}

/// Errors returned when constructing a [`crate::time::SimTimestamp`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TimeError {
    /// Timestamp fell outside `[0, 4_102_444_800]` (1970–2100 UTC).
    #[error("timestamp {epoch_secs} is out of allowed range [0, 4102444800]")]
    OutOfRange {
        /// Offending epoch seconds value.
        epoch_secs: i64,
    },

    /// Timestamp was not aligned to the active [`crate::time::TimeResolution`].
    #[error("timestamp {epoch_secs} is not aligned to resolution of {resolution_secs}s")]
    Misaligned {
        /// Offending epoch seconds value.
        epoch_secs: i64,
        /// Required alignment interval in seconds.
        resolution_secs: i64,
    },
}

/// Errors returned when constructing a [`crate::format::PaymentFormat`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FormatError {
    /// Payment format string was empty, had surrounding whitespace, or exceeded 64 chars.
    #[error("invalid payment format `{0}`: must be trimmed, non-empty, and <= 64 chars")]
    InvalidFormat(String),
}
