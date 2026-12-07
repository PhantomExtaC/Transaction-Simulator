//! Statistical profiler for canonical STYX datasets (`docs/PROFILE_SPEC.md`).
//!
//! Enforces **D08** by profiling `is_fraud == false` rows into the normal population
//! baseline and `is_fraud == true` rows into a separate laundering calibration artifact.

pub mod account;
pub mod categorical;
pub mod companion;
pub mod config;
pub mod engine;
pub mod model;
pub mod numeric;
pub mod relational;
pub mod temporal;
