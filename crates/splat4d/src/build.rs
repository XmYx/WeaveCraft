//! Building a 4D clip from per-frame splat sets.
//!
//! Frame to frame, splats are matched by nearest neighbour in a uniform grid whose pitch is the
//! match distance. The cost of a pair is the squared distance between centres plus the squared,
//! weighted distance between colours; a pair is only considered when the centres are within
//! `max_match_distance`, and it is accepted only when each is the other's best candidate (mutual
//! best). Matched splats carry their id forward; unmatched ones are born (new id) or die. Births
//! and deaths get a short opacity fade between frames, so frame times show the input exactly.
//! Finally each id's positions, scales and colours are smoothed along its track with a centred
//! moving average whose window shrinks symmetrically at the ends (so linear motion is kept exact).

use std::collections::HashMap;

use crate::clip::{Clip, Key, Track, check_fps_duration, check_frames};
use crate::error::{Result, invalid};
use crate::gaussian::{Gaussian, SplatId, add3, dist2, grid_cell, lerp, neighbour_cells, scale3};
use crate::limits::MAX_NEIGHBOUR_CANDIDATES;

/// Largest smoothing window accepted (in frames).
pub const MAX_SMOOTHING_WINDOW: usize = 63;

/// How [`build_clip`] tracks and smooths.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BuildOptions {
    /// Farthest a splat may move between two frames and still be the same splat.
    pub max_match_distance: f32,
    /// Weight of the linear-RGB colour distance against the position distance.
    pub color_weight: f32,
    /// Moving-average window in frames (1 disables smoothing).
    pub smoothing_window: usize,
    /// How much of the smoothed value is used, `0..=1`.
    pub smoothing_strength: f32,
    /// Length of the birth and death opacity fades in seconds (at most one frame).
    pub fade_seconds: f64,
}

impl Default for BuildOptions {
    fn default() -> Self {
        BuildOptions { max_match_distance: 0.05, color_weight: 0.5, smoothing_window: 5, smoothing_strength: 0.5, fade_seconds: 0.02 }
    }
}

struct Building {
    id: SplatId,
    first_frame: usize,
    keys: Vec<Key>,
}

/// Grid over a set of positions; `cell` is positive and finite.
struct Grid {
    cell: f32,
    cells: HashMap<[i64; 3], Vec<u32>>,
}

impl Grid {
    fn new(points: &[Gaussian], cell: f32) -> Grid {
        let mut cells: HashMap<[i64; 3], Vec<u32>> = HashMap::new();
        for (i, g) in points.iter().enumerate() {
            // Frame sizes are bounded far below u32::MAX by `check_frames`.
            cells.entry(grid_cell(g.pos, cell)).or_default().push(i as u32);
        }
        Grid { cell, cells }
    }

    /// The best candidate for `query` among `points`: lowest cost, then lowest index.
    fn best(&self, query: &Gaussian, points: &[Gaussian], max_d2: f32, w2: f32) -> Option<usize> {
        let mut best: Option<(f32, usize)> = None;
        let mut examined = 0usize;
        for cell in neighbour_cells(grid_cell(query.pos, self.cell)) {
            let Some(list) = self.cells.get(&cell) else {
                continue;
            };
            for &j in list {
                if examined >= MAX_NEIGHBOUR_CANDIDATES {
                    return best.map(|(_, j)| j);
                }
                examined += 1;
                let j = j as usize;
                let Some(p) = points.get(j) else {
                    continue;
                };
                let d2 = dist2(p.pos, query.pos);
                if d2 > max_d2 {
                    continue;
                }
                let cost = d2 + w2 * dist2(p.color, query.color);
                if best.is_none_or(|(c, bj)| cost < c || (cost == c && j < bj)) {
                    best = Some((cost, j));
                }
            }
        }
        best.map(|(_, j)| j)
    }
}

/// Build a tracked clip from per-frame splats shown at `fps`.
///
/// Splats with a non-finite centre are dropped; other fields are sanitized. Ids are assigned in
/// order of first appearance (frame, then index), so the result is deterministic.
pub fn build_clip(frames: &[Vec<Gaussian>], fps: f64, options: &BuildOptions) -> Result<Clip> {
    check_frames(frames)?;
    let duration = frames.len() as f64 / fps;
    check_fps_duration(fps, duration)?;
    let d = options.max_match_distance;
    if !d.is_finite() || !(1.0e-6..=1.0e6).contains(&d) {
        return Err(invalid(format!("max_match_distance {d} is not in [1e-6, 1e6]")));
    }
    let w = options.color_weight;
    if !w.is_finite() || !(0.0..=1.0e6).contains(&w) {
        return Err(invalid(format!("color_weight {w} is not in [0, 1e6]")));
    }
    let strength = if options.smoothing_strength.is_finite() { options.smoothing_strength.clamp(0.0, 1.0) } else { 0.0 };
    let window = options.smoothing_window.clamp(1, MAX_SMOOTHING_WINDOW);
    let dt = 1.0 / fps;
    let fade = if options.fade_seconds.is_finite() { options.fade_seconds.clamp(0.0, dt) } else { 0.0 };
    let (max_d2, w2) = (d * d, w * w);

    let mut tracks: Vec<Building> = Vec::new();
    let mut prev: Vec<Gaussian> = Vec::new();
    let mut prev_tracks: Vec<usize> = Vec::new();
    for (k, frame) in frames.iter().enumerate() {
        let t = k as f64 * dt;
        let cur: Vec<Gaussian> = frame.iter().filter_map(Gaussian::sanitized).collect();
        let prev_grid = Grid::new(&prev, d);
        let cur_grid = Grid::new(&cur, d);
        let best_prev: Vec<Option<usize>> = cur.iter().map(|g| prev_grid.best(g, &prev, max_d2, w2)).collect();
        let best_cur: Vec<Option<usize>> = prev.iter().map(|g| cur_grid.best(g, &cur, max_d2, w2)).collect();
        let mut next_tracks = Vec::with_capacity(cur.len());
        for (j, g) in cur.iter().enumerate() {
            let matched = best_prev.get(j).copied().flatten().filter(|&i| best_cur.get(i).copied().flatten() == Some(j));
            let track_index = match matched.and_then(|i| prev_tracks.get(i).copied()) {
                Some(ti) => ti,
                None => {
                    let id = u32::try_from(tracks.len()).map_err(|_| invalid("more tracks than ids"))?;
                    tracks.push(Building { id: SplatId(id), first_frame: k, keys: Vec::new() });
                    tracks.len() - 1
                }
            };
            if let Some(tr) = tracks.get_mut(track_index) {
                tr.keys.push(Key { t, g: *g });
            }
            next_tracks.push(track_index);
        }
        prev = cur;
        prev_tracks = next_tracks;
    }

    let last_frame = frames.len().saturating_sub(1);
    let mut out = Vec::with_capacity(tracks.len());
    for mut tr in tracks {
        smooth(&mut tr.keys, window, strength);
        let (Some(first), Some(last)) = (tr.keys.first().copied(), tr.keys.last().copied()) else {
            continue;
        };
        let frames_alive = tr.keys.len();
        let end_frame = tr.first_frame + frames_alive - 1;
        let mut keys = Vec::with_capacity(frames_alive + 2);
        if tr.first_frame > 0 && fade > 0.0 {
            keys.push(Key { t: first.t - fade, g: Gaussian { opacity: 0.0, ..first.g } });
        }
        keys.append(&mut tr.keys);
        let end = if end_frame >= last_frame {
            duration
        } else if fade > 0.0 {
            keys.push(Key { t: last.t + fade, g: Gaussian { opacity: 0.0, ..last.g } });
            last.t + fade
        } else {
            last.t + dt
        };
        out.push(Track { id: tr.id, keys, end });
    }
    Clip::from_tracks(fps, duration, out)
}

/// Centred moving average of positions, scales and colours, blended in by `strength`.
fn smooth(keys: &mut [Key], window: usize, strength: f32) {
    let half = window / 2;
    if half == 0 || strength <= 0.0 || keys.len() < 3 {
        return;
    }
    let original: Vec<Gaussian> = keys.iter().map(|k| k.g).collect();
    let n = original.len();
    for (i, key) in keys.iter_mut().enumerate() {
        let h = half.min(i).min(n - 1 - i);
        if h == 0 {
            continue;
        }
        let Some(span) = original.get(i - h..=i + h) else {
            continue;
        };
        let inv = 1.0 / span.len() as f32;
        let mut pos = [0.0f32; 3];
        let mut scale = [0.0f32; 3];
        let mut color = [0.0f32; 3];
        for g in span {
            pos = add3(pos, g.pos);
            scale = add3(scale, g.scale);
            color = add3(color, g.color);
        }
        let (pos, scale, color) = (scale3(pos, inv), scale3(scale, inv), scale3(color, inv));
        let g = &mut key.g;
        for (v, m) in g.pos.iter_mut().zip(pos).chain(g.scale.iter_mut().zip(scale)).chain(g.color.iter_mut().zip(color)) {
            *v = lerp(*v, m, strength);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::tests::splat;

    fn cloud(offset: f32) -> Vec<Gaussian> {
        let mut v = Vec::new();
        for i in 0..5 {
            for j in 0..5 {
                for k in 0..5 {
                    v.push(splat(i as f32 * 0.2 + offset, j as f32 * 0.2, k as f32 * 0.2));
                }
            }
        }
        v
    }

    #[test]
    fn translating_cloud_keeps_ids() {
        let frames: Vec<Vec<Gaussian>> = (0..10).map(|f| cloud(f as f32 * 0.02)).collect();
        let clip = build_clip(&frames, 10.0, &BuildOptions::default()).unwrap();
        assert_eq!(clip.tracks.len(), 125);
        let a = clip.sample(0.0);
        let b = clip.sample(0.9);
        assert_eq!(a.len(), 125);
        assert_eq!(a.iter().map(|x| x.0).collect::<Vec<_>>(), b.iter().map(|x| x.0).collect::<Vec<_>>());
        for ((_, ga), (_, gb)) in a.iter().zip(b.iter()) {
            assert!((gb.pos[0] - ga.pos[0] - 0.18).abs() < 1e-4);
            assert!((gb.pos[1] - ga.pos[1]).abs() < 1e-5);
        }
        // Between frames the motion is interpolated.
        let m = clip.sample(0.45);
        assert!((m[0].1.pos[0] - (a[0].1.pos[0] + 0.09)).abs() < 1e-4);
    }

    #[test]
    fn births_and_deaths_fade() {
        let frames = vec![vec![splat(0.0, 0.0, 0.0)], vec![splat(0.0, 0.0, 0.0), splat(5.0, 0.0, 0.0)], vec![splat(5.0, 0.0, 0.0)]];
        let clip = build_clip(&frames, 10.0, &BuildOptions::default()).unwrap();
        assert_eq!(clip.tracks.len(), 2);
        // The newcomer is fully visible on its frame and fading in just before it.
        let born = clip.tracks.iter().find(|t| t.keys.iter().any(|k| k.g.pos[0] > 1.0)).unwrap();
        assert_eq!(born.value_at(0.1).unwrap().opacity, 1.0);
        let fading = born.value_at(0.09).unwrap().opacity;
        assert!(fading > 0.0 && fading < 1.0);
        // The first splat dies after frame 1 and is gone by frame 2.
        let died = clip.tracks.iter().find(|t| t.id != born.id).unwrap();
        assert!(died.value_at(0.2).is_none());
        assert!(died.value_at(0.11).unwrap().opacity < 1.0);
    }

    #[test]
    fn hostile_inputs() {
        assert!(build_clip(&[], 30.0, &BuildOptions::default()).unwrap().tracks.is_empty());
        let frames = vec![vec![Gaussian { pos: [f32::NAN; 3], ..Gaussian::default() }], vec![]];
        assert!(build_clip(&frames, 30.0, &BuildOptions::default()).unwrap().tracks.is_empty());
        let opts = BuildOptions { max_match_distance: f32::NAN, ..BuildOptions::default() };
        assert!(build_clip(&frames, 30.0, &opts).is_err());
        assert!(build_clip(&frames, f64::INFINITY, &BuildOptions::default()).is_err());
        // Thousands of coincident splats stay fast thanks to the candidate cap.
        let pile = vec![vec![splat(0.0, 0.0, 0.0); 4000]; 2];
        let clip = build_clip(&pile, 30.0, &BuildOptions::default()).unwrap();
        assert!(clip.tracks.len() >= 4000);
    }
}
