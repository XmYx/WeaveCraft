//! The splat value and the small vector and quaternion helpers the rest of the crate shares.

use crate::limits::MAX_COORDINATE;

/// Smallest standard deviation kept on any axis.
pub const MIN_SCALE: f32 = 1.0e-7;
/// Largest standard deviation kept on any axis.
pub const MAX_SCALE: f32 = 1.0e6;
/// Largest linear colour component kept (linear RGB may exceed 1 for bright splats).
pub const MAX_COLOR: f32 = 64.0;

/// A stable splat identity that follows one splat through time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SplatId(pub u32);

/// One 3D gaussian splat.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gaussian {
    /// Centre.
    pub pos: [f32; 3],
    /// Standard deviation per local axis.
    pub scale: [f32; 3],
    /// Orientation as a unit quaternion, `w, x, y, z`.
    pub rot: [f32; 4],
    /// Linear RGB.
    pub color: [f32; 3],
    /// Opacity in `0..=1`.
    pub opacity: f32,
}

impl Default for Gaussian {
    fn default() -> Self {
        Gaussian { pos: [0.0; 3], scale: [0.01; 3], rot: IDENTITY_QUAT, color: [1.0; 3], opacity: 1.0 }
    }
}

/// The identity rotation, `w, x, y, z`.
pub const IDENTITY_QUAT: [f32; 4] = [1.0, 0.0, 0.0, 0.0];

impl Gaussian {
    /// The splat with every field brought into its legal domain, or `None` when the centre is
    /// not finite or lies beyond [`MAX_COORDINATE`] (there is no sensible place to put it).
    ///
    /// Scales are made positive and bounded, the rotation is normalized (identity when it has no
    /// direction), colours are clamped to `0..=MAX_COLOR` and opacity to `0..=1`; non-finite values
    /// in those fields become the nearest safe value.
    pub fn sanitized(&self) -> Option<Gaussian> {
        if !self.pos.iter().all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE) {
            return None;
        }
        let scale = self.scale.map(|s| if s.is_nan() { MIN_SCALE } else { s.abs().clamp(MIN_SCALE, MAX_SCALE) });
        let color = self.color.map(|c| if c.is_nan() { 0.0 } else { c.clamp(0.0, MAX_COLOR) });
        let opacity = if self.opacity.is_nan() { 0.0 } else { self.opacity.clamp(0.0, 1.0) };
        Some(Gaussian { pos: self.pos, scale, rot: normalize_quat(self.rot), color, opacity })
    }

    /// Whether every field lies in the domain [`Gaussian::sanitized`] produces (rotation unit
    /// length within a small tolerance).
    pub fn is_valid(&self) -> bool {
        let n2 = self.rot.iter().map(|v| v * v).sum::<f32>();
        self.pos.iter().all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE)
            && self.scale.iter().all(|s| (MIN_SCALE..=MAX_SCALE).contains(s))
            && self.color.iter().all(|c| (0.0..=MAX_COLOR).contains(c))
            && (0.0..=1.0).contains(&self.opacity)
            && n2.is_finite()
            && (n2 - 1.0).abs() < 1.0e-3
    }

    /// Linear interpolation of every field; rotations use a normalized lerp on the short arc.
    pub fn lerp(&self, other: &Gaussian, u: f32) -> Gaussian {
        Gaussian {
            pos: lerp3(self.pos, other.pos, u),
            scale: lerp3(self.scale, other.scale, u),
            rot: nlerp_quat(self.rot, other.rot, u),
            color: lerp3(self.color, other.color, u),
            opacity: lerp(self.opacity, other.opacity, u),
        }
    }

    /// How much the splat contributes to an image: opacity times its projected area
    /// (volume to the power 2/3). Used to rank splats for simplification.
    pub fn contribution(&self) -> f64 {
        let volume = f64::from(self.scale[0].abs()) * f64::from(self.scale[1].abs()) * f64::from(self.scale[2].abs());
        let area = volume.cbrt().powi(2);
        let value = f64::from(self.opacity) * area;
        if value.is_finite() { value.max(0.0) } else { 0.0 }
    }
}

pub(crate) fn lerp(a: f32, b: f32, u: f32) -> f32 {
    a + (b - a) * u
}

pub(crate) fn lerp3(a: [f32; 3], b: [f32; 3], u: f32) -> [f32; 3] {
    [lerp(a[0], b[0], u), lerp(a[1], b[1], u), lerp(a[2], b[2], u)]
}

pub(crate) fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub(crate) fn add3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub(crate) fn scale3(a: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

pub(crate) fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub(crate) fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

pub(crate) fn len3(a: [f32; 3]) -> f32 {
    dot3(a, a).sqrt()
}

pub(crate) fn dist2(a: [f32; 3], b: [f32; 3]) -> f32 {
    let d = sub3(a, b);
    dot3(d, d)
}

/// Normalize a `w, x, y, z` quaternion; identity when it is zero or not finite.
pub fn normalize_quat(q: [f32; 4]) -> [f32; 4] {
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if !n.is_finite() || n <= 1.0e-12 {
        return IDENTITY_QUAT;
    }
    [q[0] / n, q[1] / n, q[2] / n, q[3] / n]
}

/// Normalized lerp on the short arc.
pub(crate) fn nlerp_quat(a: [f32; 4], b: [f32; 4], u: f32) -> [f32; 4] {
    let d = a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3];
    let b = if d < 0.0 { [-b[0], -b[1], -b[2], -b[3]] } else { b };
    normalize_quat([lerp(a[0], b[0], u), lerp(a[1], b[1], u), lerp(a[2], b[2], u), lerp(a[3], b[3], u)])
}

/// Hamilton product `a * b` of `w, x, y, z` quaternions.
pub(crate) fn quat_mul(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[0] * b[0] - a[1] * b[1] - a[2] * b[2] - a[3] * b[3],
        a[0] * b[1] + a[1] * b[0] + a[2] * b[3] - a[3] * b[2],
        a[0] * b[2] - a[1] * b[3] + a[2] * b[0] + a[3] * b[1],
        a[0] * b[3] + a[1] * b[2] - a[2] * b[1] + a[3] * b[0],
    ]
}

/// Rotate `v` by the unit quaternion `q` (`w, x, y, z`).
pub(crate) fn quat_rotate(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let u = [q[1], q[2], q[3]];
    let w = q[0];
    let t = scale3(cross3(u, v), 2.0);
    add3(add3(v, scale3(t, w)), cross3(u, t))
}

/// Grid cell of `p` for a uniform grid of pitch `cell` (which must be positive and finite).
pub(crate) fn grid_cell(p: [f32; 3], cell: f32) -> [i64; 3] {
    // `as` saturates for out-of-range floats, so a hostile coordinate cannot wrap.
    p.map(|v| (f64::from(v) / f64::from(cell)).floor() as i64)
}

/// The 27 cells around (and including) `c`.
pub(crate) fn neighbour_cells(c: [i64; 3]) -> impl Iterator<Item = [i64; 3]> {
    (-1i64..=1).flat_map(move |dx| {
        (-1i64..=1).flat_map(move |dy| (-1i64..=1).map(move |dz| [c[0].saturating_add(dx), c[1].saturating_add(dy), c[2].saturating_add(dz)]))
    })
}

/// True for a finite, strictly positive number.
pub(crate) fn positive_finite(x: f64) -> bool {
    x.is_finite() && x > 0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_rejects_nan_position_and_fixes_the_rest() {
        let bad = Gaussian { pos: [f32::NAN, 0.0, 0.0], ..Gaussian::default() };
        assert!(bad.sanitized().is_none());
        let far = Gaussian { pos: [1.0e30, 0.0, 0.0], ..Gaussian::default() };
        assert!(far.sanitized().is_none());
        let odd = Gaussian { pos: [0.0; 3], scale: [f32::NAN, -2.0, f32::INFINITY], rot: [0.0; 4], color: [f32::NAN, -1.0, 2.0], opacity: f32::INFINITY };
        let g = odd.sanitized().unwrap();
        assert_eq!(g.scale, [MIN_SCALE, 2.0, MAX_SCALE]);
        assert_eq!(g.rot, IDENTITY_QUAT);
        assert_eq!(g.color, [0.0, 0.0, 2.0]);
        assert_eq!(g.opacity, 1.0);
    }

    #[test]
    fn rotation_helpers_agree() {
        let half = std::f32::consts::FRAC_1_SQRT_2;
        // 90 degrees about +Z maps +X to +Y.
        let q = [half, 0.0, 0.0, half];
        let v = quat_rotate(q, [1.0, 0.0, 0.0]);
        assert!((v[0]).abs() < 1e-6 && (v[1] - 1.0).abs() < 1e-6);
        let qq = quat_mul(q, q);
        let v2 = quat_rotate(qq, [1.0, 0.0, 0.0]);
        assert!((v2[0] + 1.0).abs() < 1e-5);
    }
}
