//! Pure profile and Parquet sidecar loader (`D08`: loads only `normal/` artifacts).

use std::fs::{self, File};
use std::path::Path;

use arrow_array::{Float64Array, RecordBatch, StringArray, UInt32Array, UInt64Array};
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use styx_data::profile::model::NormalProfile;

use crate::error::GeneratorError;

/// One sparse directed bank-to-bank transition row from `normal/bank_transitions.parquet`.
#[derive(Debug, Clone, PartialEq)]
pub struct BankTransitionEdge {
    /// Originating synthetic `BankId` value.
    pub source_bank: u32,
    /// Destination synthetic `BankId` value.
    pub destination_bank: u32,
    /// Empirical transition count.
    pub count: u64,
    /// Empirical transition probability `P(destination_bank | source_bank)`.
    pub empirical_prob: f64,
}

/// One degree distribution row from `normal/degree_distributions.parquet`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DegreeHistRow {
    /// Degree kind (`"tx_out"`, `"tx_in"`, `"unique_out"`, or `"unique_in"`).
    pub kind: String,
    /// Observed degree value.
    pub degree: u64,
    /// Number of active accounts with this degree.
    pub account_count: u64,
}

/// Self-contained in-memory bundle passed to pure `fit(...)` model constructors (`D08`).
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileBundle {
    /// Normal population statistical profile (`normal/profile.json`).
    pub normal: NormalProfile,
    /// Sparse bank-to-bank transitions (`normal/bank_transitions.parquet`).
    pub bank_transitions: Vec<BankTransitionEdge>,
    /// Degree distribution histograms (`normal/degree_distributions.parquet`).
    pub degree_distributions: Vec<DegreeHistRow>,
}

impl ProfileBundle {
    /// Loads `normal/profile.json`, `normal/bank_transitions.parquet`, and
    /// `normal/degree_distributions.parquet` from `profile_dir`.
    pub fn load_from_dir(profile_dir: &Path) -> Result<Self, GeneratorError> {
        let normal_dir = profile_dir.join("normal");
        let profile_json = fs::read_to_string(normal_dir.join("profile.json"))?;
        let normal: NormalProfile = serde_json::from_str(&profile_json)?;

        let bank_transitions = read_bank_transitions(&normal_dir.join("bank_transitions.parquet"))?;
        let degree_distributions =
            read_degree_distributions(&normal_dir.join("degree_distributions.parquet"))?;

        Ok(Self {
            normal,
            bank_transitions,
            degree_distributions,
        })
    }
}

fn read_bank_transitions(path: &Path) -> Result<Vec<BankTransitionEdge>, GeneratorError> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let file = File::open(path)?;
    let reader = ParquetRecordBatchReaderBuilder::try_new(file)?.build()?;
    let mut rows = Vec::new();

    for batch_res in reader {
        let batch = batch_res?;
        let src = downcast_u32(&batch, "source_bank")?;
        let dst = downcast_u32(&batch, "destination_bank")?;
        let cnt = downcast_u64(&batch, "count")?;
        let prob = downcast_f64(&batch, "empirical_prob")?;

        for i in 0..batch.num_rows() {
            rows.push(BankTransitionEdge {
                source_bank: src.value(i),
                destination_bank: dst.value(i),
                count: cnt.value(i),
                empirical_prob: prob.value(i),
            });
        }
    }
    Ok(rows)
}

fn read_degree_distributions(path: &Path) -> Result<Vec<DegreeHistRow>, GeneratorError> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let file = File::open(path)?;
    let reader = ParquetRecordBatchReaderBuilder::try_new(file)?.build()?;
    let mut rows = Vec::new();

    for batch_res in reader {
        let batch = batch_res?;
        let kind = downcast_utf8(&batch, "kind")?;
        let deg = downcast_u64(&batch, "degree")?;
        let cnt = downcast_u64(&batch, "account_count")?;

        for i in 0..batch.num_rows() {
            rows.push(DegreeHistRow {
                kind: kind.value(i).to_string(),
                degree: deg.value(i),
                account_count: cnt.value(i),
            });
        }
    }
    Ok(rows)
}

fn downcast_u32<'a>(batch: &'a RecordBatch, name: &str) -> Result<&'a UInt32Array, GeneratorError> {
    batch
        .column_by_name(name)
        .and_then(|c| c.as_any().downcast_ref::<UInt32Array>())
        .ok_or_else(|| GeneratorError::InvalidModelData(format!("missing UInt32 column `{name}`")))
}

fn downcast_u64<'a>(batch: &'a RecordBatch, name: &str) -> Result<&'a UInt64Array, GeneratorError> {
    batch
        .column_by_name(name)
        .and_then(|c| c.as_any().downcast_ref::<UInt64Array>())
        .ok_or_else(|| GeneratorError::InvalidModelData(format!("missing UInt64 column `{name}`")))
}

fn downcast_f64<'a>(
    batch: &'a RecordBatch,
    name: &str,
) -> Result<&'a Float64Array, GeneratorError> {
    batch
        .column_by_name(name)
        .and_then(|c| c.as_any().downcast_ref::<Float64Array>())
        .ok_or_else(|| GeneratorError::InvalidModelData(format!("missing Float64 column `{name}`")))
}

fn downcast_utf8<'a>(
    batch: &'a RecordBatch,
    name: &str,
) -> Result<&'a StringArray, GeneratorError> {
    batch
        .column_by_name(name)
        .and_then(|c| c.as_any().downcast_ref::<StringArray>())
        .ok_or_else(|| GeneratorError::InvalidModelData(format!("missing Utf8 column `{name}`")))
}
