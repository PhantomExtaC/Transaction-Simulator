//! Counter-based `Philox4x32-10` deterministic RNG and domain key derivation (`D11`, `D12`).
//!
//! Placed in `styx-core` so `styx-generator`, `styx-fraud`, `styx-typologies`, and `styx-gpu`
//! share a single bit-identical PRNG core with zero circular dependencies and no global state.

use serde::{Deserialize, Serialize};

/// Random123 `PHILOX_M4x32_0` multiplier constant.
const PHILOX_M4X32_0: u32 = 0xD251_1F53;
/// Random123 `PHILOX_M4x32_1` multiplier constant.
const PHILOX_M4X32_1: u32 = 0xCD9E_8D57;
/// Random123 `PHILOX_W32_0` Weyl sequence constant (golden ratio).
const PHILOX_W32_0: u32 = 0x9E37_79B9;
/// Random123 `PHILOX_W32_1` Weyl sequence constant (`sqrt(3) - 1`).
const PHILOX_W32_1: u32 = 0xBB67_AE85;

/// Explicit named RNG domains with fixed discriminants (`D11`).
///
/// Adding new domains or consuming extra draws in one domain never shifts streams
/// derived under any other domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[repr(u64)]
pub enum RngDomain {
    /// Account population minting and static account attributes.
    Population = 0x01,
    /// Normal background transaction attributes (time, format, currency, counterparty, amount).
    Behaviour = 0x02,
    /// Fraud / laundering typology scenario injection.
    Scenario = 0x03,
    /// Synthetic opaque identifier minting.
    IdMint = 0x04,
    /// Deterministic tie-breaking and stream ordering.
    Ordering = 0x05,
    /// Validation bootstrap resampling and statistical subsampling.
    Bootstrap = 0x06,
}

/// 64-bit `Philox4x32-10` key `[k0, k1]` derived from `(master_seed, domain, substream_id)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StreamKey(pub [u32; 2]);

impl StreamKey {
    /// Constructs a [`StreamKey`] directly from raw `[k0, k1]` words.
    #[must_use]
    pub const fn from_words(words: [u32; 2]) -> Self {
        Self(words)
    }

    /// Returns the raw `[k0, k1]` key words.
    #[must_use]
    pub const fn as_words(self) -> [u32; 2] {
        self.0
    }
}

/// Pure deterministic key derivation: `(master_seed, domain, substream_id) -> StreamKey`.
///
/// Uses a bijective SplitMix64 avalanche chain with distinct domain-separation constants
/// so adjacent seeds, domains, or substream IDs produce independent 64-bit Philox keys.
#[must_use]
pub const fn derive(master_seed: u64, domain: RngDomain, substream_id: u64) -> StreamKey {
    let h0 = splitmix64(master_seed ^ 0x243F_6A88_85A3_08D3);
    let h1 = splitmix64(h0 ^ ((domain as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)));
    let mixed = splitmix64(h1 ^ substream_id.wrapping_mul(0xBF58_476D_1CE4_E5B9));
    StreamKey([mixed as u32, (mixed >> 32) as u32])
}

/// Core Random123 `Philox4x32-10` 10-round bijection.
///
/// Matches D. E. Shaw Research Random123 `philox4x32_R(10, ctr, key)` bit-for-bit.
#[must_use]
pub const fn philox4x32_10(mut counter: [u32; 4], key: StreamKey) -> [u32; 4] {
    let mut k = key.0;
    let mut r = 0;
    while r < 10 {
        counter = philox_round(counter, k);
        k[0] = k[0].wrapping_add(PHILOX_W32_0);
        k[1] = k[1].wrapping_add(PHILOX_W32_1);
        r += 1;
    }
    counter
}

/// Stateless 128-bit counter block draw: computes `[u32; 4]` directly at `(key, block_counter)`.
///
/// Directly mirrorable in GPU kernels (`u32x4` little-endian decomposition of `block_counter`).
#[must_use]
pub const fn draw_block(key: StreamKey, block_counter: u128) -> [u32; 4] {
    let ctr = [
        block_counter as u32,
        (block_counter >> 32) as u32,
        (block_counter >> 64) as u32,
        (block_counter >> 96) as u32,
    ];
    philox4x32_10(ctr, key)
}

/// Stateless `u64` draw at `(key, index)`.
///
/// Maps `index` to `block = index / 2` and packs lanes `(0, 1)` for even `index` or
/// lanes `(2, 3)` for odd `index` in little-endian word order.
#[must_use]
pub const fn draw_u64(key: StreamKey, index: u64) -> u64 {
    let block = draw_block(key, (index / 2) as u128);
    if index.is_multiple_of(2) {
        (block[0] as u64) | ((block[1] as u64) << 32)
    } else {
        (block[2] as u64) | ((block[3] as u64) << 32)
    }
}

/// Exact `u64 -> f64` conversion into `[0.0, 1.0)` using the top 53 mantissa bits.
///
/// Formula: `((u >> 11) as f64) * 2^-53`. Produces an exact IEEE-754 dyadic rational
/// with zero rounding error, identical across CPU and GPU.
#[must_use]
pub fn u64_to_unit_f64(u: u64) -> f64 {
    let bits = u >> 11;
    (bits as f64) * (1.0 / ((1_u64 << 53) as f64))
}

/// Exact `u32 -> f32` conversion into `[0.0, 1.0)` using the top 24 mantissa bits.
///
/// Formula: `((u >> 8) as f32) * 2^-24`. Intended for GPU `f32` kernel parity.
#[must_use]
pub fn u32_to_unit_f32(u: u32) -> f32 {
    let bits = u >> 8;
    (bits as f32) * (1.0 / ((1_u32 << 24) as f32))
}

/// Branch-free Box-Muller transform mapping two uniform `u64` words to two independent
/// standard normal `N(0, 1)` variates `(z0, z1)`.
///
/// Maps `u1 = ((u1_bits >> 11) as f64 + 0.5) * 2^-53` strictly inside `(0.0, 1.0)` so
/// `ln(u1)` is always finite, and `u2 = u64_to_unit_f64(u2_bits)` in `[0.0, 1.0)`.
/// Chosen over Acklam inverse-CDF for constant counter advance and direct GPU parity.
#[must_use]
pub fn box_muller_pair(u1_bits: u64, u2_bits: u64) -> (f64, f64) {
    let inv_2_53 = 1.0 / ((1_u64 << 53) as f64);
    let u1 = (((u1_bits >> 11) as f64) + 0.5) * inv_2_53;
    let u2 = ((u2_bits >> 11) as f64) * inv_2_53;
    let r = (-2.0 * u1.ln()).sqrt();
    let theta = std::f64::consts::TAU * u2;
    (r * theta.cos(), r * theta.sin())
}

/// Object-safe deterministic RNG interface matching Appendix C (`D11`).
///
/// No global or thread-local RNG state is permitted anywhere in the workspace.
pub trait StreamRng {
    /// Generates a uniformly distributed `u32`.
    fn next_u32(&mut self) -> u32;

    /// Generates a uniformly distributed `u64`.
    fn next_u64(&mut self) -> u64;

    /// Generates a uniform `f64` in `[0.0, 1.0)` using 53-bit mantissa extraction.
    fn next_f64(&mut self) -> f64 {
        u64_to_unit_f64(self.next_u64())
    }

    /// Generates an unbiased uniform `u64` in `0..bound` via Lemire's rejection method
    /// (returns `0` when `bound <= 1`).
    fn gen_range_u64(&mut self, bound: u64) -> u64 {
        if bound <= 1 {
            return 0;
        }
        let mut x = self.next_u64();
        let mut m = u128::from(x) * u128::from(bound);
        let mut l = m as u64;
        if l < bound {
            let threshold = bound.wrapping_neg() % bound;
            while l < threshold {
                x = self.next_u64();
                m = u128::from(x) * u128::from(bound);
                l = m as u64;
            }
        }
        (m >> 64) as u64
    }

    /// Generates an unbiased uniform `usize` in `0..bound` (returns `0` when `bound <= 1`).
    fn gen_index(&mut self, bound: usize) -> usize {
        if bound <= 1 {
            return 0;
        }
        let b = u64::try_from(bound).unwrap_or(u64::MAX);
        usize::try_from(self.gen_range_u64(b)).unwrap_or(0)
    }

    /// Generates a standard normal `N(0, 1)` variate via Box-Muller.
    fn next_standard_normal(&mut self) -> f64 {
        let u1 = self.next_u64();
        let u2 = self.next_u64();
        box_muller_pair(u1, u2).0
    }
}

/// Sequential counter-based `Philox4x32-10` stream backed by [`draw_block`].
#[derive(Debug, Clone, PartialEq)]
pub struct PhiloxStream {
    key: StreamKey,
    block_counter: u128,
    buffer: [u32; 4],
    buf_idx: usize,
    cached_normal: Option<f64>,
}

impl PhiloxStream {
    /// Creates a stream directly from a derived [`StreamKey`] starting at `block_counter = 0`.
    #[must_use]
    pub const fn from_key(key: StreamKey) -> Self {
        Self {
            key,
            block_counter: 0,
            buffer: [0; 4],
            buf_idx: 4,
            cached_normal: None,
        }
    }

    /// Convenience constructor deriving a [`StreamKey`] from `(master_seed, domain, substream_id)`.
    #[must_use]
    pub const fn from_domain(master_seed: u64, domain: RngDomain, substream_id: u64) -> Self {
        Self::from_key(derive(master_seed, domain, substream_id))
    }

    /// Legacy compatibility constructor keying under [`RngDomain::Behaviour`].
    #[must_use]
    pub const fn new(seed: u64, stream_id: u64) -> Self {
        Self::from_domain(seed, RngDomain::Behaviour, stream_id)
    }

    /// Derives an independent child stream from this stream's key and `substream_id`.
    #[must_use]
    pub const fn substream(&self, substream_id: u64) -> Self {
        let base = (self.key.0[0] as u64) | ((self.key.0[1] as u64) << 32);
        Self::from_domain(base, RngDomain::Behaviour, substream_id)
    }

    /// Returns the underlying [`StreamKey`].
    #[must_use]
    pub const fn key(&self) -> StreamKey {
        self.key
    }

    /// Returns the next 128-bit block counter that will be evaluated on refill.
    #[must_use]
    pub const fn block_counter(&self) -> u128 {
        self.block_counter
    }

    /// Jumps directly to `block_counter`, discarding any buffered words or cached normals.
    pub fn seek_block(&mut self, block_counter: u128) {
        self.block_counter = block_counter;
        self.buf_idx = 4;
        self.cached_normal = None;
    }

    fn refill(&mut self) {
        self.buffer = draw_block(self.key, self.block_counter);
        self.block_counter = self.block_counter.wrapping_add(1);
        self.buf_idx = 0;
    }
}

impl StreamRng for PhiloxStream {
    fn next_u32(&mut self) -> u32 {
        if self.buf_idx >= 4 {
            self.refill();
        }
        let val = self.buffer[self.buf_idx];
        self.buf_idx += 1;
        val
    }

    fn next_u64(&mut self) -> u64 {
        let lo = u64::from(self.next_u32());
        let hi = u64::from(self.next_u32());
        lo | (hi << 32)
    }

    fn next_standard_normal(&mut self) -> f64 {
        if let Some(z) = self.cached_normal.take() {
            return z;
        }
        let u1 = self.next_u64();
        let u2 = self.next_u64();
        let (z0, z1) = box_muller_pair(u1, u2);
        self.cached_normal = Some(z1);
        z0
    }
}

const fn splitmix64(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

const fn philox_round(ctr: [u32; 4], key: [u32; 2]) -> [u32; 4] {
    let prod0 = (PHILOX_M4X32_0 as u64).wrapping_mul(ctr[0] as u64);
    let hi0 = (prod0 >> 32) as u32;
    let lo0 = prod0 as u32;

    let prod1 = (PHILOX_M4X32_1 as u64).wrapping_mul(ctr[2] as u64);
    let hi1 = (prod1 >> 32) as u32;
    let lo1 = prod1 as u32;

    [hi1 ^ ctr[1] ^ key[0], lo1, hi0 ^ ctr[3] ^ key[1], lo0]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Known-Answer Tests (KATs) against the official D. E. Shaw Research Random123
    /// `tests/kat_vectors` for `philox4x32 10` (Salmon et al., SC11).
    #[test]
    fn random123_philox4x32_10_known_answer_tests() {
        // Vector 1: all-zero counter and key
        // philox4x32 10 00000000 00000000 00000000 00000000 00000000 00000000
        //            -> 6627e8d5 e169c58d bc57ac4c 9b00dbd8
        assert_eq!(
            philox4x32_10([0, 0, 0, 0], StreamKey([0, 0])),
            [0x6627_E8D5, 0xE169_C58D, 0xBC57_AC4C, 0x9B00_DBD8]
        );

        // Vector 2: all-ones counter and key
        // philox4x32 10 ffffffff ffffffff ffffffff ffffffff ffffffff ffffffff
        //            -> 408f276d 41c83b0e a20bc7c6 6d5451fd
        assert_eq!(
            philox4x32_10([0xFFFF_FFFF; 4], StreamKey([0xFFFF_FFFF; 2])),
            [0x408F_276D, 0x41C8_3B0E, 0xA20B_C7C6, 0x6D54_51FD]
        );

        // Vector 3: pi-digit counter and key
        // philox4x32 10 243f6a88 85a308d3 13198a2e 03707344 a4093822 299f31d0
        //            -> d16cfe09 94fdcceb 5001e420 24126ea1
        assert_eq!(
            philox4x32_10(
                [0x243F_6A88, 0x85A3_08D3, 0x1319_8A2E, 0x0370_7344],
                StreamKey([0xA409_3822, 0x299F_31D0]),
            ),
            [0xD16C_FE09, 0x94FD_CCEB, 0x5001_E420, 0x2412_6EA1]
        );
    }

    #[test]
    fn stateless_draw_block_and_draw_u64_match_sequential_stream() {
        let key = derive(0xCAFE_BABE_1234_5678, RngDomain::Behaviour, 42);
        let mut stream = PhiloxStream::from_key(key);

        for idx in 0..256_u64 {
            assert_eq!(stream.next_u64(), draw_u64(key, idx));
        }

        // Verify direct jump via seek_block matches stateless draw_block
        stream.seek_block(10_000);
        let expected = draw_block(key, 10_000);
        assert_eq!(
            [
                stream.next_u32(),
                stream.next_u32(),
                stream.next_u32(),
                stream.next_u32()
            ],
            expected
        );
    }

    #[test]
    fn changing_scenario_master_seed_leaves_population_output_byte_identical() {
        let pop_seed = 0x5759_5801_0000_0001_u64;

        let run_sim = |scenario_seed: u64| -> (Vec<u8>, Vec<u8>) {
            let mut pop_rng = PhiloxStream::from_domain(pop_seed, RngDomain::Population, 0);
            let mut scen_rng = PhiloxStream::from_domain(scenario_seed, RngDomain::Scenario, 0);

            let mut pop_bytes = Vec::with_capacity(8 * 1_024);
            let mut scen_bytes = Vec::with_capacity(8 * 1_024);
            for _ in 0..1_024 {
                pop_bytes.extend_from_slice(&pop_rng.next_u64().to_le_bytes());
                scen_bytes.extend_from_slice(&scen_rng.next_u64().to_le_bytes());
            }
            (pop_bytes, scen_bytes)
        };

        let (pop_a, scen_a) = run_sim(100);
        let (pop_b, scen_b) = run_sim(999_999);
        let (pop_c, scen_c) = run_sim(u64::MAX);

        assert_eq!(pop_a, pop_b, "Population stream must be byte-identical");
        assert_eq!(pop_a, pop_c, "Population stream must be byte-identical");
        assert_ne!(
            scen_a, scen_b,
            "Scenario stream must vary with scenario seed"
        );
        assert_ne!(
            scen_b, scen_c,
            "Scenario stream must vary with scenario seed"
        );
    }

    /// Statistical sanity battery (sanity check, not a formal TestU01/BigCrush proof).
    #[test]
    fn statistical_independence_sanity_battery() {
        let n = 200_000_usize;
        let nf = n as f64;
        let mut s0 = PhiloxStream::from_domain(0x5759_5806, RngDomain::Behaviour, 0);
        let mut s1 = PhiloxStream::from_domain(0x5759_5806, RngDomain::Behaviour, 1);

        let mut u0 = Vec::with_capacity(n);
        let mut u1 = Vec::with_capacity(n);
        let mut bins = [0_usize; 16];

        for _ in 0..n {
            let x = s0.next_f64();
            let y = s1.next_f64();
            assert!((0.0..1.0).contains(&x));
            assert!((0.0..1.0).contains(&y));
            let b = ((x * 16.0) as usize).min(15);
            bins[b] += 1;
            u0.push(x);
            u1.push(y);
        }

        // 1. Uniform mean (~0.5) and variance (~1/12) within 5-sigma
        let mean0: f64 = u0.iter().sum::<f64>() / nf;
        let var0: f64 = u0.iter().map(|&x| (x - mean0).powi(2)).sum::<f64>() / nf;
        let std_mean = (1.0 / 12.0 / nf).sqrt();
        assert!((mean0 - 0.5).abs() <= 5.0 * std_mean, "mean0={mean0}");
        assert!((var0 - (1.0 / 12.0)).abs() <= 0.003, "var0={var0}");

        // 2. Chi-square across 16 uniform bins (df=15; chi2 < 40.0 => p > 4e-4)
        let expected = nf / 16.0;
        let chi2: f64 = bins
            .iter()
            .map(|&c| {
                let d = (c as f64) - expected;
                d * d / expected
            })
            .sum();
        assert!(chi2 < 40.0, "16-bin chi2={chi2:.2} exceeded 40.0");

        // 3. Lag-1 serial correlation |r1| <= 5 / sqrt(N)
        let cov_lag1: f64 = u0
            .windows(2)
            .map(|w| (w[0] - mean0) * (w[1] - mean0))
            .sum::<f64>()
            / ((n - 1) as f64);
        let r_lag1 = cov_lag1 / var0;
        let corr_tol = 5.0 / nf.sqrt();
        assert!(
            r_lag1.abs() <= corr_tol,
            "lag-1 r={r_lag1:.5} > {corr_tol:.5}"
        );

        // 4. Cross-stream Pearson correlation between adjacent substreams 0 and 1
        let mean1: f64 = u1.iter().sum::<f64>() / nf;
        let var1: f64 = u1.iter().map(|&y| (y - mean1).powi(2)).sum::<f64>() / nf;
        let cov01: f64 = u0
            .iter()
            .zip(u1.iter())
            .map(|(&x, &y)| (x - mean0) * (y - mean1))
            .sum::<f64>()
            / nf;
        let r01 = cov01 / (var0 * var1).sqrt();
        assert!(
            r01.abs() <= corr_tol,
            "cross-stream r={r01:.5} > {corr_tol:.5}"
        );

        // 5. Box-Muller N(0, 1) mean (~0.0) and variance (~1.0) within 5-sigma
        let mut sn = PhiloxStream::from_domain(0x5759_5806, RngDomain::Bootstrap, 7);
        let mut sum_z = 0.0_f64;
        let mut sum_z2 = 0.0_f64;
        for _ in 0..n {
            let z = sn.next_standard_normal();
            assert!(z.is_finite());
            sum_z += z;
            sum_z2 += z * z;
        }
        let z_mean = sum_z / nf;
        let z_var = (sum_z2 / nf) - z_mean * z_mean;
        assert!(z_mean.abs() <= 5.0 / nf.sqrt(), "normal mean={z_mean}");
        assert!(
            (z_var - 1.0).abs() <= 5.0 * (2.0 / nf).sqrt(),
            "normal var={z_var}"
        );
    }
}
