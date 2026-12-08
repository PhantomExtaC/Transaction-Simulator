//! Re-exports the shared counter-based `Philox4x32-10` RNG subsystem from `styx-core`.

pub use styx_core::rng::{
    PhiloxStream, PhiloxStream as PhiloxRng, RngDomain, StreamKey, StreamRng, box_muller_pair,
    derive, draw_block, draw_u64, philox4x32_10, u32_to_unit_f32, u64_to_unit_f64,
};
