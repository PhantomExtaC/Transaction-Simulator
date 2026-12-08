//! Canonical schema, domain types (`Transaction`, `TransactionTruth`, `Money`, IDs),
//! structural invariants, and counter-based `Philox4x32-10` RNG primitives for STYX PROTOCOL.

pub mod account;
pub mod build_info;
pub mod error;
pub mod format;
pub mod ids;
pub mod money;
pub mod time;
pub mod transaction;
pub mod truth;
pub mod validation;

pub mod rng;
