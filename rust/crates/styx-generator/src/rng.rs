//! Deterministic counter-based RNG interface matching Appendix C (`D11`, `D12`).
//!
//! No global or thread-local RNG state is used anywhere in `styx-generator`.

const PHILOX_M4X32_0: u32 = 0xD251_1F53;
const PHILOX_M4X32_1: u32 = 0xCD9E_8D57;
const PHILOX_W32_0: u32 = 0x9E37_79B9;
const PHILOX_W32_1: u32 = 0xBB67_AE85;

/// Object-safe deterministic RNG interface matching Appendix C (`D11`).
pub trait StreamRng {
    /// Generates a uniformly distributed `u32`.
    fn next_u32(&mut self) -> u32;

    /// Generates a uniformly distributed `u64`.
    fn next_u64(&mut self) -> u64;

    /// Generates a uniform `f64` in `[0.0, 1.0)` using 53 bits of precision.
    fn next_f64(&mut self) -> f64 {
        let bits = self.next_u64() >> 11;
        (bits as f64) * (1.0 / ((1_u64 << 53) as f64))
    }

    /// Generates an unbiased uniform index in `0..bound` (Lemire's method; `0` if `bound <= 1`).
    fn gen_index(&mut self, bound: usize) -> usize {
        if bound <= 1 {
            return 0;
        }
        let b = u64::try_from(bound).unwrap_or(u64::MAX);
        let mut x = self.next_u64();
        let mut m = u128::from(x) * u128::from(b);
        let mut l = m as u64;
        if l < b {
            let threshold = b.wrapping_neg() % b;
            while l < threshold {
                x = self.next_u64();
                m = u128::from(x) * u128::from(b);
                l = m as u64;
            }
        }
        usize::try_from(m >> 64).unwrap_or(0)
    }
}

/// Counter-based `Philox4x32-10` deterministic PRNG (`D11`, `D12`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhiloxRng {
    key: [u32; 2],
    counter: [u32; 4],
    buffer: [u32; 4],
    buf_idx: usize,
}

impl PhiloxRng {
    /// Creates a new `Philox4x32-10` stream keyed by `(seed, stream_id)`.
    #[must_use]
    pub const fn new(seed: u64, stream_id: u64) -> Self {
        Self {
            key: [seed as u32, (seed >> 32) as u32],
            counter: [0, 0, stream_id as u32, (stream_id >> 32) as u32],
            buffer: [0; 4],
            buf_idx: 4,
        }
    }

    /// Derives an independent deterministic substream via SplitMix64 mixing.
    #[must_use]
    pub const fn substream(&self, substream_id: u64) -> Self {
        let base_seed = (self.key[0] as u64) | ((self.key[1] as u64) << 32);
        let parent_stream = (self.counter[2] as u64) | ((self.counter[3] as u64) << 32);
        let mixed_stream =
            splitmix64(parent_stream ^ substream_id.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        Self::new(base_seed, mixed_stream)
    }

    fn refill(&mut self) {
        self.buffer = philox4x32_10(self.counter, self.key);
        self.buf_idx = 0;

        self.counter[0] = self.counter[0].wrapping_add(1);
        if self.counter[0] == 0 {
            self.counter[1] = self.counter[1].wrapping_add(1);
            if self.counter[1] == 0 {
                self.counter[2] = self.counter[2].wrapping_add(1);
                if self.counter[2] == 0 {
                    self.counter[3] = self.counter[3].wrapping_add(1);
                }
            }
        }
    }
}

impl StreamRng for PhiloxRng {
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

const fn philox4x32_10(mut ctr: [u32; 4], mut key: [u32; 2]) -> [u32; 4] {
    let mut r = 0;
    while r < 10 {
        ctr = philox_round(ctr, key);
        key[0] = key[0].wrapping_add(PHILOX_W32_0);
        key[1] = key[1].wrapping_add(PHILOX_W32_1);
        r += 1;
    }
    ctr
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn philox_is_deterministic_and_stream_isolated() {
        let mut a = PhiloxRng::new(42, 0);
        let mut b = PhiloxRng::new(42, 0);
        let mut c = PhiloxRng::new(42, 1);

        let seq_a: Vec<u64> = (0..16).map(|_| a.next_u64()).collect();
        let seq_b: Vec<u64> = (0..16).map(|_| b.next_u64()).collect();
        let seq_c: Vec<u64> = (0..16).map(|_| c.next_u64()).collect();

        assert_eq!(seq_a, seq_b);
        assert_ne!(seq_a, seq_c);
    }

    #[test]
    fn next_f64_stays_in_half_open_unit_interval() {
        let mut rng = PhiloxRng::new(12345, 7);
        for _ in 0..10_000 {
            let u = rng.next_f64();
            assert!((0.0..1.0).contains(&u));
        }
    }
}
