//! TOML configuration structs for `styx generate` and `styx check` / `styx verify`.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use styx_generator::engine::{GeneratorConfig, GeneratorSeeds};
use styx_generator::export::manifest::sha256_hex;

use crate::exit::CliError;

/// Seed section in a `generate` TOML configuration file.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct SeedsToml {
    /// Master seed for `RngDomain::IdMint` and `AccountRegistry`.
    pub population: u64,
    /// Master seed for `RngDomain::Behaviour` and `RngDomain::Ordering`.
    pub behaviour: u64,
}

/// Generator tuning section in a `generate` TOML configuration file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeneratorToml {
    /// Total normal transactions to generate.
    pub target_tx_count: u64,
    /// Batch size for streaming emission (default `25_000`).
    #[serde(default = "default_batch_size")]
    pub batch_size: usize,
    /// Worker threads for index-partitioned Stage A synthesis (default `1`).
    #[serde(default = "default_num_threads")]
    pub num_threads: usize,
    /// Intra-bin log-space jitter scale in `[0.0, 1.0]` (default `0.25`).
    #[serde(default = "default_amount_jitter")]
    pub amount_jitter_scale: f64,
    /// Account preference affinity in `[0.0, 1.0]` (default `0.70`).
    #[serde(default = "default_preference_affinity")]
    pub preference_affinity: f64,
    /// Heaps' population scaling exponent (default `0.85`).
    #[serde(default = "default_scaling_exponent")]
    pub scaling_exponent: f64,
    /// Optional simulation horizon in seconds.
    #[serde(default)]
    pub horizon_secs: Option<i64>,
    /// Release-build validation stride (default `1_024`).
    #[serde(default = "default_validation_stride")]
    pub release_validation_stride: usize,
}

const fn default_batch_size() -> usize {
    25_000
}
const fn default_num_threads() -> usize {
    1
}
const fn default_amount_jitter() -> f64 {
    0.25
}
const fn default_preference_affinity() -> f64 {
    0.70
}
const fn default_scaling_exponent() -> f64 {
    0.85
}
const fn default_validation_stride() -> usize {
    1_024
}

/// Top-level TOML schema for `styx generate --config <PATH>`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GenerateCliConfig {
    /// Path to the adapter TOML file (defines registered currencies and payment formats).
    pub adapter_config: PathBuf,
    /// Path to the profile bundle directory (`normal/profile.json` + sidecars).
    pub profile_dir: PathBuf,
    /// Output directory where `transactions.parquet`, `truth.parquet`, `edges.parquet`,
    /// and `simulation_manifest.json` will be written.
    pub output_dir: PathBuf,
    /// Also emit optional CSV files alongside Parquet.
    #[serde(default)]
    pub export_csv: bool,
    /// Domain-separated seeds.
    pub seeds: SeedsToml,
    /// Generator engine parameters.
    pub generator: GeneratorToml,
}

impl GenerateCliConfig {
    /// Parses a [`GenerateCliConfig`] from a TOML file on disk.
    pub fn from_path(path: &Path) -> Result<Self, CliError> {
        let raw = fs::read_to_string(path).map_err(|e| {
            CliError::Config(format!(
                "failed to read generate config '{}': {e}",
                path.display()
            ))
        })?;
        toml::from_str(&raw).map_err(|e| {
            CliError::Config(format!(
                "failed to parse generate config '{}': {e}",
                path.display()
            ))
        })
    }

    /// Converts TOML seeds into [`GeneratorSeeds`].
    #[must_use]
    pub const fn generator_seeds(&self) -> GeneratorSeeds {
        GeneratorSeeds {
            population_seed: self.seeds.population,
            behaviour_seed: self.seeds.behaviour,
        }
    }

    /// Converts TOML generator settings into [`GeneratorConfig`].
    #[must_use]
    pub fn generator_config(&self) -> GeneratorConfig {
        GeneratorConfig {
            target_tx_count: self.generator.target_tx_count,
            batch_size: self.generator.batch_size,
            num_threads: self.generator.num_threads,
            amount_jitter_scale: self.generator.amount_jitter_scale,
            preference_affinity: self.generator.preference_affinity,
            scaling_exponent: self.generator.scaling_exponent,
            horizon_secs: self.generator.horizon_secs,
            release_validation_stride: self.generator.release_validation_stride,
        }
    }
}

/// Optional TOML config accepted by `styx check`, `styx verify`, and `styx validate`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExportDirCliConfig {
    /// Export directory path (also matches `output_dir` in `generate_*.toml`).
    pub output_dir: Option<PathBuf>,
    /// Optional timestamp resolution (`"minute"` or `"second"`).
    pub resolution: Option<String>,
    /// Optional profile directory path.
    pub profile_dir: Option<PathBuf>,
}

impl ExportDirCliConfig {
    /// Parses optional directory/resolution overrides from a TOML file.
    pub fn from_path(path: &Path) -> Result<Self, CliError> {
        let raw = fs::read_to_string(path).map_err(|e| {
            CliError::Config(format!("failed to read config '{}': {e}", path.display()))
        })?;
        toml::from_str(&raw).map_err(|e| {
            CliError::Config(format!("failed to parse config '{}': {e}", path.display()))
        })
    }
}

/// Computes a canonical SHA-256 over a TOML file ignoring comments and blank/outer whitespace.
pub fn canonical_toml_hash(path: &Path) -> Result<String, CliError> {
    let raw = fs::read_to_string(path).map_err(|e| {
        CliError::Config(format!(
            "failed to read TOML for hashing '{}': {e}",
            path.display()
        ))
    })?;
    let mut canonical = String::new();
    for line in raw.lines() {
        let trimmed = line.split('#').next().unwrap_or("").trim();
        if !trimmed.is_empty() {
            canonical.push_str(trimmed);
            canonical.push('\n');
        }
    }
    Ok(sha256_hex(canonical.as_bytes()))
}

/// Computes SHA-256 over raw file bytes.
pub fn file_sha256(path: &Path) -> Result<String, CliError> {
    let bytes = fs::read(path).map_err(|e| {
        CliError::Runtime(format!(
            "failed to read file for hashing '{}': {e}",
            path.display()
        ))
    })?;
    Ok(sha256_hex(&bytes))
}
