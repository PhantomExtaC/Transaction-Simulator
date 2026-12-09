//! Researcher-facing ground-truth exporter (`D05`).
//!
//! Strictly isolated from `export::model_ready`. Emits normal-only rows
//! (`is_laundering = false`, null scenario/typology/role) until Phase 10.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::Arc;

use arrow_array::{BooleanArray, RecordBatch, StringArray, UInt64Array};
use arrow_schema::{DataType, Field, Schema};
use parquet::arrow::ArrowWriter;
use parquet::basic::Compression;
use parquet::file::properties::WriterProperties;
use styx_core::ids::TransactionId;

use crate::error::GeneratorError;

const PARQUET_BATCH_ROWS: usize = 65_536;

/// Ground-truth label row for `truth.parquet` / `truth.csv`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TruthExportRow {
    /// Foreign key matching `transactions.parquet.transaction_id`.
    pub transaction_id: TransactionId,
    /// `false` for normal background transactions; `true` for injected laundering (Phase 10+).
    pub is_laundering: bool,
    /// Optional scenario identifier (`None` for normal transactions).
    pub scenario_id: Option<String>,
    /// Optional typology name (`None` for normal transactions).
    pub typology: Option<String>,
    /// Optional role within the scenario (`None` for normal transactions).
    pub role: Option<String>,
}

impl TruthExportRow {
    /// Constructs a normal-population ground-truth row.
    #[must_use]
    pub const fn normal(transaction_id: TransactionId) -> Self {
        Self {
            transaction_id,
            is_laundering: false,
            scenario_id: None,
            typology: None,
            role: None,
        }
    }
}

/// Streaming writer for researcher-facing `truth.parquet` (and optional `truth.csv`).
pub struct TruthWriter {
    schema: Arc<Schema>,
    parquet_writer: ArrowWriter<File>,
    csv_writer: Option<BufWriter<File>>,
    row_count: u64,
}

impl TruthWriter {
    /// Creates a new compressed `truth.parquet` writer (and optional `truth.csv`).
    pub fn try_new(parquet_path: &Path, csv_path: Option<&Path>) -> Result<Self, GeneratorError> {
        let schema = Arc::new(Schema::new(vec![
            Field::new("transaction_id", DataType::UInt64, false),
            Field::new("is_laundering", DataType::Boolean, false),
            Field::new("scenario_id", DataType::Utf8, true),
            Field::new("typology", DataType::Utf8, true),
            Field::new("role", DataType::Utf8, true),
        ]));

        let file = File::create(parquet_path)?;
        let props = WriterProperties::builder()
            .set_compression(Compression::ZSTD(Default::default()))
            .build();
        let parquet_writer =
            ArrowWriter::try_new(file, Arc::clone(&schema), Some(props)).map_err(|e| {
                GeneratorError::InvalidModelData(format!(
                    "failed to initialize truth parquet writer: {e}"
                ))
            })?;

        let csv_writer = match csv_path {
            Some(path) => {
                let mut w = BufWriter::new(File::create(path)?);
                writeln!(w, "transaction_id,is_laundering,scenario_id,typology,role")?;
                Some(w)
            }
            None => None,
        };

        Ok(Self {
            schema,
            parquet_writer,
            csv_writer,
            row_count: 0,
        })
    }

    /// Writes a slice of [`TruthExportRow`]s in bounded Arrow `RecordBatch` chunks.
    pub fn write_rows(&mut self, rows: &[TruthExportRow]) -> Result<(), GeneratorError> {
        for chunk in rows.chunks(PARQUET_BATCH_ROWS) {
            if chunk.is_empty() {
                continue;
            }
            let tx_id = UInt64Array::from_iter_values(chunk.iter().map(|r| r.transaction_id.get()));
            let is_laund = BooleanArray::from_iter(chunk.iter().map(|r| Some(r.is_laundering)));
            let scenario = StringArray::from_iter(chunk.iter().map(|r| r.scenario_id.as_deref()));
            let typology = StringArray::from_iter(chunk.iter().map(|r| r.typology.as_deref()));
            let role = StringArray::from_iter(chunk.iter().map(|r| r.role.as_deref()));

            let batch = RecordBatch::try_new(
                Arc::clone(&self.schema),
                vec![
                    Arc::new(tx_id),
                    Arc::new(is_laund),
                    Arc::new(scenario),
                    Arc::new(typology),
                    Arc::new(role),
                ],
            )
            .map_err(|e| {
                GeneratorError::InvalidModelData(format!(
                    "failed to construct truth RecordBatch: {e}"
                ))
            })?;

            self.parquet_writer.write(&batch).map_err(|e| {
                GeneratorError::InvalidModelData(format!(
                    "failed to write truth parquet batch: {e}"
                ))
            })?;

            if let Some(csv) = self.csv_writer.as_mut() {
                for r in chunk {
                    writeln!(
                        csv,
                        "{},{},{},{},{}",
                        r.transaction_id.get(),
                        r.is_laundering,
                        r.scenario_id.as_deref().unwrap_or(""),
                        r.typology.as_deref().unwrap_or(""),
                        r.role.as_deref().unwrap_or(""),
                    )?;
                }
            }

            self.row_count = self.row_count.saturating_add(chunk.len() as u64);
        }
        Ok(())
    }

    /// Flushes and closes the Parquet (and optional CSV) writers, returning total rows written.
    pub fn finish(mut self) -> Result<u64, GeneratorError> {
        self.parquet_writer.close().map_err(|e| {
            GeneratorError::InvalidModelData(format!("failed to close truth parquet: {e}"))
        })?;
        if let Some(mut csv) = self.csv_writer.take() {
            csv.flush()?;
        }
        Ok(self.row_count)
    }
}
