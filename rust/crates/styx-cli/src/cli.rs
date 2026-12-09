//! `clap` v4 command tree and documented exit-code reference.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

use crate::logging::{LogFormat, LogLevel};

const EXIT_CODES_HELP: &str = "\
EXIT CODES:
  0  Success (all checks and hashes passed)
  1  Runtime or I/O error
  2  Invalid CLI usage or configuration TOML error
  3  Invariant check failed (`styx check` found violations)
  4  Integrity verification failed (`styx verify` / `styx check --verify`)
  5  Not yet implemented (`styx validate` stub until Phase 8)";

/// Styx — deterministic synthetic AML transaction simulation engine.
#[derive(Debug, Parser)]
#[command(
    name = "styx",
    version,
    about = "Deterministic synthetic AML transaction simulation & validation CLI",
    after_long_help = EXIT_CODES_HELP
)]
pub struct Cli {
    /// Path to a command-specific TOML configuration file (accepted by all commands).
    #[arg(long, global = true, value_name = "PATH")]
    pub config: Option<PathBuf>,

    /// Structured log format written to stderr.
    #[arg(long, global = true, value_enum, default_value_t = LogFormat::Human)]
    pub log_format: LogFormat,

    /// Minimum structured log level written to stderr.
    #[arg(long, global = true, value_enum, default_value_t = LogLevel::Info)]
    pub log_level: LogLevel,

    /// Subcommand to execute.
    #[command(subcommand)]
    pub command: Commands,
}

/// Top-level `styx` subcommands.
#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Inspect or convert raw CSV datasets into canonical typed Parquet.
    Adapt {
        /// Adapt operation (`inspect` or `convert`).
        #[command(subcommand)]
        action: AdaptCommands,
    },
    /// Build statistical profiles from canonical Parquet or render a Markdown report.
    Profile {
        /// Profile operation (`run` or `report`).
        #[command(subcommand)]
        action: ProfileCommands,
    },
    /// Generate a synthetic dataset (transactions, edges, separate truth file, manifest).
    Generate {
        /// Override output export directory from `--config`.
        #[arg(long, value_name = "DIR")]
        output: Option<PathBuf>,
        /// Override target transaction count from `--config`.
        #[arg(long, value_name = "N")]
        tx_count: Option<u64>,
        /// Override worker thread count from `--config`.
        #[arg(long, value_name = "N")]
        threads: Option<usize>,
        /// Also emit optional CSV files alongside Parquet.
        #[arg(long)]
        csv: bool,
    },
    /// Validate all INV-T*, INV-A*, INV-S*, and INV-E* invariants over an export directory.
    Check {
        /// Export directory containing `transactions.parquet` and `truth.parquet`.
        #[arg(value_name = "DIR")]
        dir: Option<PathBuf>,
        /// Timestamp grid resolution (`minute` or `second`).
        #[arg(long, value_name = "RES")]
        resolution: Option<String>,
        /// Also run SHA-256 manifest verification (`styx verify`) before invariant checks.
        #[arg(long)]
        verify: bool,
        /// Emit the full check report as JSON on stdout.
        #[arg(long)]
        json: bool,
    },
    /// Recompute all SHA-256 file hashes and Parquet row counts against `simulation_manifest.json`.
    Verify {
        /// Export directory containing `simulation_manifest.json`.
        #[arg(value_name = "DIR")]
        dir: Option<PathBuf>,
        /// Emit the verification summary as JSON on stdout.
        #[arg(long)]
        json: bool,
    },
    /// Statistical validation against reference profiles (stub until Phase 8).
    Validate {
        /// Export directory to validate.
        #[arg(value_name = "DIR")]
        dir: Option<PathBuf>,
        /// Reference profile directory.
        #[arg(long, value_name = "DIR")]
        profile: Option<PathBuf>,
    },
    /// Print generator version, git commit, and build metadata.
    Version {
        /// Emit version metadata as JSON on stdout.
        #[arg(long)]
        json: bool,
    },
}

/// Subcommands under `styx adapt`.
#[derive(Debug, Subcommand)]
pub enum AdaptCommands {
    /// Inspect a raw CSV file's headers, duplicate columns, and sample rows.
    Inspect {
        /// Path to the raw input CSV file.
        #[arg(long, value_name = "CSV")]
        input: PathBuf,
        /// Adapter TOML path (alternative to global `--config`).
        #[arg(long, value_name = "TOML")]
        adapter: Option<PathBuf>,
        /// Number of data rows to sample during inspection.
        #[arg(long, default_value_t = 1_000)]
        sample_rows: usize,
        /// Emit inspection output as JSON on stdout.
        #[arg(long)]
        json: bool,
    },
    /// Convert a raw CSV file into canonical typed Parquet tables.
    Convert {
        /// Path to the raw input CSV file.
        #[arg(long, value_name = "CSV")]
        input: PathBuf,
        /// Output directory for canonical Parquet files.
        #[arg(long, value_name = "DIR")]
        output: PathBuf,
        /// Adapter TOML path (alternative to global `--config`).
        #[arg(long, value_name = "TOML")]
        adapter: Option<PathBuf>,
        /// Row batch size for streaming conversion.
        #[arg(long, default_value_t = 65_536)]
        batch_size: usize,
    },
}

/// Subcommands under `styx profile`.
#[derive(Debug, Subcommand)]
pub enum ProfileCommands {
    /// Run the full statistical profiler on canonical Parquet data.
    Run {
        /// Directory containing canonical converted Parquet files.
        #[arg(long, value_name = "DIR")]
        input: PathBuf,
        /// Output directory for the generated profile bundle.
        #[arg(long, value_name = "DIR")]
        output: PathBuf,
        /// Adapter TOML path defining currency and payment format tables.
        #[arg(long, value_name = "TOML")]
        adapter: PathBuf,
    },
    /// Render a Markdown summary report from a profile bundle directory.
    Report {
        /// Directory containing `normal/profile.json`.
        #[arg(long, value_name = "DIR")]
        input: PathBuf,
        /// Destination Markdown report file path.
        #[arg(long, value_name = "MD")]
        output: PathBuf,
    },
}
