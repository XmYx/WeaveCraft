//! From pairwise matches to tracks: each pair's matches are checked against an essential matrix
//! (RANSAC through `weavecraft-vision`), and the matches that agree are joined across images by
//! union–find. A track that would hold two different features of one image is dropped: the two
//! cannot both be the same point.

use std::collections::HashMap;

use nalgebra::Vector2;
use weavecraft_vision::geom::essential_ransac;
use weavecraft_vision::solve::Observation;

use crate::features::Keypoint;
use crate::matching::Match;

/// The most tracks kept (the solver's problem stays bounded).
pub const MAX_TRACKS: usize = 200_000;

/// What a pair check needs: where each image's camera centre and focal length are guessed to be.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Guess {
    pub focal: f64,
    pub cx: f64,
    pub cy: f64,
}

impl Guess {
    fn normalize(&self, k: &Keypoint) -> Vector2<f64> {
        Vector2::new((f64::from(k.x) - self.cx) / self.focal, (f64::from(k.y) - self.cy) / self.focal)
    }
}

/// How a pair is checked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Check {
    /// Largest distance from the epipolar line, in pixels.
    pub threshold_px: f64,
    pub iterations: usize,
    /// Fewer agreeing matches than this and the pair is dropped.
    pub min_inliers: usize,
    pub seed: u64,
}

/// The matches of a pair that agree with one relative pose, or nothing when too few do. The
/// check works in normalised coordinates.
pub fn verify(a: &[Keypoint], b: &[Keypoint], ga: &Guess, gb: &Guess, matches: &[Match], c: &Check) -> Vec<Match> {
    let (threshold_px, iterations, min_inliers, seed) = (c.threshold_px, c.iterations, c.min_inliers, c.seed);
    let pa: Vec<Vector2<f64>> = matches.iter().filter_map(|m| a.get(m.query).map(|k| ga.normalize(k))).collect();
    let pb: Vec<Vector2<f64>> = matches.iter().filter_map(|m| b.get(m.train).map(|k| gb.normalize(k))).collect();
    if pa.len() != matches.len() || pb.len() != matches.len() {
        return Vec::new();
    }
    let t = threshold_px / ga.focal.max(gb.focal).max(1e-9);
    let Some((_, inliers)) = essential_ransac(&pa, &pb, t, iterations, seed) else { return Vec::new() };
    let kept: Vec<Match> = matches.iter().zip(&inliers).filter(|(_, ok)| **ok).map(|(m, _)| *m).collect();
    if kept.len() < min_inliers { Vec::new() } else { kept }
}

/// Union–find over (image, feature) nodes.
struct Sets {
    parent: Vec<usize>,
}

impl Sets {
    fn find(&mut self, mut x: usize) -> usize {
        while let Some(&p) = self.parent.get(x) {
            if p == x {
                break;
            }
            // path halving
            let gp = self.parent.get(p).copied().unwrap_or(p);
            if let Some(slot) = self.parent.get_mut(x) {
                *slot = gp;
            }
            x = gp;
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb
            && let Some(slot) = self.parent.get_mut(ra.max(rb))
        {
            *slot = ra.min(rb);
        }
    }
}

/// Tracks from verified pair matches: `pairs` holds (image a, image b, matches of a's features to
/// b's). Returns one observation per (track, image), with pixel positions from `keypoints`.
pub fn build(keypoints: &[Vec<Keypoint>], pairs: &[(usize, usize, Vec<Match>)]) -> Vec<Observation> {
    // node index of (image, feature)
    let mut base = Vec::with_capacity(keypoints.len() + 1);
    let mut total = 0usize;
    for k in keypoints {
        base.push(total);
        total += k.len();
    }
    let node = |img: usize, f: usize| base.get(img).map(|b| b + f);
    let mut sets = Sets { parent: (0..total).collect() };
    for (a, b, ms) in pairs {
        for m in ms {
            if let (Some(x), Some(y)) = (node(*a, m.query), node(*b, m.train)) {
                sets.union(x, y);
            }
        }
    }
    // members of each set: (image, feature)
    let mut groups: HashMap<usize, Vec<(usize, usize)>> = HashMap::new();
    for (img, k) in keypoints.iter().enumerate() {
        for f in 0..k.len() {
            if let Some(n) = node(img, f) {
                let root = sets.find(n);
                groups.entry(root).or_default().push((img, f));
            }
        }
    }
    let mut roots: Vec<usize> = groups.keys().copied().collect();
    roots.sort_unstable();
    let mut obs = Vec::new();
    let mut track = 0u32;
    for r in roots {
        if track as usize >= MAX_TRACKS {
            break;
        }
        let Some(members) = groups.get(&r) else { continue };
        if members.len() < 2 {
            continue;
        }
        let mut images: Vec<usize> = members.iter().map(|m| m.0).collect();
        images.sort_unstable();
        images.dedup();
        if images.len() != members.len() {
            continue;
        }
        for &(img, f) in members {
            if let Some(k) = keypoints.get(img).and_then(|k| k.get(f)) {
                obs.push(Observation { track, view: img as u32, x: f64::from(k.x), y: f64::from(k.y) });
            }
        }
        track += 1;
    }
    obs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kp(x: f32, y: f32) -> Keypoint {
        Keypoint { x, y, angle: 0.0, response: 1.0, scale: 1.0 }
    }

    fn m(q: usize, t: usize) -> Match {
        Match { query: q, train: t, distance: 0 }
    }

    #[test]
    fn matches_chain_into_tracks_across_images() {
        let k = vec![vec![kp(1.0, 1.0), kp(2.0, 2.0)], vec![kp(3.0, 3.0), kp(4.0, 4.0)], vec![kp(5.0, 5.0)]];
        let pairs = vec![(0, 1, vec![m(0, 1), m(1, 0)]), (1, 2, vec![m(1, 0)])];
        let obs = build(&k, &pairs);
        // feature 0 of image 0 ↔ 1 of image 1 ↔ 0 of image 2 is one track over three images
        let mut by_track: HashMap<u32, Vec<u32>> = HashMap::new();
        for o in &obs {
            by_track.entry(o.track).or_default().push(o.view);
        }
        let mut sizes: Vec<usize> = by_track.values().map(Vec::len).collect();
        sizes.sort_unstable();
        assert_eq!(sizes, vec![2, 3]);
    }

    #[test]
    fn a_track_with_two_features_of_one_image_is_dropped() {
        let k = vec![vec![kp(1.0, 1.0), kp(2.0, 2.0)], vec![kp(3.0, 3.0)]];
        // both features of image 0 match the same feature of image 1
        let pairs = vec![(0, 1, vec![m(0, 0), m(1, 0)])];
        assert!(build(&k, &pairs).is_empty());
    }

    #[test]
    fn nothing_in_nothing_out() {
        assert!(build(&[], &[]).is_empty());
        let g = Guess { focal: 100.0, cx: 50.0, cy: 50.0 };
        assert!(verify(&[], &[], &g, &g, &[], &Check { threshold_px: 2.0, iterations: 100, min_inliers: 8, seed: 1 }).is_empty());
    }
}
