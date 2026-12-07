//! Schema-validated TOML configuration for the statistical profiler (`configs/profile.toml`).

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::canonicalize_json;
use crate::error::{AdapterError, SchemaIssue};

const fn default_num_activity_classes() -> u8 {
    5
}

const fn default_clustering_sample_size() -> usize {
    10_000
}

/// Validated profiler settings loaded from `configs/profile.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileConfig {
    /// Minimum positive observations required before a stratum is considered well-supported.
    pub min_stratum_size: u64,
    /// Categories with empirical probability strictly below this value are flagged as rare.
    pub rare_prob_threshold: f64,
    /// Categories with count strictly below this value are flagged as rare.
    pub rare_min_count: u64,
    /// Dirichlet smoothing prior strength for sparse bank-to-bank transitions.
    pub dirichlet_alpha_bank: f64,
    /// Dirichlet smoothing prior strength for low-cardinality conditional tables.
    pub dirichlet_alpha_categorical: f64,
    /// Target number of quantile activity classes (`>= 1`, Section 6.3).
    #[serde(default = "default_num_activity_classes")]
    pub num_activity_classes: u8,
    /// Enable expensive sampled local clustering coefficient computation (default `false`).
    #[serde(default)]
    pub compute_clustering: bool,
    /// Number of degree-`>= 2` nodes sampled when `compute_clustering == true`.
    #[serde(default = "default_clustering_sample_size")]
    pub clustering_sample_size: usize,
    /// Enable expensive community detection (deferred past Milestone 1; default `false`).
    #[serde(default)]
    pub compute_communities: bool,
    /// Deterministic seed recorded in the profile header for optional subsampled stats.
    pub subsampling_seed: u64,
    /// Emit a `tracing::info!` progress event every `progress_log_interval` rows.
    pub progress_log_interval: u64,
}

impl Default for ProfileConfig {
    fn default() -> Self {
        Self {
            min_stratum_size: 30,
            rare_prob_threshold: 0.001,
            rare_min_count: 10,
            dirichlet_alpha_bank: 5.0,
            dirichlet_alpha_categorical: 1.0,
            num_activity_classes: default_num_activity_classes(),
            compute_clustering: false,
            clustering_sample_size: default_clustering_sample_size(),
            compute_communities: false,
            subsampling_seed: 42,
            progress_log_interval: 500_000,
        }
    }
}

impl ProfileConfig {
    /// Parses and validates a [`ProfileConfig`] from a TOML string.
    pub fn from_toml_str(raw: &str) -> Result<Self, AdapterError> {
        let cfg: Self = toml::from_str(raw)?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Reads, parses, and validates a [`ProfileConfig`] from disk.
    pub fn from_path(path: &Path) -> Result<Self, AdapterError> {
        let raw = fs::read_to_string(path)?;
        Self::from_toml_str(&raw)
    }

    /// Validates all numeric bounds and finiteness constraints.
    pub fn validate(&self) -> Result<(), AdapterError> {
        let mut issues = Vec::new();

        if self.min_stratum_size == 0 {
            issues.push(SchemaIssue::new(
                "INVALID_MIN_STRATUM_SIZE",
                "min_stratum_size must be >= 1",
            ));
        }
        if !self.rare_prob_threshold.is_finite() || !(0.0..=1.0).contains(&self.rare_prob_threshold)
        {
            issues.push(SchemaIssue::new(
                "INVALID_RARE_PROB_THRESHOLD",
                "rare_prob_threshold must be finite and in [0.0, 1.0]",
            ));
        }
        if !self.dirichlet_alpha_bank.is_finite() || self.dirichlet_alpha_bank < 0.0 {
            issues.push(SchemaIssue::new(
                "INVALID_DIRICHLET_ALPHA_BANK",
                "dirichlet_alpha_bank must be finite and >= 0.0",
            ));
        }
        if !self.dirichlet_alpha_categorical.is_finite() || self.dirichlet_alpha_categorical < 0.0 {
            issues.push(SchemaIssue::new(
                "INVALID_DIRICHLET_ALPHA_CATEGORICAL",
                "dirichlet_alpha_categorical must be finite and >= 0.0",
            ));
        }
        if self.num_activity_classes == 0 {
            issues.push(SchemaIssue::new(
                "INVALID_NUM_ACTIVITY_CLASSES",
                "num_activity_classes must be >= 1",
            ));
        }
        if self.compute_clustering && self.clustering_sample_size == 0 {
            issues.push(SchemaIssue::new(
                "INVALID_CLUSTERING_SAMPLE_SIZE",
                "clustering_sample_size must be >= 1 when compute_clustering is true",
            ));
        }
        if self.progress_log_interval == 0 {
            issues.push(SchemaIssue::new(
                "INVALID_PROGRESS_INTERVAL",
                "progress_log_interval must be >= 1",
            ));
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
}
