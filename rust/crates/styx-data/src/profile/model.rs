//! Top-level deterministic profile artifact models and run metadata (`docs/PROFILE_SPEC.md` 2).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::profile::account::AccountProfile;
use crate::profile::categorical::CategoricalProfile;
use crate::profile::companion::{CompanionAccountsProfile, PatternsCalibrationProfile};
use crate::profile::numeric::NumericProfile;
use crate::profile::relational::RelationalProfile;
use crate::profile::temporal::TemporalProfile;

/// Current SemVer of the `docs/PROFILE_SPEC.md` artifact schema.
pub const PROFILE_SCHEMA_VERSION: &str = "1.0.0";

/// Deterministic provenance header embedded in `profile.json` and `laundering_profile.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileHeader {
    /// Schema version of this JSON artifact.
    pub profile_schema_version: String,
    /// `styx` workspace SemVer (`BuildInfo::generator_version`).
    pub profiler_version: String,
    /// Git commit SHA embedded at compile time.
    pub git_commit: String,
    /// Dataset name copied from `dataset_meta.json`.
    pub dataset_name: String,
    /// SHA-256 of the raw transactions CSV file.
    pub raw_file_sha256: String,
    /// Canonical SHA-256 of the adapter TOML configuration.
    pub adapter_config_hash: String,
    /// Canonical SHA-256 of `configs/profile.toml`.
    pub profile_config_hash: String,
    /// Optional SHA-256 of companion accounts CSV when present and parsed.
    pub companion_accounts_sha256: Option<String>,
    /// Count of `is_fraud == false` rows profiled in the normal artifact.
    pub normal_row_count: u64,
    /// Count of `is_fraud == true` rows isolated in the laundering artifact.
    pub laundering_row_count: u64,
    /// Dataset timestamp resolution (`"Minute"` or `"Second"`).
    pub time_resolution: String,
    /// Deterministic subsampling seed recorded for reproducibility.
    pub subsampling_seed: u64,
    /// Map of Parquet sidecar filename -> lowercase hex SHA-256 digest.
    pub sidecar_hashes: BTreeMap<String, String>,
    /// Canonical SHA-256 of this profile JSON payload (computed with this field empty).
    pub profile_content_hash: String,
}

/// Non-deterministic wall-clock metadata stored separately in `*_run_meta.json`
/// so `profile.json` remains strictly byte-identical across repeated runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileRunMeta {
    /// RFC-3339 UTC timestamp when profiling finished.
    pub computation_timestamp_utc: String,
    /// Wall-clock duration in milliseconds.
    pub elapsed_ms: u64,
    /// Number of worker threads used (1 for single-threaded streaming).
    pub thread_count: usize,
}

/// Deterministic normal-population baseline profile (`normal/profile.json`, `D08`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NormalProfile {
    /// Provenance header and sidecar SHA-256 hashes.
    pub header: ProfileHeader,
    /// Numeric log-space moments, quantiles, Hill tail stats, rounding, and FX diagnostics.
    pub numeric: NumericProfile,
    /// Categorical marginals, rare-category lists, and conditional probability tables.
    pub categorical: CategoricalProfile,
    /// Temporal series summary, periodic profiles, inter-arrival burstiness, and active spans.
    pub temporal: TemporalProfile,
    /// Per-account summary metrics, activity-class boundaries, and per-currency volume quantiles.
    pub account: AccountProfile,
    /// Relational/graph metrics (degrees, pair multiplicity, reciprocity, WCC, optional clustering).
    pub relational: RelationalProfile,
    /// Optional aggregate summary from the companion accounts file (`HI-Small_accounts.csv`).
    pub companion_accounts: Option<CompanionAccountsProfile>,
}

/// Isolated laundering calibration profile (`laundering/laundering_profile.json`, `D08`).
/// Never loaded by the normal population generator (`styx-generator`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LaunderingProfile {
    /// Provenance header.
    pub header: ProfileHeader,
    /// Total rows examined across normal + laundering (`normal + laundering`).
    pub total_tx_count: u64,
    /// Empirical laundering prevalence rate (`laundering_row_count / total_tx_count`).
    pub prevalence_rate: f64,
    /// Numeric amount & FX statistics computed strictly on `is_fraud == true` rows.
    pub numeric: NumericProfile,
    /// Categorical & bank transition summaries computed strictly on `is_fraud == true` rows.
    pub categorical: CategoricalProfile,
    /// Fraction of laundering rows with `source_account == destination_account`.
    pub laundering_self_loop_rate: f64,
    /// Fraction of laundering rows with `source_bank == destination_bank`.
    pub laundering_same_bank_rate: f64,
    /// Count of distinct synthetic accounts participating in laundering rows.
    pub unique_laundering_accounts: u64,
    /// Optional typology calibration statistics parsed from `HI-Small_Patterns.txt`.
    pub patterns: Option<PatternsCalibrationProfile>,
}

/// Combined in-memory handle returned by the profiler entry point.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileArtifacts {
    /// Normal population baseline profile (`is_fraud == false`).
    pub normal: NormalProfile,
    /// Separate laundering calibration profile (`is_fraud == true`).
    pub laundering: LaunderingProfile,
}
