//! Two helpers that sit around a tracker: `track.prep`, which makes a frame easier to track
//! without ever touching what is shown or rendered, and `track.hold`, which carries tracks
//! through frames where the tracker lost them (off-screen, occluded) by extrapolating their motion.

use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::{Cx, Family, Image, NodeDef, Place, Processor, Setup, TrackPoint, Tracks, Value, count, input, pv, set};

const fn place() -> Place {
    Place { family: Family::Track, workspace: Workspace::Track, clock: Clock::Render }
}

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "track.prep",
            "Tracking Prep",
            place(),
            "Makes a frame easier to track (high-pass, contrast, grade). The pass output is the untouched frame; only the prep output is altered.",
            prep,
        )
        .i("in", K::Texture)
        .o("pass", K::Texture)
        .o("prep", K::Texture)
        .p("highpass", "High-pass radius (px)", 8.0, 0.0, 128.0)
        .p("contrast", "Contrast", 2.0, 0.1, 16.0)
        .p("gamma", "Gamma", 1.0, 0.2, 5.0)
        .p("mono", "Luminance only", 1.0, 0.0, 1.0),
    );
    v.push(
        NodeDef::new(
            "track.hold",
            "Carry Through Occlusion",
            place(),
            "Keeps a track alive across frames the tracker lost, by extrapolating its recent motion; its score fades as the gap grows.",
            hold,
        )
        .i("tracks", K::Track)
        .o("tracks", K::Track)
        .o("lost", K::Control)
        .p("gap", "Longest gap (frames)", 30.0, 0.0, 600.0)
        .p("min_score", "Lost below score", 0.3, 0.0, 1.0)
        .p("damping", "Motion damping", 0.95, 0.0, 1.0),
    );
}

/// A box blur of radius `r` over each colour channel, edges clamped; two running-sum passes.
pub(crate) fn box_blur(img: &Image, r: usize) -> Vec<[f32; 3]> {
    let (w, h) = (img.width as usize, img.height as usize);
    let at = |x: usize, y: usize| img.px.get(y * w + x).copied().unwrap_or([0.0; 4]);
    let n = (2 * r + 1) as f32;
    let mut tmp = vec![[0.0f32; 3]; w * h];
    for y in 0..h {
        let mut acc = [0.0f32; 3];
        for k in 0..=2 * r {
            let p = at(k.saturating_sub(r).min(w - 1), y);
            for (a, v) in acc.iter_mut().zip(p) {
                *a += v;
            }
        }
        for x in 0..w {
            if let Some(t) = tmp.get_mut(y * w + x) {
                *t = [acc[0] / n, acc[1] / n, acc[2] / n];
            }
            let (add, sub) = ((x + r + 1).min(w - 1), x.saturating_sub(r));
            let (a, s) = (at(add, y), at(sub, y));
            for ((t, x), y) in acc.iter_mut().zip(a).zip(s) {
                *t += x - y;
            }
        }
    }
    let mut out = vec![[0.0f32; 3]; w * h];
    for x in 0..w {
        let col = |y: usize| tmp.get(y * w + x).copied().unwrap_or([0.0; 3]);
        let mut acc = [0.0f32; 3];
        for k in 0..=2 * r {
            let p = col(k.saturating_sub(r).min(h - 1));
            for (a, v) in acc.iter_mut().zip(p) {
                *a += v;
            }
        }
        for y in 0..h {
            if let Some(o) = out.get_mut(y * w + x) {
                *o = [acc[0] / n, acc[1] / n, acc[2] / n];
            }
            let (a, s) = (col((y + r + 1).min(h - 1)), col(y.saturating_sub(r)));
            for ((t, x), y) in acc.iter_mut().zip(a).zip(s) {
                *t += x - y;
            }
        }
    }
    out
}

/// The tracking copy of `src`: grade, optional luminance, then high-pass around mid-grey.
pub(crate) fn prepared(src: &Image, radius: usize, contrast: f32, gamma: f32, mono: bool) -> Image {
    let mut out = src.clone();
    let inv_gamma = 1.0 / gamma.max(0.01);
    for p in &mut out.px {
        let mut c = [p[0], p[1], p[2]];
        if mono {
            let l = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
            c = [l; 3];
        }
        for v in &mut c {
            *v = if v.is_finite() { v.clamp(0.0, 64.0).powf(inv_gamma) } else { 0.0 };
        }
        *p = [c[0], c[1], c[2], 1.0];
    }
    if radius > 0 {
        let blur = box_blur(&out, radius.min(out.width.max(out.height) as usize));
        for (p, b) in out.px.iter_mut().zip(&blur) {
            for (v, bv) in p.iter_mut().zip(b) {
                *v = (*v - bv) * contrast + 0.5;
            }
        }
    } else {
        for p in &mut out.px {
            for v in p.iter_mut().take(3) {
                *v = (*v - 0.5) * contrast + 0.5;
            }
        }
    }
    for p in &mut out.px {
        for v in p.iter_mut().take(3) {
            *v = v.clamp(0.0, 1.0);
        }
    }
    out
}

struct Prep;

fn prep(_: &Setup) -> Box<dyn Processor> {
    Box::new(Prep)
}

impl Processor for Prep {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(src) = input(i, 0).texture() else { return };
        let out = prepared(src, count(pv(p, 0), 128), pv(p, 1) as f32, pv(p, 2) as f32, pv(p, 3) >= 0.5);
        // the shown frame is the very same allocation: nothing here can change it
        set(o, 0, Value::Texture(Arc::clone(src)));
        set(o, 1, Value::Texture(Arc::new(out)));
    }
}

/// What the carrier remembers of one track.
struct Held {
    id: u32,
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    score: f32,
    missed: usize,
}

/// The most tracks one carrier follows.
const MAX_HELD: usize = 4096;

#[derive(Default)]
struct Hold {
    held: Vec<Held>,
}

fn hold(_: &Setup) -> Box<dyn Processor> {
    Box::<Hold>::default()
}

impl Processor for Hold {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let gap = count(pv(p, 0), 600);
        let min_score = pv(p, 1) as f32;
        let damping = (pv(p, 2) as f32).clamp(0.0, 1.0);
        let incoming: &[TrackPoint] = input(i, 0).track().map_or(&[], |t| &t.points);
        let good = |q: &TrackPoint| q.x.is_finite() && q.y.is_finite() && (0.0..=1.0).contains(&q.x) && (0.0..=1.0).contains(&q.y) && q.score >= min_score;
        let mut out = Vec::with_capacity(self.held.len().max(incoming.len()));
        let mut lost = 0usize;
        let mut keep = Vec::with_capacity(self.held.len());
        // tracks already followed
        for mut h in self.held.drain(..) {
            match incoming.iter().find(|q| q.id == h.id && good(q)) {
                Some(q) => {
                    h.vx = 0.5 * h.vx + 0.5 * (q.x - h.x);
                    h.vy = 0.5 * h.vy + 0.5 * (q.y - h.y);
                    (h.x, h.y, h.score, h.missed) = (q.x, q.y, q.score, 0);
                    out.push(*q);
                    keep.push(h);
                }
                None => {
                    h.missed += 1;
                    if h.missed > gap {
                        continue;
                    }
                    h.x = (h.x + h.vx).clamp(-2.0, 3.0);
                    h.y = (h.y + h.vy).clamp(-2.0, 3.0);
                    h.vx *= damping;
                    h.vy *= damping;
                    lost += 1;
                    let fade = 1.0 - h.missed as f32 / (gap + 1) as f32;
                    out.push(TrackPoint { id: h.id, x: h.x, y: h.y, score: (h.score * fade).clamp(0.0, 1.0) });
                    keep.push(h);
                }
            }
        }
        // tracks seen for the first time
        for q in incoming {
            if keep.len() >= MAX_HELD {
                break;
            }
            if good(q) && !keep.iter().any(|h| h.id == q.id) {
                keep.push(Held { id: q.id, x: q.x, y: q.y, vx: 0.0, vy: 0.0, score: q.score, missed: 0 });
                out.push(*q);
            }
        }
        self.held = keep;
        set(o, 0, Value::Track(Arc::new(Tracks { points: out })));
        set(o, 1, Value::Control(lost as f64));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(id: u32, x: f32, y: f32, score: f32) -> Value {
        Value::Track(Arc::new(Tracks { points: vec![TrackPoint { id, x, y, score }] }))
    }

    #[test]
    fn a_lost_track_keeps_moving_then_gives_up() {
        let mut n = hold(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 0 });
        let params = [3.0, 0.3, 1.0];
        let mut o = vec![Value::None, Value::None];
        for k in 0..4 {
            n.process(&Cx::at(0.0, 0.016, 0), &params, &[&pt(7, 0.1 + 0.1 * k as f32, 0.5, 0.9)], &mut o);
        }
        let last = o[0].track().and_then(|t| t.points.first().copied()).map(|q| q.x).unwrap_or(0.0);
        // the tracker loses it: score drops below the limit
        n.process(&Cx::at(0.0, 0.016, 0), &params, &[&pt(7, 0.0, 0.0, 0.0)], &mut o);
        let q = o[0].track().and_then(|t| t.points.first().copied()).unwrap_or(TrackPoint { id: 0, x: 0.0, y: 0.0, score: 0.0 });
        assert_eq!(q.id, 7);
        assert!(q.x > last + 0.03, "{} vs {last}", q.x);
        assert_eq!(o[1].control(), Some(1.0));
        assert!(q.score < 0.9);
        for _ in 0..3 {
            n.process(&Cx::at(0.0, 0.016, 0), &params, &[&Value::None], &mut o);
        }
        assert!(o[0].track().is_some_and(|t| t.points.is_empty()), "dropped after the longest gap");
    }

    #[test]
    fn a_track_that_returns_snaps_back() {
        let mut n = hold(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 0 });
        let params = [10.0, 0.3, 1.0];
        let mut o = vec![Value::None, Value::None];
        n.process(&Cx::at(0.0, 0.016, 0), &params, &[&pt(1, 0.2, 0.2, 0.9)], &mut o);
        n.process(&Cx::at(0.0, 0.016, 0), &params, &[&Value::None], &mut o);
        n.process(&Cx::at(0.0, 0.016, 0), &params, &[&pt(1, 0.3, 0.3, 0.9)], &mut o);
        assert_eq!(o[1].control(), Some(0.0));
        assert!(o[0].track().is_some_and(|t| t.points.len() == 1 && (t.points[0].x - 0.3).abs() < 1e-6));
    }

    #[test]
    fn prep_leaves_the_shown_frame_alone_and_removes_a_gradient() {
        let mut img = Image::new(32, 32);
        for (k, px) in img.px.iter_mut().enumerate() {
            *px = [(k % 32) as f32 / 31.0, 0.0, 0.0, 1.0];
        }
        let src = Arc::new(img.clone());
        let mut n = prep(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 0 });
        let mut o = vec![Value::None, Value::None];
        let v = Value::Texture(Arc::clone(&src));
        n.process(&Cx::at(0.0, 0.016, 0), &[4.0, 2.0, 1.0, 1.0], &[&v], &mut o);
        assert_eq!(o[0].texture().map(|t| (**t).clone()), Some(img));
        // a straight ramp is flat after a high-pass: the middle sits near mid-grey
        let p = o[1].texture().map(|t| t.get(16, 16)).unwrap_or([0.0; 4]);
        assert!((p[0] - 0.5).abs() < 0.15, "{p:?}");
    }
}
