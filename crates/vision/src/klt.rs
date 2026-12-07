//! Pyramidal Lucas–Kanade point tracking (Lucas and Kanade 1981; Bouguet's pyramidal notes) and
//! a multi-point tracker that carries points through occlusion.
//!
//! [`track_point`] moves one point between two pyramids. [`PointTracker`] keeps many points over
//! a shot: each step it predicts every point from its velocity (or from a learned motion model,
//! [`MotionModel`]), refines the prediction with KLT, rejects tracks that fail a forward–backward
//! check, and coasts rejected points on their prediction as *occluded* until a template search
//! finds them again or they have been gone too long.

use crate::image::{Gray, Pyramid};

/// Settings for KLT.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KltParams {
    /// Half the window side in pixels (a window is `2 * window + 1` square).
    pub window: usize,
    pub levels: usize,
    pub iterations: usize,
    /// Mean absolute intensity difference above which a match is rejected.
    pub max_error: f32,
    /// Forward–backward distance (pixels) above which a match is rejected.
    pub fb_threshold: f64,
    /// Smallest structure-tensor eigenvalue (per window pixel) a trackable point needs.
    pub min_eigen: f32,
}

impl Default for KltParams {
    fn default() -> KltParams {
        KltParams { window: 7, levels: 4, iterations: 20, max_error: 0.08, fb_threshold: 1.0, min_eigen: 1e-5 }
    }
}

impl KltParams {
    /// The same settings held to safe ranges.
    pub fn sanitized(self) -> KltParams {
        KltParams {
            window: self.window.clamp(1, 32),
            levels: self.levels.clamp(1, 8),
            iterations: self.iterations.clamp(1, 100),
            max_error: if self.max_error.is_finite() { self.max_error.clamp(0.0, 10.0) } else { 0.08 },
            fb_threshold: if self.fb_threshold.is_finite() { self.fb_threshold.clamp(0.01, 100.0) } else { 1.0 },
            min_eigen: if self.min_eigen.is_finite() { self.min_eigen.clamp(0.0, 1.0) } else { 1e-5 },
        }
    }
}

/// Where a point went: its new position and the match's mean absolute error.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moved {
    pub x: f64,
    pub y: f64,
    pub error: f32,
}

/// Tracks one point from `prev` to `next`, starting from `guess` (the expected position in
/// `next`, defaulting to the point itself). `None` when the window is textureless, the point
/// leaves the image or the match is poor.
pub fn track_point(prev: &Pyramid, next: &Pyramid, p: (f64, f64), guess: Option<(f64, f64)>, prm: &KltParams) -> Option<Moved> {
    let prm = prm.sanitized();
    let levels = prev.levels.len().min(next.levels.len()).min(prm.levels);
    if levels == 0 || !p.0.is_finite() || !p.1.is_finite() {
        return None;
    }
    let r = prm.window as i64;
    let npx = ((2 * r + 1) * (2 * r + 1)) as f32;
    let g0 = guess.filter(|g| g.0.is_finite() && g.1.is_finite()).map_or((0.0, 0.0), |g| (g.0 - p.0, g.1 - p.1));
    let top = (levels - 1) as i32;
    let scale = 0.5f64.powi(top);
    // displacement guess at the top level
    let mut d = (g0.0 * scale, g0.1 * scale);
    let mut err = 0.0f32;
    for lvl in (0..levels).rev() {
        let (a, b) = (&prev.levels[lvl], &next.levels[lvl]);
        let s = 0.5f64.powi(lvl as i32);
        let (px, py) = (p.0 * s, p.1 * s);
        // template and gradients at the previous image
        let mut tpl = Vec::with_capacity(npx as usize);
        let (mut gxx, mut gxy, mut gyy) = (0.0f32, 0.0f32, 0.0f32);
        for wy in -r..=r {
            for wx in -r..=r {
                let (x, y) = (px + wx as f64, py + wy as f64);
                let (gx, gy) = a.grad(x, y);
                tpl.push((a.sample(x, y), gx, gy));
                gxx += gx * gx;
                gxy += gx * gy;
                gyy += gy * gy;
            }
        }
        let det = gxx * gyy - gxy * gxy;
        let min_eig = ((gxx + gyy) - ((gxx - gyy).powi(2) + 4.0 * gxy * gxy).sqrt()) * 0.5 / npx;
        if det.abs() < 1e-12 || min_eig < prm.min_eigen {
            return None;
        }
        for _ in 0..prm.iterations {
            let (mut bx, mut by) = (0.0f32, 0.0f32);
            let mut k = 0;
            for wy in -r..=r {
                for wx in -r..=r {
                    let (t, gx, gy) = tpl[k];
                    k += 1;
                    let diff = t - b.sample(px + wx as f64 + d.0, py + wy as f64 + d.1);
                    bx += diff * gx;
                    by += diff * gy;
                }
            }
            let (sx, sy) = ((gyy * bx - gxy * by) / det, (gxx * by - gxy * bx) / det);
            if !sx.is_finite() || !sy.is_finite() {
                return None;
            }
            d.0 += f64::from(sx);
            d.1 += f64::from(sy);
            if sx * sx + sy * sy < 1e-4 {
                break;
            }
        }
        if lvl == 0 {
            let mut e = 0.0f32;
            let mut k = 0;
            for wy in -r..=r {
                for wx in -r..=r {
                    e += (tpl[k].0 - b.sample(px + wx as f64 + d.0, py + wy as f64 + d.1)).abs();
                    k += 1;
                }
            }
            err = e / npx;
        } else {
            d = (d.0 * 2.0, d.1 * 2.0);
        }
    }
    let (x, y) = (p.0 + d.0, p.1 + d.1);
    let base = next.levels.first()?;
    // a window reaching past the edge sees clamped pixels that do not move with the scene
    if !base.inside(x, y, r as f64) || err > prm.max_error {
        return None;
    }
    Some(Moved { x, y, error: err })
}

/// Tracks a point forwards and back; `None` when the return trip misses the start by more than
/// the forward–backward threshold.
pub fn track_checked(prev: &Pyramid, next: &Pyramid, p: (f64, f64), guess: Option<(f64, f64)>, prm: &KltParams) -> Option<Moved> {
    let f = track_point(prev, next, p, guess, prm)?;
    let b = track_point(next, prev, (f.x, f.y), Some(p), prm)?;
    ((b.x - p.0).powi(2) + (b.y - p.1).powi(2) <= prm.fb_threshold * prm.fb_threshold).then_some(f)
}

/// Corners worth tracking (Shi and Tomasi's minimum eigenvalue), strongest first, at least
/// `spacing` pixels apart and from every point in `avoid`.
pub fn good_features(img: &Gray, max: usize, spacing: f64, quality: f32, avoid: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let (w, h) = (img.width as i64, img.height as i64);
    if w < 8 || h < 8 || max == 0 {
        return Vec::new();
    }
    let step = if w * h > 1_000_000 { 2 } else { 1 };
    let mut resp: Vec<(f32, i64, i64)> = Vec::new();
    let mut best = 0.0f32;
    let mut y = 3;
    while y < h - 3 {
        let mut x = 3;
        while x < w - 3 {
            let (mut sxx, mut sxy, mut syy) = (0.0f32, 0.0f32, 0.0f32);
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let gx = (img.get(x + dx + 1, y + dy) - img.get(x + dx - 1, y + dy)) * 0.5;
                    let gy = (img.get(x + dx, y + dy + 1) - img.get(x + dx, y + dy - 1)) * 0.5;
                    sxx += gx * gx;
                    sxy += gx * gy;
                    syy += gy * gy;
                }
            }
            let e = ((sxx + syy) - ((sxx - syy).powi(2) + 4.0 * sxy * sxy).sqrt()) * 0.5;
            if e.is_finite() && e > 0.0 {
                best = best.max(e);
                resp.push((e, x, y));
            }
            x += step;
        }
        y += step;
    }
    let floor = best * quality.clamp(0.0, 1.0);
    resp.retain(|r| r.0 >= floor);
    resp.sort_by(|a, b| b.0.total_cmp(&a.0));
    // a coarse grid makes the spacing test cheap
    let cell = spacing.max(1.0);
    let gw = (w as f64 / cell).ceil() as usize + 1;
    let gh = (h as f64 / cell).ceil() as usize + 1;
    let mut grid: Vec<Vec<(f64, f64)>> = vec![Vec::new(); gw * gh];
    let s2 = spacing * spacing;
    let cell_of = |x: f64, y: f64| -> (usize, usize) { (((x / cell).max(0.0) as usize).min(gw - 1), ((y / cell).max(0.0) as usize).min(gh - 1)) };
    let near = |grid: &Vec<Vec<(f64, f64)>>, x: f64, y: f64| -> bool {
        let (cx, cy) = cell_of(x, y);
        for gy in cy.saturating_sub(1)..=(cy + 1).min(gh - 1) {
            for gx in cx.saturating_sub(1)..=(cx + 1).min(gw - 1) {
                if grid[gy * gw + gx].iter().any(|q| (q.0 - x).powi(2) + (q.1 - y).powi(2) < s2) {
                    return true;
                }
            }
        }
        false
    };
    for &(x, y) in avoid.iter().take(100_000) {
        if x.is_finite() && y.is_finite() {
            let (cx, cy) = cell_of(x, y);
            grid[cy * gw + cx].push((x, y));
        }
    }
    let mut out = Vec::new();
    for (_, x, y) in resp {
        if out.len() >= max {
            break;
        }
        let (x, y) = (x as f64, y as f64);
        if near(&grid, x, y) {
            continue;
        }
        let (cx, cy) = cell_of(x, y);
        grid[cy * gw + cx].push((x, y));
        out.push((x, y));
    }
    out
}

/// A dense motion field from one frame to the next: `(dx, dy)` per sample on a grid of
/// `width × height` samples covering the image.
#[derive(Clone, Debug, PartialEq)]
pub struct Flow {
    pub width: usize,
    pub height: usize,
    pub image_width: usize,
    pub image_height: usize,
    pub uv: Vec<(f32, f32)>,
}

impl Flow {
    /// The motion at an image position, bilinearly interpolated.
    pub fn at(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        if self.width == 0 || self.height == 0 || self.uv.len() < self.width * self.height {
            return None;
        }
        let fx = (x / self.image_width.max(1) as f64 * self.width as f64 - 0.5).clamp(0.0, (self.width - 1) as f64);
        let fy = (y / self.image_height.max(1) as f64 * self.height as f64 - 0.5).clamp(0.0, (self.height - 1) as f64);
        if !fx.is_finite() || !fy.is_finite() {
            return None;
        }
        let (x0, y0) = (fx.floor() as usize, fy.floor() as usize);
        let (x1, y1) = ((x0 + 1).min(self.width - 1), (y0 + 1).min(self.height - 1));
        let (tx, ty) = (fx - x0 as f64, fy - y0 as f64);
        let g = |x: usize, y: usize| self.uv[y * self.width + x];
        let lerp = |a: (f32, f32), b: (f32, f32), t: f64| {
            (f64::from(a.0) + (f64::from(b.0) - f64::from(a.0)) * t, f64::from(a.1) + (f64::from(b.1) - f64::from(a.1)) * t)
        };
        let top = lerp(g(x0, y0), g(x1, y0), tx);
        let bot = lerp(g(x0, y1), g(x1, y1), tx);
        let r = (top.0 + (bot.0 - top.0) * ty, top.1 + (bot.1 - top.1) * ty);
        (r.0.is_finite() && r.1.is_finite()).then_some(r)
    }
}

/// A source of frame-to-frame motion, such as a learned optical-flow model running on the shared
/// model runtime. Its field seeds KLT, which still refines and checks every point, so a poor
/// model can slow tracking down but cannot put a point where the image does not match.
pub trait MotionModel: Send {
    /// The motion from `prev` to `next`, or `None` when the model cannot run (it is then an
    /// error the node shows; the tracker falls back to its own predictions for that step).
    fn flow(&mut self, prev: &Gray, next: &Gray) -> Option<Flow>;
}

/// Whether a point is seen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Matched in this frame.
    Tracked,
    /// Not matched; its position is a prediction while it is hidden.
    Occluded,
    /// Gone for good.
    Lost,
}

/// One point carried by [`PointTracker`].
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub id: u32,
    pub x: f64,
    pub y: f64,
    pub vx: f64,
    pub vy: f64,
    pub state: State,
    /// Frames since it was last matched.
    pub hidden: u32,
    /// How sure the tracker is, 0..1.
    pub score: f32,
    template: Vec<f32>,
}

/// Settings for [`PointTracker`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackerParams {
    pub klt: KltParams,
    /// Frames a hidden point is carried before it is dropped.
    pub max_hidden: u32,
    /// Half-side of the re-acquisition template.
    pub template: usize,
    /// Normalised cross-correlation needed to re-acquire a hidden point.
    pub reacquire: f32,
    /// Pyramid levels built per frame.
    pub levels: usize,
}

impl Default for TrackerParams {
    fn default() -> TrackerParams {
        TrackerParams { klt: KltParams::default(), max_hidden: 30, template: 6, reacquire: 0.85, levels: 4 }
    }
}

/// Many points tracked over a shot, carried through occlusion.
pub struct PointTracker {
    pub params: TrackerParams,
    tracks: Vec<Track>,
    prev: Option<Pyramid>,
    next_id: u32,
    model: Option<Box<dyn MotionModel>>,
}

impl PointTracker {
    pub fn new(params: TrackerParams) -> PointTracker {
        PointTracker { params, tracks: Vec::new(), prev: None, next_id: 0, model: None }
    }

    /// Uses a learned motion model to seed KLT from now on.
    pub fn set_model(&mut self, model: Option<Box<dyn MotionModel>>) {
        self.model = model;
    }

    /// The points, including hidden and lost ones.
    pub fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    /// Forgets every point and the previous frame.
    pub fn reset(&mut self) {
        self.tracks.clear();
        self.prev = None;
    }

    /// Starts over with new settings: every point and the previous frame are forgotten, but new
    /// points keep getting new numbers, so a track after a cut is never taken for one before it.
    pub fn renew(&mut self, params: TrackerParams) {
        self.params = params;
        self.reset();
    }

    /// Adds a point on the current frame (call after [`PointTracker::step`] has seen a frame);
    /// returns its id.
    pub fn add(&mut self, x: f64, y: f64) -> Option<u32> {
        if self.tracks.len() >= crate::limits::MAX_TRACKS || !x.is_finite() || !y.is_finite() {
            return None;
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let template = self.prev.as_ref().and_then(|p| p.base()).map(|b| patch(b, x, y, self.params.template)).unwrap_or_default();
        self.tracks.push(Track { id, x, y, vx: 0.0, vy: 0.0, state: State::Tracked, hidden: 0, score: 1.0, template });
        Some(id)
    }

    /// Fills the frame with new corners until `count` points are tracked.
    pub fn top_up(&mut self, count: usize, spacing: f64) {
        let live: Vec<(f64, f64)> = self.tracks.iter().filter(|t| t.state != State::Lost).map(|t| (t.x, t.y)).collect();
        if live.len() >= count {
            return;
        }
        let Some(base) = self.prev.as_ref().and_then(|p| p.base()) else { return };
        let margin = self.params.klt.window as f64 + 2.0;
        let found: Vec<(f64, f64)> =
            good_features(base, count - live.len(), spacing, 0.01, &live).into_iter().filter(|p| base.inside(p.0, p.1, margin)).collect();
        for (x, y) in found {
            let _ = self.add(x, y);
        }
    }

    /// Drops lost points from the list.
    pub fn prune(&mut self) {
        self.tracks.retain(|t| t.state != State::Lost);
    }

    /// Takes the next frame and moves every point onto it.
    pub fn step(&mut self, frame: &Gray) {
        self.step_within(frame, None);
    }

    /// [`PointTracker::step`] within a time budget, for live input: once `deadline` passes,
    /// the points not yet matched coast on their motion this frame as hidden (without counting
    /// towards being dropped) and are found again by their template on the next frame, so a
    /// busy frame costs accuracy, never the frame rate.
    pub fn step_within(&mut self, frame: &Gray, deadline: Option<std::time::Instant>) {
        let p = self.params;
        let next = Pyramid::build(frame, p.levels);
        let Some(prev) = self.prev.take() else {
            self.prev = Some(next);
            return;
        };
        let flow = match (&mut self.model, prev.base()) {
            (Some(m), Some(a)) => m.flow(a, frame),
            _ => None,
        };
        for t in &mut self.tracks {
            if t.state == State::Lost {
                continue;
            }
            if deadline.is_some_and(|d| std::time::Instant::now() >= d) {
                t.x += t.vx;
                t.y += t.vy;
                if t.state == State::Tracked {
                    t.state = State::Occluded;
                    t.score = 0.0;
                }
                continue;
            }
            let predicted = flow.as_ref().and_then(|f| f.at(t.x, t.y)).map(|(dx, dy)| (t.x + dx, t.y + dy)).unwrap_or((t.x + t.vx, t.y + t.vy));
            let moved = if t.state == State::Tracked { track_checked(&prev, &next, (t.x, t.y), Some(predicted), &p.klt) } else { None };
            // a match that no longer looks like the point (it slid onto a look-alike patch while
            // the point was covered) counts as a miss
            let moved = moved.filter(|m| t.template.is_empty() || ncc(&patch(frame, m.x, m.y, p.template), &t.template) >= p.reacquire * 0.6);
            match moved {
                Some(m) => {
                    let (vx, vy) = (m.x - t.x, m.y - t.y);
                    t.vx = t.vx * 0.5 + vx * 0.5;
                    t.vy = t.vy * 0.5 + vy * 0.5;
                    t.x = m.x;
                    t.y = m.y;
                    t.hidden = 0;
                    t.score = (1.0 - m.error / p.klt.max_error.max(1e-6)).clamp(0.05, 1.0);
                    t.state = State::Tracked;
                    if t.template.is_empty() {
                        t.template = patch(frame, t.x, t.y, p.template);
                    }
                }
                None => {
                    // coast on the prediction and look for the point again around it
                    t.x = predicted.0;
                    t.y = predicted.1;
                    t.vx *= 0.9;
                    t.vy *= 0.9;
                    t.hidden += 1;
                    t.state = State::Occluded;
                    t.score = 0.0;
                    let radius = (8.0 + 2.0 * f64::from(t.hidden)).min(48.0);
                    if let Some((x, y, ncc)) = search(frame, &t.template, p.template, t.x, t.y, radius)
                        && ncc >= p.reacquire
                    {
                        t.x = x;
                        t.y = y;
                        t.hidden = 0;
                        t.state = State::Tracked;
                        t.score = ncc;
                    } else if t.hidden > p.max_hidden || !frame.inside(t.x, t.y, -(frame.width.max(frame.height) as f64) * 0.25) {
                        t.state = State::Lost;
                    }
                }
            }
        }
        self.prev = Some(next);
    }
}

/// The `(2r+1)²` patch around a point, normalised to zero mean and unit length.
fn patch(img: &Gray, x: f64, y: f64, r: usize) -> Vec<f32> {
    let r = r as i64;
    let mut v = Vec::with_capacity(((2 * r + 1) * (2 * r + 1)) as usize);
    for dy in -r..=r {
        for dx in -r..=r {
            v.push(img.sample(x + dx as f64, y + dy as f64));
        }
    }
    normalise(&mut v);
    v
}

fn normalise(v: &mut [f32]) {
    let n = v.len().max(1) as f32;
    let m = v.iter().sum::<f32>() / n;
    let mut l = 0.0;
    for x in v.iter_mut() {
        *x -= m;
        l += *x * *x;
    }
    let l = l.sqrt();
    if l > 1e-9 {
        for x in v.iter_mut() {
            *x /= l;
        }
    }
}

/// The normalised cross-correlation of two normalised patches.
fn ncc(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// The best normalised cross-correlation match of `tpl` within `radius` of `(cx, cy)`, on whole
/// pixels then refined to a parabola peak.
fn search(img: &Gray, tpl: &[f32], r: usize, cx: f64, cy: f64, radius: f64) -> Option<(f64, f64, f32)> {
    if tpl.is_empty() || !cx.is_finite() || !cy.is_finite() {
        return None;
    }
    let rad = radius.clamp(1.0, 64.0) as i64;
    let mut best = (f32::MIN, 0i64, 0i64);
    let mut grid = vec![f32::MIN; ((2 * rad + 1) * (2 * rad + 1)) as usize];
    for dy in -rad..=rad {
        for dx in -rad..=rad {
            let (x, y) = (cx.round() + dx as f64, cy.round() + dy as f64);
            if !img.inside(x, y, r as f64) {
                continue;
            }
            let p = patch(img, x, y, r);
            let score = ncc(&p, tpl);
            grid[((dy + rad) * (2 * rad + 1) + dx + rad) as usize] = score;
            if score > best.0 {
                best = (score, dx, dy);
            }
        }
    }
    if best.0 == f32::MIN {
        return None;
    }
    let at = |dx: i64, dy: i64| -> Option<f32> {
        if dx.abs() > rad || dy.abs() > rad {
            return None;
        }
        grid.get(((dy + rad) * (2 * rad + 1) + dx + rad) as usize).copied().filter(|v| *v > f32::MIN)
    };
    let peak = |l: Option<f32>, c: f32, r: Option<f32>| -> f64 {
        match (l, r) {
            (Some(l), Some(r)) => {
                let d = l - 2.0 * c + r;
                if d.abs() > 1e-9 { f64::from(((l - r) / (2.0 * d)).clamp(-0.5, 0.5)) } else { 0.0 }
            }
            _ => 0.0,
        }
    };
    let ox = peak(at(best.1 - 1, best.2), best.0, at(best.1 + 1, best.2));
    let oy = peak(at(best.1, best.2 - 1), best.0, at(best.1, best.2 + 1));
    Some((cx.round() + best.1 as f64 + ox, cy.round() + best.2 as f64 + oy, best.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::tests::texture;

    #[test]
    fn klt_follows_a_large_subpixel_shift() {
        let a = Pyramid::build(&texture(160, 120, 0.0, 0.0), 4);
        let b = Pyramid::build(&texture(160, 120, 9.3, -6.7), 4);
        for &(x, y) in &[(60.0, 50.0), (90.0, 70.0), (100.0, 40.0)] {
            let m = track_checked(&a, &b, (x, y), None, &KltParams::default());
            let m = m.unwrap_or(Moved { x: 0.0, y: 0.0, error: 1.0 });
            assert!((m.x - (x + 9.3)).abs() < 0.05 && (m.y - (y - 6.7)).abs() < 0.05, "{m:?}");
        }
    }

    #[test]
    fn flat_regions_are_refused() {
        let flat = Pyramid::build(&Gray::from_fn(64, 64, |_, _| 0.5), 3);
        assert!(track_point(&flat, &flat, (30.0, 30.0), None, &KltParams::default()).is_none());
        assert!(track_point(&flat, &flat, (f64::NAN, 30.0), None, &KltParams::default()).is_none());
    }

    #[test]
    fn features_are_spaced() {
        let f = good_features(&texture(128, 96, 0.0, 0.0), 40, 10.0, 0.01, &[]);
        assert!(f.len() > 10);
        for (i, a) in f.iter().enumerate() {
            for b in &f[i + 1..] {
                assert!((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2) >= 100.0);
            }
        }
    }

    /// A textured background with a flat grey occluder covering columns `from..from + 50`.
    fn occluded(shift: f64, from: Option<usize>) -> Gray {
        let t = texture(200, 120, shift, 0.0);
        Gray::from_fn(200, 120, |x, y| if from.is_some_and(|f| x >= f && x < f + 50) { 0.5 } else { t.get(x as i64, y as i64) })
    }

    #[test]
    fn a_point_survives_an_occluder_passing_over_it() {
        let mut t = PointTracker::new(TrackerParams::default());
        t.step(&occluded(0.0, None));
        let id = t.add(80.0, 60.0);
        assert_eq!(id, Some(0));
        // the scene pans 2 px a frame; an occluder sits over the point for frames 5..9
        for f in 1..16 {
            let over = (5..10).contains(&f).then_some(55 + 2 * f as usize);
            t.step(&occluded(2.0 * f as f64, over));
            if (6..9).contains(&f) {
                assert_eq!(t.tracks()[0].state, State::Occluded, "frame {f}");
            }
        }
        let tr = &t.tracks()[0];
        assert_eq!(tr.state, State::Tracked);
        assert!((tr.x - 110.0).abs() < 0.5 && (tr.y - 60.0).abs() < 0.5, "{tr:?}");
    }

    #[test]
    fn a_spent_budget_coasts_points_instead_of_matching_them() {
        let mut t = PointTracker::new(TrackerParams::default());
        t.step(&texture(200, 120, 0.0, 0.0));
        let _ = t.add(60.0, 60.0);
        t.step(&texture(200, 120, 2.0, 0.0));
        let matched = t.tracks()[0].clone();
        assert!((matched.x - 62.0).abs() < 0.1);
        // no time left: the point moves by its velocity and waits, hidden but not counted
        t.step_within(&texture(200, 120, 9.0, 0.0), Some(std::time::Instant::now()));
        let coasted = &t.tracks()[0];
        assert_eq!((coasted.state, coasted.hidden), (State::Occluded, 0));
        assert!((coasted.x - (matched.x + matched.vx)).abs() < 1e-9);
        // the next frame with time finds it again where it really is
        t.step(&texture(200, 120, 10.0, 0.0));
        let back = &t.tracks()[0];
        assert_eq!(back.state, State::Tracked);
        assert!((back.x - 70.0).abs() < 0.5, "{back:?}");
    }

    struct Fixed(f32, f32);
    impl MotionModel for Fixed {
        fn flow(&mut self, prev: &Gray, _: &Gray) -> Option<Flow> {
            Some(Flow { width: 2, height: 2, image_width: prev.width, image_height: prev.height, uv: vec![(self.0, self.1); 4] })
        }
    }

    #[test]
    fn a_motion_model_seeds_fast_motion() {
        let mut t = PointTracker::new(TrackerParams { levels: 1, klt: KltParams { levels: 1, ..KltParams::default() }, ..TrackerParams::default() });
        t.set_model(Some(Box::new(Fixed(25.0, 0.0))));
        t.step(&texture(200, 120, 0.0, 0.0));
        let _ = t.add(60.0, 60.0);
        t.step(&texture(200, 120, 25.4, 0.0));
        let tr = &t.tracks()[0];
        assert_eq!(tr.state, State::Tracked);
        assert!((tr.x - 85.4).abs() < 0.1, "{tr:?}");
    }
}
