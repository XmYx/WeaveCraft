//! Variations of a patch: each take runs with its own random seed and, with a spread above zero,
//! nudged Foley parameters; and a picker that chooses which take plays next the way game audio
//! does (at random without playing one twice running, or through a shuffled round). Shared by the
//! batch renderer, the app's audition and the embeddable runtime. Everything is repeatable: the
//! same seed gives the same takes in the same order.

use weavecraft_graph::Document;

pub(crate) fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// A repeatable number in -1..1 for a seed, node and parameter.
fn signed(seed: u64, node: u64, key: &str) -> f64 {
    let mut h = mix(seed ^ node.wrapping_mul(0x2545_F491_4F6C_DD1D));
    for b in key.bytes() {
        h = mix(h ^ u64::from(b));
    }
    (h >> 11) as f64 / (1u64 << 52) as f64 - 1.0
}

/// The seed of variation `index` (from 1) of a batch.
pub fn take_seed(seed: u64, index: usize) -> u64 {
    mix(seed ^ (index as u64).wrapping_mul(0xD6E8_FEB8_6659_FD93))
}

/// `doc` with its Foley parameters nudged for variation `seed`.
pub fn vary(doc: &Document, seed: u64, spread: f64) -> Document {
    let mut out = doc.clone();
    let spread = if spread.is_finite() { spread.clamp(0.0, 1.0) } else { 0.0 };
    if spread == 0.0 {
        return out;
    }
    let ids: Vec<_> = doc.graph.all_nodes().into_iter().filter(|n| n.kind.starts_with("foley.")).map(|n| (n.id, n.kind.clone(), n.params.clone())).collect();
    for (id, kind, params) in ids {
        let Some(def) = weavecraft_nodes::def(&kind) else { continue };
        for p in def.params.iter().filter(|p| p.choices.is_empty()) {
            let v = p.clamp(params.get(&p.key).copied());
            let r = signed(seed, id.0, &p.key);
            let nudged = if p.log && p.min > 0.0 { v * 2f64.powf(spread * r) } else { v + spread * 0.2 * (p.max - p.min) * r };
            let _ = out.graph.set_param(id, &p.key, Some(p.clamp(Some(nudged))));
        }
    }
    out
}

/// How a [`Picker`] chooses the next take.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pick {
    /// Any take but the one that just played.
    #[default]
    Random,
    /// Every take once, in a shuffled order, then a new order that never starts with the last.
    Shuffle,
    /// In order, round and round.
    Sequence,
}

/// Chooses which of `takes` variations plays next.
#[derive(Clone, Debug)]
pub struct Picker {
    takes: usize,
    pick: Pick,
    state: u64,
    last: Option<usize>,
    /// The rest of the current shuffled round, last first.
    bag: Vec<usize>,
}

impl Picker {
    /// A picker over `takes` takes (at least one, at most 4096).
    pub fn new(takes: usize, pick: Pick, seed: u64) -> Picker {
        let takes = takes.clamp(1, 4096);
        Picker { takes, pick, state: mix(seed ^ 0x5eed), last: None, bag: Vec::with_capacity(takes) }
    }

    pub fn takes(&self) -> usize {
        self.takes
    }

    fn below(&mut self, n: usize) -> usize {
        self.state = mix(self.state);
        (self.state % n.max(1) as u64) as usize
    }

    /// The next take, 1-based like the batch's file numbers.
    pub fn next_take(&mut self) -> usize {
        let n = self.takes;
        let i = match self.pick {
            Pick::Sequence => self.last.map_or(0, |l| (l + 1) % n),
            Pick::Random => {
                if n == 1 {
                    0
                } else {
                    // one of the others: skip over the last
                    let k = self.below(n - 1);
                    match self.last {
                        Some(l) if k >= l => k + 1,
                        _ => k,
                    }
                }
            }
            Pick::Shuffle => {
                if self.bag.is_empty() {
                    self.bag.extend(0..n);
                    for j in (1..n).rev() {
                        let k = self.below(j + 1);
                        self.bag.swap(j, k);
                    }
                    // a new round never starts with the take that just played
                    if n > 1 && self.bag.last() == self.last.as_ref() {
                        self.bag.swap(0, n - 1);
                    }
                }
                self.bag.pop().unwrap_or(0)
            }
        };
        self.last = Some(i);
        i + 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_never_repeats_and_shuffle_plays_every_take_once_a_round() {
        let mut r = Picker::new(5, Pick::Random, 3);
        let mut prev = 0;
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..200 {
            let t = r.next_take();
            assert!((1..=5).contains(&t) && t != prev);
            seen.insert(t);
            prev = t;
        }
        assert_eq!(seen.len(), 5, "every take comes up");
        let mut s = Picker::new(6, Pick::Shuffle, 9);
        let mut last = 0;
        for _ in 0..10 {
            let round: Vec<usize> = (0..6).map(|_| s.next_take()).collect();
            let mut sorted = round.clone();
            sorted.sort_unstable();
            assert_eq!(sorted, vec![1, 2, 3, 4, 5, 6], "each take once in a round");
            assert_ne!(round[0], last, "a round never starts with the last take");
            last = round[5];
        }
        let mut one = Picker::new(1, Pick::Random, 1);
        assert_eq!((one.next_take(), one.next_take()), (1, 1));
        let mut q = Picker::new(3, Pick::Sequence, 1);
        assert_eq!((0..4).map(|_| q.next_take()).collect::<Vec<_>>(), vec![1, 2, 3, 1]);
    }
}
