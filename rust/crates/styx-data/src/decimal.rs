//! Exact decimal-string to integer minor-unit parser (`D06`).
//! Never passes through `f64`; rejects negative, overflowing, or excess-precision inputs.

use serde::{Deserialize, Serialize};

/// Specific reason a raw CSV row was rejected during strict conversion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum RejectionReason {
    /// Row field count did not match header width.
    ColumnCountMismatch,
    /// Required column was empty or whitespace-only.
    MissingRequiredField,
    /// Timestamp failed format parsing, range bounds, or resolution alignment (`INV-T2`).
    InvalidTimestamp,
    /// Monetary amount was negative (`minor_units < 0`, `INV-T3`).
    NegativeAmount,
    /// Monetary amount overflowed signed 64-bit integer minor units.
    OverflowAmount,
    /// Fractional digits exceeded the target currency's registered exponent.
    DecimalPrecisionExceeded,
    /// Malformed decimal string (non-digits, multiple dots, or scientific notation).
    InvalidDecimalSyntax,
    /// Source currency name was not present in the adapter `[currencies]` table (`INV-T4`).
    UnknownCurrency,
    /// Source payment format was not present in the adapter `[payment_formats]` table (`INV-T5`).
    UnknownPaymentFormat,
    /// Label column value matched neither `positive_values` nor `negative_values`.
    InvalidLabel,
    /// Canonical `styx_core::validation::validate_transaction` check failed.
    InvariantViolation,
}

/// Parses an unsigned decimal string `raw` into exact `i64` minor units for `exponent` (`0..=8`).
///
/// Guarantees:
/// - Zero `f64` intermediate representation.
/// - Never rounds or clamps: returns [`RejectionReason::DecimalPrecisionExceeded`] when
///   fractional digits exceed `exponent`, and [`RejectionReason::OverflowAmount`] on `i64` overflow.
pub fn parse_decimal_to_minor_units(raw: &str, exponent: u8) -> Result<i64, RejectionReason> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(RejectionReason::MissingRequiredField);
    }
    if trimmed.starts_with('-') {
        return Err(RejectionReason::NegativeAmount);
    }
    if trimmed.starts_with('+') || trimmed.contains(['e', 'E']) {
        return Err(RejectionReason::InvalidDecimalSyntax);
    }

    let (int_str, frac_str) = match trimmed.split_once('.') {
        Some((i, f)) => {
            if f.contains('.') {
                return Err(RejectionReason::InvalidDecimalSyntax);
            }
            (i, f)
        }
        None => (trimmed, ""),
    };

    if int_str.is_empty()
        || !int_str.bytes().all(|b| b.is_ascii_digit())
        || !frac_str.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(RejectionReason::InvalidDecimalSyntax);
    }

    let exp_usize = usize::from(exponent);
    if frac_str.len() > exp_usize {
        return Err(RejectionReason::DecimalPrecisionExceeded);
    }

    let scale = 10_i64
        .checked_pow(u32::from(exponent))
        .ok_or(RejectionReason::OverflowAmount)?;

    let major = int_str
        .parse::<i64>()
        .map_err(|_| RejectionReason::OverflowAmount)?;

    let minor = if frac_str.is_empty() {
        0_i64
    } else {
        let parsed_frac = frac_str
            .parse::<i64>()
            .map_err(|_| RejectionReason::OverflowAmount)?;
        let pad_pow = u32::try_from(exp_usize - frac_str.len())
            .map_err(|_| RejectionReason::OverflowAmount)?;
        let pad_factor = 10_i64
            .checked_pow(pad_pow)
            .ok_or(RejectionReason::OverflowAmount)?;
        parsed_frac
            .checked_mul(pad_factor)
            .ok_or(RejectionReason::OverflowAmount)?
    };

    major
        .checked_mul(scale)
        .and_then(|scaled| scaled.checked_add(minor))
        .ok_or(RejectionReason::OverflowAmount)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_exact_minor_units_without_floats() {
        assert_eq!(parse_decimal_to_minor_units("12.34", 2), Ok(1_234));
        assert_eq!(parse_decimal_to_minor_units("12.3", 2), Ok(1_230));
        assert_eq!(parse_decimal_to_minor_units("42", 2), Ok(4_200));
        assert_eq!(parse_decimal_to_minor_units("0.00", 2), Ok(0));
        assert_eq!(parse_decimal_to_minor_units("500", 0), Ok(500));
        assert_eq!(parse_decimal_to_minor_units("0.00000001", 8), Ok(1));
    }

    #[test]
    fn rejects_negative_overflow_and_excess_precision() {
        assert_eq!(
            parse_decimal_to_minor_units("-0.01", 2),
            Err(RejectionReason::NegativeAmount)
        );
        assert_eq!(
            parse_decimal_to_minor_units("1.234", 2),
            Err(RejectionReason::DecimalPrecisionExceeded)
        );
        assert_eq!(
            parse_decimal_to_minor_units("500.5", 0),
            Err(RejectionReason::DecimalPrecisionExceeded)
        );
        assert_eq!(
            parse_decimal_to_minor_units("99999999999999999999", 2),
            Err(RejectionReason::OverflowAmount)
        );
        assert_eq!(
            parse_decimal_to_minor_units("1e5", 2),
            Err(RejectionReason::InvalidDecimalSyntax)
        );
    }
}
