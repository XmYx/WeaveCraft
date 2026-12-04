//! Automatic vocal alignment and doubling.
//!
//! Alignment compares the guide and the dub frame by frame (log band energies and their change,
//! every 10 ms) and finds the cheapest monotonic path between them by dynamic time warping in a
//! band around the diagonal (Sakoe and Chiba 1978). Sync points pin the path where the user says
//! two moments match; protected regions keep the dub's own timing. The path, thinned and
//! smoothed, becomes a time map and the phase vocoder plays the dub through it, so the dub's
//! pitch and character stay its own. Doubling makes a second take from one: a slow, smooth wander
//! in timing and pitch, as a singer's double would have.

use crate::render::{Frame, TimeMap, Vocoder};
use crate::stft::Stft;
use crate::{at, clean};

/// Alignment settings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Options {
    /// How tightly the dub follows the guide, 0..1 (1 = exactly).
    pub tightness: f64,
    /// (guide, dub) seconds that must line up.
    pub sync: Vec<(f64, f64)>,
    /// Dub time ranges (seconds) whose timing stays as recorded.
    pub protect: Vec<(f64, f64)>,
}

const BANDS: usize = 24;
/// Feature frames per second.
const FPS: f64 = 100.0;

fn features(x: &[f32], sr: u32) -> Vec<[f32; BANDS * 2]> {
    let hop = (f64::from(sr) / FPS) as usize;
    let stft = Stft::new((hop * 4).next_power_of_two(), 4);
    let n = stft.n();
    let bins = n / 2 + 1;
    let frames = x.len() / hop.max(1) + 1;
    let (mut re, mut im) = (Vec::new(), Vec::new());
    let mut out: Vec<[f32; BANDS * 2]> = Vec::with_capacity(frames);
    let edges: Vec<usize> =
        (0..=BANDS).map(|b| ((80.0 * (8000.0f64 / 80.0).powf(b as f64 / BANDS as f64)) * n as f64 / f64::from(sr)) as usize).map(|k| k.min(bins)).collect();
    let mut prev = [0.0f32; BANDS];
    for t in 0..frames {
        stft.frame_at(x, (t * hop) as i64, &mut re, &mut im);
        let mut f = [0.0f32; BANDS * 2];
        for b in 0..BANDS {
            let (a, e) = (at_u(&edges, b), at_u(&edges, b + 1).max(at_u(&edges, b) + 1));
            let p: f32 = (a..e).map(|k| at(&re, k).powi(2) + at(&im, k).powi(2)).sum();
            let l = (p + 1e-9).ln();
            if let Some(v) = f.get_mut(b) {
                *v = l;
            }
        }
        // normalise each frame (loudness differences between takes do not matter) and add deltas
        let mean = f.iter().take(BANDS).sum::<f32>() / BANDS as f32;
        for b in 0..BANDS {
            let v = f.get(b).copied().unwrap_or(0.0) - mean;
            let d = v - prev.get(b).copied().unwrap_or(0.0);
            if let Some(x) = f.get_mut(b) {
                *x = v;
            }
            if let Some(x) = f.get_mut(BANDS + b) {
                *x = d * 0.5;
            }
            if let Some(p) = prev.get_mut(b) {
                *p = v;
            }
        }
        out.push(f);
    }
    out
}

fn at_u(v: &[usize], i: usize) -> usize {
    v.get(i).copied().unwrap_or(0)
}

fn dist(a: &[f32; BANDS * 2], b: &[f32; BANDS * 2]) -> f32 {
    a.iter().zip(b).map(|(x, y)| (x - y).abs()).sum()
}

/// The DTW path from (g0, d0) to (g1, d1) (feature frames, ends included), within a band of
/// `width` frames around the straight line between them.
fn dtw(g: &[[f32; BANDS * 2]], d: &[[f32; BANDS * 2]], from: (usize, usize), to: (usize, usize), width: usize) -> Vec<(usize, usize)> {
    let (g0, d0) = from;
    let (g1, d1) = (to.0.max(g0), to.1.max(d0));
    let rows = g1 - g0 + 1;
    let slope = (d1 - d0) as f64 / (rows - 1).max(1) as f64;
    let span = 2 * width + 1;
    let lo = |i: usize| -> i64 { (d0 as f64 + i as f64 * slope).round() as i64 - width as i64 };
    let mut cost = vec![f32::INFINITY; rows * span];
    let mut from_dir = vec![0u8; rows * span]; // 0 diag, 1 up (guide), 2 left (dub)
    let cell = |i: usize, j: i64| -> Option<usize> {
        let o = j - lo(i);
        (o >= 0 && (o as usize) < span && j >= d0 as i64 && j <= d1 as i64).then(|| i * span + o as usize)
    };
    for i in 0..rows {
        for o in 0..span {
            let j = lo(i) + o as i64;
            let Some(c) = cell(i, j) else { continue };
            let local = match (g.get(g0 + i), d.get(j as usize)) {
                (Some(a), Some(b)) => dist(a, b),
                _ => 1e3,
            };
            if i == 0 && j == d0 as i64 {
                cost[c] = local;
                continue;
            }
            let mut best = (f32::INFINITY, 0u8);
            if i > 0
                && let Some(p) = cell(i - 1, j - 1)
            {
                best = (cost[p] + local * 2.0, 0);
            }
            if i > 0
                && let Some(p) = cell(i - 1, j)
                && cost[p] + local < best.0
            {
                best = (cost[p] + local, 1);
            }
            if let Some(p) = cell(i, j - 1)
                && cost[p] + local < best.0
            {
                best = (cost[p] + local, 2);
            }
            cost[c] = best.0;
            from_dir[c] = best.1;
        }
    }
    // walk back from the end
    let mut path = Vec::new();
    let (mut i, mut j) = (rows - 1, d1 as i64);
    let mut guard = rows + (d1 - d0) + 2;
    while guard > 0 {
        guard -= 1;
        path.push((g0 + i, j.max(0) as usize));
        if i == 0 && j <= d0 as i64 {
            break;
        }
        let dir = cell(i, j).map_or(0, |c| from_dir.get(c).copied().unwrap_or(0));
        match dir {
            0 if i > 0 => {
                i -= 1;
                j -= 1;
            }
            1 if i > 0 => i -= 1,
            _ if j > d0 as i64 => j -= 1,
            _ if i > 0 => i -= 1,
            _ => break,
        }
    }
    path.reverse();
    path
}

/// `dub` played in time with `guide`; the result is as long as the guide.
pub fn align(guide: &[f32], dub: &[f32], sample_rate: u32, opts: &Options) -> Vec<f32> {
    let sr = crate::rate(sample_rate);
    let (guide, dub) = (crate::clip(guide, sr), crate::clip(dub, sr));
    let (gf, df) = (features(&guide, sr), features(&dub, sr));
    if gf.len() < 2 || df.len() < 2 {
        return dub;
    }
    // sync points split the path into pieces
    let mut pins: Vec<(usize, usize)> = vec![(0, 0)];
    let mut sync = opts.sync.clone();
    sync.retain(|(a, b)| a.is_finite() && b.is_finite());
    sync.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (g, d) in sync {
        let p = ((g * FPS).round().max(0.0) as usize, (d * FPS).round().max(0.0) as usize);
        if let Some(last) = pins.last()
            && p.0 > last.0
            && p.1 > last.1
            && p.0 < gf.len() - 1
            && p.1 < df.len() - 1
        {
            pins.push(p);
        }
    }
    pins.push((gf.len() - 1, df.len() - 1));
    let mut path: Vec<(usize, usize)> = Vec::new();
    for w in pins.windows(2) {
        if let (Some(a), Some(b)) = (w.first(), w.get(1)) {
            let width = ((b.0 - a.0).max(b.1 - a.1) / 4).clamp(20, 300);
            let piece = dtw(&gf, &df, *a, *b, width);
            path.extend(piece.into_iter().skip(usize::from(!path.is_empty())));
        }
    }
    let tight = if opts.tightness.is_finite() { opts.tightness.clamp(0.0, 1.0) } else { 1.0 };
    let hop = f64::from(sr) / FPS;
    let protected = |dub_s: f64| opts.protect.iter().any(|(a, b)| dub_s >= *a && dub_s <= *b);
    // anchors every 50 ms of guide time: (dub source, guide output), blended toward the straight
    // line by (1 - tightness), held straight through protected regions
    let ratio = df.len() as f64 / gf.len() as f64;
    let mut anchors = Vec::new();
    let mut last_dub = -1.0f64;
    let mut offset: Option<f64> = None;
    for (g, d) in path.iter().copied().step_by(5) {
        let (gs, ds) = (g as f64 * hop, d as f64 * hop);
        let straight = gs * ratio;
        let mut src = ds * tight + straight * (1.0 - tight);
        if protected(src / f64::from(sr)) {
            let off = *offset.get_or_insert(src - gs);
            src = gs + off;
        } else {
            offset = None;
        }
        if src > last_dub {
            anchors.push((src, gs));
            last_dub = src;
        }
    }
    let map = TimeMap::new(anchors, dub.len() as f64);
    let v = Vocoder::new(sr);
    v.render(&dub, guide.len(), |c| Frame::plain(map.source(c)))
}

/// A double of `x`: the same performance with a slow wander of up to `amount` × 25 ms in timing
/// and `amount` × 12 cents in pitch, repeatable for a `seed`.
pub fn double(x: &[f32], sample_rate: u32, amount: f64, seed: u64) -> Vec<f32> {
    let sr = crate::rate(sample_rate);
    let x = crate::clip(x, sr);
    let a = if amount.is_finite() { amount.clamp(0.0, 2.0) } else { 1.0 };
    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut rnd = move || {
        s ^= s >> 12;
        s ^= s << 25;
        s ^= s >> 27;
        (s.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
    };
    // smooth random curves: a new target every 300 ms, cosine-interpolated
    let step = f64::from(sr) * 0.3;
    let knots = (x.len() as f64 / step) as usize + 3;
    let tk: Vec<f64> = (0..knots).map(|_| rnd()).collect();
    let pk: Vec<f64> = (0..knots).map(|_| rnd()).collect();
    let smooth = |k: &[f64], pos: f64| -> f64 {
        let i = (pos / step).floor().max(0.0) as usize;
        let f = pos / step - i as f64;
        let w = 0.5 - 0.5 * (std::f64::consts::PI * f).cos();
        let (p, q) = (k.get(i).copied().unwrap_or(0.0), k.get(i + 1).copied().unwrap_or(0.0));
        p + (q - p) * w
    };
    let v = Vocoder::new(sr);
    let wander = 0.025 * f64::from(sr) * a;
    let out = v.render(&x, x.len(), |c| Frame {
        src: (c + smooth(&tk, c) * wander).max(0.0),
        ratio: 2f64.powf(smooth(&pk, c) * 0.12 * a / 12.0),
        formant: 1.0,
        gain: 1.0,
        f0: 0.0,
    });
    out.into_iter().map(clean).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;

    fn phrase(offset: usize) -> Vec<f32> {
        let mut x = vec![0.0f32; offset];
        for (i, f) in [220.0, 330.0, 262.0, 392.0].iter().enumerate() {
            x.extend(tone(|_| *f, 0.25 + 0.05 * i as f64, 0.4));
            x.extend(vec![0.0; 4800]);
        }
        x
    }

    #[test]
    fn a_late_dub_is_pulled_into_time() {
        let guide = phrase(4800);
        let dub = phrase(4800 + 3360); // 70 ms late
        let before = corr(&guide, &dub);
        let y = align(&guide, &dub, 48_000, &Options { tightness: 1.0, ..Options::default() });
        assert_eq!(y.len(), guide.len());
        let after = corr(&guide, &y);
        assert!(after > 0.8 && after > before + 0.2, "{before} -> {after}");
    }

    #[test]
    fn zero_tightness_and_protected_regions_keep_the_dub_timing() {
        let guide = phrase(4800);
        let dub = phrase(4800 + 3360);
        let y = align(&guide, &dub, 48_000, &Options { tightness: 0.0, ..Options::default() });
        assert!(corr(&y, &dub) > 0.9, "{}", corr(&y, &dub));
        let y = align(&guide, &dub, 48_000, &Options { tightness: 1.0, protect: vec![(0.0, 100.0)], ..Options::default() });
        assert!(corr(&y, &dub) > 0.9);
    }

    #[test]
    fn a_double_is_close_but_not_identical() {
        let x = tone(|_| 220.0, 1.0, 0.4);
        let d = double(&x, 48_000, 1.0, 3);
        assert_eq!(d.len(), x.len());
        let c = corr(&x, &d);
        assert!(c < 0.99, "{c}");
        assert!((crate::rms(&d) / crate::rms(&x) - 1.0).abs() < 0.2);
        assert_eq!(double(&x, 48_000, 1.0, 3), d);
    }

    #[test]
    fn hostile_input() {
        let y = align(&[f32::NAN; 10], &[1.0; 3], 48_000, &Options { tightness: f64::NAN, sync: vec![(f64::NAN, 1.0)], protect: vec![] });
        assert!(y.iter().all(|v| v.is_finite()));
    }
}
