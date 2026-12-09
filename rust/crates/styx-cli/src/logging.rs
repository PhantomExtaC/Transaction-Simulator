//! Structured logging to `stderr` (`human` key-value or newline-delimited `json`).

use std::io::{self, Write};
use std::sync::OnceLock;

use clap::ValueEnum;
use serde_json::{Map, Value};
use styx_generator::export::manifest::current_utc_rfc3339;

/// Output encoding for structured CLI logs on `stderr`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum LogFormat {
    /// Compact `ts level command event k=v` format.
    Human,
    /// Newline-delimited JSON objects.
    Json,
}

/// Minimum severity threshold emitted by the CLI logger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, ValueEnum)]
pub enum LogLevel {
    /// Only fatal errors.
    Error = 0,
    /// Warnings and errors.
    Warn = 1,
    /// Standard lifecycle events (default).
    Info = 2,
    /// Verbose diagnostic details.
    Debug = 3,
    /// Fine-grained trace output.
    Trace = 4,
}

impl LogLevel {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warn => "warn",
            Self::Info => "info",
            Self::Debug => "debug",
            Self::Trace => "trace",
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct LoggerConfig {
    format: LogFormat,
    level: LogLevel,
}

static LOGGER: OnceLock<LoggerConfig> = OnceLock::new();

/// Initializes global structured log settings for the current CLI process.
pub fn init(format: LogFormat, level: LogLevel) {
    let _ = LOGGER.set(LoggerConfig { format, level });
}

/// Emits one structured log record to `stderr` if `level` meets the configured threshold.
pub fn log_event(level: LogLevel, command: &str, event: &str, fields: &[(&str, Value)]) {
    let cfg = LOGGER.get().copied().unwrap_or(LoggerConfig {
        format: LogFormat::Human,
        level: LogLevel::Info,
    });
    if level > cfg.level {
        return;
    }

    let ts = current_utc_rfc3339();
    let mut stderr = io::stderr().lock();

    match cfg.format {
        LogFormat::Json => {
            let mut obj = Map::new();
            obj.insert("ts".to_string(), Value::String(ts));
            obj.insert(
                "level".to_string(),
                Value::String(level.as_str().to_string()),
            );
            obj.insert("command".to_string(), Value::String(command.to_string()));
            obj.insert("event".to_string(), Value::String(event.to_string()));
            for (k, v) in fields {
                obj.insert((*k).to_string(), v.clone());
            }
            if let Ok(line) = serde_json::to_string(&Value::Object(obj)) {
                let _ = writeln!(stderr, "{line}");
            }
        }
        LogFormat::Human => {
            let mut line = format!("{ts} [{:<5}] cmd={command} event={event}", level.as_str());
            for (k, v) in fields {
                match v {
                    Value::String(s) => {
                        line.push_str(&format!(" {k}=\"{s}\""));
                    }
                    other => {
                        line.push_str(&format!(" {k}={other}"));
                    }
                }
            }
            let _ = writeln!(stderr, "{line}");
        }
    }
}
