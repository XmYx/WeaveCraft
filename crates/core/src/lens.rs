//! Lens distortion models shared by everything that bends or unbends an image: the live lens node
//! today, the camera solver tomorrow. One definition keeps the preview, the exported ST-map and
//! the solve in exact agreement.
//!
//! Coordinates are *lens units*: the offset from the principal point divided by the focal length,
//! both in pixels, so a point on the optical axis is `(0, 0)`. [`Lens::distort`] maps an
//! ideal (undistorted) point to where the lens put it; [`Lens::undistort`] is the inverse.
//!
//! * [`Model::BrownConrady`]: radial `k1 k2 k3` and tangential `p1 p2` terms, as in the common
//!   pinhole-camera calibration literature.
//! * [`Model::Division`]: the division model with `k1 k2`; its undistort is closed form, so it is
//!   the cheap choice for strong wide-angle lenses.

/// Which distortion equations apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Model {
    #[default]
    BrownConrady,
    Division,
}

impl Model {
    /// The names a stepped parameter lists, in index order.
    pub const NAMES: [&'static str; 2] = ["Brown-Conrady", "Division"];

    /// The model for choice index `i` (anything unknown is Brown-Conrady).
    pub fn from_index(i: usize) -> Model {
        if i == 1 { Model::Division } else { Model::BrownConrady }
    }
}

/// A lens: a model and its coefficients.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Lens {
    pub model: Model,
    /// Radial coefficients (the division model uses `k1` and `k2` only).
    pub k1: f64,
    pub k2: f64,
    pub k3: f64,
    /// Tangential coefficients (Brown-Conrady only).
    pub p1: f64,
    pub p2: f64,
}

/// The most Newton steps an inverse takes.
const ITERATIONS: usize = 24;

impl Lens {
    /// The same lens with every coefficient finite and small enough to keep the maths stable.
    pub fn sanitized(self) -> Lens {
        let c = |v: f64| if v.is_finite() { v.clamp(-8.0, 8.0) } else { 0.0 };
        Lens { model: self.model, k1: c(self.k1), k2: c(self.k2), k3: c(self.k3), p1: c(self.p1), p2: c(self.p2) }
    }

    /// True when the lens changes nothing.
    pub fn is_identity(&self) -> bool {
        self.k1 == 0.0 && self.k2 == 0.0 && self.k3 == 0.0 && self.p1 == 0.0 && self.p2 == 0.0
    }

    /// Ideal point to distorted point.
    pub fn distort(&self, x: f64, y: f64) -> (f64, f64) {
        let (x, y) = (finite(x), finite(y));
        let l = self.sanitized();
        match l.model {
            Model::BrownConrady => l.bc_forward(x, y),
            // the division model is defined distorted -> ideal, so distorting is its inverse
            Model::Division => l.div_inverse(x, y),
        }
    }

    /// Distorted point to ideal point.
    pub fn undistort(&self, x: f64, y: f64) -> (f64, f64) {
        let (x, y) = (finite(x), finite(y));
        let l = self.sanitized();
        match l.model {
            Model::BrownConrady => l.bc_inverse(x, y),
            Model::Division => l.div_forward(x, y),
        }
    }

    fn bc_forward(&self, x: f64, y: f64) -> (f64, f64) {
        let r2 = x * x + y * y;
        let radial = 1.0 + r2 * (self.k1 + r2 * (self.k2 + r2 * self.k3));
        let dx = 2.0 * self.p1 * x * y + self.p2 * (r2 + 2.0 * x * x);
        let dy = self.p1 * (r2 + 2.0 * y * y) + 2.0 * self.p2 * x * y;
        (x * radial + dx, y * radial + dy)
    }

    /// Inverse by damped Newton steps on the forward map (numerical Jacobian), started at the input.
    fn bc_inverse(&self, xd: f64, yd: f64) -> (f64, f64) {
        let (mut x, mut y) = (xd, yd);
        for _ in 0..ITERATIONS {
            let (fx, fy) = self.bc_forward(x, y);
            let (ex, ey) = (fx - xd, fy - yd);
            if ex * ex + ey * ey < 1e-24 {
                break;
            }
            let h = 1e-6;
            let (ax, ay) = self.bc_forward(x + h, y);
            let (bx, by) = self.bc_forward(x, y + h);
            let (j11, j21) = ((ax - fx) / h, (ay - fy) / h);
            let (j12, j22) = ((bx - fx) / h, (by - fy) / h);
            let det = j11 * j22 - j12 * j21;
            if !det.is_finite() || det.abs() < 1e-12 {
                break;
            }
            let (sx, sy) = ((j22 * ex - j12 * ey) / det, (j11 * ey - j21 * ex) / det);
            let n = (sx * sx + sy * sy).sqrt();
            let k = if n > 0.5 { 0.5 / n } else { 1.0 };
            x -= sx * k;
            y -= sy * k;
        }
        if x.is_finite() && y.is_finite() { (x, y) } else { (xd, yd) }
    }

    /// Division model, distorted -> ideal.
    fn div_forward(&self, x: f64, y: f64) -> (f64, f64) {
        let r2 = x * x + y * y;
        let d = 1.0 + r2 * (self.k1 + r2 * self.k2);
        if d.abs() < 1e-9 { (x, y) } else { (x / d, y / d) }
    }

    /// Division model, ideal -> distorted: solve `r_d = r_u (1 + k1 r_d^2 + k2 r_d^4)` for `r_d`.
    fn div_inverse(&self, x: f64, y: f64) -> (f64, f64) {
        let ru = (x * x + y * y).sqrt();
        if ru < 1e-12 {
            return (x, y);
        }
        let mut rd = ru;
        for _ in 0..ITERATIONS {
            let r2 = rd * rd;
            let f = rd - ru * (1.0 + r2 * (self.k1 + r2 * self.k2));
            let df = 1.0 - ru * rd * (2.0 * self.k1 + 4.0 * self.k2 * r2);
            if f.abs() < 1e-14 || df.abs() < 1e-9 {
                break;
            }
            rd = (rd - f / df).clamp(0.0, 1e3);
        }
        let s = rd / ru;
        if s.is_finite() { (x * s, y * s) } else { (x, y) }
    }
}

fn finite(v: f64) -> f64 {
    if v.is_finite() { v.clamp(-1e6, 1e6) } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brown_conrady_round_trips() {
        let l = Lens { model: Model::BrownConrady, k1: -0.2, k2: 0.05, k3: 0.0, p1: 0.002, p2: -0.001 };
        for &(x, y) in &[(0.0, 0.0), (0.3, -0.2), (-0.6, 0.45), (0.8, 0.8)] {
            let (dx, dy) = l.distort(x, y);
            let (ux, uy) = l.undistort(dx, dy);
            assert!((ux - x).abs() < 1e-6 && (uy - y).abs() < 1e-6, "{x} {y} -> {ux} {uy}");
        }
    }

    #[test]
    fn division_round_trips() {
        let l = Lens { model: Model::Division, k1: -0.3, k2: 0.02, ..Lens::default() };
        for &(x, y) in &[(0.1, 0.1), (-0.5, 0.2), (0.7, -0.6)] {
            let (ux, uy) = l.undistort(x, y);
            let (dx, dy) = l.distort(ux, uy);
            assert!((dx - x).abs() < 1e-8 && (dy - y).abs() < 1e-8);
        }
    }

    #[test]
    fn barrel_distortion_pulls_points_inwards() {
        let l = Lens { k1: -0.3, ..Lens::default() };
        let (x, _) = l.distort(0.5, 0.0);
        assert!(x < 0.5);
    }

    #[test]
    fn identity_and_hostile_coefficients_are_safe() {
        assert_eq!(Lens::default().distort(0.4, -0.3), (0.4, -0.3));
        let l = Lens { k1: f64::NAN, k2: f64::INFINITY, k3: 1e300, p1: f64::NAN, p2: 0.0, model: Model::Division };
        let (x, y) = l.distort(0.5, 0.5);
        assert!(x.is_finite() && y.is_finite());
        let (x, y) = l.undistort(f64::NAN, 1.0);
        assert!(x.is_finite() && y.is_finite());
    }
}
