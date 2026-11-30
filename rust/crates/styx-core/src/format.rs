//! Data-driven payment format identifiers (no hardcoded dataset enums).

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::FormatError;

/// Validated, dataset-independent payment format code (1–64 trimmed UTF-8 chars).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PaymentFormat(String);

impl PaymentFormat {
    /// Constructs a validated `PaymentFormat`.
    pub fn new(raw: impl Into<String>) -> Result<Self, FormatError> {
        let raw = raw.into();
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() != raw.len() || raw.chars().count() > 64 {
            return Err(FormatError::InvalidFormat(raw));
        }
        Ok(Self(raw))
    }

    /// Returns the format string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PaymentFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Deterministic registry of valid payment formats for a dataset or simulation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentFormatTable {
    formats: BTreeSet<PaymentFormat>,
}

impl PaymentFormatTable {
    /// Creates an empty `PaymentFormatTable`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a payment format.
    pub fn insert(&mut self, format: PaymentFormat) {
        self.formats.insert(format);
    }

    /// Returns `true` if `format` is registered.
    #[must_use]
    pub fn contains(&self, format: &PaymentFormat) -> bool {
        self.formats.contains(format)
    }
}
