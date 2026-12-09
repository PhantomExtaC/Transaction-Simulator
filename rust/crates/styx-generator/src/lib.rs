//! Hierarchical CPU transaction generator (Population -> Account -> Transaction)
//! and deterministic synthetic account/bank registry. Contains no fraud logic.
//! Normal-population transaction generator and statistical distribution models (`D08`, `D11`, `D12`).

pub mod engine;
pub mod error;
pub mod export;
pub mod graph;
pub mod loader;
pub mod models;
pub mod registry;
pub mod rng;
