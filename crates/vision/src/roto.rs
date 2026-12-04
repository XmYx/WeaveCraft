//! Prompted segmentation into editable roto shapes.
//!
//! A [`Segmenter`] turns an image and a prompt (points inside and outside, and an optional box)
//! into a soft mask. The learned one runs on the shared model runtime and is plugged in from
//! above this layer; [`ColourRegion`] is the built-in, model-free segmenter (colour models of
//! the prompted inside and outside, then the connected region around the inside points).
//! [`refine_matte`] snaps a mask's edges to the image with a guided filter (He, Sun and Tang
//! 2010); [`shapes`] traces the mask (marching squares), simplifies the outline
//! (Ramer–Douglas–Peucker) and fits Bézier handles (Catmull–Rom tangents), giving shapes an
//! artist can edit; [`RotoShape::rasterize`] turns a shape back into a mask, and
//! [`RotoShape::transformed`] moves it with a planar track.

use std::collections::VecDeque;

use nalgebra::Matrix3;

use crate::geom::apply_h;
use crate::image::{Gray, Rgba};

/// What the user pointed at.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Prompt {
    /// Points on the thing to cut out.
    pub positive: Vec<(f64, f64)>,
    /// Points on what to leave out.
    pub negative: Vec<(f64, f64)>,
    /// A box around the thing, `(x0, y0, x1, y1)`.
    pub rect: Option<(f64, f64, f64, f64)>,
}

/// Something that cuts a prompted region out of an image.
pub trait Segmenter: Send {
    /// A soft mask (1 inside) the size of `image`, or a message the user can act on.
    fn segment(&mut self, image: &Rgba, prompt: &Prompt) -> Result<Gray, String>;
}

/// The built-in segmenter: per-pixel colour likelihoods against the prompted inside and outside,
/// then the connected region that holds the inside points.
#[derive(Clone, Copy, Debug, Default)]
pub struct ColourRegion;

fn mean_cov(px: &[[f32; 4]]) -> Option<([f64; 3], [[f64; 3]; 3])> {
    if px.is_empty() {
        return None;
    }
    let n = px.len() as f64;
    let mut m = [0.0; 3];
    for p in px {
        for c in 0..3 {
            m[c] += f64::from(p[c]) / n;
        }
    }
    let mut cov = [[0.0; 3]; 3];
    for p in px {
        for i in 0..3 {
            for j in 0..3 {
                cov[i][j] += (f64::from(p[i]) - m[i]) * (f64::from(p[j]) - m[j]) / n;
            }
        }
    }
    for (i, row) in cov.iter_mut().enumerate() {
        row[i] += 1e-3;
    }
    Some((m, cov))
}

/// Mahalanobis distance² plus log-determinant: a Gaussian's negative log-likelihood (×2).
fn nll(p: [f32; 4], m: &[f64; 3], cov: &[[f64; 3]; 3]) -> f64 {
    let c = nalgebra::Matrix3::from_fn(|i, j| cov[i][j]);
    let Some(inv) = c.try_inverse() else { return f64::INFINITY };
    let d = nalgebra::Vector3::new(f64::from(p[0]) - m[0], f64::from(p[1]) - m[1], f64::from(p[2]) - m[2]);
    (d.transpose() * inv * d)[(0, 0)] + c.determinant().max(1e-30).ln()
}

impl Segmenter for ColourRegion {
    fn segment(&mut self, image: &Rgba, prompt: &Prompt) -> Result<Gray, String> {
        let (w, h) = (image.width, image.height);
        let inside = |x: f64, y: f64| x >= 0.0 && y >= 0.0 && x < w as f64 && y < h as f64;
        let pos: Vec<(usize, usize)> = prompt.positive.iter().filter(|p| inside(p.0, p.1)).map(|p| (p.0 as usize, p.1 as usize)).take(256).collect();
        if pos.is_empty() {
            return Err("place at least one point on the thing to cut out".into());
        }
        let rect = prompt
            .rect
            .filter(|r| r.0.is_finite() && r.1.is_finite() && r.2.is_finite() && r.3.is_finite())
            .map(|r| (r.0.min(r.2).max(0.0), r.1.min(r.3).max(0.0), r.0.max(r.2).min(w as f64), r.1.max(r.3).min(h as f64)));
        let in_rect = |x: usize, y: usize| rect.is_none_or(|r| x as f64 >= r.0 && (x as f64) < r.2 && y as f64 >= r.1 && (y as f64) < r.3);
        // samples: 5×5 around each positive point; outside from negatives and the box's border
        let around = |list: &[(usize, usize)]| -> Vec<[f32; 4]> {
            let mut v = Vec::new();
            for &(x, y) in list {
                for dy in -2i64..=2 {
                    for dx in -2i64..=2 {
                        v.push(image.get(x as i64 + dx, y as i64 + dy));
                    }
                }
            }
            v
        };
        let fg = around(&pos);
        let neg: Vec<(usize, usize)> = prompt.negative.iter().filter(|p| inside(p.0, p.1)).map(|p| (p.0 as usize, p.1 as usize)).take(256).collect();
        let mut bg = around(&neg);
        if let Some(r) = rect {
            let (x0, y0, x1, y1) = (r.0 as i64, r.1 as i64, r.2 as i64 - 1, r.3 as i64 - 1);
            let step = (((x1 - x0) + (y1 - y0)) / 64).max(1) as usize;
            for x in (x0..=x1).step_by(step) {
                bg.push(image.get(x, y0 - 2));
                bg.push(image.get(x, y1 + 2));
            }
            for y in (y0..=y1).step_by(step) {
                bg.push(image.get(x0 - 2, y));
                bg.push(image.get(x1 + 2, y));
            }
        }
        let (fm, fc) = mean_cov(&fg).ok_or("no colour under the inside points")?;
        let bgm = mean_cov(&bg);
        // without an outside model, anything far from the inside colour is outside
        let is_fg = |p: [f32; 4]| -> bool {
            let f = nll(p, &fm, &fc);
            match &bgm {
                Some((bm, bc)) => f <= nll(p, bm, bc),
                None => f - (fc[0][0] * fc[1][1] * fc[2][2]).max(1e-30).ln() < 16.0,
            }
        };
        let mut lab = vec![false; w * h];
        for y in 0..h {
            for x in 0..w {
                lab[y * w + x] = in_rect(x, y) && is_fg(image.px[y * w + x]);
            }
        }
        // keep the regions connected to an inside point
        let mut keep = vec![false; w * h];
        let mut queue: VecDeque<(usize, usize)> = pos.iter().copied().filter(|&(x, y)| lab[y * w + x]).collect();
        for &(x, y) in &queue {
            keep[y * w + x] = true;
        }
        while let Some((x, y)) = queue.pop_front() {
            for (dx, dy) in [(-1i64, 0i64), (1, 0), (0, -1), (0, 1)] {
                let (nx, ny) = (x as i64 + dx, y as i64 + dy);
                if nx < 0 || ny < 0 || nx >= w as i64 || ny >= h as i64 {
                    continue;
                }
                let i = ny as usize * w + nx as usize;
                if lab[i] && !keep[i] {
                    keep[i] = true;
                    queue.push_back((nx as usize, ny as usize));
                }
            }
        }
        fill_holes(&mut keep, w, h);
        Ok(Gray::from_fn(w, h, |x, y| if keep[y * w + x] { 1.0 } else { 0.0 }))
    }
}

/// Marks enclosed background as foreground (holes are pixels not reachable from the border).
fn fill_holes(m: &mut [bool], w: usize, h: usize) {
    let mut outside = vec![false; w * h];
    let mut q: VecDeque<usize> = VecDeque::new();
    for x in 0..w {
        for y in [0, h - 1] {
            let i = y * w + x;
            if !m[i] && !outside[i] {
                outside[i] = true;
                q.push_back(i);
            }
        }
    }
    for y in 0..h {
        for x in [0, w - 1] {
            let i = y * w + x;
            if !m[i] && !outside[i] {
                outside[i] = true;
                q.push_back(i);
            }
        }
    }
    while let Some(i) = q.pop_front() {
        let (x, y) = (i % w, i / w);
        let n = [i.checked_sub(1).filter(|_| x > 0), (x + 1 < w).then_some(i + 1), i.checked_sub(w).filter(|_| y > 0), (y + 1 < h).then_some(i + w)];
        for j in n.into_iter().flatten() {
            if !m[j] && !outside[j] {
                outside[j] = true;
                q.push_back(j);
            }
        }
    }
    for (v, o) in m.iter_mut().zip(&outside) {
        if !*o {
            *v = true;
        }
    }
}

/// Edge-aware matte refinement: the guided filter of `mask` with `guide` (He et al. 2010).
pub fn refine_matte(mask: &Gray, guide: &Gray, radius: usize, eps: f32) -> Gray {
    let (w, h) = (mask.width, mask.height);
    if guide.width != w || guide.height != h {
        return mask.clone();
    }
    let r = radius.clamp(1, 64) as i64;
    let eps = if eps.is_finite() { eps.max(1e-6) } else { 1e-3 };
    let mean = |g: &Gray| box_filter(g, r);
    let prod = |a: &Gray, b: &Gray| Gray { width: w, height: h, data: a.data.iter().zip(&b.data).map(|(x, y)| x * y).collect() };
    let mi = mean(guide);
    let mp = mean(mask);
    let mii = mean(&prod(guide, guide));
    let mip = mean(&prod(guide, mask));
    let mut a = Gray::new(w, h);
    let mut b = Gray::new(w, h);
    for i in 0..w * h {
        let var = mii.data[i] - mi.data[i] * mi.data[i];
        let cov = mip.data[i] - mi.data[i] * mp.data[i];
        a.data[i] = cov / (var + eps);
        b.data[i] = mp.data[i] - a.data[i] * mi.data[i];
    }
    let (ma, mb) = (mean(&a), mean(&b));
    Gray { width: w, height: h, data: (0..w * h).map(|i| (ma.data[i] * guide.data[i] + mb.data[i]).clamp(0.0, 1.0)).collect() }
}

fn box_filter(img: &Gray, r: i64) -> Gray {
    let (w, h) = (img.width, img.height);
    let mut integral = vec![0.0f64; (w + 1) * (h + 1)];
    for y in 0..h {
        let mut row = 0.0;
        for x in 0..w {
            row += f64::from(img.data[y * w + x]);
            integral[(y + 1) * (w + 1) + x + 1] = integral[y * (w + 1) + x + 1] + row;
        }
    }
    Gray::from_fn(w, h, |x, y| {
        let (x0, y0) = ((x as i64 - r).max(0) as usize, (y as i64 - r).max(0) as usize);
        let (x1, y1) = ((x + r as usize + 1).min(w), (y + r as usize + 1).min(h));
        let s = integral[y1 * (w + 1) + x1] - integral[y0 * (w + 1) + x1] - integral[y1 * (w + 1) + x0] + integral[y0 * (w + 1) + x0];
        (s / ((x1 - x0) * (y1 - y0)).max(1) as f64) as f32
    })
}

/// A cell edge in marching squares: cell x, cell y and side.
type Edge = (i64, i64, u8);

/// Closed outlines of the mask at `level`, by marching squares with linear interpolation;
/// outlines shorter than `min_len` points are dropped.
pub fn contours(mask: &Gray, level: f32, min_len: usize) -> Vec<Vec<(f64, f64)>> {
    let (w, h) = (mask.width as i64, mask.height as i64);
    // pad with a ring of zeros so every outline closes
    let v = |x: i64, y: i64| -> f32 { if x < 0 || y < 0 || x >= w || y >= h { 0.0 } else { mask.get(x, y) } };
    let lerp = |a: f32, b: f32| -> f64 {
        let d = b - a;
        if d.abs() < 1e-9 { 0.5 } else { f64::from(((level - a) / d).clamp(0.0, 1.0)) }
    };
    // segments keyed by their start edge; edges are identified by (cell x, cell y, side)
    let mut segs: std::collections::BTreeMap<Edge, (Edge, (f64, f64))> = std::collections::BTreeMap::new();
    let point = |x: i64, y: i64, side: u8| -> (f64, f64) {
        // side 0 top (x..x+1, y), 1 right (x+1, y..y+1), 2 bottom (x..x+1, y+1), 3 left (x, y..y+1)
        match side {
            0 => (x as f64 + lerp(v(x, y), v(x + 1, y)), y as f64),
            1 => (x as f64 + 1.0, y as f64 + lerp(v(x + 1, y), v(x + 1, y + 1))),
            2 => (x as f64 + lerp(v(x, y + 1), v(x + 1, y + 1)), y as f64 + 1.0),
            _ => (x as f64, y as f64 + lerp(v(x, y), v(x, y + 1))),
        }
    };
    // a shared edge has one canonical key
    let key = |x: i64, y: i64, side: u8| -> (i64, i64, u8) {
        match side {
            1 => (x + 1, y, 3),
            2 => (x, y + 1, 0),
            _ => (x, y, side),
        }
    };
    for y in -1..h {
        for x in -1..w {
            let c = (u8::from(v(x, y) >= level) << 3)
                | (u8::from(v(x + 1, y) >= level) << 2)
                | (u8::from(v(x + 1, y + 1) >= level) << 1)
                | u8::from(v(x, y + 1) >= level);
            // segments oriented with the inside on the left
            let pairs: &[(u8, u8)] = match c {
                1 => &[(3, 2)],
                2 => &[(2, 1)],
                3 => &[(3, 1)],
                4 => &[(1, 0)],
                5 => &[(3, 0), (1, 2)],
                6 => &[(2, 0)],
                7 => &[(3, 0)],
                8 => &[(0, 3)],
                9 => &[(0, 2)],
                10 => &[(0, 1), (2, 3)],
                11 => &[(0, 1)],
                12 => &[(1, 3)],
                13 => &[(1, 2)],
                14 => &[(2, 3)],
                _ => &[],
            };
            for &(a, b) in pairs {
                segs.insert(key(x, y, a), (key(x, y, b), point(x, y, b)));
            }
        }
    }
    let mut out = Vec::new();
    while let Some((start, (first, p0))) = segs.pop_first() {
        let mut poly = vec![p0];
        let mut cur = first;
        while cur != start && poly.len() <= 4 * (w * h) as usize + 8 {
            let Some((next, p)) = segs.remove(&cur) else { break };
            poly.push(p);
            cur = next;
        }
        if poly.len() >= min_len.max(3) {
            out.push(poly);
        }
    }
    out.sort_by_key(|p| std::cmp::Reverse(p.len()));
    out
}

/// A closed polygon simplified to within `tolerance` pixels (Ramer–Douglas–Peucker).
pub fn simplify(poly: &[(f64, f64)], tolerance: f64) -> Vec<(f64, f64)> {
    if poly.len() <= 4 {
        return poly.to_vec();
    }
    // split at the point farthest from the first, so the closed loop becomes two open runs
    let far = (1..poly.len()).max_by(|a, b| dist2(poly[0], poly[*a]).total_cmp(&dist2(poly[0], poly[*b]))).unwrap_or(poly.len() / 2);
    let mut a = rdp(&poly[..=far], tolerance);
    let mut tail: Vec<(f64, f64)> = poly[far..].to_vec();
    tail.push(poly[0]);
    let b = rdp(&tail, tolerance);
    a.pop();
    a.extend(b.iter().take(b.len().saturating_sub(1)));
    a
}

fn dist2(a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)
}

fn rdp(pts: &[(f64, f64)], tol: f64) -> Vec<(f64, f64)> {
    if pts.len() < 3 {
        return pts.to_vec();
    }
    let (a, b) = (pts[0], pts[pts.len() - 1]);
    let len = dist2(a, b).sqrt();
    let (mut best, mut bi) = (0.0, 0);
    for (i, p) in pts.iter().enumerate().take(pts.len() - 1).skip(1) {
        let d = if len < 1e-12 { dist2(a, *p).sqrt() } else { ((b.0 - a.0) * (a.1 - p.1) - (a.0 - p.0) * (b.1 - a.1)).abs() / len };
        if d > best {
            best = d;
            bi = i;
        }
    }
    if best <= tol {
        return vec![a, b];
    }
    let mut l = rdp(&pts[..=bi], tol);
    let r = rdp(&pts[bi..], tol);
    l.pop();
    l.extend(r);
    l
}

/// One Bézier vertex: its position and its incoming and outgoing handles (absolute positions).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BezierPoint {
    pub p: (f64, f64),
    pub handle_in: (f64, f64),
    pub handle_out: (f64, f64),
}

/// A closed roto shape.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RotoShape {
    pub points: Vec<BezierPoint>,
    /// Edge softness in pixels.
    pub feather: f64,
}

impl RotoShape {
    /// A smooth shape through a closed polygon's points (Catmull–Rom handles).
    pub fn from_polygon(poly: &[(f64, f64)]) -> RotoShape {
        let n = poly.len();
        let points = (0..n)
            .map(|i| {
                let (prev, p, next) = (poly[(i + n - 1) % n], poly[i], poly[(i + 1) % n]);
                let t = ((next.0 - prev.0) / 6.0, (next.1 - prev.1) / 6.0);
                BezierPoint { p, handle_in: (p.0 - t.0, p.1 - t.1), handle_out: (p.0 + t.0, p.1 + t.1) }
            })
            .collect();
        RotoShape { points, feather: 0.0 }
    }

    /// The outline flattened to a polygon with `steps` points per segment.
    pub fn flatten(&self, steps: usize) -> Vec<(f64, f64)> {
        let n = self.points.len();
        let steps = steps.clamp(1, 64);
        let mut out = Vec::with_capacity(n * steps);
        for i in 0..n {
            let (a, b) = (self.points[i], self.points[(i + 1) % n]);
            for s in 0..steps {
                let t = s as f64 / steps as f64;
                let u = 1.0 - t;
                let c = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
                out.push((
                    c[0] * a.p.0 + c[1] * a.handle_out.0 + c[2] * b.handle_in.0 + c[3] * b.p.0,
                    c[0] * a.p.1 + c[1] * a.handle_out.1 + c[2] * b.handle_in.1 + c[3] * b.p.1,
                ));
            }
        }
        out
    }

    /// The shape as a mask (even–odd fill, edges antialiased by 4× vertical supersampling).
    pub fn rasterize(&self, width: usize, height: usize) -> Gray {
        let poly = self.flatten(12);
        let mut m = Gray::new(width, height);
        if poly.len() < 3 {
            return m;
        }
        let sub = 4;
        for y in 0..m.height {
            for s in 0..sub {
                let sy = y as f64 + (s as f64 + 0.5) / sub as f64 - 0.5;
                let mut xs: Vec<f64> = Vec::new();
                for i in 0..poly.len() {
                    let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
                    if (a.1 <= sy) != (b.1 <= sy) {
                        xs.push(a.0 + (sy - a.1) / (b.1 - a.1) * (b.0 - a.0));
                    }
                }
                xs.sort_by(f64::total_cmp);
                for pair in xs.chunks(2) {
                    if let [x0, x1] = pair {
                        let (from, to) = ((x0 + 0.5).ceil().max(0.0) as usize, ((x1 + 0.5).ceil().max(0.0) as usize).min(m.width));
                        for x in from..to {
                            m.data[y * m.width + x] += 1.0 / sub as f32;
                        }
                    }
                }
            }
        }
        m
    }

    /// The shape moved by a homography (a planar track): points and handles together.
    pub fn transformed(&self, h: &Matrix3<f64>) -> RotoShape {
        let t = |p: (f64, f64)| apply_h(h, p.0, p.1).unwrap_or(p);
        RotoShape {
            points: self.points.iter().map(|b| BezierPoint { p: t(b.p), handle_in: t(b.handle_in), handle_out: t(b.handle_out) }).collect(),
            feather: self.feather,
        }
    }
}

/// Editable shapes from a mask: outlines simplified to `tolerance` pixels.
pub fn shapes(mask: &Gray, tolerance: f64) -> Vec<RotoShape> {
    contours(mask, 0.5, 8).iter().take(64).map(|c| RotoShape::from_polygon(&simplify(c, tolerance.clamp(0.05, 50.0)))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disc_image() -> Rgba {
        let mut im = Rgba::new(80, 60);
        for y in 0..60 {
            for x in 0..80 {
                let inside = ((x as f64 - 40.0).powi(2) + (y as f64 - 30.0).powi(2)).sqrt() < 15.0;
                let n = ((x * 31 + y * 17) % 7) as f32 * 0.01;
                im.px[y * 80 + x] = if inside { [0.9 - n, 0.3, 0.2 + n, 1.0] } else { [0.2, 0.4 + n, 0.8 - n, 1.0] };
            }
        }
        im
    }

    #[test]
    fn a_prompt_cuts_out_the_disc_and_traces_it() {
        let im = disc_image();
        let prompt = Prompt { positive: vec![(40.0, 30.0)], negative: vec![(5.0, 5.0)], rect: Some((20.0, 10.0, 60.0, 50.0)) };
        let mask = ColourRegion.segment(&im, &prompt).unwrap();
        let area: f32 = mask.data.iter().sum();
        let want = std::f32::consts::PI * 15.0 * 15.0;
        assert!((area - want).abs() < want * 0.06, "{area} vs {want}");
        let s = shapes(&mask, 0.5);
        assert_eq!(s.len(), 1);
        assert!(s[0].points.len() >= 8 && s[0].points.len() < 80, "{}", s[0].points.len());
        // the shape covers the same pixels as the mask
        let back = s[0].rasterize(80, 60);
        let diff: f32 = back.data.iter().zip(&mask.data).map(|(a, b)| (a - b).abs()).sum();
        assert!(diff < want * 0.08, "{diff}");
        // and follows a planar track
        let moved = s[0].transformed(&Matrix3::new(1.0, 0.0, 5.0, 0.0, 1.0, -2.0, 0.0, 0.0, 1.0));
        assert!((moved.points[0].p.0 - s[0].points[0].p.0 - 5.0).abs() < 1e-9);
    }

    #[test]
    fn the_guided_filter_keeps_a_clean_matte_and_snaps_a_rough_one() {
        let guide = Gray::from_fn(40, 20, |x, _| if x < 20 { 0.1 } else { 0.9 });
        let rough = Gray::from_fn(40, 20, |x, _| if x < 17 { 0.0 } else { 1.0 });
        let r = refine_matte(&rough, &guide, 4, 1e-4);
        // the rough edge three pixels early is pulled towards the image edge
        assert!(r.get(18, 10) < 0.75, "{}", r.get(18, 10));
        assert!(r.get(10, 10) < 0.05 && r.get(30, 10) > 0.95);
        let clean = Gray::from_fn(40, 20, |x, _| if x < 20 { 0.0 } else { 1.0 });
        let kept = refine_matte(&clean, &guide, 4, 1e-4);
        assert!(kept.get(19, 10) < 0.05 && kept.get(20, 10) > 0.95);
    }

    #[test]
    fn contours_of_a_square_and_hostile_prompts() {
        let m = Gray::from_fn(20, 20, |x, y| if (5..15).contains(&x) && (5..15).contains(&y) { 1.0 } else { 0.0 });
        let c = contours(&m, 0.5, 3);
        assert_eq!(c.len(), 1);
        let s = simplify(&c[0], 0.1);
        assert!(s.len() >= 4 && s.len() <= 8, "{s:?}");
        assert!(ColourRegion.segment(&Rgba::new(10, 10), &Prompt::default()).is_err());
        let p = Prompt { positive: vec![(f64::NAN, 1.0), (3.0, 3.0)], negative: vec![(1e30, -1e30)], rect: Some((f64::INFINITY, 0.0, 1.0, 1.0)) };
        assert!(ColourRegion.segment(&Rgba::new(10, 10), &p).is_ok());
    }
}
