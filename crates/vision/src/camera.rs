//! The camera model shared by the solver, the exporters and the Splat trainer.
//!
//! Axes follow the computer-vision convention: the camera looks down +Z, +X is right and +Y is
//! down. A [`Pose`] maps world points into the camera (`Xc = r * Xw + t`). [`Intrinsics`] map a
//! camera-space point to a pixel through the shared lens model ([`weavecraft_core::lens::Lens`],
//! applied in lens units), an optional anamorphic squeeze (`aspect`, the vertical focal length
//! over the horizontal) and a rolling-shutter readout time.

use nalgebra::{Matrix3, Rotation3, UnitQuaternion, Vector3};
use weavecraft_core::lens::Lens;

/// A rigid transform from world to camera space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub r: Matrix3<f64>,
    pub t: Vector3<f64>,
}

impl Default for Pose {
    fn default() -> Pose {
        Pose::identity()
    }
}

impl Pose {
    /// The camera at the origin, looking down +Z.
    pub fn identity() -> Pose {
        Pose { r: Matrix3::identity(), t: Vector3::zeros() }
    }

    /// A pose from an axis-angle rotation (radians times the unit axis) and a translation.
    pub fn from_axis_angle(aa: Vector3<f64>, t: Vector3<f64>) -> Pose {
        Pose { r: rotation(aa), t }
    }

    /// The camera centre in world space.
    pub fn center(&self) -> Vector3<f64> {
        -(self.r.transpose() * self.t)
    }

    /// A pose looking from `eye` at `target`, with world `up` roughly up in the picture.
    pub fn look_at(eye: Vector3<f64>, target: Vector3<f64>, up: Vector3<f64>) -> Pose {
        let z = (target - eye).try_normalize(1e-12).unwrap_or(Vector3::z());
        // image +Y is down, so the camera's y axis points against `up`: x = (-up) × z = z × up
        let x = z.cross(&up).try_normalize(1e-12).unwrap_or(Vector3::x());
        let y = z.cross(&x);
        let r = Matrix3::from_rows(&[x.transpose(), y.transpose(), z.transpose()]);
        Pose { r, t: -(r * eye) }
    }

    /// `p` in camera space.
    pub fn apply(&self, p: &Vector3<f64>) -> Vector3<f64> {
        self.r * p + self.t
    }

    /// The camera-to-world transform as a pose.
    pub fn inverse(&self) -> Pose {
        let rt = self.r.transpose();
        Pose { r: rt, t: -(rt * self.t) }
    }

    /// `self` after `other`: world → `other` → `self`.
    pub fn compose(&self, other: &Pose) -> Pose {
        Pose { r: self.r * other.r, t: self.r * other.t + self.t }
    }

    /// The rotation as an axis-angle vector.
    pub fn axis_angle(&self) -> Vector3<f64> {
        axis_angle(&self.r)
    }

    /// The rotation as a unit quaternion `(w, x, y, z)`.
    pub fn quaternion(&self) -> [f64; 4] {
        let q = UnitQuaternion::from_rotation_matrix(&Rotation3::from_matrix_unchecked(self.r));
        let q = if q.w < 0.0 { -q.into_inner() } else { q.into_inner() };
        [q.w, q.i, q.j, q.k]
    }

    /// A pose from a quaternion `(w, x, y, z)` (normalised here) and a translation.
    pub fn from_quaternion(q: [f64; 4], t: Vector3<f64>) -> Pose {
        let q = nalgebra::Quaternion::new(q[0], q[1], q[2], q[3]);
        let r = UnitQuaternion::try_new(q, 1e-12).map(|u| *u.to_rotation_matrix().matrix()).unwrap_or_else(Matrix3::identity);
        Pose { r, t }
    }

    /// True when every number is finite.
    pub fn is_finite(&self) -> bool {
        self.r.iter().all(|v| v.is_finite()) && self.t.iter().all(|v| v.is_finite())
    }

    /// The pose between `self` (at 0) and `other` (at 1), rotations by spherical interpolation.
    pub fn lerp(&self, other: &Pose, s: f64) -> Pose {
        let qa = UnitQuaternion::from_rotation_matrix(&Rotation3::from_matrix_unchecked(self.r));
        let qb = UnitQuaternion::from_rotation_matrix(&Rotation3::from_matrix_unchecked(other.r));
        let q = qa.try_slerp(&qb, s, 1e-9).unwrap_or(qa);
        let c = self.center() * (1.0 - s) + other.center() * s;
        let r = *q.to_rotation_matrix().matrix();
        Pose { r, t: -(r * c) }
    }
}

/// The rotation matrix of an axis-angle vector (Rodrigues).
pub fn rotation(aa: Vector3<f64>) -> Matrix3<f64> {
    if !aa.iter().all(|v| v.is_finite()) {
        return Matrix3::identity();
    }
    *Rotation3::new(aa).matrix()
}

/// The axis-angle vector of a rotation matrix.
pub fn axis_angle(r: &Matrix3<f64>) -> Vector3<f64> {
    let rot = Rotation3::from_matrix(r);
    let v = rot.scaled_axis();
    if v.iter().all(|x| x.is_finite()) { v } else { Vector3::zeros() }
}

/// How a camera turns camera-space points into pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Intrinsics {
    /// Image size in pixels.
    pub width: f64,
    pub height: f64,
    /// Horizontal focal length in pixels.
    pub focal: f64,
    /// Vertical focal length over horizontal: 1 for spherical lenses; an anamorphic lens with
    /// squeeze `s` shot on square pixels and not yet desqueezed has `aspect = s`.
    pub aspect: f64,
    /// Principal point in pixels.
    pub cx: f64,
    pub cy: f64,
    /// Distortion, in lens units (offset over focal length).
    pub lens: Lens,
    /// Rolling-shutter readout: the fraction of a frame interval between the first and the last
    /// row (0 for a global shutter).
    pub rolling_shutter: f64,
}

impl Intrinsics {
    /// A distortion-free camera with the principal point at the centre.
    pub fn pinhole(width: f64, height: f64, focal: f64) -> Intrinsics {
        Intrinsics { width, height, focal, aspect: 1.0, cx: (width - 1.0) * 0.5, cy: (height - 1.0) * 0.5, lens: Lens::default(), rolling_shutter: 0.0 }
    }

    /// A first guess for an unknown camera: a moderate field of view.
    pub fn guess(width: f64, height: f64) -> Intrinsics {
        Intrinsics::pinhole(width, height, 1.2 * width.max(height))
    }

    /// A camera from a focal length and a sensor width in millimetres.
    pub fn from_millimetres(width: f64, height: f64, focal_mm: f64, sensor_width_mm: f64) -> Intrinsics {
        let f = if focal_mm > 0.0 && sensor_width_mm > 0.0 { focal_mm / sensor_width_mm * width } else { 1.2 * width.max(height) };
        Intrinsics::pinhole(width, height, f)
    }

    /// The same camera with every number finite and in a sane range.
    pub fn sanitized(self) -> Intrinsics {
        let w = if self.width.is_finite() { self.width.clamp(1.0, 65_536.0) } else { 1920.0 };
        let h = if self.height.is_finite() { self.height.clamp(1.0, 65_536.0) } else { 1080.0 };
        let focal = if self.focal.is_finite() && self.focal > 1e-3 { self.focal.min(1e7) } else { 1.2 * w.max(h) };
        let aspect = if self.aspect.is_finite() { self.aspect.clamp(0.1, 10.0) } else { 1.0 };
        let cx = if self.cx.is_finite() { self.cx.clamp(-w, 2.0 * w) } else { (w - 1.0) * 0.5 };
        let cy = if self.cy.is_finite() { self.cy.clamp(-h, 2.0 * h) } else { (h - 1.0) * 0.5 };
        let rs = if self.rolling_shutter.is_finite() { self.rolling_shutter.clamp(-1.0, 1.0) } else { 0.0 };
        Intrinsics { width: w, height: h, focal, aspect, cx, cy, lens: self.lens.sanitized(), rolling_shutter: rs }
    }

    /// The vertical focal length in pixels.
    pub fn focal_y(&self) -> f64 {
        self.focal * self.aspect
    }

    /// Horizontal field of view in degrees (of the undistorted image).
    pub fn fov_x(&self) -> f64 {
        2.0 * (self.width * 0.5 / self.focal.max(1e-9)).atan().to_degrees()
    }

    /// The pixel of camera-space point `p`, or `None` behind the camera.
    pub fn project(&self, p: &Vector3<f64>) -> Option<(f64, f64)> {
        if p.z.is_nan() || p.z <= 1e-9 {
            return None;
        }
        let (x, y) = self.lens.distort(p.x / p.z, p.y / p.z);
        let px = self.cx + self.focal * x;
        let py = self.cy + self.focal_y() * y;
        (px.is_finite() && py.is_finite()).then_some((px, py))
    }

    /// Pixel to ideal (undistorted) normalised coordinates `(x/z, y/z)`.
    pub fn normalize(&self, px: f64, py: f64) -> (f64, f64) {
        let xd = (px - self.cx) / self.focal.max(1e-9);
        let yd = (py - self.cy) / self.focal_y().max(1e-9);
        self.lens.undistort(xd, yd)
    }

    /// The viewing ray of a pixel, scaled so that `z = 1`.
    pub fn unproject(&self, px: f64, py: f64) -> Vector3<f64> {
        let (x, y) = self.normalize(px, py);
        Vector3::new(x, y, 1.0)
    }

    /// Ideal normalised coordinates back to a pixel.
    pub fn denormalize(&self, x: f64, y: f64) -> (f64, f64) {
        let (xd, yd) = self.lens.distort(x, y);
        (self.cx + self.focal * xd, self.cy + self.focal_y() * yd)
    }

    /// The rolling-shutter time of row `py`, as a fraction of the frame interval from the frame's
    /// middle row (negative above it).
    pub fn row_time(&self, py: f64) -> f64 {
        if self.rolling_shutter == 0.0 || self.height <= 1.0 {
            return 0.0;
        }
        self.rolling_shutter * (py / (self.height - 1.0) - 0.5)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_core::lens::Model;

    #[test]
    fn project_and_unproject_round_trip_with_distortion_and_squeeze() {
        let mut k = Intrinsics::pinhole(1920.0, 1080.0, 1500.0);
        k.aspect = 2.0;
        k.lens = Lens { model: Model::BrownConrady, k1: -0.1, k2: 0.01, ..Lens::default() };
        let p = Vector3::new(0.3, -0.2, 2.0);
        let (u, v) = k.project(&p).unwrap_or((0.0, 0.0));
        let r = k.unproject(u, v) * 2.0;
        assert!((r - p).norm() < 1e-6, "{r:?}");
        assert!(k.project(&Vector3::new(0.0, 0.0, -1.0)).is_none());
    }

    #[test]
    fn poses_invert_compose_and_convert() {
        let a = Pose::from_axis_angle(Vector3::new(0.1, -0.3, 0.2), Vector3::new(1.0, 2.0, 3.0));
        let id = a.compose(&a.inverse());
        assert!((id.r - Matrix3::identity()).norm() < 1e-12 && id.t.norm() < 1e-12);
        assert!((a.axis_angle() - Vector3::new(0.1, -0.3, 0.2)).norm() < 1e-12);
        let b = Pose::from_quaternion(a.quaternion(), a.t);
        assert!((b.r - a.r).norm() < 1e-12);
        let look = Pose::look_at(Vector3::new(0.0, 0.0, -5.0), Vector3::zeros(), Vector3::new(0.0, -1.0, 0.0));
        assert!(look.apply(&Vector3::zeros()).z > 4.9);
        assert!((look.center() - Vector3::new(0.0, 0.0, -5.0)).norm() < 1e-12);
    }

    #[test]
    fn hostile_intrinsics_are_sanitised() {
        let k = Intrinsics {
            width: f64::NAN,
            height: -4.0,
            focal: f64::INFINITY,
            aspect: 0.0,
            cx: f64::NAN,
            cy: 1e300,
            lens: Lens::default(),
            rolling_shutter: f64::NAN,
        }
        .sanitized();
        assert!(k.focal.is_finite() && k.aspect > 0.0 && k.cx.is_finite() && k.cy.is_finite());
        assert!(Pose::from_axis_angle(Vector3::new(f64::NAN, 0.0, 0.0), Vector3::zeros()).is_finite());
    }
}
