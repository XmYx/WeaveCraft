//! Descriptor matching.
//!
//! Every descriptor of one image is compared with every descriptor of the other by Hamming
//! distance (brute force; the descriptors are 256 bits, so a comparison is four popcounts). A
//! match is kept when it is close enough in absolute terms, clearly better than the second-best
//! candidate (Lowe's ratio test, 2004) and mutual: the best match in the other direction points
//! back.

use crate::features::Descriptor;

/// A correspondence between descriptor `query` of the first image and `train` of the second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Match {
    /// Index into the first descriptor list.
    pub query: usize,
    /// Index into the second descriptor list.
    pub train: usize,
    /// Hamming distance.
    pub distance: u32,
}

/// Hamming distance between two descriptors.
pub fn hamming(a: &Descriptor, b: &Descriptor) -> u32 {
    a.iter().zip(b.iter()).map(|(x, y)| (x ^ y).count_ones()).sum()
}

/// Brute-force matching with the ratio test and a mutual check.
///
/// `ratio` (0 to 1) is the largest accepted best/second-best distance ratio; `max_distance` is
/// the largest accepted Hamming distance.
pub fn match_descriptors(a: &[Descriptor], b: &[Descriptor], ratio: f32, max_distance: u32) -> Vec<Match> {
    if a.is_empty() || b.is_empty() {
        return Vec::new();
    }
    // (best, second, best index) for each descriptor of `a`; (best, best index) for `b`.
    let mut best_a = vec![(u32::MAX, u32::MAX, usize::MAX); a.len()];
    let mut best_b = vec![(u32::MAX, usize::MAX); b.len()];
    for ((i, da), ba) in a.iter().enumerate().zip(best_a.iter_mut()) {
        for ((j, db), bb) in b.iter().enumerate().zip(best_b.iter_mut()) {
            let d = hamming(da, db);
            if d < ba.0 {
                ba.1 = ba.0;
                ba.0 = d;
                ba.2 = j;
            } else if d < ba.1 {
                ba.1 = d;
            }
            if d < bb.0 {
                *bb = (d, i);
            }
        }
    }
    let mut out = Vec::new();
    for (i, &(d1, d2, j)) in best_a.iter().enumerate() {
        if d1 > max_distance {
            continue;
        }
        if d2 != u32::MAX && d1 as f32 >= ratio * d2 as f32 {
            continue;
        }
        if best_b.get(j).map(|x| x.1) != Some(i) {
            continue;
        }
        out.push(Match { query: i, train: j, distance: d1 });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_mutual_unique_matches() {
        let a = [[0u64, 0, 0, 0], [u64::MAX, 0, 0, 0], [0x0F0F, 0xFF, 0, 1]];
        let b = [[0x0F0F, 0xFF, 0, 0], [1u64, 0, 0, 0], [u64::MAX, 1, 0, 0]];
        let m = match_descriptors(&a, &b, 0.8, 64);
        assert!(m.contains(&Match { query: 0, train: 1, distance: 1 }));
        assert!(m.contains(&Match { query: 1, train: 2, distance: 1 }));
        assert!(m.contains(&Match { query: 2, train: 0, distance: 1 }));
        assert!(match_descriptors(&[], &b, 0.8, 64).is_empty());
    }
}
