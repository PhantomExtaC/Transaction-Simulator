//! Simulation export subsystem (`D05`): separate model-ready and ground-truth files + manifest.

pub mod manifest;
pub mod model_ready;
pub mod truth;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use styx_core::build_info::BuildInfo;

use crate::engine::{GeneratorConfig, GeneratorSeeds, NormalTransactionGenerator};
use crate::error::GeneratorError;
use crate::export::manifest::{
    MANIFEST_FILENAME, ManifestRowCounts, ManifestSeeds, SimulationManifest,
    compute_dataset_sha256, current_utc_rfc3339, digest_file, sha256_hex,
};
use crate::export::model_ready::{ModelReadyTransactionWriter, export_edges};
use crate::export::truth::{TruthExportRow, TruthWriter};
use crate::graph::TransactionGraph;

/// Options controlling simulation export formatting and provenance hashes.
#[derive(Debug, Clone)]
pub struct ExportOptions {
    /// Also emit `transactions.csv`, `truth.csv`, and `edges.csv` alongside Parquet.
    pub export_csv: bool,
    /// Canonical SHA-256 of the adapter configuration.
    pub adapter_hash: String,
    /// SHA-256 of the input `profile.json`.
    pub profile_hash: String,
    /// Seeds used to initialize the generator.
    pub seeds: GeneratorSeeds,
    /// Generator configuration used for the run.
    pub config: GeneratorConfig,
}

/// Runs `generator` to completion, writes separate model-ready (`transactions.parquet`,
/// `edges.parquet`) and researcher-facing (`truth.parquet`) files into `output_dir`,
/// hashes every artifact, and writes `simulation_manifest.json`.
pub fn export_simulation(
    mut generator: NormalTransactionGenerator,
    output_dir: &Path,
    options: &ExportOptions,
) -> Result<SimulationManifest, GeneratorError> {
    fs::create_dir_all(output_dir)?;

    let tx_parquet = output_dir.join("transactions.parquet");
    let truth_parquet = output_dir.join("truth.parquet");
    let edges_parquet = output_dir.join("edges.parquet");

    let tx_csv = options
        .export_csv
        .then(|| output_dir.join("transactions.csv"));
    let truth_csv = options.export_csv.then(|| output_dir.join("truth.csv"));
    let edges_csv = options.export_csv.then(|| output_dir.join("edges.csv"));

    let mut tx_writer = ModelReadyTransactionWriter::try_new(&tx_parquet, tx_csv.as_deref())?;
    let mut truth_writer = TruthWriter::try_new(&truth_parquet, truth_csv.as_deref())?;
    let mut graph = TransactionGraph::new();

    for batch_res in &mut generator {
        let batch = batch_res?;
        // Model-ready path receives only `&[Transaction]`
        tx_writer.write_transactions(&batch.transactions)?;
        graph.push_batch(&batch);

        // Ground-truth path is completely separate (normal-only until Phase 10)
        let truth_rows: Vec<TruthExportRow> = batch
            .transactions
            .iter()
            .map(|t| TruthExportRow::normal(t.transaction_id))
            .collect();
        truth_writer.write_rows(&truth_rows)?;
    }

    let tx_rows = tx_writer.finish()?;
    let truth_rows = truth_writer.finish()?;
    let edge_rows = export_edges(graph.view().edges(), &edges_parquet, edges_csv.as_deref())?;

    let registry = generator.into_registry();
    let mut files = BTreeMap::new();
    let mut candidates = vec!["transactions.parquet", "truth.parquet", "edges.parquet"];
    if options.export_csv {
        candidates.extend(["transactions.csv", "truth.csv", "edges.csv"]);
    }
    for rel in candidates {
        let digest = digest_file(&output_dir.join(rel))?;
        files.insert(rel.to_string(), digest);
    }

    let dataset_sha256 = compute_dataset_sha256(&files);
    let config_json = serde_json::to_vec(&options.config).map_err(|e| {
        GeneratorError::InvalidModelData(format!("failed to serialize GeneratorConfig: {e}"))
    })?;
    let config_hash = sha256_hex(&config_json);

    let sim_id_input = format!(
        "{}:{}:{}:{}:{}",
        options.seeds.population_seed,
        options.seeds.behaviour_seed,
        options.adapter_hash,
        options.profile_hash,
        config_hash
    );
    let simulation_id = sha256_hex(sim_id_input.as_bytes())[..16].to_string();

    let build_info = BuildInfo::current();
    let mut tool_versions = BTreeMap::new();
    tool_versions.insert(
        "styx-generator".to_string(),
        env!("CARGO_PKG_VERSION").to_string(),
    );
    tool_versions.insert(
        "styx-core".to_string(),
        build_info.generator_version().to_string(),
    );

    let manifest = SimulationManifest {
        schema_version: "1.0.0".to_string(),
        simulation_id,
        generator_version: build_info.generator_version().to_string(),
        git_commit: build_info.git_commit().to_string(),
        dataset_sha256,
        adapter_hash: options.adapter_hash.clone(),
        profile_hash: options.profile_hash.clone(),
        config_hash,
        seeds: ManifestSeeds {
            population: options.seeds.population_seed,
            behaviour: options.seeds.behaviour_seed,
            scenario: None,
        },
        kb_version: "none".to_string(),
        row_counts: ManifestRowCounts {
            transactions: tx_rows,
            truth: truth_rows,
            edges: edge_rows,
            accounts: registry.account_count() as u64,
            banks: registry.bank_count() as u64,
        },
        files,
        created_at_utc: current_utc_rfc3339(),
        tool_versions,
    };

    let manifest_json = serde_json::to_string_pretty(&manifest).map_err(|e| {
        GeneratorError::InvalidModelData(format!("failed to serialize simulation manifest: {e}"))
    })?;
    fs::write(output_dir.join(MANIFEST_FILENAME), manifest_json)?;

    Ok(manifest)
}
