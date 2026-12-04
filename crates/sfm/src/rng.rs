//! A small deterministic pseudo-random number generator.
//!
//! RANSAC and the descriptor sampling pattern need random numbers, but a reconstruction must be
//! repeatable: the same photos and options always give the same cameras. This is the SplitMix64
//! generator (Steele, Lea and Flood, "Fast splittable pseudorandom number generators", 2014),
//! seeded explicitly and never from the clock.

/// SplitMix64: a 64-bit counter passed through an invertible mixing function.
#[derive(Clone, Debug)]
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    /// A generator that starts from `seed`.
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    /// The next 64 random bits.
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E3779B97F4A7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
        z ^ (z >> 31)
    }

    /// A uniform number in `[0, 1)`.
    pub fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// A uniform index in `0..n` (0 when `n` is 0).
    pub fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        (self.next_u64() % n as u64) as usize
    }

    /// A standard normal sample (Box–Muller transform).
    pub fn gaussian(&mut self) -> f64 {
        let u1 = self.next_f64().max(1e-300);
        let u2 = self.next_f64();
        (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
    }

    /// Fills `out` with `k` distinct indices from `0..n`. Returns false when that is impossible
    /// or when the bounded number of draws ran out (only possible for `k` close to `n`).
    pub fn sample_distinct(&mut self, n: usize, k: usize, out: &mut Vec<usize>) -> bool {
        out.clear();
        if k > n {
            return false;
        }
        let max_draws = k.saturating_mul(64).saturating_add(64);
        for _ in 0..max_draws {
            if out.len() >= k {
                break;
            }
            let c = self.below(n);
            if !out.contains(&c) {
                out.push(c);
            }
        }
        out.len() == k
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_and_in_range() {
        let mut a = SplitMix64::new(7);
        let mut b = SplitMix64::new(7);
        for _ in 0..100 {
            assert_eq!(a.next_u64(), b.next_u64());
            let f = a.next_f64();
            assert!((0.0..1.0).contains(&f));
            b.next_f64();
        }
        let mut out = Vec::new();
        assert!(a.sample_distinct(10, 8, &mut out));
        let mut sorted = out.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), 8);
        assert!(!a.sample_distinct(3, 4, &mut out));
    }
}
