//! Planar tracking: a region on a flat surface followed by a homography, fitted each frame by
//! the inverse-compositional algorithm (Baker and Matthews, *Lucas-Kanade 20 Years On*, 2004)
//! over an image pyramid, with robust (Huber) weights so glints and small occluders do not drag
//! the plane.
//!
//! [`Layers`] holds several planes in depth order, front first: each plane ignores the pixels the
//! planes in front of it cover, so a hand passing over a screen does not pull the screen's track.

use nalgebra::{Matrix3, SMatrix, SVector};

use crate::geom::apply_h;
use crate::image::{Gray, Pyramid};

type M8 = SMatrix<f64, 8, 8>;
type V8 = SVector<f64, 8>;

/// Settings for [`PlanarTracker`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlanarParams {
    pub levels: usize,
    pub iterations: usize,
    /// About how many samples the finest level uses.
    pub samples: usize,
    /// Mean absolute error above which a frame counts as lost.
    pub max_error: f32,
}

impl Default for PlanarParams {
    fn default() -> PlanarParams {
        PlanarParams { levels: 4, iterations: 40, samples: 4000, max_error: 0.12 }
    }
}

/// One pyramid level of the template.
#[derive(Clone, Debug)]
struct Level {
    /// Normalised template coordinates.
    pts: Vec<(f64, f64)>,
    /// Template intensity at each point.
    t: Vec<f32>,
    /// Steepest-descent row (template gradient times the warp Jacobian at identity).
    sd: Vec<[f64; 8]>,
    /// The level's scale relative to full resolution.
    scale: f64,
}

/// A region on a plane, tracked by a homography from the reference frame.
#[derive(Clone, Debug)]
pub struct PlanarTracker {
    pub params: PlanarParams,
    /// The region's corners in the reference frame, in pixels.
    pub quad: [(f64, f64); 4],
    /// Normalised template coordinates → current frame pixels.
    g: Matrix3<f64>,
    /// Reference pixels → normalised template coordinates.
    nc: Matrix3<f64>,
    levels: Vec<Level>,
    /// The last frame's mean absolute error.
    pub error: f32,
    /// False when the last frame's fit was poor.
    pub ok: bool,
}

/// True when `(x, y)` is inside the quadrilateral `q` (any winding).
pub fn in_quad(q: &[(f64, f64); 4], x: f64, y: f64) -> bool {
    let mut inside = false;
    let mut j = 3;
    for (i, &(xi, yi)) in q.iter().enumerate() {
        let (xj, yj) = q[j];
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

impl PlanarTracker {
    /// A tracker for the region `quad` (corners in pixels, in order around the region) of the
    /// reference frame. `None` when the region is degenerate or has no texture.
    pub fn new(reference: &Gray, quad: [(f64, f64); 4], params: PlanarParams) -> Option<PlanarTracker> {
        if quad.iter().any(|p| !p.0.is_finite() || !p.1.is_finite()) {
            return None;
        }
        let (minx, maxx) = quad.iter().fold((f64::MAX, f64::MIN), |a, p| (a.0.min(p.0), a.1.max(p.0)));
        let (miny, maxy) = quad.iter().fold((f64::MAX, f64::MIN), |a, p| (a.0.min(p.1), a.1.max(p.1)));
        let (cx, cy) = ((minx + maxx) * 0.5, (miny + maxy) * 0.5);
        let k = ((maxx - minx).max(maxy - miny) * 0.5).max(1e-6);
        if k < 3.0 {
            return None;
        }
        let nc = Matrix3::new(1.0 / k, 0.0, -cx / k, 0.0, 1.0 / k, -cy / k, 0.0, 0.0, 1.0);
        let inv = Matrix3::new(k, 0.0, cx, 0.0, k, cy, 0.0, 0.0, 1.0);
        let pyr = Pyramid::build(reference, params.levels.clamp(1, 8));
        let area = ((maxx - minx) * (maxy - miny)).max(1.0);
        let step0 = (area / params.samples.clamp(64, 200_000) as f64).sqrt().max(1.0);
        let mut levels = Vec::new();
        let mut prev_energy = 0.0;
        for (l, img) in pyr.levels.iter().enumerate() {
            let scale = 0.5f64.powi(l as i32);
            let step = step0.max(1.0 / scale);
            let mut lv = Level { pts: Vec::new(), t: Vec::new(), sd: Vec::new(), scale };
            let mut y = miny;
            while y <= maxy {
                let mut x = minx;
                while x <= maxx {
                    if in_quad(&quad, x, y) {
                        let (sx, sy) = (x * scale, y * scale);
                        let (gx, gy) = img.grad(sx, sy);
                        // gradient with respect to normalised coordinates
                        let (gx, gy) = (f64::from(gx) * k * scale, f64::from(gy) * k * scale);
                        let (xn, yn) = ((x - cx) / k, (y - cy) / k);
                        lv.pts.push((xn, yn));
                        lv.t.push(img.sample(sx, sy));
                        lv.sd.push([gx * xn, gy * xn, gx * yn, gy * yn, gx, gy, -(gx * xn + gy * yn) * xn, -(gx * xn + gy * yn) * yn]);
                    }
                    x += step;
                }
                y += step;
            }
            // a level whose texture blurs away would only add noise to the fit
            let energy = lv.sd.iter().map(|s| (s[4] * s[4] + s[5] * s[5]) / (k * k * scale * scale)).sum::<f64>() / lv.sd.len().max(1) as f64;
            // halving a textured image raises its gradient per pixel; when a level's gradient
            // falls instead, the blur is eating the pattern and coarser levels would alias it
            let keep = lv.pts.len() >= 16 && (l == 0 || energy > 0.5 * prev_energy);
            prev_energy = energy;
            if keep {
                levels.push(lv);
            } else if l > 0 {
                break;
            }
        }
        let texture: f64 = levels.first().map_or(0.0, |l| l.sd.iter().map(|s| s[4] * s[4] + s[5] * s[5]).sum::<f64>() / l.sd.len().max(1) as f64);
        if levels.is_empty() || texture < 1e-8 {
            return None;
        }
        Some(PlanarTracker { params, quad, g: inv, nc, levels, error: 0.0, ok: true })
    }

    /// Reference pixels → current frame pixels.
    pub fn homography(&self) -> Matrix3<f64> {
        self.g * self.nc
    }

    /// Sets the homography (reference pixels → current pixels), for a known start.
    pub fn set_homography(&mut self, h: &Matrix3<f64>) {
        if h.iter().all(|v| v.is_finite()) {
            self.g = h * self.nc.try_inverse().unwrap_or_else(Matrix3::identity);
        }
    }

    /// The region's corners in the current frame.
    pub fn corners(&self) -> [(f64, f64); 4] {
        let h = self.homography();
        self.quad.map(|p| apply_h(&h, p.0, p.1).unwrap_or(p))
    }

    /// Moves the plane onto `frame`. `ignore` says which pixels of the frame to skip (covered by
    /// something in front). Returns whether the fit is good.
    pub fn track(&mut self, frame: &Gray, ignore: &dyn Fn(f64, f64) -> bool) -> bool {
        self.track_within(frame, ignore, None)
    }

    /// [`PlanarTracker::track`] within a time budget, for live input: the fit stops iterating
    /// when `deadline` passes and keeps what it has (coarse levels first, so a short budget
    /// still follows large motion).
    pub fn track_within(&mut self, frame: &Gray, ignore: &dyn Fn(f64, f64) -> bool, deadline: Option<std::time::Instant>) -> bool {
        let pyr = Pyramid::build(frame, self.levels.len());
        let mut g = self.g;
        let mut err = f32::INFINITY;
        for (l, lv) in self.levels.iter().enumerate().rev() {
            let Some(img) = pyr.levels.get(l) else { continue };
            let s = lv.scale;
            let iters = if l == 0 { self.params.iterations } else { self.params.iterations / 2 + 1 };
            for it in 0..iters {
                if it > 0 && deadline.is_some_and(|d| std::time::Instant::now() >= d) {
                    break;
                }
                // residuals, robust scale and weighted normal equations
                let mut res: Vec<(usize, f64)> = Vec::with_capacity(lv.pts.len());
                for (i, &(xn, yn)) in lv.pts.iter().enumerate() {
                    let Some((x, y)) = apply_h(&g, xn, yn) else { continue };
                    if !img.inside(x * s, y * s, 0.0) || ignore(x, y) {
                        continue;
                    }
                    res.push((i, f64::from(img.sample(x * s, y * s) - lv.t[i])));
                }
                if res.len() < 12 {
                    break;
                }
                let mut abs: Vec<f64> = res.iter().map(|r| r.1.abs()).collect();
                let mid = abs.len() / 2;
                abs.select_nth_unstable_by(mid, f64::total_cmp);
                let huber = (abs[mid] * 1.4826 * 1.345).max(0.01);
                let (mut hm, mut b) = (M8::zeros(), V8::zeros());
                let mut sum = 0.0;
                for &(i, e) in &res {
                    let w = if e.abs() <= huber { 1.0 } else { huber / e.abs() };
                    let sd = V8::from_column_slice(&lv.sd[i]);
                    hm += sd * sd.transpose() * w;
                    b += sd * (e * w);
                    sum += e.abs();
                }
                err = (sum / res.len() as f64) as f32;
                let Some(dp) = hm.cholesky().map(|c| c.solve(&b)) else { break };
                let dw = Matrix3::new(1.0 + dp[0], dp[2], dp[4], dp[1], 1.0 + dp[3], dp[5], dp[6], dp[7], 1.0);
                let Some(inv) = dw.try_inverse() else { break };
                let next = g * inv;
                if !next.iter().all(|v| v.is_finite()) {
                    break;
                }
                g = if next[(2, 2)].abs() > 1e-12 { next / next[(2, 2)] } else { next };
                if dp.norm() < 1e-5 {
                    break;
                }
            }
        }
        self.ok = err <= self.params.max_error;
        self.error = if err.is_finite() { err } else { 1.0 };
        if self.ok {
            self.g = g;
        }
        self.ok
    }

    /// Finds a lost plane again: the coarsest template level is matched against the whole
    /// frame by normalised cross-correlation (translation only), and the plane is placed there
    /// keeping its current shape. Returns whether a match above `min_score` was found.
    pub fn relocate(&mut self, frame: &Gray, min_score: f32) -> bool {
        let Some(lv) = self.levels.last() else { return false };
        let s = lv.scale;
        let pyr = Pyramid::build(frame, self.levels.len());
        let Some(img) = pyr.levels.get(self.levels.len() - 1) else { return false };
        // the template as level pixels relative to the region's centre (normalised (0, 0))
        let inv = self.nc.try_inverse().unwrap_or_else(Matrix3::identity);
        let Some(centre) = apply_h(&inv, 0.0, 0.0) else { return false };
        let pts: Vec<(f64, f64, f32)> = lv
            .pts
            .iter()
            .zip(&lv.t)
            .filter_map(|(&(xn, yn), &t)| apply_h(&inv, xn, yn).map(|(x, y)| ((x - centre.0) * s, (y - centre.1) * s, t)))
            .take(4000)
            .collect();
        if pts.len() < 16 {
            return false;
        }
        let n = pts.len() as f32;
        let tm = pts.iter().map(|p| p.2).sum::<f32>() / n;
        let tn = pts.iter().map(|p| (p.2 - tm).powi(2)).sum::<f32>().sqrt().max(1e-6);
        let mut best = (f32::MIN, 0.0, 0.0);
        // at most about 40 000 candidate positions; the fine fit afterwards closes the gap
        let stride = ((img.width * img.height) as f64 / 40_000.0).sqrt().ceil().max(1.0) as usize;
        for cy in (0..img.height).step_by(stride) {
            for cx in (0..img.width).step_by(stride) {
                let (cxf, cyf) = (cx as f64, cy as f64);
                let vals: Vec<f32> = pts.iter().map(|p| img.sample(cxf + p.0, cyf + p.1)).collect();
                let m = vals.iter().sum::<f32>() / n;
                let norm = vals.iter().map(|v| (v - m).powi(2)).sum::<f32>().sqrt().max(1e-6);
                let score = vals.iter().zip(&pts).map(|(v, p)| (v - m) * (p.2 - tm)).sum::<f32>() / (norm * tn);
                if score > best.0 {
                    best = (score, cxf, cyf);
                }
            }
        }
        if best.0 < min_score {
            return false;
        }
        // move the plane so its centre lands on the match, then refine at full resolution
        let target = (best.1 / s, best.2 / s);
        let h = self.homography();
        let Some(now) = apply_h(&h, centre.0, centre.1) else { return false };
        let shift = Matrix3::new(1.0, 0.0, target.0 - now.0, 0.0, 1.0, target.1 - now.1, 0.0, 0.0, 1.0);
        let moved = shift * h;
        let keep = self.g;
        self.set_homography(&moved);
        if self.track(frame, &|_, _| false) {
            true
        } else {
            self.g = keep;
            false
        }
    }
}

/// Planes in depth order, front first.
#[derive(Clone, Debug, Default)]
pub struct Layers {
    pub layers: Vec<PlanarTracker>,
}

impl Layers {
    /// Tracks every layer onto `frame`, front to back; each layer skips the pixels covered by
    /// the layers in front. Returns each layer's success.
    pub fn track(&mut self, frame: &Gray) -> Vec<bool> {
        let mut covers: Vec<[(f64, f64); 4]> = Vec::new();
        let mut out = Vec::new();
        for l in &mut self.layers {
            let front = covers.clone();
            let ok = l.track(frame, &|x, y| front.iter().any(|q| in_quad(q, x, y)));
            out.push(ok);
            covers.push(l.corners());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::tests::texture;

    /// `base` seen through homography `h` (frame pixel p shows base at h⁻¹ p), with an optional
    /// flat occluder rectangle.
    fn warped(base: &Gray, h: &Matrix3<f64>, occluder: Option<(f64, f64, f64, f64)>) -> Gray {
        let inv = h.try_inverse().unwrap_or_else(Matrix3::identity);
        Gray::from_fn(base.width, base.height, |x, y| {
            let (xf, yf) = (x as f64, y as f64);
            if occluder.is_some_and(|o| xf >= o.0 && xf < o.2 && yf >= o.1 && yf < o.3) {
                return 0.9;
            }
            let (u, v) = apply_h(&inv, xf, yf).unwrap_or((0.0, 0.0));
            base.sample(u, v)
        })
    }

    const QUAD: [(f64, f64); 4] = [(60.0, 50.0), (180.0, 50.0), (180.0, 150.0), (60.0, 150.0)];

    #[test]
    fn a_plane_is_followed_through_perspective_motion() {
        let base = texture(240, 200, 0.0, 0.0);
        let mut t = PlanarTracker::new(&base, QUAD, PlanarParams::default()).unwrap();
        let mut h = Matrix3::identity();
        for f in 1..=8 {
            let a = f as f64;
            h = Matrix3::new(1.0 + 0.01 * a, 0.02 * a, 2.5 * a, -0.01 * a, 1.0 - 0.005 * a, 1.5 * a, 0.00003 * a, -0.00002 * a, 1.0);
            assert!(t.track(&warped(&base, &h, None), &|_, _| false), "frame {f}: {}", t.error);
        }
        for (c, q) in t.corners().iter().zip(QUAD) {
            let (x, y) = apply_h(&h, q.0, q.1).unwrap_or((0.0, 0.0));
            assert!((c.0 - x).abs() < 0.1 && (c.1 - y).abs() < 0.1, "{c:?} vs {x} {y}");
        }
    }

    #[test]
    fn a_front_layer_keeps_its_occluded_back_layer_steady() {
        let base = texture(240, 200, 0.0, 0.0);
        let front_quad = [(100.0, 60.0), (150.0, 60.0), (150.0, 140.0), (100.0, 140.0)];
        // a bright panel in front, moving right, over the textured back plane moving down
        let panel = Gray::from_fn(240, 200, |x, y| 0.5 + 0.3 * (x as f32 * 0.31).sin() * (y as f32 * 0.23).cos() + 0.15 * ((x as f32 - y as f32) * 0.13).sin());
        let compose = |f: f64| {
            let back = warped(&base, &Matrix3::new(1.0, 0.0, 0.0, 0.0, 1.0, 1.0 * f, 0.0, 0.0, 1.0), None);
            let q = front_quad.map(|p| (p.0 + 3.0 * f, p.1));
            Gray::from_fn(240, 200, |x, y| {
                if in_quad(&q, x as f64, y as f64) { panel.get(x as i64 - (3.0 * f) as i64, y as i64) } else { back.get(x as i64, y as i64) }
            })
        };
        let first = compose(0.0);
        let front = PlanarTracker::new(&first, front_quad, PlanarParams::default());
        let back = PlanarTracker::new(&first, QUAD, PlanarParams::default());
        let mut layers = Layers { layers: front.into_iter().chain(back).collect() };
        assert_eq!(layers.layers.len(), 2);
        for f in 1..=6 {
            let ok = layers.track(&compose(f as f64));
            assert!(ok.iter().all(|o| *o), "frame {f}: {ok:?} {:?}", layers.layers.iter().map(|l| l.error).collect::<Vec<_>>());
        }
        let back_h = layers.layers[1].homography();
        assert!((back_h[(1, 2)] - 6.0).abs() < 0.3 && back_h[(0, 2)].abs() < 0.3, "{back_h}");
        let front_h = layers.layers[0].homography();
        assert!((front_h[(0, 2)] - 18.0).abs() < 0.3, "{front_h}");
    }

    #[test]
    fn a_lost_plane_is_found_again() {
        let base = texture(240, 200, 0.0, 0.0);
        let mut t = PlanarTracker::new(&base, QUAD, PlanarParams::default()).unwrap();
        // the region jumps 50 px, far beyond what frame-to-frame tracking follows
        let jumped = warped(&base, &Matrix3::new(1.0, 0.0, 50.0, 0.0, 1.0, 30.0, 0.0, 0.0, 1.0), None);
        assert!(t.relocate(&jumped, 0.6));
        let c = t.corners()[0];
        assert!((c.0 - 110.0).abs() < 0.5 && (c.1 - 80.0).abs() < 0.5, "{c:?}");
        assert!(!t.relocate(&Gray::from_fn(240, 200, |_, _| 0.5), 0.6));
    }

    #[test]
    fn degenerate_regions_are_refused() {
        let base = texture(100, 100, 0.0, 0.0);
        assert!(PlanarTracker::new(&base, [(10.0, 10.0); 4], PlanarParams::default()).is_none());
        assert!(PlanarTracker::new(&Gray::from_fn(100, 100, |_, _| 0.3), QUAD, PlanarParams::default()).is_none());
        assert!(PlanarTracker::new(&base, [(f64::NAN, 0.0), (1.0, 1.0), (2.0, 2.0), (3.0, 3.0)], PlanarParams::default()).is_none());
    }

    #[test]
    fn quads_contain_their_middle() {
        assert!(in_quad(&QUAD, 100.0, 100.0));
        assert!(!in_quad(&QUAD, 10.0, 100.0));
    }
}
