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
