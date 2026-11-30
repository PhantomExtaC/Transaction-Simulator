//! Streaming CSV schema inspection and starter adapter TOML skeleton generator.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use crate::error::AdapterError;

/// Detected coarse type for an inspected CSV column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectedType {
    /// All non-empty sample values parsed as signed integers.
    Integer,
    /// All non-empty sample values parsed as decimal numbers.
    Decimal,
    /// Sample values contain date/time separators (`/` or `-` plus `:`).
    TimestampCandidate,
    /// Low-cardinality string values suitable for lookup tables.
    Categorical,
    /// High-cardinality string identifiers.
    Identifier,
    /// No non-empty values observed in the sample.
    Empty,
}

/// Summary statistics for a single column discovered during [`inspect_csv`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnSummary {
    /// 0-based positional index in the CSV header.
    pub index: usize,
    /// Raw header name.
    pub name: String,
    /// `true` if another column shares this exact header name.
    pub is_duplicate_name: bool,
    /// Number of empty cells in the sampled rows.
    pub empty_count: usize,
    /// Number of distinct non-empty values observed (capped at 64).
    pub distinct_count: usize,
    /// Up to 5 sample distinct values.
    pub sample_values: Vec<String>,
    /// Inferred column type.
    pub detected_type: DetectedType,
}

/// Result of inspecting a raw CSV file's header and first `N` rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectionReport {
    /// Number of data rows sampled.
    pub sampled_rows: usize,
    /// Per-column summaries in positional order.
    pub columns: Vec<ColumnSummary>,
}

impl InspectionReport {
    /// Renders a starter TOML adapter mapping skeleton with positional indices pre-filled.
    #[must_use]
    pub fn to_toml_skeleton(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "# Auto-generated adapter skeleton by `styx adapt inspect`"
        );
        let _ = writeln!(out, "[dataset]");
        let _ = writeln!(out, "name = \"unnamed_dataset\"");
        let _ = writeln!(out, "delimiter = \",\"");
        let _ = writeln!(out, "has_header = true");
        let _ = writeln!(out, "time_resolution = \"minute\"");
        let _ = writeln!(out, "timestamp_format = \"%Y/%m/%d %H:%M\"");
        let _ = writeln!(out, "timezone_policy = \"naive_utc\"\n");

        for col in &self.columns {
            let _ = writeln!(
                out,
                "# Column {} (`{}`): type={:?}, distinct={}, samples={:?}",
                col.index, col.name, col.detected_type, col.distinct_count, col.sample_values
            );
            let _ = writeln!(out, "[[columns]]");
            let _ = writeln!(out, "source_name = {:?}", col.name);
            let _ = writeln!(out, "source_index = {}", col.index);
            let _ = writeln!(out, "target_field = \"TODO\"");
            let _ = writeln!(out, "missing_policy = \"reject\"\n");
        }
        out
    }
}

/// Inspects the header and up to `sample_rows` data rows of a CSV file.
pub fn inspect_csv(path: &Path, sample_rows: usize) -> Result<InspectionReport, AdapterError> {
    let file = File::open(path)?;
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(true)
        .from_reader(BufReader::new(file));

    let headers: Vec<String> = reader
        .headers()?
        .iter()
        .map(|h| h.trim().to_string())
        .collect();

    let mut name_counts: BTreeMap<String, usize> = BTreeMap::new();
    for h in &headers {
        *name_counts.entry(h.clone()).or_insert(0) += 1;
    }

    let col_count = headers.len();
    let mut empty_counts = vec![0usize; col_count];
    let mut distinct_sets: Vec<BTreeSet<String>> = vec![BTreeSet::new(); col_count];
    let mut all_int = vec![true; col_count];
    let mut all_dec = vec![true; col_count];
    let mut all_ts = vec![true; col_count];
    let mut non_empty = vec![0usize; col_count];

    let mut rows_read = 0usize;
    let mut record = csv::StringRecord::new();
    while rows_read < sample_rows && reader.read_record(&mut record)? {
        rows_read += 1;
        for idx in 0..col_count {
            let val = record.get(idx).unwrap_or("").trim();
            if val.is_empty() {
                empty_counts[idx] += 1;
                continue;
            }
            non_empty[idx] += 1;
            if distinct_sets[idx].len() < 64 {
                distinct_sets[idx].insert(val.to_string());
            }
            if val.parse::<i64>().is_err() {
                all_int[idx] = false;
            }
            if !is_plain_decimal(val) {
                all_dec[idx] = false;
            }
            if !(val.contains(':') && (val.contains('/') || val.contains('-'))) {
                all_ts[idx] = false;
            }
        }
    }

    let mut columns = Vec::with_capacity(col_count);
    for (idx, name) in headers.into_iter().enumerate() {
        let is_dup = name_counts.get(&name).copied().unwrap_or(0) > 1;
        let distinct_count = distinct_sets[idx].len();
        let sample_values: Vec<String> = distinct_sets[idx].iter().take(5).cloned().collect();
        let detected_type = if non_empty[idx] == 0 {
            DetectedType::Empty
        } else if all_ts[idx] {
            DetectedType::TimestampCandidate
        } else if all_int[idx] {
            DetectedType::Integer
        } else if all_dec[idx] {
            DetectedType::Decimal
        } else if distinct_count <= 32 {
            DetectedType::Categorical
        } else {
            DetectedType::Identifier
        };

        columns.push(ColumnSummary {
            index: idx,
            name,
            is_duplicate_name: is_dup,
            empty_count: empty_counts[idx],
            distinct_count,
            sample_values,
            detected_type,
        });
    }

    Ok(InspectionReport {
        sampled_rows: rows_read,
        columns,
    })
}

fn is_plain_decimal(s: &str) -> bool {
    let s = s.strip_prefix('-').unwrap_or(s);
    match s.split_once('.') {
        Some((i, f)) => {
            !i.is_empty()
                && !f.is_empty()
                && i.bytes().all(|b| b.is_ascii_digit())
                && f.bytes().all(|b| b.is_ascii_digit())
        }
        None => !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()),
    }
}
