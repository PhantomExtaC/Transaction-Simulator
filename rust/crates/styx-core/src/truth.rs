//! Research-only simulation ground truth and provenance records.
//! Kept in a dedicated module separate from `crate::transaction` (D05).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::ids::{ScenarioId, TransactionId};
use crate::time::SimTimestamp;

/// Provenance of a generated transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GenerationSource {
    /// Produced by the normal population generator.
    Normal,
    /// Injected by the fraud scenario engine.
    Injected,
    /// Normal pre-history transaction generated for a fresh fraud participant (D11).
    WarmUp,
}

/// Deterministic RNG counter reference enabling exact provenance replay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RngReference {
    /// Named RNG domain (e.g., `"Population"`, `"Behaviour"`, `"Scenario"`).
    pub domain: String,
    /// Substream identifier within the domain.
    pub substream_id: u64,
    /// Starting counter offset.
    pub counter_start: u64,
    /// Number of counter steps consumed.
    pub counter_len: u32,
}

/// Research-only ground truth keyed 1:1 by [`TransactionId`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransactionTruth {
    /// Foreign key matching `Transaction.transaction_id` 1:1 (`INV-S5`).
    pub transaction_id: TransactionId,
    /// Ground-truth fraud / laundering label.
    pub is_fraud: bool,
    /// Component that produced this transaction.
    pub generation_source: GenerationSource,
    /// Typology identifier (present iff `generation_source == Injected`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typology_id: Option<String>,
    /// Scenario identifier (present iff `generation_source == Injected`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scenario_id: Option<ScenarioId>,
    /// Optional parent scenario reference for nested scenarios.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_scenario_ref: Option<ScenarioId>,
    /// Simulated time when the scenario was triggered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub injection_timestamp: Option<SimTimestamp>,
    /// Active injection scheduler mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub injection_mode: Option<String>,
    /// Exact RNG stream reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rng_reference: Option<RngReference>,
    /// Pinned typology KB version + hash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kb_version: Option<String>,
    /// Optional role or research annotations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<BTreeMap<String, String>>,
}
