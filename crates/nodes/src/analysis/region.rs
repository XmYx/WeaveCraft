//! Shaped selections on the spectrogram and the layers they lift out: a box, a lasso, brush
//! strokes, a note's harmonics or the transients in a stretch, each turned into a time and
//! frequency mask over the short-time spectrum. The part the mask keeps plus the rest is exactly
//! the clip again (the masks are 0 or 1 and the transform is perfectly reconstructing), so a
//! layer cut out of a recording mixes back to the recording.

use std::ops::Range;

use weavecraft_spectral::stft::{Spec, Stft};

use super::scale::FreqScale;
use super::select::Selection;

/// The most points a lasso or brush keeps.
pub const MAX_POINTS: usize = 4096;
/// The most harmonics a harmonic selection follows.
pub const MAX_HARMONICS: u32 = 64;

/// One brush dab: a rectangle in time and frequency.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Dab {
    /// Centre, seconds.
    pub t: f64,
    /// Half its width, seconds.
    pub rt: f64,
    pub low: f64,
    pub high: f64,
}

/// What inside the selection's box is selected.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Shape {
    /// The whole box.
    #[default]
    Box,
    /// The inside of a closed outline of (seconds, Hz) points, drawn on `scale`.
    Lasso { points: Vec<(f64, f64)>, scale: FreqScale },
    /// Painted dabs.
    Brush { dabs: Vec<Dab> },
    /// The strongest pitch in the box's band, frame by frame, and its overtones up to `count`,
    /// each `cents` wide either side.
    Harmonic { count: u32, cents: f64 },
    /// The onsets in the box: frames whose spectral rise in the band stands out by
    /// `sensitivity` (lower finds more), and the two frames after each.
    Transient { sensitivity: f64 },
}

impl Shape {
    /// The English name (the app translates it).
    pub fn label(&self) -> &'static str {
        match self {
            Shape::Box => "Box",
            Shape::Lasso { .. } => "Lasso",
            Shape::Brush { .. } => "Brush",
            Shape::Harmonic { .. } => "Harmonics",
            Shape::Transient { .. } => "Transients",
        }
    }

    /// This shape with its numbers held to sane ranges and its point lists capped.
    pub fn sanitised(&self) -> Shape {
        let ok = |v: f64| v.is_finite();
        match self {
            Shape::Box => Shape::Box,
            Shape::Lasso { points, scale } => {
                Shape::Lasso { points: points.iter().copied().filter(|(t, f)| ok(*t) && ok(*f)).take(MAX_POINTS).collect(), scale: *scale }
            }
            Shape::Brush { dabs } => Shape::Brush {
                dabs: dabs
                    .iter()
                    .copied()
                    .filter(|d| ok(d.t) && ok(d.rt) && ok(d.low) && ok(d.high))
                    .take(MAX_POINTS)
                    .map(|d| Dab { rt: d.rt.clamp(0.0, 10.0), ..d })
                    .collect(),
            },
            Shape::Harmonic { count, cents } => {
                Shape::Harmonic { count: (*count).clamp(1, MAX_HARMONICS), cents: if ok(*cents) { cents.clamp(5.0, 300.0) } else { 50.0 } }
            }
            Shape::Transient { sensitivity } => Shape::Transient { sensitivity: if ok(*sensitivity) { sensitivity.clamp(0.5, 10.0) } else { 2.0 } },
        }
    }
}

/// True when (x, y) is inside the closed polygon `poly` (even-odd rule).
fn inside(poly: &[(f64, f64)], x: f64, y: f64) -> bool {
    let mut c = false;
    let n = poly.len();
    for i in 0..n {
        let (xi, yi) = poly[i];
        let (xj, yj) = poly[(i + n - 1) % n];
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            c = !c;
        }
    }
    c
}

/// The mask (`frames × bins`, 0 or 1) of `shape` within `sel` over `spec`, the spectrum of a
/// stretch of audio that starts at `origin` seconds.
pub fn mask(spec: &Spec, sr: u32, origin: f64, sel: &Selection, shape: &Shape) -> Vec<f32> {
    let (frames, bins) = (spec.frames, spec.bins);
    let frame_time = |t: usize| origin + (t * spec.hop) as f64 / f64::from(sr.max(1));
    let hz = |k: usize| spec.freq(k, sr);
    let in_time = |t: usize| (sel.start..=sel.end).contains(&frame_time(t));
    let in_band = |k: usize| (sel.low..=sel.high).contains(&hz(k));
    let mut m = vec![0.0f32; frames * bins];
    let mut set = |t: usize, k: usize| {
        if let Some(v) = m.get_mut(t * bins + k) {
            *v = 1.0;
        }
    };
    match shape.sanitised() {
        Shape::Box => {
            for t in (0..frames).filter(|t| in_time(*t)) {
                for k in (0..bins).filter(|k| in_band(*k)) {
                    set(t, k);
                }
            }
        }
        Shape::Lasso { points, scale } => {
            if points.len() < 3 {
                return m;
            }
            let poly: Vec<(f64, f64)> = points.iter().map(|(t, f)| (*t, scale.warp(*f))).collect();
            for t in (0..frames).filter(|t| in_time(*t)) {
                for k in (0..bins).filter(|k| in_band(*k)) {
                    if inside(&poly, frame_time(t), scale.warp(hz(k))) {
                        set(t, k);
                    }
                }
            }
        }
        Shape::Brush { dabs } => {
            for t in (0..frames).filter(|t| in_time(*t)) {
                let at = frame_time(t);
                let here: Vec<&Dab> = dabs.iter().filter(|d| (at - d.t).abs() <= d.rt).collect();
                for k in 0..bins {
                    let f = hz(k);
                    if here.iter().any(|d| (d.low..=d.high).contains(&f)) {
                        set(t, k);
                    }
                }
            }
        }
        Shape::Harmonic { count, cents } => {
            let lo = spec.bin(sel.low, sr);
            let hi = spec.bin(sel.high, sr).max(lo);
            let step = f64::from(sr) / spec.n.max(1) as f64;
            let ratio = 2f64.powf(cents / 1200.0);
            for t in (0..frames).filter(|t| in_time(*t)) {
                let Some(peak) = (lo..=hi).max_by(|a, b| spec.mag(t, *a).total_cmp(&spec.mag(t, *b))) else { continue };
                let floor = (0..bins).map(|k| spec.mag(t, k)).fold(0.0f32, f32::max) * 0.01;
                if peak == 0 || spec.mag(t, peak) <= floor || spec.mag(t, peak) <= 1e-9 {
                    continue;
                }
                // parabolic interpolation of the peak for a finer fundamental
                let (a, b, c) = (spec.mag(t, peak - 1), spec.mag(t, peak), spec.mag(t, peak + 1));
                let d = a - 2.0 * b + c;
                let off = if d.abs() > 1e-12 { (0.5 * (a - c) / d).clamp(-0.5, 0.5) } else { 0.0 };
                let f0 = (peak as f64 + f64::from(off)) * step;
                for h in 1..=count {
                    let fh = f0 * f64::from(h);
                    let (a, b) = ((fh / ratio).min(fh - step), (fh * ratio).max(fh + step));
                    for k in spec.bin(a, sr)..=spec.bin(b, sr) {
                        if k < bins && hz(k) <= f64::from(sr) / 2.0 {
                            set(t, k);
                        }
                    }
                }
            }
        }
        Shape::Transient { sensitivity } => {
            let band: Vec<usize> = (0..bins).filter(|k| in_band(*k)).collect();
            let flux: Vec<f32> =
                (0..frames).map(|t| if t == 0 { 0.0 } else { band.iter().map(|k| (spec.mag(t, *k) - spec.mag(t - 1, *k)).max(0.0)).sum::<f32>() }).collect();
            let inner: Vec<f32> = (0..frames).filter(|t| in_time(*t)).filter_map(|t| flux.get(t).copied()).collect();
            let mut sorted = inner.clone();
            sorted.sort_by(f32::total_cmp);
            let median = sorted.get(sorted.len() / 2).copied().unwrap_or(0.0);
            let mut dev: Vec<f32> = inner.iter().map(|v| (v - median).abs()).collect();
            dev.sort_by(f32::total_cmp);
            let mad = dev.get(dev.len() / 2).copied().unwrap_or(0.0).max(1e-9);
            let threshold = median + sensitivity as f32 * 3.0 * mad;
            for t in (0..frames).filter(|t| in_time(*t)) {
                let onset = flux.get(t).is_some_and(|f| *f > threshold && *f >= flux.get(t.wrapping_sub(1)).copied().unwrap_or(0.0));
                if onset {
                    for u in t.saturating_sub(1)..(t + 3).min(frames) {
                        for k in &band {
                            set(u, *k);
                        }
                    }
                }
            }
        }
    }
    m
}

/// The part of `clip` that `shape` within `sel` selects, over the returned sample range (the
/// selection with a transform's length of margin); `clip[range] - part` is everything else.
/// `None` when the selection covers no samples.
pub fn split(clip: &[f32], sample_rate: u32, sel: &Selection, shape: &Shape) -> Option<(Range<usize>, Vec<f32>)> {
    let sr = weavecraft_spectral::rate(sample_rate);
    let inner = sel.samples(f64::from(sr), clip.len());
    if inner.is_empty() {
        return None;
    }
    let stft = Stft::for_rate(sr);
    let margin = stft.n();
    let range = inner.start.saturating_sub(margin)..(inner.end + margin).min(clip.len());
    let seg: Vec<f32> = clip.get(range.clone())?.iter().map(|v| weavecraft_spectral::clean(*v)).collect();
    let spec = stft.analyse(&seg);
    let m = mask(&spec, sr, range.start as f64 / f64::from(sr), sel, shape);
    let mut part = stft.synthesise(&spec.masked(&m));
    part.resize(seg.len(), 0.0);
    Some((range, part))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;

    fn sine(hz: f64, amp: f64, secs: f64) -> Vec<f32> {
        (0..(secs * f64::from(SR)) as usize).map(|k| (amp * (std::f64::consts::TAU * hz * k as f64 / f64::from(SR)).sin()) as f32).collect()
    }

    fn mix(a: &[f32], b: &[f32]) -> Vec<f32> {
        a.iter().zip(b).map(|(x, y)| x + y).collect()
    }

    fn rms(x: &[f32]) -> f64 {
        (x.iter().map(|v| f64::from(v * v)).sum::<f64>() / x.len().max(1) as f64).sqrt()
    }

    /// The level of `hz` in `x`, by correlation with a sine and a cosine.
    fn level_at(x: &[f32], hz: f64) -> f64 {
        let (mut c, mut s) = (0.0f64, 0.0f64);
        for (k, v) in x.iter().enumerate() {
            let ph = std::f64::consts::TAU * hz * k as f64 / f64::from(SR);
            c += f64::from(*v) * ph.cos();
            s += f64::from(*v) * ph.sin();
        }
        2.0 * (c * c + s * s).sqrt() / x.len().max(1) as f64
    }

    #[test]
    fn a_box_lifts_out_its_band_and_the_rest_sums_back() {
        let x = mix(&sine(300.0, 0.3, 1.0), &sine(3_000.0, 0.3, 1.0));
        let sel = Selection::new(0.2, 0.8, 2_000.0, 4_000.0);
        let (r, part) = split(&x, SR, &sel, &Shape::Box).unwrap();
        let mid = (24_000 - r.start)..(26_000 - r.start);
        assert!((level_at(&part[mid.clone()], 3_000.0) - 0.3).abs() < 0.03);
        assert!(level_at(&part[mid.clone()], 300.0) < 0.01);
        let rest: Vec<f32> = x[r.clone()].iter().zip(&part).map(|(a, b)| a - b).collect();
        assert!(level_at(&rest[mid], 3_000.0) < 0.03, "the rest no longer has it");
    }

    #[test]
    fn harmonics_follow_a_gliding_note_and_leave_another_tone() {
        // a note gliding from 200 to 260 Hz with five overtones, over a steady 1700 Hz tone above them
        let n = SR as usize;
        let mut ph = 0.0f64;
        let note: Vec<f32> = (0..n)
            .map(|k| {
                let f = 200.0 + 60.0 * k as f64 / n as f64;
                ph += std::f64::consts::TAU * f / f64::from(SR);
                ((1..=5).map(|h| (ph * f64::from(h)).sin() / f64::from(h)).sum::<f64>() * 0.2) as f32
            })
            .collect();
        let other = sine(1_700.0, 0.2, 1.0);
        let x = mix(&note, &other);
        let sel = Selection::new(0.1, 0.9, 150.0, 300.0);
        let (r, part) = split(&x, SR, &sel, &Shape::Harmonic { count: 5, cents: 60.0 }).unwrap();
        let mid = (12_000 - r.start)..(36_000 - r.start);
        assert!(level_at(&part[mid.clone()], 1_700.0) < 0.05, "the other tone stays out: {}", level_at(&part[mid.clone()], 1_700.0));
        let kept = rms(&part[mid.clone()]);
        let note_rms = rms(&note[12_000..36_000]);
        assert!(kept > 0.7 * note_rms, "the note and its overtones come with it: {kept} of {note_rms}");
    }

    #[test]
    fn transients_pick_the_hits_and_not_the_held_tone() {
        let mut x = sine(440.0, 0.2, 1.0);
        for hit in [12_000usize, 30_000] {
            for k in 0..400 {
                x[hit + k] += (0.8 * (-(k as f64) / 60.0).exp() * if k % 2 == 0 { 1.0 } else { -1.0 }) as f32;
            }
        }
        let sel = Selection::new(0.0, 1.0, 0.0, 24_000.0);
        let (r, part) = split(&x, SR, &sel, &Shape::Transient { sensitivity: 2.0 }).unwrap();
        assert_eq!(r.start, 0);
        let near = rms(&part[11_800..12_600]);
        let between = rms(&part[18_000..24_000]);
        assert!(near > 4.0 * between.max(1e-6), "hits {near}, held tone {between}");
    }

    #[test]
    fn a_lasso_and_brush_select_only_inside_their_outline() {
        let x = mix(&sine(500.0, 0.3, 1.0), &sine(5_000.0, 0.3, 1.0));
        let sel = Selection::new(0.0, 1.0, 0.0, 24_000.0);
        // a triangle around 5 kHz in the middle of the clip, drawn on a log axis
        let lasso = Shape::Lasso { points: vec![(0.3, 3_000.0), (0.7, 3_000.0), (0.5, 9_000.0)], scale: FreqScale::Log };
        let (r, part) = split(&x, SR, &sel, &lasso).unwrap();
        let at = |a: usize, b: usize| &part[a - r.start..b - r.start];
        assert!(level_at(at(23_000, 25_000), 5_000.0) > 0.15, "inside the outline");
        assert!(level_at(at(2_000, 8_000), 5_000.0) < 0.02, "outside it in time");
        assert!(level_at(at(23_000, 25_000), 500.0) < 0.02, "outside it in frequency");
        let brush = Shape::Brush { dabs: vec![Dab { t: 0.5, rt: 0.05, low: 400.0, high: 600.0 }] };
        let (r, part) = split(&x, SR, &sel, &brush).unwrap();
        assert!(level_at(&part[23_500 - r.start..24_500 - r.start], 500.0) > 0.2);
        assert!(level_at(&part[23_500 - r.start..24_500 - r.start], 5_000.0) < 0.02);
        assert!(rms(&part[0..10_000]) < 0.01, "nothing far from the dab");
    }

    #[test]
    fn hostile_shapes_are_tamed() {
        let x = sine(440.0, 0.3, 0.2);
        let sel = Selection::new(0.0, 0.2, 0.0, 24_000.0);
        for shape in [
            Shape::Lasso { points: vec![(f64::NAN, 1.0); 10_000], scale: FreqScale::Mel },
            Shape::Brush { dabs: vec![Dab { t: 0.1, rt: f64::INFINITY, low: -1.0, high: 1e12 }] },
            Shape::Harmonic { count: u32::MAX, cents: f64::NAN },
            Shape::Transient { sensitivity: -5.0 },
        ] {
            let (_, part) = split(&x, SR, &sel, &shape).unwrap();
            assert!(part.iter().all(|v| v.is_finite()));
        }
        assert!(split(&[], SR, &sel, &Shape::Box).is_none());
    }
}
