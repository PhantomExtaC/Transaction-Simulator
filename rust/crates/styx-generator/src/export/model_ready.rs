//! Model-ready dataset exporter (`D05`).
//!
//! Exports `transactions.parquet` and `edges.parquet` (plus optional CSVs).
//! By module boundary, this file never imports ground-truth, label, or typology types.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::Arc;

use arrow_array::{Int64Array, RecordBatch, StringArray, UInt32Array, UInt64Array};
use arrow_schema::{DataType, Field, Schema};
use parquet::arrow::ArrowWriter;
use parquet::basic::Compression;
use parquet::file::properties::WriterProperties;
use styx_core::transaction::Transaction;

use crate::error::GeneratorError;
use crate::graph::GraphEdge;

const PARQUET_BATCH_ROWS: usize = 65_536;

/// Streaming writer for model-ready `transactions.parquet` (and optional `transactions.csv`).
pub struct ModelReadyTransactionWriter {
    schema: Arc<Schema>,
    parquet_writer: ArrowWriter<File>,
    csv_writer: Option<BufWriter<File>>,
    row_count: u64,
}

impl ModelReadyTransactionWriter {
    /// Creates a new compressed `transactions.parquet` writer (and optional `transactions.csv`).
    pub fn try_new(parquet_path: &Path, csv_path: Option<&Path>) -> Result<Self, GeneratorError> {
        let schema = Arc::new(Schema::new(vec![
            Field::new("transaction_id", DataType::UInt64, false),
            Field::new("timestamp_epoch", DataType::Int64, false),
            Field::new("from_bank", DataType::UInt32, false),
            Field::new("from_account", DataType::UInt64, false),
            Field::new("to_bank", DataType::UInt32, false),
            Field::new("to_account", DataType::UInt64, false),
            Field::new("amount_received_minor", DataType::Int64, false),
            Field::new("currency_received", DataType::Utf8, false),
            Field::new("amount_sent_minor", DataType::Int64, false),
            Field::new("currency_sent", DataType::Utf8, false),
            Field::new("payment_format", DataType::Utf8, false),
        ]));

        let file = File::create(parquet_path)?;
        let props = WriterProperties::builder()
            .set_compression(Compression::ZSTD(Default::default()))
            .build();
        let parquet_writer =
            ArrowWriter::try_new(file, Arc::clone(&schema), Some(props)).map_err(|e| {
                GeneratorError::InvalidModelData(format!(
                    "failed to initialize transactions parquet writer: {e}"
                ))
            })?;

        let csv_writer = match csv_path {
            Some(path) => {
                let mut w = BufWriter::new(File::create(path)?);
                writeln!(
                    w,
                    "transaction_id,timestamp_epoch,from_bank,from_account,to_bank,to_account,amount_received_minor,currency_received,amount_sent_minor,currency_sent,payment_format"
                )?;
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

    /// Writes a slice of [`Transaction`]s in bounded Arrow `RecordBatch` chunks.
    pub fn write_transactions(&mut self, txs: &[Transaction]) -> Result<(), GeneratorError> {
        for chunk in txs.chunks(PARQUET_BATCH_ROWS) {
            if chunk.is_empty() {
                continue;
            }
            let tx_id = UInt64Array::from_iter_values(chunk.iter().map(|t| t.transaction_id.get()));
            let ts = Int64Array::from_iter_values(chunk.iter().map(|t| t.timestamp.epoch_secs));
            let from_bank =
                UInt32Array::from_iter_values(chunk.iter().map(|t| t.source_bank.get()));
            let from_acc =
                UInt64Array::from_iter_values(chunk.iter().map(|t| t.source_account.get()));
            let to_bank =
                UInt32Array::from_iter_values(chunk.iter().map(|t| t.destination_bank.get()));
            let to_acc =
                UInt64Array::from_iter_values(chunk.iter().map(|t| t.destination_account.get()));
            let amt_recv =
                Int64Array::from_iter_values(chunk.iter().map(|t| t.amount_received.minor_units));
            let curr_recv = StringArray::from_iter_values(
                chunk.iter().map(|t| t.amount_received.currency.as_str()),
            );
            let amt_sent =
                Int64Array::from_iter_values(chunk.iter().map(|t| t.amount_sent.minor_units));
            let curr_sent = StringArray::from_iter_values(
                chunk.iter().map(|t| t.amount_sent.currency.as_str()),
            );
            let fmt =
                StringArray::from_iter_values(chunk.iter().map(|t| t.payment_format.as_str()));

            let batch = RecordBatch::try_new(
                Arc::clone(&self.schema),
                vec![
                    Arc::new(tx_id),
                    Arc::new(ts),
                    Arc::new(from_bank),
                    Arc::new(from_acc),
                    Arc::new(to_bank),
                    Arc::new(to_acc),
                    Arc::new(amt_recv),
                    Arc::new(curr_recv),
                    Arc::new(amt_sent),
                    Arc::new(curr_sent),
                    Arc::new(fmt),
                ],
            )
            .map_err(|e| {
                GeneratorError::InvalidModelData(format!(
                    "failed to construct transactions RecordBatch: {e}"
                ))
            })?;

            self.parquet_writer.write(&batch).map_err(|e| {
                GeneratorError::InvalidModelData(format!(
                    "failed to write transactions parquet batch: {e}"
                ))
            })?;

            if let Some(csv) = self.csv_writer.as_mut() {
                for t in chunk {
                    writeln!(
                        csv,
                        "{},{},{},{},{},{},{},{},{},{},{}",
                        t.transaction_id.get(),
                        t.timestamp.epoch_secs,
                        t.source_bank.get(),
                        t.source_account.get(),
                        t.destination_bank.get(),
                        t.destination_account.get(),
                        t.amount_received.minor_units,
                        t.amount_received.currency.as_str(),
                        t.amount_sent.minor_units,
                        t.amount_sent.currency.as_str(),
                        t.payment_format.as_str(),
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
            GeneratorError::InvalidModelData(format!("failed to close transactions parquet: {e}"))
        })?;
        if let Some(mut csv) = self.csv_writer.take() {
            csv.flush()?;
        }
        Ok(self.row_count)
    }
}

/// Exports directed multigraph [`GraphEdge`]s to compressed `edges.parquet` (and optional `edges.csv`).
pub fn export_edges(
    edges: &[GraphEdge],
    parquet_path: &Path,
    csv_path: Option<&Path>,
) -> Result<u64, GeneratorError> {
    let schema = Arc::new(Schema::new(vec![
        Field::new("from_account", DataType::UInt64, false),
        Field::new("to_account", DataType::UInt64, false),
        Field::new("transaction_id", DataType::UInt64, false),
        Field::new("timestamp_epoch", DataType::Int64, false),
    ]));

    let file = File::create(parquet_path)?;
    let props = WriterProperties::builder()
        .set_compression(Compression::ZSTD(Default::default()))
        .build();
    let mut writer = ArrowWriter::try_new(file, Arc::clone(&schema), Some(props)).map_err(|e| {
        GeneratorError::InvalidModelData(format!("failed to create edges parquet writer: {e}"))
    })?;

    let mut csv_writer = match csv_path {
        Some(path) => {
            let mut w = BufWriter::new(File::create(path)?);
            writeln!(w, "from_account,to_account,transaction_id,timestamp_epoch")?;
            Some(w)
        }
        None => None,
    };

    for chunk in edges.chunks(PARQUET_BATCH_ROWS) {
        if chunk.is_empty() {
            continue;
        }
        let from_col = UInt64Array::from_iter_values(chunk.iter().map(|e| e.from_account.get()));
        let to_col = UInt64Array::from_iter_values(chunk.iter().map(|e| e.to_account.get()));
        let tx_col = UInt64Array::from_iter_values(chunk.iter().map(|e| e.transaction_id.get()));
        let ts_col = Int64Array::from_iter_values(chunk.iter().map(|e| e.timestamp_epoch));

        let batch = RecordBatch::try_new(
            Arc::clone(&schema),
            vec![
                Arc::new(from_col),
                Arc::new(to_col),
                Arc::new(tx_col),
                Arc::new(ts_col),
            ],
        )
        .map_err(|e| {
            GeneratorError::InvalidModelData(format!("failed to build edges RecordBatch: {e}"))
        })?;

        writer.write(&batch).map_err(|e| {
            GeneratorError::InvalidModelData(format!("failed to write edges parquet batch: {e}"))
        })?;

        if let Some(csv) = csv_writer.as_mut() {
            for e in chunk {
                writeln!(
                    csv,
                    "{},{},{},{}",
                    e.from_account.get(),
                    e.to_account.get(),
                    e.transaction_id.get(),
                    e.timestamp_epoch,
                )?;
            }
        }
    }

    writer.close().map_err(|e| {
        GeneratorError::InvalidModelData(format!("failed to close edges parquet: {e}"))
    })?;
    if let Some(mut csv) = csv_writer {
        csv.flush()?;
    }
    Ok(edges.len() as u64)
}
