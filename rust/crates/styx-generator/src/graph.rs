//! Derived, strictly read-only directed multigraph view over simulated transactions (`spec 3.7`).
//!
//! Uses a custom incremental CSR-style multigraph (`TransactionGraph`) storing flat
//! append-only [`GraphEdge`]s and compact `u32` edge-index adjacency lists:
//! - $O(1)$ amortized streaming updates via [`TransactionGraph::push_transaction`] / [`TransactionGraph::push_batch`].
//! - $O(1)$ degree queries and deterministic edge/neighbor iteration.
//! - Zero external graph crate overhead and zero mutation of generator or registry state.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::path::Path;
use std::sync::Arc;

use arrow_array::{Int64Array, RecordBatch, UInt64Array};
use arrow_schema::{DataType, Field, Schema};
use parquet::arrow::ArrowWriter;
use parquet::file::properties::WriterProperties;
use serde::{Deserialize, Serialize};
use styx_core::ids::{AccountId, TransactionId};
use styx_core::transaction::Transaction;

use crate::engine::TransactionBatch;
use crate::error::GeneratorError;

/// Row-group / Arrow batch size used when exporting the edge list to Parquet.
const PARQUET_EXPORT_BATCH_ROWS: usize = 65_536;

/// Compact directed multigraph edge referencing a single simulated transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphEdge {
    /// Originating synthetic account.
    pub from_account: AccountId,
    /// Destination synthetic account.
    pub to_account: AccountId,
    /// Monotone transaction identifier.
    pub transaction_id: TransactionId,
    /// Event timestamp in UTC epoch seconds.
    pub timestamp_epoch: i64,
}

/// Aggregate graph statistics derived from [`TransactionGraphView`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphStats {
    /// Number of distinct accounts observed in the graph.
    pub node_count: usize,
    /// Total number of directed transaction edges (including parallel edges & self-loops).
    pub edge_count: usize,
    /// Number of self-loop edges (`from_account == to_account`).
    pub self_loop_count: usize,
    /// Number of unique directed `(from_account, to_account)` pairs.
    pub unique_directed_pair_count: usize,
    /// Fraction of edges that repeat an already-seen directed pair (`(E - U) / E`).
    pub repeated_edge_rate: f64,
    /// Maximum outgoing degree across all nodes.
    pub max_out_degree: usize,
    /// Maximum incoming degree across all nodes.
    pub max_in_degree: usize,
    /// Mean outgoing degree (`edge_count / node_count`, or `0.0` when empty).
    pub mean_out_degree: f64,
}

/// Incremental directed multigraph builder fed by streaming transactions or batches.
///
/// Holds no reference to [`crate::engine::NormalTransactionGenerator`] or
/// [`crate::registry::AccountRegistry`], guaranteeing generator state cannot be mutated.
#[derive(Debug, Clone, Default)]
pub struct TransactionGraph {
    nodes: Vec<AccountId>,
    node_index: HashMap<u64, u32>,
    edges: Vec<GraphEdge>,
    out_edges: Vec<Vec<u32>>,
    in_edges: Vec<Vec<u32>>,
}

impl TransactionGraph {
    /// Creates an empty [`TransactionGraph`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an empty [`TransactionGraph`] with pre-allocated node and edge capacities.
    #[must_use]
    pub fn with_capacity(nodes: usize, edges: usize) -> Self {
        Self {
            nodes: Vec::with_capacity(nodes),
            node_index: HashMap::with_capacity(nodes),
            edges: Vec::with_capacity(edges),
            out_edges: Vec::with_capacity(nodes),
            in_edges: Vec::with_capacity(nodes),
        }
    }

    /// Incrementally appends a single simulated transaction as a directed multigraph edge.
    pub fn push_transaction(&mut self, tx: &Transaction) {
        let src_slot = self.ensure_node(tx.source_account);
        let dst_slot = self.ensure_node(tx.destination_account);

        let edge_idx = u32::try_from(self.edges.len()).unwrap_or(u32::MAX);
        self.edges.push(GraphEdge {
            from_account: tx.source_account,
            to_account: tx.destination_account,
            transaction_id: tx.transaction_id,
            timestamp_epoch: tx.timestamp.epoch_secs,
        });
        self.out_edges[src_slot as usize].push(edge_idx);
        self.in_edges[dst_slot as usize].push(edge_idx);
    }

    /// Incrementally appends all transactions from a [`TransactionBatch`].
    pub fn push_batch(&mut self, batch: &TransactionBatch) {
        self.edges.reserve(batch.transactions.len());
        for tx in &batch.transactions {
            self.push_transaction(tx);
        }
    }

    /// Returns a zero-copy, strictly read-only [`TransactionGraphView`].
    #[must_use]
    pub const fn view(&self) -> TransactionGraphView<'_> {
        TransactionGraphView { graph: self }
    }

    fn ensure_node(&mut self, account: AccountId) -> u32 {
        if let Some(&slot) = self.node_index.get(&account.get()) {
            return slot;
        }
        let slot = u32::try_from(self.nodes.len()).unwrap_or(u32::MAX);
        self.nodes.push(account);
        self.node_index.insert(account.get(), slot);
        self.out_edges.push(Vec::new());
        self.in_edges.push(Vec::new());
        slot
    }
}

/// Strictly read-only directed multigraph view (`spec 3.7`).
#[derive(Debug, Clone, Copy)]
pub struct TransactionGraphView<'a> {
    graph: &'a TransactionGraph,
}

impl<'a> TransactionGraphView<'a> {
    /// Total number of distinct accounts in the graph.
    #[must_use]
    pub fn node_count(&self) -> usize {
        self.graph.nodes.len()
    }

    /// Total number of directed transaction edges in the graph.
    #[must_use]
    pub fn edge_count(&self) -> usize {
        self.graph.edges.len()
    }

    /// Returns `true` if `account` appears in at least one transaction edge.
    #[must_use]
    pub fn contains_node(&self, account: AccountId) -> bool {
        self.graph.node_index.contains_key(&account.get())
    }

    /// Returns all edges in canonical stream order.
    #[must_use]
    pub fn edges(&self) -> &'a [GraphEdge] {
        &self.graph.edges
    }

    /// O(1) outgoing degree for `account` (`0` if absent).
    #[must_use]
    pub fn out_degree(&self, account: AccountId) -> usize {
        self.graph
            .node_index
            .get(&account.get())
            .map_or(0, |&slot| self.graph.out_edges[slot as usize].len())
    }

    /// O(1) incoming degree for `account` (`0` if absent).
    #[must_use]
    pub fn in_degree(&self, account: AccountId) -> usize {
        self.graph
            .node_index
            .get(&account.get())
            .map_or(0, |&slot| self.graph.in_edges[slot as usize].len())
    }

    /// Iterates over all outgoing [`GraphEdge`]s for `account` in canonical stream order.
    pub fn out_edges(&self, account: AccountId) -> impl Iterator<Item = &'a GraphEdge> {
        let indices: &'a [u32] = self
            .graph
            .node_index
            .get(&account.get())
            .map_or(&[], |&slot| self.graph.out_edges[slot as usize].as_slice());
        let edges = self.graph.edges.as_slice();
        indices.iter().map(move |&idx| &edges[idx as usize])
    }

    /// Iterates over all incoming [`GraphEdge`]s for `account` in canonical stream order.
    pub fn in_edges(&self, account: AccountId) -> impl Iterator<Item = &'a GraphEdge> {
        let indices: &'a [u32] = self
            .graph
            .node_index
            .get(&account.get())
            .map_or(&[], |&slot| self.graph.in_edges[slot as usize].as_slice());
        let edges = self.graph.edges.as_slice();
        indices.iter().map(move |&idx| &edges[idx as usize])
    }

    /// Returns distinct outgoing neighbors of `account` in deterministic ascending [`AccountId`] order.
    #[must_use]
    pub fn out_neighbors(&self, account: AccountId) -> Vec<AccountId> {
        let set: BTreeSet<AccountId> = self.out_edges(account).map(|e| e.to_account).collect();
        set.into_iter().collect()
    }

    /// Returns distinct incoming neighbors of `account` in deterministic ascending [`AccountId`] order.
    #[must_use]
    pub fn in_neighbors(&self, account: AccountId) -> Vec<AccountId> {
        let set: BTreeSet<AccountId> = self.in_edges(account).map(|e| e.from_account).collect();
        set.into_iter().collect()
    }

    /// Computes aggregate directed multigraph statistics directly from the view.
    #[must_use]
    pub fn stats(&self) -> GraphStats {
        let node_count = self.node_count();
        let edge_count = self.edge_count();

        let mut self_loop_count = 0_usize;
        let mut unique_pairs: HashSet<(u64, u64)> = HashSet::with_capacity(edge_count.min(1 << 20));
        for e in &self.graph.edges {
            if e.from_account == e.to_account {
                self_loop_count += 1;
            }
            unique_pairs.insert((e.from_account.get(), e.to_account.get()));
        }

        let unique_directed_pair_count = unique_pairs.len();
        let repeated_edge_rate = if edge_count == 0 {
            0.0
        } else {
            ((edge_count - unique_directed_pair_count) as f64) / (edge_count as f64)
        };

        let max_out_degree = self.graph.out_edges.iter().map(Vec::len).max().unwrap_or(0);
        let max_in_degree = self.graph.in_edges.iter().map(Vec::len).max().unwrap_or(0);
        let mean_out_degree = if node_count == 0 {
            0.0
        } else {
            (edge_count as f64) / (node_count as f64)
        };

        GraphStats {
            node_count,
            edge_count,
            self_loop_count,
            unique_directed_pair_count,
            repeated_edge_rate,
            max_out_degree,
            max_in_degree,
            mean_out_degree,
        }
    }

    /// Exports the directed multigraph edge list to Parquet in canonical edge order.
    ///
    /// Schema: `(from_account: UInt64, to_account: UInt64, transaction_id: UInt64, timestamp_epoch: Int64)`.
    pub fn export_edge_list_parquet(&self, path: &Path) -> Result<(), GeneratorError> {
        let schema = Arc::new(Schema::new(vec![
            Field::new("from_account", DataType::UInt64, false),
            Field::new("to_account", DataType::UInt64, false),
            Field::new("transaction_id", DataType::UInt64, false),
            Field::new("timestamp_epoch", DataType::Int64, false),
        ]));

        let file = File::create(path)?;
        let props = WriterProperties::builder().build();
        let mut writer =
            ArrowWriter::try_new(file, Arc::clone(&schema), Some(props)).map_err(|e| {
                GeneratorError::InvalidModelData(format!("failed to create parquet writer: {e}"))
            })?;

        for chunk in self.graph.edges.chunks(PARQUET_EXPORT_BATCH_ROWS) {
            let from_col =
                UInt64Array::from_iter_values(chunk.iter().map(|e| e.from_account.get()));
            let to_col = UInt64Array::from_iter_values(chunk.iter().map(|e| e.to_account.get()));
            let tx_col =
                UInt64Array::from_iter_values(chunk.iter().map(|e| e.transaction_id.get()));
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
                GeneratorError::InvalidModelData(format!("failed to build edge RecordBatch: {e}"))
            })?;

            writer.write(&batch).map_err(|e| {
                GeneratorError::InvalidModelData(format!("failed to write edge batch: {e}"))
            })?;
        }

        writer.close().map_err(|e| {
            GeneratorError::InvalidModelData(format!("failed to finalize edge parquet: {e}"))
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::PathBuf;

    use arrow_array::cast::AsArray;
    use arrow_array::types::{Int64Type, UInt64Type};
    use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
    use styx_data::config::AdapterConfig;
    use styx_data::engine::convert_csv;
    use styx_data::profile::config::ProfileConfig;
    use styx_data::profile::engine::run_full_profiler;
    use tempfile::TempDir;

    use crate::engine::{GeneratorConfig, GeneratorSeeds, NormalTransactionGenerator};
    use crate::loader::ProfileBundle;

    fn repo_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
    }

    fn write_fixture_csv(path: &Path) -> std::io::Result<()> {
        let mut body = String::from(
            "Timestamp,From Bank,Account,To Bank,Account,Amount Received,Receiving Currency,Amount Paid,Payment Currency,Payment Format,Is Laundering\n",
        );
        for i in 0..60_u64 {
            let hour = (i % 12) * 2;
            let src_acc = format!("A{}", (i % 15) + 1);
            let dst_acc = format!("A{}", ((i + 3) % 15) + 1);
            body.push_str(&format!(
                "2022/09/01 {hour:02}:15,B1,{src_acc},B2,{dst_acc},125.50,US Dollar,125.50,US Dollar,ACH,0\n"
            ));
        }
        for i in 0..20_u64 {
            let acc = format!("A{}", (i % 10) + 1);
            body.push_str(&format!(
                "2022/09/01 18:45,B1,{acc},B1,{acc},250.37,US Dollar,250.37,US Dollar,Reinvestment,0\n"
            ));
        }
        fs::write(path, &body)
    }

    /// Computes reference [`GraphStats`] directly from a flat transaction table.
    fn stats_from_table(txs: &[Transaction]) -> (GraphStats, BTreeMap<AccountId, (usize, usize)>) {
        let mut degrees: BTreeMap<AccountId, (usize, usize)> = BTreeMap::new();
        let mut self_loops = 0_usize;
        let mut unique_pairs: HashSet<(u64, u64)> = HashSet::new();

        for tx in txs {
            degrees.entry(tx.source_account).or_insert((0, 0)).0 += 1;
            degrees.entry(tx.destination_account).or_insert((0, 0)).1 += 1;
            if tx.source_account == tx.destination_account {
                self_loops += 1;
            }
            unique_pairs.insert((tx.source_account.get(), tx.destination_account.get()));
        }

        let node_count = degrees.len();
        let edge_count = txs.len();
        let unique_directed_pair_count = unique_pairs.len();
        let repeated_edge_rate = if edge_count == 0 {
            0.0
        } else {
            ((edge_count - unique_directed_pair_count) as f64) / (edge_count as f64)
        };
        let max_out_degree = degrees.values().map(|&(o, _)| o).max().unwrap_or(0);
        let max_in_degree = degrees.values().map(|&(_, i)| i).max().unwrap_or(0);
        let mean_out_degree = if node_count == 0 {
            0.0
        } else {
            (edge_count as f64) / (node_count as f64)
        };

        (
            GraphStats {
                node_count,
                edge_count,
                self_loop_count: self_loops,
                unique_directed_pair_count,
                repeated_edge_rate,
                max_out_degree,
                max_in_degree,
                mean_out_degree,
            },
            degrees,
        )
    }

    #[test]
    fn graph_view_stats_match_transaction_table_and_parquet_round_trips() {
        let root = repo_root();
        let adapter_cfg =
            AdapterConfig::from_path(&root.join("configs/adapters/ibm_aml_hi_small.toml")).unwrap();
        let profile_cfg = ProfileConfig::from_path(&root.join("configs/profile.toml")).unwrap();

        let tmp = TempDir::new().unwrap();
        let raw_csv = tmp.path().join("graph_fixture.csv");
        let processed_dir = tmp.path().join("processed");
        let profile_dir = tmp.path().join("profile");

        write_fixture_csv(&raw_csv).unwrap();
        convert_csv(&raw_csv, &adapter_cfg, &processed_dir, 64).unwrap();
        run_full_profiler(
            &processed_dir,
            None,
            &adapter_cfg,
            &profile_cfg,
            &profile_dir,
        )
        .unwrap();

        let bundle = ProfileBundle::load_from_dir(&profile_dir).unwrap();
        let currencies = adapter_cfg.currency_table().unwrap();
        let formats = adapter_cfg.payment_format_table().unwrap();

        let seeds = GeneratorSeeds {
            population_seed: 0x5759_5806,
            behaviour_seed: 0x5759_5807,
        };
        let cfg = GeneratorConfig {
            target_tx_count: 5_000,
            batch_size: 1_000,
            num_threads: 2,
            ..GeneratorConfig::default()
        };

        let generator =
            NormalTransactionGenerator::new(&bundle, currencies, formats, seeds, cfg).unwrap();
        let mut graph_batched = TransactionGraph::with_capacity(256, 5_000);
        let mut graph_single = TransactionGraph::new();
        let mut all_txs = Vec::with_capacity(5_000);

        for batch_res in generator {
            let batch = batch_res.unwrap();
            graph_batched.push_batch(&batch);
            for tx in &batch.transactions {
                graph_single.push_transaction(tx);
            }
            all_txs.extend(batch.transactions);
        }

        let view = graph_batched.view();
        let view_stats = view.stats();
        let single_stats = graph_single.view().stats();
        let (table_stats, table_degrees) = stats_from_table(&all_txs);

        // Acceptance: GraphView stats equal stats computed directly from the transaction table
        assert_eq!(view_stats, table_stats);
        assert_eq!(view_stats, single_stats);

        // Verify per-account degrees and neighbor queries
        for (acc, (exp_out, exp_in)) in &table_degrees {
            assert!(view.contains_node(*acc));
            assert_eq!(view.out_degree(*acc), *exp_out);
            assert_eq!(view.in_degree(*acc), *exp_in);
            assert_eq!(view.out_edges(*acc).count(), *exp_out);
            assert_eq!(view.in_edges(*acc).count(), *exp_in);
            let out_nbrs = view.out_neighbors(*acc);
            assert!(out_nbrs.windows(2).all(|w| w[0] < w[1]));
        }

        // Verify Parquet edge list export round-trip
        let parquet_path = tmp.path().join("edges.parquet");
        view.export_edge_list_parquet(&parquet_path).unwrap();

        let file = File::open(&parquet_path).unwrap();
        let reader = ParquetRecordBatchReaderBuilder::try_new(file)
            .unwrap()
            .build()
            .unwrap();

        let mut read_edges = Vec::with_capacity(5_000);
        for batch_res in reader {
            let rb = batch_res.unwrap();
            let from_col = rb.column(0).as_primitive::<UInt64Type>();
            let to_col = rb.column(1).as_primitive::<UInt64Type>();
            let tx_col = rb.column(2).as_primitive::<UInt64Type>();
            let ts_col = rb.column(3).as_primitive::<Int64Type>();
            for i in 0..rb.num_rows() {
                read_edges.push(GraphEdge {
                    from_account: AccountId::new(from_col.value(i)).unwrap(),
                    to_account: AccountId::new(to_col.value(i)).unwrap(),
                    transaction_id: TransactionId::new(tx_col.value(i)).unwrap(),
                    timestamp_epoch: ts_col.value(i),
                });
            }
        }
        assert_eq!(read_edges, view.edges());
    }
}
