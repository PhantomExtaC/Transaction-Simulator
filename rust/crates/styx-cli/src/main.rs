//! Command-line entrypoint for STYX PROTOCOL (`styx`).

mod cli;
mod commands;
mod config;
mod exit;
mod logging;
mod report;

use std::process::ExitCode;

use clap::Parser;
use serde_json::json;

use crate::cli::{Cli, Commands};
use crate::exit::{CliError, EXIT_OK};
use crate::logging::{LogLevel, log_event};

fn main() -> ExitCode {
    let cli = Cli::parse();
    logging::init(cli.log_format, cli.log_level);

    let cfg_ref = cli.config.as_deref();
    let result: Result<(), CliError> = match cli.command {
        Commands::Adapt { action } => commands::adapt::run(action, cfg_ref),
        Commands::Profile { action } => commands::profile::run(action, cfg_ref),
        Commands::Generate {
            output,
            tx_count,
            threads,
            csv,
        } => commands::generate::run(cfg_ref, output, tx_count, threads, csv),
        Commands::Check {
            dir,
            resolution,
            verify,
            json,
        } => commands::check::run(dir, cfg_ref, resolution, verify, json),
        Commands::Verify { dir, json } => commands::verify::run(dir, cfg_ref, json),
        Commands::Validate { dir, profile } => commands::validate::run(dir, profile, cfg_ref),
        Commands::Version { json } => commands::version::run(cfg_ref, json),
    };

    match result {
        Ok(()) => ExitCode::from(EXIT_OK),
        Err(err) => {
            log_event(
                LogLevel::Error,
                "styx",
                "exit",
                &[
                    ("exit_code", json!(err.code())),
                    ("error", json!(err.to_string())),
                ],
            );
            eprintln!("ERROR: {err}");
            err.exit_code()
        }
    }
}
