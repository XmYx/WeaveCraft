//! A solve as a USD text layer (`.usda`, the openly documented Universal Scene Description text
//! form): an animated camera with one transform and focal length per solved frame, and the solved
//! points, in a Y-up, metre-scaled scene that 3D and compositing apps open directly.
//!
//! The solve works in the computer-vision convention (camera looking down +Z, Y down). USD
//! cameras look down -Z with Y up, so both the world and each camera are turned half a turn
//! about X on the way out.

use std::fmt::Write as _;

use nalgebra::{Matrix3, Vector3};

use crate::solve::Solution;

/// How the camera is described.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UsdOptions {
    /// Frames per second of the shot (the layer's time codes are frame numbers).
    pub fps: f64,
    /// The sensor width in millimetres the focal length is expressed against.
    pub sensor_width_mm: f64,
}

impl Default for UsdOptions {
    fn default() -> UsdOptions {
        UsdOptions { fps: 24.0, sensor_width_mm: 36.0 }
    }
}

/// A number as USD text: finite, and never "-0".
fn n(v: f64) -> String {
    if v.is_finite() { format!("{}", v + 0.0) } else { "0".into() }
}

/// The half turn about X between the two conventions.
fn flip() -> Matrix3<f64> {
    Matrix3::from_diagonal(&Vector3::new(1.0, -1.0, -1.0))
}

/// The layer for `sol`; `None` when nothing was solved.
pub fn to_usda(sol: &Solution, o: &UsdOptions) -> Option<String> {
    let fps = if o.fps.is_finite() && o.fps > 0.0 { o.fps.min(1000.0) } else { 24.0 };
    let sensor = if o.sensor_width_mm.is_finite() && o.sensor_width_mm > 0.0 { o.sensor_width_mm.min(1000.0) } else { 36.0 };
    let solved: Vec<usize> = (0..sol.poses.len()).filter(|v| sol.poses.get(*v).is_some_and(Option::is_some)).collect();
    let first = *solved.first()?;
    let last = *solved.last()?;
    let k0 = sol.camera_of(first)?;
    let (w, h) = (k0.width.max(1.0), k0.height.max(1.0));
    let mm = sensor / w; // millimetres per pixel
    let f = flip();
    let mut s = String::new();
    let _ = writeln!(s, "#usda 1.0\n(\n    defaultPrim = \"Shot\"\n    metersPerUnit = 1\n    upAxis = \"Y\"");
    let _ = writeln!(s, "    startTimeCode = {first}\n    endTimeCode = {last}\n    timeCodesPerSecond = {}\n    framesPerSecond = {}\n)\n", n(fps), n(fps));
    let _ = writeln!(s, "def Xform \"Shot\"\n{{\n    def Camera \"Camera\"\n    {{");
    let _ = writeln!(s, "        float horizontalAperture = {}\n        float verticalAperture = {}", n(sensor), n(h * mm / k0.aspect.max(1e-6)));
    let _ = writeln!(
        s,
        "        float horizontalApertureOffset = {}\n        float verticalApertureOffset = {}",
        n((k0.cx - w / 2.0) * mm),
        n(-(k0.cy - h / 2.0) * mm)
    );
    let _ = writeln!(s, "        float focalLength.timeSamples = {{");
    for &v in &solved {
        let focal = sol.camera_of(v).map_or(k0.focal, |k| k.focal);
        let _ = writeln!(s, "            {v}: {},", n(focal * mm));
    }
    let _ = writeln!(s, "        }}\n        matrix4d xformOp:transform.timeSamples = {{");
    for &v in &solved {
        let Some(Some(p)) = sol.poses.get(v) else { continue };
        // camera to world in the solve's convention, then both sides turned to USD's
        let rot = f * p.r.transpose() * f;
        let centre = f * (-(p.r.transpose() * p.t));
        // USD matrices multiply row vectors: each row is where a camera axis points
        let row = |j: usize| format!("({}, {}, {}, 0)", n(rot[(0, j)]), n(rot[(1, j)]), n(rot[(2, j)]));
        let _ = writeln!(s, "            {v}: ( {}, {}, {}, ({}, {}, {}, 1) ),", row(0), row(1), row(2), n(centre.x), n(centre.y), n(centre.z));
    }
    let _ = writeln!(s, "        }}\n        uniform token[] xformOpOrder = [\"xformOp:transform\"]\n    }}");
    if !sol.points.is_empty() {
        let pts: Vec<String> = sol
            .points
            .values()
            .filter(|p| p.iter().all(|v| v.is_finite()))
            .map(|p| {
                let q = f * p;
                format!("({}, {}, {})", n(q.x), n(q.y), n(q.z))
            })
            .collect();
        let _ = writeln!(s, "\n    def Points \"TrackPoints\"\n    {{\n        point3f[] points = [{}]\n    }}", pts.join(", "));
    }
    let _ = writeln!(s, "}}");
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::{Intrinsics, Pose};

    #[test]
    fn a_camera_backing_off_the_origin_is_written_y_up_looking_down_minus_z() {
        let k = Intrinsics::pinhole(1920.0, 1080.0, 1920.0);
        let mut sol = Solution { cameras: vec![k], view_camera: vec![0, 0, 0], ..Solution::default() };
        // view 0 sits 5 units behind the origin (the solve's +Z is forward); view 1 is lost
        sol.poses = vec![
            Some(Pose { r: Matrix3::identity(), t: Vector3::new(0.0, 0.0, 5.0) }),
            None,
            Some(Pose { r: Matrix3::identity(), t: Vector3::new(-1.0, 0.0, 5.0) }),
        ];
        sol.points.insert(7, Vector3::new(0.0, 2.0, 1.0));
        let text = to_usda(&sol, &UsdOptions { fps: 25.0, sensor_width_mm: 36.0 }).unwrap();
        assert!(text.starts_with("#usda 1.0"));
        assert!(text.contains("0: ( (1, 0, 0, 0), (0, 1, 0, 0), (0, 0, 1, 0), (0, 0, 5, 1) ),"), "{text}");
        assert!(text.contains("2: ( (1, 0, 0, 0), (0, 1, 0, 0), (0, 0, 1, 0), (1, 0, 5, 1) ),"), "{text}");
        assert!(!text.contains("\n            1:"), "a lost frame has no sample");
        assert!(text.contains("0: 36,"), "a focal length of one image width is the sensor width");
        assert!(text.contains("point3f[] points = [(0, -2, -1)]"), "the world turns Y up");
        assert!(text.contains("timeCodesPerSecond = 25"));
        assert!(to_usda(&Solution::default(), &UsdOptions::default()).is_none());
    }
}
