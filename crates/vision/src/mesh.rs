//! Mesh-warp tracking of deforming surfaces: a grid of vertices over a region of the reference
//! frame, moved each frame so the piecewise-bilinear warp of the template matches the image,
//! with a Laplacian smoothness term that lets the mesh bend but not tear (in the spirit of the
//! deformable-surface literature, e.g. Pilet, Lepetit and Fua 2008). Rigid and perspective
//! motion comes first from a [`crate::planar::PlanarTracker`] over the same region when one is
//! given, so the mesh only has to absorb the bending.

use nalgebra::{DMatrix, DVector, Matrix3};

use crate::geom::apply_h;
use crate::image::{Gray, Pyramid};
use crate::limits::MAX_MESH_SIDE;

/// Settings for [`MeshTracker`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshParams {
    /// Cells across and down.
    pub cells_x: usize,
    pub cells_y: usize,
    /// Weight of the smoothness term against the image term.
    pub stiffness: f64,
    pub iterations: usize,
    pub levels: usize,
    /// About how many template samples the finest level uses.
    pub samples: usize,
}

impl Default for MeshParams {
    fn default() -> MeshParams {
        MeshParams { cells_x: 6, cells_y: 6, stiffness: 0.02, iterations: 15, levels: 3, samples: 6000 }
    }
}

#[derive(Clone, Debug)]
struct Sample {
    /// The four vertices around the sample and their bilinear weights.
    v: [usize; 4],
    w: [f64; 4],
    t: f32,
}

/// A deforming surface tracked by a vertex mesh.
#[derive(Clone, Debug)]
pub struct MeshTracker {
    pub params: MeshParams,
    /// Vertices in the reference frame, row by row (`(cells_x + 1) * (cells_y + 1)`).
    pub rest: Vec<(f64, f64)>,
    /// Vertices in the current frame.
    pub verts: Vec<(f64, f64)>,
    /// Template samples per pyramid level, finest first, with each level's scale and mean
    /// squared gradient (in full-resolution units), which scales the smoothness term.
    levels: Vec<(f64, f64, Vec<Sample>)>,
    pub error: f32,
}

impl MeshTracker {
    /// A mesh over the rectangle `(x0, y0)–(x1, y1)` of the reference frame.
    pub fn new(reference: &Gray, rect: (f64, f64, f64, f64), params: MeshParams) -> Option<MeshTracker> {
        let (x0, y0, x1, y1) = rect;
        if ![x0, y0, x1, y1].iter().all(|v| v.is_finite()) || x1 - x0 < 8.0 || y1 - y0 < 8.0 {
            return None;
        }
        let params = MeshParams { cells_x: params.cells_x.clamp(1, MAX_MESH_SIDE), cells_y: params.cells_y.clamp(1, MAX_MESH_SIDE), ..params };
        let (nx, ny) = (params.cells_x, params.cells_y);
        let mut rest = Vec::with_capacity((nx + 1) * (ny + 1));
        for j in 0..=ny {
            for i in 0..=nx {
                rest.push((x0 + (x1 - x0) * i as f64 / nx as f64, y0 + (y1 - y0) * j as f64 / ny as f64));
            }
        }
        let pyr = Pyramid::build(reference, params.levels.clamp(1, 6));
        let step0 = ((x1 - x0) * (y1 - y0) / params.samples.clamp(64, 200_000) as f64).sqrt().max(1.0);
        let mut levels = Vec::new();
        for (l, img) in pyr.levels.iter().enumerate() {
            let s = 0.5f64.powi(l as i32);
            let step = step0.max(1.0 / s);
            let mut v = Vec::new();
            let mut energy = 0.0;
            let mut y = y0;
            while y < y1 {
                let mut x = x0;
                while x < x1 {
                    let (u, w) = ((x - x0) / (x1 - x0) * nx as f64, (y - y0) / (y1 - y0) * ny as f64);
                    let (ci, cj) = ((u.floor() as usize).min(nx - 1), (w.floor() as usize).min(ny - 1));
                    let (a, b) = (u - ci as f64, w - cj as f64);
                    let k = cj * (nx + 1) + ci;
                    let (gx, gy) = img.grad(x * s, y * s);
                    energy += (f64::from(gx) * f64::from(gx) + f64::from(gy) * f64::from(gy)) * s * s;
                    v.push(Sample {
                        v: [k, k + 1, k + nx + 1, k + nx + 2],
                        w: [(1.0 - a) * (1.0 - b), a * (1.0 - b), (1.0 - a) * b, a * b],
                        t: img.sample(x * s, y * s),
                    });
                    x += step;
                }
                y += step;
            }
            let energy = energy / v.len().max(1) as f64;
            levels.push((s, energy.max(1e-9), v));
        }
        Some(MeshTracker { params, verts: rest.clone(), rest, levels, error: 0.0 })
    }

    /// Moves every vertex by a homography from the reference frame (a planar track's result).
    pub fn place(&mut self, h: &Matrix3<f64>) {
        for (v, r) in self.verts.iter_mut().zip(&self.rest) {
            if let Some(p) = apply_h(h, r.0, r.1) {
                *v = p;
            }
        }
    }

    /// The current position of reference point `(x, y)` (inside the mesh).
    pub fn warp(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        let (nx, ny) = (self.params.cells_x, self.params.cells_y);
        let (x0, y0) = *self.rest.first()?;
        let (x1, y1) = *self.rest.last()?;
        let (u, w) = ((x - x0) / (x1 - x0) * nx as f64, (y - y0) / (y1 - y0) * ny as f64);
        if !(0.0..=nx as f64).contains(&u) || !(0.0..=ny as f64).contains(&w) {
            return None;
        }
        let (ci, cj) = ((u.floor() as usize).min(nx - 1), (w.floor() as usize).min(ny - 1));
        let (a, b) = (u - ci as f64, w - cj as f64);
        let k = cj * (nx + 1) + ci;
        let g = |i: usize| self.verts.get(i).copied().unwrap_or((0.0, 0.0));
        let ws = [(1.0 - a) * (1.0 - b), a * (1.0 - b), (1.0 - a) * b, a * b];
        let vs = [g(k), g(k + 1), g(k + nx + 1), g(k + nx + 2)];
        Some(ws.iter().zip(vs).fold((0.0, 0.0), |acc, (w, v)| (acc.0 + w * v.0, acc.1 + w * v.1)))
    }

    /// Moves the mesh onto `frame` by Gauss–Newton on the vertex positions. Returns the mean
    /// absolute error of the fit.
    pub fn track(&mut self, frame: &Gray) -> f32 {
        self.track_within(frame, None)
    }

    /// [`MeshTracker::track`] within a time budget: iterations stop once `deadline` passes.
    pub fn track_within(&mut self, frame: &Gray, deadline: Option<std::time::Instant>) -> f32 {
        let n = self.verts.len();
        let (nx, ny) = (self.params.cells_x, self.params.cells_y);
        let pyr = Pyramid::build(frame, self.levels.len());
        // smoothness: the umbrella Laplacian of every interior vertex, per axis
        let mut lap: Vec<(usize, [usize; 4])> = Vec::new();
        for j in 1..ny {
            for i in 1..nx {
                let k = j * (nx + 1) + i;
                lap.push((k, [k - 1, k + 1, k - nx - 1, k + nx + 1]));
            }
        }
        let mut err = 0.0f32;
        for (l, (s, energy, samples)) in self.levels.iter().enumerate().rev() {
            let Some(img) = pyr.levels.get(l) else { continue };
            let lambda = self.params.stiffness * energy * samples.len() as f64 / n.max(1) as f64;
            for it in 0..self.params.iterations.clamp(1, 100) {
                if it > 0 && deadline.is_some_and(|d| std::time::Instant::now() >= d) {
                    break;
                }
                let mut a = DMatrix::<f64>::zeros(2 * n, 2 * n);
                let mut b = DVector::<f64>::zeros(2 * n);
                let mut sum = 0.0;
                let mut used = 0usize;
                for sm in samples {
                    let (mut x, mut y) = (0.0, 0.0);
                    for q in 0..4 {
                        let v = self.verts.get(sm.v[q]).copied().unwrap_or((0.0, 0.0));
                        x += sm.w[q] * v.0;
                        y += sm.w[q] * v.1;
                    }
                    if !img.inside(x * s, y * s, 1.0) {
                        continue;
                    }
                    let e = f64::from(img.sample(x * s, y * s) - sm.t);
                    let (gx, gy) = img.grad(x * s, y * s);
                    let (gx, gy) = (f64::from(gx) * s, f64::from(gy) * s);
                    sum += e.abs();
                    used += 1;
                    for p in 0..4 {
                        let (vp, wp) = (sm.v[p], sm.w[p]);
                        b[2 * vp] -= wp * gx * e;
                        b[2 * vp + 1] -= wp * gy * e;
                        for q in 0..4 {
                            let (vq, wq) = (sm.v[q], sm.w[q]);
                            let ww = wp * wq;
                            a[(2 * vp, 2 * vq)] += ww * gx * gx;
                            a[(2 * vp, 2 * vq + 1)] += ww * gx * gy;
                            a[(2 * vp + 1, 2 * vq)] += ww * gy * gx;
                            a[(2 * vp + 1, 2 * vq + 1)] += ww * gy * gy;
                        }
                    }
                }
                if used < 8 {
                    break;
                }
                err = (sum / used as f64) as f32;
                // λ |4 v_k − Σ neighbours|² per axis
                for (k, nb) in &lap {
                    let mut coef: Vec<(usize, f64)> = vec![(*k, 4.0)];
                    coef.extend(nb.iter().map(|m| (*m, -1.0)));
                    for axis in 0..2 {
                        let val: f64 = coef.iter().map(|(i, c)| c * if axis == 0 { self.verts[*i].0 } else { self.verts[*i].1 }).sum();
                        for (i, ci) in &coef {
                            b[2 * i + axis] -= lambda * ci * val;
                            for (j, cj) in &coef {
                                a[(2 * i + axis, 2 * j + axis)] += lambda * ci * cj;
                            }
                        }
                    }
                }
                for d in 0..2 * n {
                    a[(d, d)] += 1e-6 + 1e-3 * a[(d, d)];
                }
                let Some(delta) = a.cholesky().map(|c| c.solve(&b)) else { break };
                if !delta.iter().all(|v| v.is_finite()) {
                    break;
                }
                let mut step = 0.0f64;
                for (k, v) in self.verts.iter_mut().enumerate() {
                    let (dx, dy) = (delta[2 * k].clamp(-8.0, 8.0), delta[2 * k + 1].clamp(-8.0, 8.0));
                    v.0 += dx;
                    v.1 += dy;
                    step = step.max(dx.abs()).max(dy.abs());
                }
                if step < 1e-3 {
                    break;
                }
            }
        }
        self.error = err;
        err
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::tests::texture;

    /// `base` bent by a sideways sine wave of amplitude `amp`.
    fn bent(base: &Gray, amp: f64) -> Gray {
        Gray::from_fn(base.width, base.height, |x, y| base.sample(x as f64 - amp * (y as f64 / 40.0).sin(), y as f64))
    }

    #[test]
    fn the_mesh_follows_a_bending_surface() {
        let base = texture(200, 160, 0.0, 0.0);
        let mut m = MeshTracker::new(&base, (40.0, 30.0, 160.0, 130.0), MeshParams::default()).unwrap();
        for f in 1..=5 {
            m.track(&bent(&base, f as f64));
        }
        // a point at the reference (100, y) is now displaced by 5·sin(y/40)
        for &y in &[40.0, 80.0, 120.0] {
            let (x, yy) = m.warp(100.0, y).unwrap();
            let want = 100.0 + 5.0 * (y / 40.0_f64).sin();
            assert!((x - want).abs() < 0.6 && (yy - y).abs() < 0.6, "{y}: {x} {yy} want {want}");
        }
        assert!(m.error < 0.02, "{}", m.error);
    }

    #[test]
    fn bad_rectangles_are_refused() {
        let base = texture(50, 50, 0.0, 0.0);
        assert!(MeshTracker::new(&base, (0.0, 0.0, 3.0, 3.0), MeshParams::default()).is_none());
        assert!(MeshTracker::new(&base, (f64::NAN, 0.0, 30.0, 30.0), MeshParams::default()).is_none());
        let m = MeshTracker::new(&base, (5.0, 5.0, 45.0, 45.0), MeshParams { cells_x: 1000, ..MeshParams::default() }).unwrap();
        assert_eq!(m.params.cells_x, MAX_MESH_SIDE);
        assert!(m.warp(-10.0, 0.0).is_none());
    }
}
