# STYX PROTOCOL — Engineering Conventions

Cross-cutting standards enforced across all 10 workspace crates.

---

## 1. Error Handling

- **Library crates (`styx-core`, `styx-data`, `styx-generator`, `styx-fraud`, `styx-typologies`, `styx-gpu`, `styx-stream`, `styx-validation`):**
  - Use `thiserror` to define structured, typed error enums.
  - Never use `anyhow`, `unwrap()`, `expect()`, or `panic!()` on data-dependent paths (enforced by workspace Clippy lints).
  - Return domain-specific variants that carry the offending field/value or invariant ID (`INV-*`).
- **Binary / application crates (`styx-cli`, `styx-api`):**
  - `anyhow::Result` is permitted at the top-level binary boundary (`main.rs` / CLI handlers) to attach user-facing context (`.context(...)`).
  - HTTP handlers in `styx-api` map typed domain errors into `application/problem+json` responses.

### Template: Library Error Enum
```rust
use thiserror::Error;

#[derive(Debug, Error)]
pub enum MoneyError {
    #[error("currency code `{0}` is not registered in the currency table")]
    UnknownCurrency(String),

    #[error("minor-unit arithmetic overflow for currency `{currency}`")]
    Overflow { currency: String },
} 


2. Structured Logging (tracing)Instrumentation: All crates use tracing (error!, warn!, info!, debug!, trace!). Never use println! or eprintln! in library crates.Structured fields: Pass identifiers and metrics as structured key-value fields, never interpolated into the message string.Simulation spans: Every simulation execution enters a root span carrying sim_id (and seed / backend where relevant) so all downstream events inherit simulation context automatically.Subscriber initialization: Only styx-cli and styx-api initialize a tracing_subscriber (controlled by RUST_LOG or --log-level). Libraries never install global subscribers.Template: Span & Log EventRustuse tracing::{info, info_span};

let span = info_span!("simulation", sim_id = %sim_id, backend = "cpu");
let _enter = span.enter();

info!(
    batch_index = batch_idx,
    tx_count = batch.len(),
    elapsed_ms = elapsed.as_millis() as u64,
    "generated transaction batch"
);
3. TOML Configuration & Canonical Hashing (D27)Strict deserialization: Every config struct derives serde::Deserialize and serde::Serialize with #[serde(deny_unknown_fields)] so typos fail fast.Two-stage loading:Parse TOML into the typed struct.Run an explicit validate(&self) -> Result<(), ConfigError> method checking cross-field constraints (e.g., min <= max, prevalence in [0.0, 1.0], non-zero batch size).Canonical config_hash: Never hash raw TOML bytes directly (comments, whitespace, or key ordering would change the hash). Instead:Parse and validate the TOML into the typed struct.Serialize to a canonical, key-sorted format (e.g., canonical JSON with sorted keys via BTreeMap or serde_json over deterministic structs).Compute SHA-256 and record the lowercase hex digest in simulation_manifest.json.Template: Validated Config StructRustuse serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GeneratorConfig {
    pub target_transactions: u64,
    pub batch_size: usize,
    pub master_seed: u64,
}

impl GeneratorConfig {
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.target_transactions == 0 {
            return Err(ConfigError::InvalidValue {
                field: "target_transactions",
                reason: "must be > 0",
            });
        }
        if self.batch_size == 0 {
            return Err(ConfigError::InvalidValue {
                field: "batch_size",
                reason: "must be > 0",
            });
        }
        Ok(())
    }
}
4. Version StampingEvery simulation manifest (simulation_manifest.json) and profile artifact records exact build provenance via styx_core::build_info::BuildInfo::current():generator_version: CARGO_PKG_VERSION (SemVer from [workspace.package]).git_commit: 12-character short Git SHA embedded at compile time by styx-core/build.rs (falls back to "unknown" outside a git repo).git_dirty: bool indicating whether uncommitted changes existed at build time.5. ID Naming Conventions (D11, D14)All domain IDs are strongly typed newtypes in styx-core—never pass raw u64 or String across API boundaries.Zero-leakage rule: Display formats must be opaque and uniform. An ID must never encode whether an account/transaction is normal vs. fraudulent, fresh vs. existing, or its creation order class.TypeUnderlyingCanonical Display FormatScopeTransactionIdu64TX-000000000001 (monotone, simulation-scoped)Single simulationAccountIdu64ACC-00000001 (minted via IdMint RNG domain)Single simulationBankIdu32BNK-000001 (synthetic; private source map never exported)Single simulationScenarioIdu64SCN-000001 (research truth only; never in feature records)Single simulationSimulationIdString / UUIDsim_<id>Global / API6. Deterministic Collections (D12)Byte-identical reproducibility across runs and thread counts requires deterministic iteration order in all profiling, generation, fraud injection, and hashing paths.Allowed:std::collections::BTreeMap and std::collections::BTreeSetVec<T> with explicit .sort() / .sort_by(...) before reduction or serializationindexmap::IndexMap / IndexSet (when insertion order is itself deterministic and a fixed hasher is used)Banned in generation, profiling, and hashing paths:std::collections::HashMap and std::collections::HashSet (their default RandomState randomizes iteration order per process).Unordered parallel reductions (parallel work must be partitioned by counter/index ranges and merged in fixed index order).Template: Deterministic MapRustuse std::collections::BTreeMap;

// Iteration order is guaranteed ascending by key across all runs and platforms.
let mut counts: BTreeMap<String, u64> = BTreeMap::new();
*counts.entry(currency_code).or_insert(0) += 1;