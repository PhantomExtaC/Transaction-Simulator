//! Command-line entrypoint for STYX PROTOCOL (`styx`).

mod report;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use styx_core::build_info::BuildInfo;

#[derive(Debug, Parser)]
#[command(
    name = "styx",
    about = "STYX PROTOCOL — High-fidelity deterministic AML transaction simulator"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Print build version and embedded commit metadata.
    Version,
    /// Statistical profiler inspection and reporting commands.
    Profile {
        #[command(subcommand)]
        action: ProfileCommands,
    },
    /// Verify all output file hashes and row counts against simulation_manifest.json.
    Verify {
        /// Path to the simulation export directory containing simulation_manifest.json.
        #[arg(long)]
        dir: std::path::PathBuf,
    },
}

#[derive(Debug, Subcommand)]
enum ProfileCommands {
    /// Render a human-readable Markdown profile summary to `output/`.
    Report {
        /// Directory containing `normal/profile.json` and `laundering/laundering_profile.json`.
        #[arg(long, default_value = "output/profiles/ibm_aml_hi_small")]
        profile_dir: PathBuf,
        /// Destination Markdown file path.
        #[arg(
            long,
            default_value = "output/profiles/ibm_aml_hi_small/PROFILE_REPORT.md"
        )]
        out: PathBuf,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Commands::Verify { dir } => {
            match styx_generator::export::manifest::verify_export_dir(&dir) {
                Ok(report) => {
                    println!(
                        "VERIFIED simulation_id={} files={} tx_rows={} dataset_sha256={}",
                        report.simulation_id,
                        report.verified_files,
                        report.transaction_rows,
                        report.dataset_sha256
                    );
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("VERIFICATION FAILED: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        Commands::Version => {
            let info = BuildInfo::current();
            println!(
                "styx {} (commit {})",
                info.generator_version(),
                info.git_commit()
            );
            ExitCode::SUCCESS
        }

        Commands::Profile { action } => match action {
            ProfileCommands::Report { profile_dir, out } => {
                match report::generate_profile_report(&profile_dir, &out) {
                    Ok(()) => {
                        println!("Rendered profile report -> {}", out.display());
                        ExitCode::SUCCESS
                    }
                    Err(err) => {
                        eprintln!("Failed to render profile report: {err}");
                        ExitCode::FAILURE
                    }
                }
            }
        },
    }
}
