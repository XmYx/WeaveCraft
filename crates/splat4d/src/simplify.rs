//! Simplifying a clip in independent time sections.
//!
//! The clip is cut into sections of `section_seconds`. Every span is split at the section
//! boundaries, and each section is reduced on its own (so sections could run in parallel and a
//! long clip never needs more than one section's working set):
//!
//! 1. pieces are ranked by contribution (mean over their keys of opacity times projected area);
//! 2. near-duplicates are merged, strongest first: a piece whose representative centre lies within
//!    `merge_distance` of an already kept piece of similar colour is dropped and its opacity is
//!    folded into the kept one (`1 - (1 - a)(1 - b)`), until the section reaches its target;
//! 3. if still above target, the lowest-contribution pieces are dropped.
//!
//! The surviving pieces keep their ids, and pieces of one id that meet at a boundary are joined
//! back into one span, so ids stay continuous across sections.

use std::collections::HashMap;

use crate::clip::{Clip, Key, Track};
use crate::error::{Error, Result, invalid, limit};
use crate::gaussian::{Gaussian, dist2, grid_cell, neighbour_cells, positive_finite};
use crate::limits::{MAX_NEIGHBOUR_CANDIDATES, MAX_SECTIONS};

/// How [`simplify`] reduces a clip.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SimplifyOptions {
    /// Length of each independently processed section in seconds.
    pub section_seconds: f64,
    /// Fraction of each section's splats to keep, `(0, 1]`.
    pub target_ratio: f32,
    /// Largest centre distance at which two splats count as duplicates (0 disables merging).
    pub merge_distance: f32,
    /// Largest linear-RGB distance at which two splats count as duplicates.
    pub merge_color_distance: f32,
}

impl Default for SimplifyOptions {
    fn default() -> Self {
        SimplifyOptions { section_seconds: 2.0, target_ratio: 0.5, merge_distance: 0.01, merge_color_distance: 0.1 }
    }
}

struct Piece {
    track: Track,
    score: f64,
    mean_opacity: f32,
    rep: Gaussian,
}

/// Reduce `clip` to about `target_ratio` of its splats per section. `progress(done, total)` is
/// called before each section; returning `false` cancels with [`Error::Cancelled`].
pub fn simplify(clip: &Clip, options: &SimplifyOptions, progress: &mut dyn FnMut(usize, usize) -> bool) -> Result<Clip> {
    clip.validate()?;
    if !positive_finite(options.section_seconds) {
        return Err(invalid("section_seconds must be finite and positive"));
    }
    let ratio = options.target_ratio;
    if !ratio.is_finite() || ratio <= 0.0 || ratio > 1.0 {
        return Err(invalid("target_ratio must be in (0, 1]"));
    }
    let merge = options.merge_distance;
    if !merge.is_finite() || merge < 0.0 {
        return Err(invalid("merge_distance must be finite and not negative"));
    }
    let color2 = if options.merge_color_distance.is_finite() { options.merge_color_distance.max(0.0).powi(2) } else { 0.0 };
    let span = clip.tracks.iter().map(|t| t.end).fold(clip.duration, f64::max);
    let sections = (span / options.section_seconds).ceil().max(1.0);
    if sections > MAX_SECTIONS as f64 {
        return Err(limit(format!("{sections} sections, at most {MAX_SECTIONS}")));
    }
    let sections = sections as usize;

    let mut kept: Vec<Track> = Vec::new();
    for s in 0..sections {
        if !progress(s, sections) {
            return Err(Error::Cancelled);
        }
        let lo = if s == 0 { f64::NEG_INFINITY } else { s as f64 * options.section_seconds };
        let hi = if s + 1 == sections { f64::INFINITY } else { (s + 1) as f64 * options.section_seconds };
        let pieces: Vec<Piece> = clip.tracks.iter().filter(|t| t.start() < hi && t.end > lo).filter_map(|t| t.slice(lo, hi)).filter_map(piece).collect();
        kept.extend(reduce_section(pieces, ratio, merge, color2));
    }
    progress(sections, sections);

    kept.sort_by(|a, b| a.id.cmp(&b.id).then(a.start().total_cmp(&b.start())));
    let mut joined: Vec<Track> = Vec::with_capacity(kept.len());
    for track in kept {
        if let Some(last) = joined.last_mut().filter(|l| l.id == track.id && l.end == track.start()) {
            if last.keys.last().is_some_and(|k| k.t >= track.start()) {
                last.keys.pop();
            }
            last.keys.extend(track.keys);
            last.end = track.end;
            continue;
        }
        joined.push(track);
    }
    let mut out = Clip::from_tracks(clip.fps, clip.duration, joined)?;
    out.audio.clone_from(&clip.audio);
    Ok(out)
}

fn piece(track: Track) -> Option<Piece> {
    let n = track.keys.len();
    if n == 0 {
        return None;
    }
    let score = track.keys.iter().map(|k| k.g.contribution()).sum::<f64>() / n as f64;
    let mean_opacity = track.keys.iter().map(|k| k.g.opacity).sum::<f32>() / n as f32;
    let rep = track.keys.get(n / 2)?.g;
    Some(Piece { track, score, mean_opacity, rep })
}

fn reduce_section(pieces: Vec<Piece>, ratio: f32, merge: f32, color2: f32) -> Vec<Track> {
    let n = pieces.len();
    if n == 0 {
        return Vec::new();
    }
    // rounded, not ceiled: an f32 ratio widened to f64 lies a hair above its decimal value
    let keep = ((n as f64 * f64::from(ratio)).round() as usize).clamp(1, n);
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| {
        let (pa, pb) = (pieces.get(a), pieces.get(b));
        let sa = pa.map_or(0.0, |p| p.score);
        let sb = pb.map_or(0.0, |p| p.score);
        sb.total_cmp(&sa).then(pa.map(|p| p.track.id).cmp(&pb.map(|p| p.track.id)))
    });
    let mut removed = vec![false; n];
    let mut transmit = vec![1.0f32; n];
    let mut removed_count = 0usize;

    if merge > 0.0 {
        let merge2 = merge * merge;
        let mut grid: HashMap<[i64; 3], Vec<usize>> = HashMap::new();
        for &i in &order {
            if n - removed_count <= keep {
                break;
            }
            let Some(p) = pieces.get(i) else {
                continue;
            };
            let mut target: Option<(f32, usize)> = None;
            let mut examined = 0usize;
            'cells: for cell in neighbour_cells(grid_cell(p.rep.pos, merge)) {
                let Some(list) = grid.get(&cell) else {
                    continue;
                };
                for &j in list {
                    if examined >= MAX_NEIGHBOUR_CANDIDATES {
                        break 'cells;
                    }
                    examined += 1;
                    let Some(q) = pieces.get(j) else {
                        continue;
                    };
                    let d2 = dist2(p.rep.pos, q.rep.pos);
                    if d2 <= merge2 && dist2(p.rep.color, q.rep.color) <= color2 && target.is_none_or(|(bd, bj)| d2 < bd || (d2 == bd && j < bj)) {
                        target = Some((d2, j));
                    }
                }
            }
            match target {
                Some((_, j)) => {
                    if let Some(r) = removed.get_mut(i) {
                        *r = true;
                    }
                    removed_count += 1;
                    if let Some(t) = transmit.get_mut(j) {
                        *t *= 1.0 - p.mean_opacity.clamp(0.0, 1.0);
                    }
                }
                None => grid.entry(grid_cell(p.rep.pos, merge)).or_default().push(i),
            }
        }
    }

    for &i in order.iter().rev() {
        if n - removed_count <= keep {
            break;
        }
        if let Some(r) = removed.get_mut(i).filter(|r| !**r) {
            *r = true;
            removed_count += 1;
        }
    }

    pieces
        .into_iter()
        .zip(removed)
        .zip(transmit)
        .filter(|((_, gone), _)| !gone)
        .map(|((p, _), t)| {
            if t >= 1.0 {
                p.track
            } else {
                let keys =
                    p.track.keys.iter().map(|k| Key { t: k.t, g: Gaussian { opacity: (1.0 - (1.0 - k.g.opacity) * t).clamp(0.0, 1.0), ..k.g } }).collect();
                Track { keys, ..p.track }
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::{BuildOptions, build_clip};
    use crate::clip::tests::splat;
    use crate::compare::similarity_over_time;
    use crate::compare::tests::PointRenderer;

    /// A drifting grid of splats where every splat has a near-duplicate twin.
    fn doubled_clip() -> Clip {
        let frames: Vec<Vec<Gaussian>> = (0..8)
            .map(|f| {
                let mut v = Vec::new();
                for i in 0..10 {
                    for j in 0..10 {
                        let x = -0.9 + i as f32 * 0.2 + f as f32 * 0.01;
                        let y = -0.9 + j as f32 * 0.2;
                        let mut a = splat(x, y, 0.0);
                        a.opacity = 0.5;
                        let mut b = a;
                        b.pos[2] = 0.002;
                        v.push(a);
                        v.push(b);
                    }
                }
                v
            })
            .collect();
        let opts = BuildOptions { max_match_distance: 0.05, smoothing_window: 1, ..BuildOptions::default() };
        build_clip(&frames, 8.0, &opts).unwrap()
    }

    #[test]
    fn simplify_hits_the_target_and_keeps_similarity() {
        let clip = doubled_clip();
        assert_eq!(clip.sample(0.5).len(), 200);
        let mut calls = 0usize;
        let opts = SimplifyOptions { section_seconds: 0.25, target_ratio: 0.5, merge_distance: 0.01, merge_color_distance: 0.1 };
        let small = simplify(&clip, &opts, &mut |_, _| {
            calls += 1;
            true
        })
        .unwrap();
        assert!(calls >= 4);
        for t in [0.1, 0.3, 0.6, 0.9] {
            let n = small.sample(t).len();
            assert!((95..=105).contains(&n), "{n} splats at t={t}");
        }
        // Ids continue across section boundaries: every survivor is one span.
        assert_eq!(small.tracks.len(), small.ids().len());
        let sims = similarity_over_time(&clip, &small, &[0.1, 0.5, 0.9], &PointRenderer, 48, 48).unwrap();
        assert!(sims.iter().all(|(_, s)| *s > 0.9), "{sims:?}");
    }

    #[test]
    fn simplify_without_merging_drops_weakest() {
        let mut tracks = Vec::new();
        for i in 0..10u32 {
            let mut g = splat(i as f32 * 0.1, 0.0, 0.0);
            g.opacity = 0.1 * (i + 1) as f32;
            tracks.push(Track { id: crate::gaussian::SplatId(i), keys: vec![Key { t: 0.0, g }], end: 1.0 });
        }
        let clip = Clip::from_tracks(10.0, 1.0, tracks).unwrap();
        let opts = SimplifyOptions { merge_distance: 0.0, target_ratio: 0.3, ..SimplifyOptions::default() };
        let small = simplify(&clip, &opts, &mut |_, _| true).unwrap();
        let ids: Vec<u32> = small.ids().into_iter().map(|i| i.0).collect();
        assert_eq!(ids, vec![7, 8, 9]);
    }

    #[test]
    fn cancel_and_hostile_options() {
        let clip = doubled_clip();
        assert!(matches!(simplify(&clip, &SimplifyOptions::default(), &mut |_, _| false), Err(Error::Cancelled)));
        for bad in [
            SimplifyOptions { section_seconds: f64::NAN, ..SimplifyOptions::default() },
            SimplifyOptions { section_seconds: 1.0e-9, ..SimplifyOptions::default() },
            SimplifyOptions { target_ratio: 0.0, ..SimplifyOptions::default() },
            SimplifyOptions { merge_distance: f32::INFINITY, ..SimplifyOptions::default() },
        ] {
            assert!(simplify(&clip, &bad, &mut |_, _| true).is_err());
        }
    }
}
