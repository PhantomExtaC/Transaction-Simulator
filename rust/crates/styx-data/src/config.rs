//! Data-driven TOML adapter configuration, validation, and canonical SHA-256 hashing.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use styx_core::format::{PaymentFormat, PaymentFormatTable};
use styx_core::money::{Currency, CurrencyCode, CurrencyTable};
use styx_core::time::TimeResolution;
use styx_core::validation::RESERVED_TRUTH_KEYS;

use crate::error::{AdapterError, SchemaIssue};

/// Top-level adapter configuration loaded from `configs/adapters/<name>.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdapterConfig {
    /// Dataset framing, delimiter, and timestamp settings.
    pub dataset: DatasetSection,
    /// Positional and named column mappings into canonical `Transaction` fields.
    pub columns: Vec<ColumnMapping>,
    /// Ground-truth label column mapping (written exclusively to `labels.parquet`).
    pub label: LabelMapping,
    /// Mapping from raw dataset currency strings to canonical ISO code + decimal exponent.
    pub currencies: BTreeMap<String, CurrencySpec>,
    /// Mapping from raw dataset payment format strings to canonical `PaymentFormat` names.
    pub payment_formats: BTreeMap<String, String>,
    /// Optional non-label pass-through extension columns.
    #[serde(default)]
    pub extensions: BTreeMap<String, ExtensionMapping>,
    /// Optional companion files (`accounts`, `patterns`).
    #[serde(default)]
    pub companion: CompanionSection,
}

/// Dataset-level framing and timestamp policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DatasetSection {
    /// Logical dataset name (e.g., `"ibm_aml_hi_small"`).
    pub name: String,
    /// Single-byte CSV delimiter (typically `","`).
    pub delimiter: String,
    /// Whether row 0 is a header row.
    pub has_header: bool,
    /// Native dataset timestamp resolution (`"minute"` or `"second"`).
    pub time_resolution: ResolutionConfig,
    /// `chrono` format string for parsing naive UTC timestamps.
    pub timestamp_format: String,
    /// Timezone policy (currently `"naive_utc"`).
    pub timezone_policy: String,
}

/// Supported timestamp resolution values in TOML.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResolutionConfig {
    /// 60-second resolution.
    Minute,
    /// 1-second resolution.
    Second,
}

impl From<ResolutionConfig> for TimeResolution {
    fn from(value: ResolutionConfig) -> Self {
        match value {
            ResolutionConfig::Minute => Self::Minute,
            ResolutionConfig::Second => Self::Second,
        }
    }
}

/// Canonical `Transaction` target fields addressable by `[[columns]]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetField {
    /// `Transaction.timestamp`
    Timestamp,
    /// `Transaction.source_bank`
    SourceBank,
    /// `Transaction.source_account`
    SourceAccount,
    /// `Transaction.destination_bank`
    DestinationBank,
    /// `Transaction.destination_account`
    DestinationAccount,
    /// `Transaction.amount_sent.minor_units`
    AmountSent,
    /// `Transaction.amount_sent.currency`
    CurrencySent,
    /// `Transaction.amount_received.minor_units`
    AmountReceived,
    /// `Transaction.amount_received.currency`
    CurrencyReceived,
    /// `Transaction.payment_format`
    PaymentFormat,
}

/// Policy when a mapped field is empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingPolicy {
    /// Reject the row and increment `MissingRequiredField` in `rejection_report.json`.
    Reject,
    /// Substitute `default_value` from the column mapping.
    Default,
    /// Silently drop the row without counting it as a validation error.
    DropRow,
}

/// Mapping specification for a single source CSV column.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColumnMapping {
    /// Expected column header text.
    pub source_name: String,
    /// 0-based column index (required when headers are duplicated, e.g., `"Account"`).
    pub source_index: usize,
    /// Canonical `Transaction` target field.
    pub target_field: TargetField,
    /// Policy for empty cell values.
    pub missing_policy: MissingPolicy,
    /// Required when `missing_policy == MissingPolicy::Default`.
    #[serde(default)]
    pub default_value: Option<String>,
}

/// Mapping specification for the ground-truth label column.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LabelMapping {
    /// Expected label header text.
    pub source_name: String,
    /// 0-based label column index.
    pub source_index: usize,
    /// Raw cell values interpreted as `is_fraud = true`.
    pub positive_values: Vec<String>,
    /// Raw cell values interpreted as `is_fraud = false`.
    pub negative_values: Vec<String>,
    /// Policy for empty label cells.
    pub missing_policy: MissingPolicy,
}

/// Currency code and decimal exponent entry in `[currencies]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurrencySpec {
    /// Canonical ISO/asset code (e.g., `"USD"`, `"BTC"`).
    pub code: String,
    /// Decimal places in `0..=8`.
    pub exponent: u8,
}

/// Optional pass-through extension column specification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtensionMapping {
    /// 0-based column index in the raw CSV.
    pub source_index: usize,
    /// Expected source header name.
    pub source_name: String,
}

/// Optional companion file filenames relative to the raw data directory.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompanionSection {
    /// Optional accounts metadata CSV filename.
    #[serde(default)]
    pub accounts_file: Option<String>,
    /// Optional laundering patterns calibration text filename (`D08`).
    #[serde(default)]
    pub patterns_file: Option<String>,
}

impl AdapterConfig {
    /// Parses and validates an [`AdapterConfig`] from a TOML string.
    pub fn from_toml_str(raw: &str) -> Result<Self, AdapterError> {
        let cfg: Self = toml::from_str(raw)?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Reads, parses, and validates an [`AdapterConfig`] from disk.
    pub fn from_path(path: &Path) -> Result<Self, AdapterError> {
        let raw = fs::read_to_string(path)?;
        Self::from_toml_str(&raw)
    }

    /// Validates internal config consistency, currency specs, payment formats, and required fields.
    pub fn validate(&self) -> Result<(), AdapterError> {
        let mut issues = Vec::new();

        if self.dataset.name.trim().is_empty() {
            issues.push(SchemaIssue::new(
                "EMPTY_DATASET_NAME",
                "dataset.name must not be empty",
            ));
        }
        if self.dataset.delimiter.len() != 1 {
            issues.push(SchemaIssue::new(
                "INVALID_DELIMITER",
                format!(
                    "dataset.delimiter must be a single ASCII byte, got `{}`",
                    self.dataset.delimiter
                ),
            ));
        }
        if self.dataset.timezone_policy != "naive_utc" {
            issues.push(SchemaIssue::new(
                "INVALID_TIMEZONE_POLICY",
                format!(
                    "unsupported timezone_policy `{}` (expected `naive_utc`)",
                    self.dataset.timezone_policy
                ),
            ));
        }

        // Verify all 10 required canonical fields are mapped exactly once.
        let required = [
            TargetField::Timestamp,
            TargetField::SourceBank,
            TargetField::SourceAccount,
            TargetField::DestinationBank,
            TargetField::DestinationAccount,
            TargetField::AmountSent,
            TargetField::CurrencySent,
            TargetField::AmountReceived,
            TargetField::CurrencyReceived,
            TargetField::PaymentFormat,
        ];
        let mut mapped_targets = BTreeSet::new();
        for col in &self.columns {
            if !mapped_targets.insert(col.target_field) {
                issues.push(SchemaIssue::new(
                    "DUPLICATE_TARGET_FIELD",
                    format!(
                        "target_field `{:?}` is mapped more than once",
                        col.target_field
                    ),
                ));
            }
            if col.missing_policy == MissingPolicy::Default && col.default_value.is_none() {
                issues.push(SchemaIssue::new(
                    "MISSING_DEFAULT_VALUE",
                    format!(
                        "column `{}` has missing_policy = \"default\" without default_value",
                        col.source_name
                    ),
                ));
            }
        }
        for req in required {
            if !mapped_targets.contains(&req) {
                issues.push(SchemaIssue::new(
                    "MISSING_REQUIRED_TARGET",
                    format!("required canonical target `{req:?}` is not mapped"),
                ));
            }
        }

        if self.label.positive_values.is_empty() || self.label.negative_values.is_empty() {
            issues.push(SchemaIssue::new(
                "INVALID_LABEL_VALUES",
                "label.positive_values and label.negative_values must both be non-empty",
            ));
        }

        // Validate currency table entries against styx-core rules.
        if self.currencies.is_empty() {
            issues.push(SchemaIssue::new(
                "EMPTY_CURRENCIES",
                "at least one currency must be configured under [currencies]",
            ));
        }
        for (raw_name, spec) in &self.currencies {
            match CurrencyCode::new(&spec.code) {
                Ok(code) => {
                    if let Err(err) = Currency::new(code, spec.exponent) {
                        issues.push(SchemaIssue::new(
                            "INVALID_CURRENCY_SPEC",
                            format!("currency `{raw_name}`: {err}"),
                        ));
                    }
                }
                Err(err) => {
                    issues.push(SchemaIssue::new(
                        "INVALID_CURRENCY_CODE",
                        format!("currency `{raw_name}`: {err}"),
                    ));
                }
            }
        }

        // Validate payment format table entries against styx-core rules.
        if self.payment_formats.is_empty() {
            issues.push(SchemaIssue::new(
                "EMPTY_PAYMENT_FORMATS",
                "at least one format must be configured under [payment_formats]",
            ));
        }
        for (raw_name, canonical) in &self.payment_formats {
            if let Err(err) = PaymentFormat::new(canonical) {
                issues.push(SchemaIssue::new(
                    "INVALID_PAYMENT_FORMAT",
                    format!("payment_format `{raw_name}`: {err}"),
                ));
            }
        }

        // Enforce INV-T8: extension keys cannot collide with reserved truth keys.
        for ext_key in self.extensions.keys() {
            if RESERVED_TRUTH_KEYS.contains(&ext_key.to_ascii_lowercase().as_str()) {
                issues.push(SchemaIssue::new(
                    "RESERVED_EXTENSION_KEY",
                    format!("extension key `{ext_key}` collides with reserved truth key"),
                ));
            }
        }

        if issues.is_empty() {
            Ok(())
        } else {
            Err(AdapterError::SchemaValidation(issues))
        }
    }

    /// Validates that a CSV header row matches all configured column names and indices.
    pub fn validate_headers(&self, headers: &[String]) -> Result<(), AdapterError> {
        let mut issues = Vec::new();

        for col in &self.columns {
            match headers.get(col.source_index) {
                None => issues.push(SchemaIssue::new(
                    "INDEX_OUT_OF_BOUNDS",
                    format!(
                        "column `{}` expects index {}, but CSV header has only {} column(s)",
                        col.source_name,
                        col.source_index,
                        headers.len()
                    ),
                )),
                Some(actual) if actual.trim() != col.source_name => issues.push(SchemaIssue::new(
                    "HEADER_NAME_MISMATCH",
                    format!(
                        "at index {}: expected header `{}`, found `{}`",
                        col.source_index, col.source_name, actual
                    ),
                )),
                Some(_) => {}
            }
        }

        match headers.get(self.label.source_index) {
            None => issues.push(SchemaIssue::new(
                "LABEL_INDEX_OUT_OF_BOUNDS",
                format!(
                    "label `{}` expects index {}, but CSV header has only {} column(s)",
                    self.label.source_name,
                    self.label.source_index,
                    headers.len()
                ),
            )),
            Some(actual) if actual.trim() != self.label.source_name => {
                issues.push(SchemaIssue::new(
                    "LABEL_HEADER_MISMATCH",
                    format!(
                        "at label index {}: expected `{}`, found `{}`",
                        self.label.source_index, self.label.source_name, actual
                    ),
                ));
            }
            Some(_) => {}
        }

        for (ext_key, ext) in &self.extensions {
            match headers.get(ext.source_index) {
                None => issues.push(SchemaIssue::new(
                    "EXT_INDEX_OUT_OF_BOUNDS",
                    format!(
                        "extension `{ext_key}` expects index {}, out of bounds",
                        ext.source_index
                    ),
                )),
                Some(actual) if actual.trim() != ext.source_name => issues.push(SchemaIssue::new(
                    "EXT_HEADER_MISMATCH",
                    format!(
                        "extension `{ext_key}` at index {}: expected `{}`, found `{}`",
                        ext.source_index, ext.source_name, actual
                    ),
                )),
                Some(_) => {}
            }
        }

        if issues.is_empty() {
            Ok(())
        } else {
            Err(AdapterError::SchemaValidation(issues))
        }
    }

    /// Computes a deterministic SHA-256 hex digest over the canonicalized config (`D27`).
    pub fn canonical_hash(&self) -> Result<String, AdapterError> {
        let value = serde_json::to_value(self)?;
        let canonical = canonicalize_json(value);
        let bytes = serde_json::to_vec(&canonical)?;
        let digest = Sha256::digest(&bytes);
        Ok(format!("{digest:x}"))
    }

    /// Builds a validated [`CurrencyTable`] from `[currencies]`.
    pub fn currency_table(&self) -> Result<CurrencyTable, AdapterError> {
        let mut table = CurrencyTable::new();
        for (raw_name, spec) in &self.currencies {
            let code = CurrencyCode::new(&spec.code).map_err(|e| {
                AdapterError::SchemaValidation(vec![SchemaIssue::new(
                    "INVALID_CURRENCY_CODE",
                    format!("{raw_name}: {e}"),
                )])
            })?;
            let currency = Currency::new(code, spec.exponent).map_err(|e| {
                AdapterError::SchemaValidation(vec![SchemaIssue::new(
                    "INVALID_CURRENCY_SPEC",
                    format!("{raw_name}: {e}"),
                )])
            })?;
            table.insert(currency);
        }
        Ok(table)
    }

    /// Builds a validated [`PaymentFormatTable`] from `[payment_formats]`.
    pub fn payment_format_table(&self) -> Result<PaymentFormatTable, AdapterError> {
        let mut table = PaymentFormatTable::new();
        for (raw_name, canonical) in &self.payment_formats {
            let fmt = PaymentFormat::new(canonical).map_err(|e| {
                AdapterError::SchemaValidation(vec![SchemaIssue::new(
                    "INVALID_PAYMENT_FORMAT",
                    format!("{raw_name}: {e}"),
                )])
            })?;
            table.insert(fmt);
        }
        Ok(table)
    }
}

pub(crate) fn canonicalize_json(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let sorted: BTreeMap<String, serde_json::Value> = map
                .into_iter()
                .map(|(k, v)| (k, canonicalize_json(v)))
                .collect();
            let mut out = serde_json::Map::new();
            for (k, v) in sorted {
                out.insert(k, v);
            }
            serde_json::Value::Object(out)
        }
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.into_iter().map(canonicalize_json).collect())
        }
        other => other,
    }
}
