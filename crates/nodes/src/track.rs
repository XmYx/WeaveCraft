//! Tracking nodes on the render clock: corner features (Harris), a template point tracker that
//! follows one point from frame to frame by block matching, and an overlay that draws tracks.
//!
//! These are the first, CPU-only trackers; pyramidal KLT and planar tracking replace the block
//! matcher behind the same ports in roadmap phase 5.

use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::texture::line;
use crate::{Cx, Family, Image, NodeDef, Place, Processor, Setup, TrackPoint, Tracks, Value, count, input, pv, set};

const fn place() -> Place {
    Place { family: Family::Track, workspace: Workspace::Track, clock: Clock::Render }
}

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new("track.features", "Find Features", place(), "Finds the strongest corners in a frame (Harris response).", features)
            .i("in", K::Texture)
            .o("tracks", K::Track)
            .p("count", "Features", 50.0, 1.0, 2000.0)
            .p("spacing", "Min spacing (px)", 8.0, 1.0, 200.0)
            .p("threshold", "Threshold", 0.0005, 0.0, 1.0),
    );
    v.push(
        NodeDef::new("track.follow", "Point Tracker", place(), "Follows one point from frame to frame by matching the patch around it.", follow)
            .i("in", K::Texture)
            .o("tracks", K::Track)
            .o("x", K::Control)
            .o("y", K::Control)
            .p("x", "Start X", 0.5, 0.0, 1.0)
            .p("y", "Start Y", 0.5, 0.0, 1.0)
            .p("patch", "Patch (px)", 9.0, 2.0, 64.0)
            .p("search", "Search (px)", 16.0, 1.0, 128.0)
            .p("adapt", "Template update", 0.2, 0.0, 1.0),
    );
    v.push(
        NodeDef::new("track.overlay", "Track Overlay", place(), "Draws tracks over a frame.", overlay)
            .i("in", K::Texture)
            .i("tracks", K::Track)
            .o("out", K::Texture)
            .p("size", "Marker size (px)", 6.0, 1.0, 64.0)
            .p("r", "Red", 1.0, 0.0, 1.0)
            .p("g", "Green", 0.85, 0.0, 1.0)
            .p("b", "Blue", 0.1, 0.0, 1.0),
    );
}

/// Corners in `img`, strongest first, at least `spacing` pixels apart.
pub(crate) fn harris(img: &Image, max: usize, spacing: f32, threshold: f32) -> Vec<TrackPoint> {
    let (w, h) = (i64::from(img.width), i64::from(img.height));
    if w < 5 || h < 5 {
        return Vec::new();
    }
    let mut resp = Vec::new();
    for y in 2..h - 2 {
        for x in 2..w - 2 {
            let (mut sxx, mut syy, mut sxy) = (0.0f32, 0.0f32, 0.0f32);
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let gx = img.luma(x + dx + 1, y + dy) - img.luma(x + dx - 1, y + dy);
                    let gy = img.luma(x + dx, y + dy + 1) - img.luma(x + dx, y + dy - 1);
                    sxx += gx * gx;
                    syy += gy * gy;
                    sxy += gx * gy;
                }
            }
            let r = sxx * syy - sxy * sxy - 0.04 * (sxx + syy) * (sxx + syy);
            if r.is_finite() && r > threshold {
                resp.push((r, x, y));
            }
        }
    }
    resp.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut out: Vec<TrackPoint> = Vec::new();
    let s2 = spacing * spacing;
    let (wf, hf) = (w as f32, h as f32);
    for (r, x, y) in resp {
        if out.len() >= max {
            break;
        }
        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
        if out.iter().all(|p| (p.x * wf - px).powi(2) + (p.y * hf - py).powi(2) >= s2) {
            out.push(TrackPoint { id: out.len() as u32, x: px / wf, y: py / hf, score: r.min(1.0) });
        }
    }
    out
}

struct Features;

fn features(_: &Setup) -> Box<dyn Processor> {
    Box::new(Features)
}

impl Processor for Features {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(img) = input(i, 0).texture() else { return };
        let pts = harris(img, count(pv(p, 0), 2000), pv(p, 1) as f32, pv(p, 2) as f32);
        set(o, 0, Value::Track(Arc::new(Tracks { points: pts })));
    }
}

/// Follows one point by block matching against a slowly updated template.
struct Follow {
    at: Option<(f32, f32)>,
    template: Vec<f32>,
    side: usize,
    start: (f32, f32),
    score: f32,
}

fn follow(_: &Setup) -> Box<dyn Processor> {
    Box::new(Follow { at: None, template: Vec::new(), side: 0, start: (f32::NAN, f32::NAN), score: 0.0 })
}

/// The luminance patch of `side`×`side` pixels centred on `(cx, cy)`.
fn patch(img: &Image, cx: i64, cy: i64, side: usize) -> Vec<f32> {
    let r = (side / 2) as i64;
    let s = side as i64;
    let mut v = Vec::with_capacity(side * side);
    for y in cy - r..cy - r + s {
        for x in cx - r..cx - r + s {
            v.push(img.luma(x, y));
        }
    }
    v
}

impl Processor for Follow {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(img) = input(i, 0).texture() else { return };
        let (w, h) = (img.width as f32, img.height as f32);
        let start = (pv(p, 0) as f32, pv(p, 1) as f32);
        let side = count(pv(p, 2), 64).max(2) | 1;
        let search = count(pv(p, 3), 128).max(1) as i64;
        let adapt = pv(p, 4) as f32;
        // a new start point or patch size starts the track over
        if self.at.is_none() || self.start != start || self.side != side {
            self.start = start;
            self.side = side;
            let (x, y) = (start.0 * w, start.1 * h);
            self.template = patch(img, x as i64, y as i64, side);
            self.at = Some((x.floor(), y.floor()));
            self.score = 1.0;
        }
        let Some((x, y)) = self.at else { return };
        let (cx, cy) = (x as i64, y as i64);
        let r = (side / 2) as i64;
        let s = side as i64;
        let (iw, ih) = (i64::from(img.width), i64::from(img.height));
        let mut best = (f32::INFINITY, cx, cy);
        for dy in -search..=search {
            for dx in -search..=search {
                let (nx, ny) = (cx + dx, cy + dy);
                if nx < r || ny < r || nx >= iw - r || ny >= ih - r {
                    continue;
                }
                let mut ssd = 0.0f32;
                let mut k = 0usize;
                'rows: for py in ny - r..ny - r + s {
                    for px in nx - r..nx - r + s {
                        let d = img.luma(px, py) - self.template.get(k).copied().unwrap_or(0.0);
                        ssd += d * d;
                        k += 1;
                        if ssd >= best.0 {
                            break 'rows;
                        }
                    }
                }
                if ssd < best.0 {
                    best = (ssd, nx, ny);
                }
            }
        }
        if best.0.is_finite() {
            self.at = Some((best.1 as f32, best.2 as f32));
            let fresh = patch(img, best.1, best.2, side);
            for (t, f) in self.template.iter_mut().zip(fresh) {
                *t += (f - *t) * adapt;
            }
            self.score = 1.0 / (1.0 + best.0 / (side * side) as f32 * 50.0);
        }
        let (x, y) = self.at.unwrap_or((0.0, 0.0));
        let (u, v) = ((x + 0.5) / w, (y + 0.5) / h);
        set(o, 0, Value::Track(Arc::new(Tracks { points: vec![TrackPoint { id: 0, x: u, y: v, score: self.score }] })));
        set(o, 1, Value::Control(f64::from(u)));
        set(o, 2, Value::Control(f64::from(v)));
    }
}

struct Overlay;

fn overlay(_: &Setup) -> Box<dyn Processor> {
    Box::new(Overlay)
}

impl Processor for Overlay {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(src) = input(i, 0).texture() else { return };
        let mut img = (**src).clone();
        let s = pv(p, 0) as f32;
        let c = [pv(p, 1) as f32, pv(p, 2) as f32, pv(p, 3) as f32, 1.0];
        if let Some(t) = input(i, 1).track() {
            for q in t.points.iter().take(10_000) {
                let (x, y) = (q.x * img.width as f32, q.y * img.height as f32);
                line(&mut img, (x - s, y), (x + s, y), c);
                line(&mut img, (x, y - s), (x, y + s), c);
            }
        }
        set(o, 0, Value::Texture(Arc::new(img)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A white square on black, its top-left corner at `(x, y)`.
    fn square(x: i64, y: i64) -> Image {
        let mut img = Image::filled(64, 64, [0.0, 0.0, 0.0, 1.0]);
        for py in y..y + 12 {
            for px in x..x + 12 {
                if let Some(p) = img.px.get_mut((py * 64 + px) as usize) {
                    *p = [1.0, 1.0, 1.0, 1.0];
                }
            }
        }
        img
    }

    #[test]
    fn corners_of_a_square_are_found() {
        let pts = harris(&square(20, 20), 4, 4.0, 0.001);
        assert_eq!(pts.len(), 4);
        for p in pts {
            let (x, y) = (p.x * 64.0, p.y * 64.0);
            assert!(((x - 20.0).abs() < 3.0 || (x - 32.0).abs() < 3.0) && ((y - 20.0).abs() < 3.0 || (y - 32.0).abs() < 3.0), "{x} {y}");
        }
    }

    #[test]
    fn the_tracker_follows_a_moving_square() {
        let mut t = follow(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 0 });
        // start on the square's top-left corner
        let params = [20.0 / 64.0, 20.0 / 64.0, 9.0, 8.0, 0.2];
        let mut o = vec![Value::None, Value::None, Value::None];
        for step in 0..10 {
            let frame = Value::Texture(Arc::new(square(20 + step * 2, 20 + step)));
            t.process(&Cx::at(0.0, 0.016, 0), &params, &[&frame], &mut o);
        }
        let (x, y) = (o[1].control().unwrap() * 64.0, o[2].control().unwrap() * 64.0);
        assert!((x - 38.5).abs() < 2.0 && (y - 29.5).abs() < 2.0, "{x} {y}");
    }
}
