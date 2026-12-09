//! Invariant check report structures and deterministic text formatting.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

/// Default maximum number of concrete examples retained per violated invariant ID.
pub const DEFAULT_MAX_EXAMPLES: usize = 5;

/// Single concrete example of an invariant violation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViolationExample {
    /// Zero-based row index in the primary stream (if applicable).
    pub row_index: Option<u64>,
    /// Affected entity or transaction identifier (if applicable).
    pub entity_id: Option<String>,
    /// Human-readable diagnostic describing the exact mismatch.
    pub detail: String,
}

/// Aggregated violations for a single invariant ID (e.g., `"INV-S1"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViolationBucket {
    /// Canonical invariant identifier (`INV-T*`, `INV-A*`, `INV-S*`, `INV-E*`).
    pub invariant_id: String,
    /// Short rule description.
    pub description: String,
    /// Exact total number of violations observed across the entire dataset.
    pub total_count: u64,
    /// Up to `max_examples` concrete examples (`5` by default).
    pub examples: Vec<ViolationExample>,
}

/// Full-dataset validation report returned by [`crate::check_export_dir`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckReport {
    /// Checked export directory path.
    pub dir: String,
    /// `true` iff `total_violations == 0`.
    pub passed: bool,
    /// Total transaction rows streamed and validated.
    pub rows_checked: u64,
    /// Total distinct accounts validated.
    pub accounts_checked: u64,
    /// Sum of `total_count` across all violated invariants.
    pub total_violations: u64,
    /// Deterministic map of violated `invariant_id -> ViolationBucket`.
    pub violations: BTreeMap<String, ViolationBucket>,
}

impl CheckReport {
    /// Creates an empty report for `dir`.
    #[must_use]
    pub fn new(dir: String) -> Self {
        Self {
            dir,
            passed: true,
            rows_checked: 0,
            accounts_checked: 0,
            total_violations: 0,
            violations: BTreeMap::new(),
        }
    }

    /// Records one violation under `invariant_id`, incrementing `total_count` and retaining
    /// up to `max_examples` concrete examples.
    pub fn record(
        &mut self,
        invariant_id: &str,
        description: &str,
        example: ViolationExample,
        max_examples: usize,
    ) {
        self.passed = false;
        self.total_violations = self.total_violations.saturating_add(1);
        let bucket = self
            .violations
            .entry(invariant_id.to_string())
            .or_insert_with(|| ViolationBucket {
                invariant_id: invariant_id.to_string(),
                description: description.to_string(),
                total_count: 0,
                examples: Vec::with_capacity(max_examples.min(16)),
            });
        bucket.total_count = bucket.total_count.saturating_add(1);
        if bucket.examples.len() < max_examples {
            bucket.examples.push(example);
        }
    }

    /// Returns a concise human-readable report suitable for CLI stdout/stderr.
    #[must_use]
    pub fn format_text(&self) -> String {
        if self.passed {
            return format!(
                "CHECK PASSED dir={} rows={} accounts={} violations=0",
                self.dir, self.rows_checked, self.accounts_checked
            );
        }

        let mut out = String::new();
        let _ = writeln!(
            &mut out,
            "CHECK FAILED dir={} rows={} accounts={} total_violations={} invariants_violated={}",
            self.dir,
            self.rows_checked,
            self.accounts_checked,
            self.total_violations,
            self.violations.len()
        );
        for bucket in self.violations.values() {
            let _ = writeln!(
                &mut out,
                "\n[{}] {} (count={})",
                bucket.invariant_id, bucket.description, bucket.total_count
            );
            for (idx, ex) in bucket.examples.iter().enumerate() {
                let row_part = ex
                    .row_index
                    .map_or_else(|| "-".to_string(), |r| r.to_string());
                let entity_part = ex.entity_id.as_deref().unwrap_or("-");
                let _ = writeln!(
                    &mut out,
                    "  {}. row={} entity={} {}",
                    idx + 1,
                    row_part,
                    entity_part,
                    ex.detail
                );
            }
        }
        out
    }
}
