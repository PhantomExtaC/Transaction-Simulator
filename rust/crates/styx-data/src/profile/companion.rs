//! Optional companion file parsers (`HI-Small_accounts.csv` and `HI-Small_Patterns.txt`).
//! Strictly aggregate-only: zero raw account numbers, bank names, or entity IDs are exported (`D14`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::AdapterConfig;
use crate::decimal::parse_decimal_to_minor_units;
use crate::error::AdapterError;
use crate::profile::categorical::CategoricalMarginal;
use crate::profile::config::ProfileConfig;
use crate::profile::numeric::{neumaier_sum_slice, norm_zero, quantile_r_type7};

/// Aggregate enrichment summary parsed from an optional accounts companion CSV (`Section 6.4`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompanionAccountsProfile {
    /// SHA-256 of the companion accounts file.
    pub file_sha256: String,
    /// Total account rows present in the companion file.
    pub total_registered_accounts: u64,
    /// Distinct bank identifiers present in the companion file.
    pub unique_banks_in_file: u64,
    /// Distinct entity identifiers present in the companion file (if `Entity ID` exists).
    pub unique_entities_in_file: u64,
    /// Estimate of dormant accounts (`total_registered_accounts - total_active_accounts`).
    pub dormant_account_estimate: u64,
    /// Normalized distribution of stripped entity types (e.g., `Corporation`, `Partnership`).
    pub entity_type_distribution: CategoricalMarginal,
}

/// Compact distributional summary used for per-typology pattern calibration (`Section 8`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PatternDistSummary {
    /// Sample count.
    pub count: u64,
    /// Minimum observed value.
    pub min: f64,
    /// Sample mean.
    pub mean: f64,
    /// Median (R Type 7).
    pub median: f64,
    /// 90th percentile (R Type 7).
    pub p90: f64,
    /// Maximum observed value.
    pub max: f64,
}

/// Calibration statistics for a single laundering typology family in `HI-Small_Patterns.txt`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TypologyCalibrationStats {
    /// Number of `BEGIN LAUNDERING ATTEMPT` blocks for this typology.
    pub attempt_count: u64,
    /// Fraction of all pattern attempts belonging to this typology.
    pub attempt_share: f64,
    /// Distribution of transaction counts per attempt.
    pub tx_per_attempt: PatternDistSummary,
    /// Distribution of unique accounts per attempt.
    pub unique_accounts_per_attempt: PatternDistSummary,
    /// Distribution of attempt durations (`max_ts - min_ts` in seconds).
    pub duration_secs: Option<PatternDistSummary>,
    /// Distribution of natural-log major-unit transaction amounts across attempts.
    pub tx_amount_log: Option<PatternDistSummary>,
}

/// Calibration summary parsed from `HI-Small_Patterns.txt` (`docs/PROFILE_SPEC.md` Section 8, `D08`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PatternsCalibrationProfile {
    /// SHA-256 of the patterns file.
    pub file_sha256: String,
    /// Total laundering attempt blocks parsed.
    pub total_attempts: u64,
    /// Total transaction rows listed across all pattern blocks.
    pub total_pattern_tx_rows: u64,
    /// Difference `total_pattern_tx_rows - laundering_row_count` from `labels.parquet`.
    pub laundering_row_diff: i64,
    /// Per-typology calibration statistics keyed by normalized typology name (e.g., `"FAN-OUT"`).
    pub by_typology: BTreeMap<String, TypologyCalibrationStats>,
}

/// Resolves a companion filename inside `raw_dir` (exact match first, then deterministic
/// case-insensitive fallback for Linux/WSL compatibility).
#[must_use]
pub(crate) fn resolve_companion_file(raw_dir: &Path, filename: &str) -> Option<PathBuf> {
    let exact = raw_dir.join(filename);
    if exact.is_file() {
        return Some(exact);
    }
    let target_lower = filename.to_ascii_lowercase();
    let mut matches: Vec<PathBuf> = fs::read_dir(raw_dir)
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name();
            let s = name.to_string_lossy();
            (s.to_ascii_lowercase() == target_lower && entry.path().is_file())
                .then_some(entry.path())
        })
        .collect();
    matches.sort();
    matches.into_iter().next()
}

/// Parses an optional accounts companion CSV (`Bank Name,Bank ID,Account Number,Entity ID,Entity Name`)
/// into strictly aggregate, privacy-preserving statistics (`D14`).
pub fn parse_companion_accounts(
    path: &Path,
    total_active_accounts: u64,
    profile_cfg: &ProfileConfig,
) -> Result<CompanionAccountsProfile, AdapterError> {
    let file_sha256 = sha256_path(path)?;
    let file = File::open(path)?;
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(true)
        .from_reader(BufReader::new(file));

    let headers: Vec<String> = reader
        .headers()?
        .iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .collect();

    let bank_id_idx = headers.iter().position(|h| h == "bank id");
    let entity_id_idx = headers.iter().position(|h| h == "entity id");
    let entity_name_idx = headers.iter().position(|h| h == "entity name");

    let mut total_registered_accounts = 0_u64;
    let mut banks: BTreeSet<String> = BTreeSet::new();
    let mut entities: BTreeSet<String> = BTreeSet::new();
    let mut entity_type_counts: BTreeMap<String, u64> = BTreeMap::new();

    let mut record = csv::StringRecord::new();
    while reader.read_record(&mut record)? {
        total_registered_accounts += 1;
        if let Some(idx) = bank_id_idx {
            let b = record.get(idx).unwrap_or("").trim();
            if !b.is_empty() {
                banks.insert(b.to_string());
            }
        }
        if let Some(idx) = entity_id_idx {
            let e = record.get(idx).unwrap_or("").trim();
            if !e.is_empty() {
                entities.insert(e.to_string());
            }
        }
        if let Some(idx) = entity_name_idx {
            let raw_name = record.get(idx).unwrap_or("").trim();
            if !raw_name.is_empty() {
                let entity_type = strip_entity_suffix(raw_name);
                *entity_type_counts.entry(entity_type).or_insert(0) += 1;
            }
        }
    }

    let entity_type_distribution = CategoricalMarginal::from_counts(
        &entity_type_counts,
        profile_cfg.rare_prob_threshold,
        profile_cfg.rare_min_count,
    );

    Ok(CompanionAccountsProfile {
        file_sha256,
        total_registered_accounts,
        unique_banks_in_file: u64::try_from(banks.len()).unwrap_or(u64::MAX),
        unique_entities_in_file: u64::try_from(entities.len()).unwrap_or(u64::MAX),
        dormant_account_estimate: total_registered_accounts.saturating_sub(total_active_accounts),
        entity_type_distribution,
    })
}

/// Strips trailing `" #<number>"` identifier from IBM `Entity Name` values (e.g.,
/// `"Sole Proprietorship #50438"` -> `"Sole Proprietorship"`).
fn strip_entity_suffix(raw: &str) -> String {
    match raw.rsplit_once('#') {
        Some((prefix, suffix))
            if !prefix.trim().is_empty() && suffix.trim().bytes().all(|b| b.is_ascii_digit()) =>
        {
            prefix.trim().to_string()
        }
        _ => raw.trim().to_string(),
    }
}

#[derive(Default)]
struct TypologyAccum {
    tx_counts: Vec<f64>,
    unique_accounts: Vec<f64>,
    durations_secs: Vec<f64>,
    log_amounts: Vec<f64>,
}

/// Parses `HI-Small_Patterns.txt` blocks into calibration distributions (`D08`).
pub fn parse_patterns_file(
    path: &Path,
    adapter_cfg: &AdapterConfig,
    laundering_row_count: u64,
) -> Result<PatternsCalibrationProfile, AdapterError> {
    let file_sha256 = sha256_path(path)?;
    let file = File::open(path)?;
    let reader = BufReader::new(file);

    let mut by_typology_acc: BTreeMap<String, TypologyAccum> = BTreeMap::new();
    let mut total_attempts = 0_u64;
    let mut total_pattern_tx_rows = 0_u64;

    let mut current_typology: Option<String> = None;
    let mut cur_tx_count = 0_u64;
    let mut cur_accounts: BTreeSet<String> = BTreeSet::new();
    let mut cur_min_ts: Option<i64> = None;
    let mut cur_max_ts: Option<i64> = None;
    let mut cur_log_amounts: Vec<f64> = Vec::new();

    for line_res in reader.lines() {
        let line = line_res?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("BEGIN LAUNDERING ATTEMPT -") {
            let typology = rest
                .split(':')
                .next()
                .unwrap_or("UNKNOWN")
                .trim()
                .to_string();
            current_typology = Some(if typology.is_empty() {
                "UNKNOWN".to_string()
            } else {
                typology
            });
            cur_tx_count = 0;
            cur_accounts.clear();
            cur_min_ts = None;
            cur_max_ts = None;
            cur_log_amounts.clear();
            continue;
        }

        if trimmed.starts_with("END LAUNDERING ATTEMPT") {
            if let Some(typology) = current_typology.take() {
                total_attempts += 1;
                let entry = by_typology_acc.entry(typology).or_default();
                entry.tx_counts.push(cur_tx_count as f64);
                entry.unique_accounts.push(cur_accounts.len() as f64);
                if let (Some(lo), Some(hi)) = (cur_min_ts, cur_max_ts) {
                    entry.durations_secs.push(hi.saturating_sub(lo) as f64);
                }
                entry.log_amounts.extend_from_slice(&cur_log_amounts);
            }
            continue;
        }

        if current_typology.is_none() {
            continue;
        }

        // Parse transaction CSV line inside a pattern block (IBM 11-column layout).
        let fields: Vec<&str> = trimmed.split(',').map(str::trim).collect();
        if fields.len() < 10 {
            continue;
        }
        cur_tx_count += 1;
        total_pattern_tx_rows += 1;

        if let Some(ts) = parse_iso_like_utc_secs(fields[0]) {
            cur_min_ts = Some(cur_min_ts.map_or(ts, |prev| prev.min(ts)));
            cur_max_ts = Some(cur_max_ts.map_or(ts, |prev| prev.max(ts)));
        }
        if !fields[2].is_empty() {
            cur_accounts.insert(fields[2].to_string());
        }
        if !fields[4].is_empty() {
            cur_accounts.insert(fields[4].to_string());
        }

        // Parse Amount Paid (index 7) & Payment Currency (index 8) using adapter currency table
        if let Some(spec) = adapter_cfg.currencies.get(fields[8])
            && let Ok(minor) = parse_decimal_to_minor_units(fields[7], spec.exponent)
            && minor > 0
        {
            let log_amt = (minor as f64).ln() - f64::from(spec.exponent) * std::f64::consts::LN_10;
            if log_amt.is_finite() {
                cur_log_amounts.push(log_amt);
            }
        }
    }

    let mut by_typology = BTreeMap::new();
    for (name, mut acc) in by_typology_acc {
        let attempt_count = u64::try_from(acc.tx_counts.len()).unwrap_or(u64::MAX);
        let attempt_share = if total_attempts == 0 {
            0.0
        } else {
            norm_zero(attempt_count as f64 / total_attempts as f64)
        };
        if let (Some(tx_per_attempt), Some(unique_accounts_per_attempt)) = (
            summarize_dist(&mut acc.tx_counts),
            summarize_dist(&mut acc.unique_accounts),
        ) {
            by_typology.insert(
                name,
                TypologyCalibrationStats {
                    attempt_count,
                    attempt_share,
                    tx_per_attempt,
                    unique_accounts_per_attempt,
                    duration_secs: summarize_dist(&mut acc.durations_secs),
                    tx_amount_log: summarize_dist(&mut acc.log_amounts),
                },
            );
        }
    }

    let laundering_row_diff = i64::try_from(total_pattern_tx_rows).unwrap_or(i64::MAX)
        - i64::try_from(laundering_row_count).unwrap_or(i64::MAX);

    Ok(PatternsCalibrationProfile {
        file_sha256,
        total_attempts,
        total_pattern_tx_rows,
        laundering_row_diff,
        by_typology,
    })
}

fn summarize_dist(values: &mut [f64]) -> Option<PatternDistSummary> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let n = values.len();
    Some(PatternDistSummary {
        count: u64::try_from(n).unwrap_or(u64::MAX),
        min: norm_zero(values[0]),
        mean: norm_zero(neumaier_sum_slice(values) / n as f64),
        median: quantile_r_type7(values, 0.50),
        p90: quantile_r_type7(values, 0.90),
        max: norm_zero(values[n - 1]),
    })
}

/// Pure-std naive UTC parser for `YYYY/MM/DD HH:MM[:SS]` or `YYYY-MM-DD[T ]HH:MM[:SS]`.
fn parse_iso_like_utc_secs(s: &str) -> Option<i64> {
    let (date_str, time_str) = s.split_once(' ').or_else(|| s.split_once('T'))?;
    let mut d_parts = date_str.split(['/', '-']);
    let year: i64 = d_parts.next()?.parse().ok()?;
    let month: i64 = d_parts.next()?.parse().ok()?;
    let day: i64 = d_parts.next()?.parse().ok()?;
    if d_parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    let mut t_parts = time_str.split(':');
    let hour: i64 = t_parts.next()?.parse().ok()?;
    let minute: i64 = t_parts.next()?.parse().ok()?;
    let second: i64 = match t_parts.next() {
        Some(sec) => sec.parse().ok()?,
        None => 0,
    };
    if t_parts.next().is_some()
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=59).contains(&second)
    {
        return None;
    }

    // Howard Hinnant's days-from-civil algorithm (days since 1970-01-01)
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m_adj = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * m_adj + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;

    Some(days * 86_400 + hour * 3_600 + minute * 60 + second)
}

fn sha256_path(path: &Path) -> Result<String, AdapterError> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0_u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use tempfile::TempDir;

    use super::*;

    fn repo_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
    }

    #[test]
    fn parses_companion_accounts_and_strips_raw_entity_numbers() {
        let tmp = TempDir::new().unwrap();
        let acc_path = tmp.path().join("HI-Small_accounts.csv");
        fs::write(
            &acc_path,
            "\
Bank Name,Bank ID,Account Number,Entity ID,Entity Name
Portugal Bank #4507,331579,80B779D80,80062E240,Sole Proprietorship #50438
Canada Bank #27,210,809D86900,800C998A0,Corporation #33520
UK Bank #33,21884,80812BE00,800C47F50,Partnership #35397
Germany Bank #4815,210,81047F300,800C998A0,Corporation #48813
",
        )
        .unwrap();

        let summary = parse_companion_accounts(&acc_path, 3, &ProfileConfig::default()).unwrap();
        assert_eq!(summary.total_registered_accounts, 4);
        assert_eq!(summary.unique_banks_in_file, 3);
        assert_eq!(summary.unique_entities_in_file, 3);
        assert_eq!(summary.dormant_account_estimate, 1);
        assert_eq!(
            summary.entity_type_distribution.frequencies["Corporation"].count,
            2
        );
        assert_eq!(
            summary.entity_type_distribution.frequencies["Sole Proprietorship"].count,
            1
        );
    }

    #[test]
    fn parses_patterns_blocks_into_typology_calibration_stats() {
        let tmp = TempDir::new().unwrap();
        let pat_path = tmp.path().join("HI-Small_Patterns.txt");
        fs::write(
            &pat_path,
            "\
BEGIN LAUNDERING ATTEMPT - FAN-OUT:  Max 2-degree Fan-Out
2022/09/01 00:00,001,A1,002,A2,100.00,US Dollar,100.00,US Dollar,ACH,1
2022/09/01 01:00,001,A1,003,A3,200.00,US Dollar,200.00,US Dollar,ACH,1
END LAUNDERING ATTEMPT - FAN-OUT

BEGIN LAUNDERING ATTEMPT - CYCLE:  Max 2 hops
2022/09/02 00:00,001,A1,002,A2,500.00,Euro,500.00,Euro,ACH,1
2022/09/02 00:30,002,A2,001,A1,500.00,Euro,500.00,Euro,ACH,1
END LAUNDERING ATTEMPT - CYCLE
",
        )
        .unwrap();

        let adapter_cfg =
            AdapterConfig::from_path(&repo_root().join("configs/adapters/ibm_aml_hi_small.toml"))
                .unwrap();
        let cal = parse_patterns_file(&pat_path, &adapter_cfg, 4).unwrap();
        assert_eq!(cal.total_attempts, 2);
        assert_eq!(cal.total_pattern_tx_rows, 4);
        assert_eq!(cal.laundering_row_diff, 0);

        let fan_out = &cal.by_typology["FAN-OUT"];
        assert_eq!(fan_out.attempt_count, 1);
        assert!((fan_out.tx_per_attempt.mean - 2.0).abs() < 1e-12);
        assert!((fan_out.unique_accounts_per_attempt.mean - 3.0).abs() < 1e-12);
        assert!((fan_out.duration_secs.as_ref().unwrap().mean - 3_600.0).abs() < 1e-12);

        let cycle = &cal.by_typology["CYCLE"];
        assert!((cycle.unique_accounts_per_attempt.mean - 2.0).abs() < 1e-12);
        assert!((cycle.duration_secs.as_ref().unwrap().mean - 1_800.0).abs() < 1e-12);
    }
}
