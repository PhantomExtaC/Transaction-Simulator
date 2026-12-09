//! `simulation_manifest.json` schema, streaming SHA-256 hashing, and `styx verify` checks.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use parquet::file::reader::{FileReader, SerializedFileReader};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

/// Canonical manifest filename written into every simulation export directory.
pub const MANIFEST_FILENAME: &str = "simulation_manifest.json";

/// Per-domain seeds recorded in [`SimulationManifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestSeeds {
    /// Master seed for `RngDomain::IdMint` and `AccountRegistry`.
    pub population: u64,
    /// Master seed for `RngDomain::Behaviour` and `RngDomain::Ordering`.
    pub behaviour: u64,
    /// Optional master seed for `RngDomain::Scenario` (`None` until Phase 10).
    pub scenario: Option<u64>,
}

/// Row and entity counts recorded in [`SimulationManifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestRowCounts {
    /// Rows in `transactions.parquet`.
    pub transactions: u64,
    /// Rows in `truth.parquet`.
    pub truth: u64,
    /// Rows in `edges.parquet`.
    pub edges: u64,
    /// Total synthetic accounts in `AccountRegistry`.
    pub accounts: u64,
    /// Total synthetic banks in `AccountRegistry`.
    pub banks: u64,
}

/// Integrity digest for a single exported artifact file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDigest {
    /// Lowercase hex SHA-256 digest of the file bytes.
    pub sha256: String,
    /// Exact byte length of the file.
    pub size_bytes: u64,
}

/// Complete provenance and integrity manifest written as `simulation_manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimulationManifest {
    /// Manifest schema version (semver).
    pub schema_version: String,
    /// Deterministic simulation identifier derived from seeds, config, and profile hashes.
    pub simulation_id: String,
    /// `styx-core` generator semver.
    pub generator_version: String,
    /// Git commit hash embedded at build time.
    pub git_commit: String,
    /// Composite SHA-256 over all sorted `(filename, file_sha256)` entries.
    pub dataset_sha256: String,
    /// Canonical SHA-256 of the adapter configuration.
    pub adapter_hash: String,
    /// SHA-256 of the input `profile.json`.
    pub profile_hash: String,
    /// Canonical SHA-256 of the `GeneratorConfig`.
    pub config_hash: String,
    /// Per-domain master seeds.
    pub seeds: ManifestSeeds,
    /// Knowledge-base version (`"none"` until Phase 9).
    pub kb_version: String,
    /// Row and entity counts.
    pub row_counts: ManifestRowCounts,
    /// Map of relative filename -> integrity digest (sorted deterministically).
    pub files: BTreeMap<String, FileDigest>,
    /// UTC creation timestamp in RFC 3339 format.
    pub created_at_utc: String,
    /// Key tool/crate versions used to produce the export.
    pub tool_versions: BTreeMap<String, String>,
}

/// Summary returned when [`verify_export_dir`] succeeds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationReport {
    /// Verified simulation ID.
    pub simulation_id: String,
    /// Number of output files whose size and SHA-256 matched the manifest.
    pub verified_files: usize,
    /// Verified composite `dataset_sha256`.
    pub dataset_sha256: String,
    /// Verified transaction row count.
    pub transaction_rows: u64,
}

/// Precise failure diagnostics returned by [`verify_export_dir`].
#[derive(Debug, Error)]
pub enum VerifyError {
    /// Manifest file is missing or unreadable.
    #[error("failed to read manifest '{path}': {source}")]
    ManifestIo {
        /// Manifest path.
        path: String,
        /// Underlying I/O error.
        source: std::io::Error,
    },
    /// Manifest JSON is malformed.
    #[error("failed to parse manifest '{path}': {source}")]
    ManifestParse {
        /// Manifest path.
        path: String,
        /// Underlying JSON parse error.
        source: serde_json::Error,
    },
    /// An expected artifact listed in `manifest.files` does not exist.
    #[error("missing output file listed in manifest: '{file}'")]
    MissingFile {
        /// Relative filename.
        file: String,
    },
    /// Byte length of an output file differs from the manifest.
    #[error("size mismatch for '{file}': expected {expected} bytes, got {actual} bytes")]
    SizeMismatch {
        /// Relative filename.
        file: String,
        /// Expected size from manifest.
        expected: u64,
        /// Observed size on disk.
        actual: u64,
    },
    /// Recomputed SHA-256 of an output file differs from the manifest.
    #[error("SHA-256 mismatch for '{file}': expected {expected}, got {actual}")]
    Sha256Mismatch {
        /// Relative filename.
        file: String,
        /// Expected SHA-256 from manifest.
        expected: String,
        /// Recomputed SHA-256 on disk.
        actual: String,
    },
    /// Recomputed composite `dataset_sha256` differs from `manifest.dataset_sha256`.
    #[error("dataset_sha256 mismatch: expected {expected}, got {actual}")]
    DatasetHashMismatch {
        /// Expected composite hash.
        expected: String,
        /// Recomputed composite hash.
        actual: String,
    },
    /// Parquet footer row count differs from `manifest.row_counts`.
    #[error("row count mismatch for '{file}': manifest={expected}, parquet={actual}")]
    RowCountMismatch {
        /// Relative Parquet filename.
        file: String,
        /// Expected row count from manifest.
        expected: u64,
        /// Actual row count in Parquet footer.
        actual: u64,
    },
    /// Error reading Parquet footer metadata.
    #[error("failed to read parquet metadata for '{file}': {message}")]
    ParquetMetadata {
        /// Relative Parquet filename.
        file: String,
        /// Error details.
        message: String,
    },
    /// General I/O error while reading an output file.
    #[error("I/O error reading '{file}': {source}")]
    FileIo {
        /// Relative filename.
        file: String,
        /// Underlying I/O error.
        source: std::io::Error,
    },
}

/// Computes the byte size and streaming SHA-256 digest of a file on disk.
pub fn digest_file(path: &Path) -> Result<FileDigest, std::io::Error> {
    let file = File::open(path)?;
    let size_bytes = file.metadata()?.len();
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut hasher = Sha256::new();
    let mut buf = [0_u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(FileDigest {
        sha256: bytes_to_hex(&hasher.finalize()),
        size_bytes,
    })
}

/// Computes the composite `dataset_sha256` over sorted `(filename, file_sha256)` entries.
#[must_use]
pub fn compute_dataset_sha256(files: &BTreeMap<String, FileDigest>) -> String {
    let mut hasher = Sha256::new();
    for (name, digest) in files {
        hasher.update(name.as_bytes());
        hasher.update(b":");
        hasher.update(digest.sha256.as_bytes());
        hasher.update(b"\n");
    }
    bytes_to_hex(&hasher.finalize())
}

/// Computes a deterministic hex SHA-256 over arbitrary bytes.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    bytes_to_hex(&hasher.finalize())
}

/// Recomputes all file sizes, SHA-256 digests, composite `dataset_sha256`, and Parquet
/// row counts in `dir` against `simulation_manifest.json`.
pub fn verify_export_dir(dir: &Path) -> Result<VerificationReport, VerifyError> {
    let manifest_path = dir.join(MANIFEST_FILENAME);
    let raw = fs::read_to_string(&manifest_path).map_err(|source| VerifyError::ManifestIo {
        path: manifest_path.display().to_string(),
        source,
    })?;
    let manifest: SimulationManifest =
        serde_json::from_str(&raw).map_err(|source| VerifyError::ManifestParse {
            path: manifest_path.display().to_string(),
            source,
        })?;

    let mut verified_files = BTreeMap::new();
    for (rel_name, expected) in &manifest.files {
        let full_path = dir.join(rel_name);
        if !full_path.exists() {
            return Err(VerifyError::MissingFile {
                file: rel_name.clone(),
            });
        }
        let actual = digest_file(&full_path).map_err(|source| VerifyError::FileIo {
            file: rel_name.clone(),
            source,
        })?;
        if actual.size_bytes != expected.size_bytes {
            return Err(VerifyError::SizeMismatch {
                file: rel_name.clone(),
                expected: expected.size_bytes,
                actual: actual.size_bytes,
            });
        }
        if actual.sha256 != expected.sha256 {
            return Err(VerifyError::Sha256Mismatch {
                file: rel_name.clone(),
                expected: expected.sha256.clone(),
                actual: actual.sha256,
            });
        }
        verified_files.insert(rel_name.clone(), actual);
    }

    let recomputed_dataset = compute_dataset_sha256(&verified_files);
    if recomputed_dataset != manifest.dataset_sha256 {
        return Err(VerifyError::DatasetHashMismatch {
            expected: manifest.dataset_sha256,
            actual: recomputed_dataset,
        });
    }

    // Verify Parquet footer row counts match manifest.row_counts
    for (filename, expected_rows) in [
        ("transactions.parquet", manifest.row_counts.transactions),
        ("truth.parquet", manifest.row_counts.truth),
        ("edges.parquet", manifest.row_counts.edges),
    ] {
        if manifest.files.contains_key(filename) {
            let actual_rows = parquet_row_count(&dir.join(filename), filename)?;
            if actual_rows != expected_rows {
                return Err(VerifyError::RowCountMismatch {
                    file: filename.to_string(),
                    expected: expected_rows,
                    actual: actual_rows,
                });
            }
        }
    }

    Ok(VerificationReport {
        simulation_id: manifest.simulation_id,
        verified_files: verified_files.len(),
        dataset_sha256: recomputed_dataset,
        transaction_rows: manifest.row_counts.transactions,
    })
}

fn parquet_row_count(path: &Path, rel_name: &str) -> Result<u64, VerifyError> {
    let file = File::open(path).map_err(|source| VerifyError::FileIo {
        file: rel_name.to_string(),
        source,
    })?;
    let reader = SerializedFileReader::new(file).map_err(|e| VerifyError::ParquetMetadata {
        file: rel_name.to_string(),
        message: e.to_string(),
    })?;
    let num_rows = reader.metadata().file_metadata().num_rows();
    u64::try_from(num_rows).map_err(|_| VerifyError::ParquetMetadata {
        file: rel_name.to_string(),
        message: format!("negative parquet row count {num_rows}"),
    })
}

/// Formats current UTC system time as RFC 3339 (`YYYY-MM-DDTHH:MM:SSZ`) with zero external deps.
#[must_use]
pub fn current_utc_rfc3339() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let min = (rem % 3_600) / 60;
    let sec = rem % 60;

    // Howard Hinnant's civil-from-days algorithm
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}Z")
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}
