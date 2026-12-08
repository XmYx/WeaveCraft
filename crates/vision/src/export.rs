//! A solve written for other apps, beside the COLMAP model and the USD layer ([`crate::usd`]):
//! a Python script that builds the animated camera and the points in Blender, a camera node for
//! Nuke's script format, and the points as an ASCII PLY. All are text formats documented by
//! their makers; the camera's transform is written as a whole matrix per frame, so no Euler order
//! has to be guessed.
//!
//! The app hands the solve over as its COLMAP text model; [`from_colmap`] reads it back.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use nalgebra::{Matrix3, Vector3};

use crate::colmap;
use crate::solve::Solution;

/// The most points written.
const MAX_POINTS: usize = 2_000_000;

/// How an export describes the shot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExportOptions {
    /// Frames per second of the shot.
    pub fps: f64,
    /// The sensor width in millimetres the focal length is expressed against.
    pub sensor_width_mm: f64,
}

impl Default for ExportOptions {
    fn default() -> ExportOptions {
        ExportOptions { fps: 24.0, sensor_width_mm: 36.0 }
    }
}

impl ExportOptions {
    pub(crate) fn fps(&self) -> f64 {
        if self.fps.is_finite() && self.fps > 0.0 { self.fps.min(1000.0) } else { 24.0 }
    }

    pub(crate) fn sensor(&self) -> f64 {
        if self.sensor_width_mm.is_finite() && self.sensor_width_mm > 0.0 { self.sensor_width_mm.min(1000.0) } else { 36.0 }
    }
}

/// A number as text: finite, and never "-0".
pub(crate) fn n(v: f64) -> String {
    if v.is_finite() { format!("{}", v + 0.0) } else { "0".into() }
}

/// A solve read back from its COLMAP text model (`cameras.txt`, `images.txt`, `points3D.txt`).
/// Image `i` is view `i - 1`; the points keep their colours. Malformed lines are skipped.
pub fn from_colmap(cameras: &str, images: &str, points: &str) -> (Solution, BTreeMap<u32, [u8; 3]>) {
    let (parsed, _) = colmap::parse(cameras, images);
    let mut sol = Solution::default();
    let ids: Vec<u32> = parsed.cameras.keys().copied().collect();
    sol.cameras = parsed.cameras.values().copied().collect();
    for (image, cam, _, pose) in &parsed.images {
        let Some(v) = image.checked_sub(1).map(|v| v as usize).filter(|v| *v < crate::limits::MAX_VIEWS) else { continue };
        if sol.poses.len() <= v {
            sol.poses.resize(v + 1, None);
            sol.view_camera.resize(v + 1, 0);
        }
        sol.poses[v] = Some(*pose);
        sol.view_camera[v] = ids.iter().position(|c| c == cam).unwrap_or(0);
    }
    let mut colours = BTreeMap::new();
    for line in points.lines().filter(|l| !l.starts_with('#')).take(MAX_POINTS) {
        let f: Vec<&str> = line.split_whitespace().collect();
        let num = |i: usize| f.get(i).and_then(|s| s.parse::<f64>().ok()).filter(|v| v.is_finite());
        let byte = |i: usize| f.get(i).and_then(|s| s.parse::<u8>().ok()).unwrap_or(180);
        let (Some(id), Some(x), Some(y), Some(z)) = (f.first().and_then(|s| s.parse::<u64>().ok()), num(1), num(2), num(3)) else { continue };
        let Some(track) = id.checked_sub(1).and_then(|t| u32::try_from(t).ok()) else { continue };
        sol.points.insert(track, Vector3::new(x, y, z));
        colours.insert(track, [byte(4), byte(5), byte(6)]);
    }
    (sol, colours)
}

/// The half turn about X from the solve's convention (looking down +Z, Y down) to a Y-up camera
/// looking down -Z.
pub(crate) fn flip() -> Matrix3<f64> {
    Matrix3::from_diagonal(&Vector3::new(1.0, -1.0, -1.0))
}

/// Each solved view's camera-to-world rotation and centre in a Y-up world, with its focal length
/// in millimetres.
pub(crate) fn frames(sol: &Solution, o: &ExportOptions) -> Vec<(usize, Matrix3<f64>, Vector3<f64>, f64)> {
    let f = flip();
    (0..sol.poses.len())
        .filter_map(|v| {
            let p = sol.poses.get(v).copied().flatten()?;
            let k = sol.camera_of(v)?;
            let mm = o.sensor() / k.width.max(1.0);
            Some((v, f * p.r.transpose() * f, f * (-(p.r.transpose() * p.t)), k.focal * mm))
        })
        .collect()
}

/// A Python script for Blender that makes the animated camera (frame = view + 1) and the points
/// as a vertex-only mesh; `None` when nothing was solved.
pub fn blender_script(sol: &Solution, o: &ExportOptions) -> Option<String> {
    let all = frames(sol, o);
    let (first, last) = (all.first()?.0, all.last()?.0);
    let k = sol.camera_of(first)?;
    // Blender's world is Z up: Y-up (x, y, z) is (x, -z, y)
    let zup = Matrix3::new(1.0, 0.0, 0.0, 0.0, 0.0, -1.0, 0.0, 1.0, 0.0);
    let mut s = String::new();
    let _ = writeln!(s, "# The camera solved by WeaveCraft. Run it in Blender's Scripting workspace.\nimport bpy\nfrom mathutils import Matrix\n");
    let _ = writeln!(
        s,
        "scene = bpy.context.scene\nscene.render.resolution_x = {}\nscene.render.resolution_y = {}",
        k.width.round().max(1.0),
        k.height.round().max(1.0)
    );
    let _ = writeln!(s, "scene.render.fps = {}\nscene.frame_start = {}\nscene.frame_end = {}", o.fps().round().max(1.0), first + 1, last + 1);
    let _ = writeln!(s, "data = bpy.data.cameras.new(\"SolvedCamera\")\ndata.sensor_fit = 'HORIZONTAL'\ndata.sensor_width = {}", n(o.sensor()));
    let _ = writeln!(s, "cam = bpy.data.objects.new(\"SolvedCamera\", data)\nscene.collection.objects.link(cam)\nscene.camera = cam\n");
    let _ = writeln!(s, "frames = [");
    for (v, r, c, focal) in &all {
        let (r, c) = (zup * r, zup * c);
        let row = |i: usize, t: f64| format!("({}, {}, {}, {})", n(r[(i, 0)]), n(r[(i, 1)]), n(r[(i, 2)]), n(t));
        let _ = writeln!(s, "    ({}, ({}, {}, {}, (0, 0, 0, 1)), {}),", v + 1, row(0, c.x), row(1, c.y), row(2, c.z), n(*focal));
    }
    let _ = writeln!(
        s,
        "]\nfor frame, matrix, lens in frames:\n    cam.matrix_world = Matrix(matrix)\n    cam.keyframe_insert(\"location\", frame=frame)\n    cam.keyframe_insert(\"rotation_euler\", frame=frame)\n    data.lens = lens\n    data.keyframe_insert(\"lens\", frame=frame)\n"
    );
    if !sol.points.is_empty() {
        let f = flip();
        let pts: Vec<String> = sol
            .points
            .values()
            .take(MAX_POINTS)
            .map(|p| {
                let q = zup * (f * p);
                format!("({}, {}, {})", n(q.x), n(q.y), n(q.z))
            })
            .collect();
        let _ = writeln!(s, "points = [{}]", pts.join(", "));
        let _ = writeln!(
            s,
            "mesh = bpy.data.meshes.new(\"TrackPoints\")\nmesh.from_pydata(points, [], [])\nscene.collection.objects.link(bpy.data.objects.new(\"TrackPoints\", mesh))"
        );
    }
    Some(s)
}

/// A Nuke script with one camera node: its whole transform as an animated matrix (frame = view
/// + 1), its focal length and its film back; `None` when nothing was solved.
pub fn nuke_camera(sol: &Solution, o: &ExportOptions) -> Option<String> {
    let all = frames(sol, o);
    let first = all.first()?.0;
    let k = sol.camera_of(first)?;
    let curve = |vals: &mut dyn Iterator<Item = (usize, f64)>| -> String {
        let keys: Vec<String> = vals.map(|(v, x)| format!("x{} {}", v + 1, n(x))).collect();
        format!("{{curve {}}}", keys.join(" "))
    };
    let mut matrix = Vec::with_capacity(16);
    for i in 0..4 {
        for j in 0..4 {
            matrix.push(curve(&mut all.iter().map(|(v, r, c, _)| {
                let x = match (i, j) {
                    (3, 3) => 1.0,
                    (3, _) => 0.0,
                    (_, 3) => c[i],
                    _ => r[(i, j)],
                };
                (*v, x)
            })));
        }
    }
    let focal = curve(&mut all.iter().map(|(v, _, _, f)| (*v, *f)));
    let back = o.sensor() * k.height / k.width.max(1.0) / k.aspect.max(1e-6);
    let mut s = String::new();
    let _ = writeln!(s, "#! Nuke script with the camera solved by WeaveCraft");
    let _ = writeln!(s, "Camera2 {{\n useMatrix true\n matrix {{\n  {}\n }}", matrix.join("\n  "));
    let _ = writeln!(s, " focal {}\n haperture {}\n vaperture {}\n name SolvedCamera\n}}", focal, n(o.sensor()), n(back));
    Some(s)
}

/// The X, Y and Z angles in degrees of `r = Rz · Ry · Rx` (X turned first, about fixed axes):
/// the "XYZ" rotation order of FBX, Maya and After Effects.
pub(crate) fn euler_xyz(r: &Matrix3<f64>) -> [f64; 3] {
    let s = (-r[(2, 0)]).clamp(-1.0, 1.0);
    let y = s.asin();
    let (x, z) = if s.abs() < 1.0 - 1e-9 {
        (r[(2, 1)].atan2(r[(2, 2)]), r[(1, 0)].atan2(r[(0, 0)]))
    } else {
        // gimbal lock: X and Z turn about the same axis, so X takes none of it
        (0.0, (-r[(0, 1)]).atan2(r[(1, 1)]))
    };
    [x.to_degrees(), y.to_degrees(), z.to_degrees()]
}

/// Euler angles for consecutive frames with whole turns added so no angle jumps by more than
/// half a turn between frames.
pub(crate) fn euler_track(rots: &[Matrix3<f64>], of: impl Fn(&Matrix3<f64>) -> [f64; 3]) -> Vec<[f64; 3]> {
    let mut out: Vec<[f64; 3]> = Vec::with_capacity(rots.len());
    for r in rots {
        let mut e = of(r);
        if let Some(prev) = out.last() {
            for (a, p) in e.iter_mut().zip(prev) {
                *a += ((p - *a) / 360.0).round() * 360.0;
            }
        }
        out.push(e);
    }
    out
}

/// A Maya ASCII scene with the solved camera: a transform keyed per frame (frame = view + 1,
/// metres, degrees, rotation order XYZ) and a camera shape with its film back in inches and its
/// focal length keyed; `None` when nothing was solved.
pub fn maya_ascii(sol: &Solution, o: &ExportOptions) -> Option<String> {
    let all = frames(sol, o);
    let first = all.first()?.0;
    let k = sol.camera_of(first)?;
    let fps = o.fps();
    let unit = match fps.round() as i64 {
        _ if (fps - fps.round()).abs() > 1e-9 => format!("{}fps", n(fps)),
        15 => "game".into(),
        24 => "film".into(),
        25 => "pal".into(),
        30 => "ntsc".into(),
        48 => "show".into(),
        50 => "palf".into(),
        60 => "ntscf".into(),
        f => format!("{f}fps"),
    };
    let rots: Vec<Matrix3<f64>> = all.iter().map(|f| f.1).collect();
    let eul = euler_track(&rots, euler_xyz);
    let inch = 25.4;
    let mm = o.sensor() / k.width.max(1.0);
    let back = o.sensor() * k.height / k.width.max(1.0) / k.aspect.max(1e-6);
    let mut s = String::new();
    let _ = writeln!(s, "//Maya ASCII 2018 scene\n//Name: the camera solved by WeaveCraft\nrequires maya \"2018\";");
    let _ = writeln!(s, "currentUnit -l meter -a degree -t {unit};");
    let _ = writeln!(s, "createNode transform -n \"SolvedCamera\";\ncreateNode camera -n \"SolvedCameraShape\" -p \"SolvedCamera\";");
    let _ = writeln!(s, "\tsetAttr \".cap\" -type \"double2\" {} {} ;", n(o.sensor() / inch), n(back / inch));
    let _ = writeln!(s, "\tsetAttr \".hfo\" {};\n\tsetAttr \".vfo\" {};", n((k.cx - k.width / 2.0) * mm / inch), n(-(k.cy - k.height / 2.0) * mm / inch));
    let _ = writeln!(s, "\tsetAttr \".fl\" {};", n(all[0].3));
    let col = |f: &dyn Fn(usize) -> f64| -> Vec<f64> { (0..all.len()).map(f).collect() };
    let channels: [(&str, &str, &str, Vec<f64>); 7] = [
        ("animCurveTL", "translateX", "SolvedCamera.tx", col(&|i| all[i].2.x)),
        ("animCurveTL", "translateY", "SolvedCamera.ty", col(&|i| all[i].2.y)),
        ("animCurveTL", "translateZ", "SolvedCamera.tz", col(&|i| all[i].2.z)),
        ("animCurveTA", "rotateX", "SolvedCamera.rx", col(&|i| eul[i][0])),
        ("animCurveTA", "rotateY", "SolvedCamera.ry", col(&|i| eul[i][1])),
        ("animCurveTA", "rotateZ", "SolvedCamera.rz", col(&|i| eul[i][2])),
        ("animCurveTU", "focalLength", "SolvedCameraShape.fl", col(&|i| all[i].3)),
    ];
    for (kind, name, target, values) in &channels {
        let keys: Vec<String> = all.iter().zip(values).map(|(f, v)| format!("{} {}", f.0 + 1, n(*v))).collect();
        let _ = writeln!(s, "createNode {kind} -n \"SolvedCamera_{name}\";\n\tsetAttr \".tan\" 2;\n\tsetAttr \".wgt\" no;");
        let _ = writeln!(s, "\tsetAttr -s {} \".ktv[0:{}]\" {};", keys.len(), keys.len() - 1, keys.join(" "));
        let _ = writeln!(s, "connectAttr \"SolvedCamera_{name}.o\" \"{target}\";");
    }
    let _ = writeln!(s, "// End of the solved camera");
    Some(s)
}

/// How many composition pixels one solve unit becomes in the After Effects script.
const AE_PIXELS_PER_UNIT: f64 = 100.0;

/// An After Effects script (ExtendScript) that makes a composition the size of the footage with
/// the solved camera keyed on it (frame = view, a solve unit is [`AE_PIXELS_PER_UNIT`] pixels,
/// the world origin at the composition's centre); `None` when nothing was solved.
///
/// After Effects works like the solve (X right, Y down, a camera looking down +Z), so the
/// camera's rotation is the solve's own, as X, Y and Z rotations with Orientation left at zero.
pub fn after_effects_jsx(sol: &Solution, o: &ExportOptions) -> Option<String> {
    let all = frames(sol, o);
    let (first, last) = (all.first()?.0, all.last()?.0);
    let k = sol.camera_of(first)?;
    let f = flip();
    let fps = o.fps().clamp(1.0, 999.0);
    let (w, h) = (k.width.round().clamp(4.0, 30000.0), k.height.round().clamp(4.0, 30000.0));
    let zoom = w / k.width.max(1.0);
    let rots: Vec<Matrix3<f64>> = all.iter().map(|x| f * x.1 * f).collect();
    let eul = euler_track(&rots, euler_xyz);
    let list = |v: Vec<String>| format!("[{}]", v.join(", "));
    let times = list(all.iter().map(|x| n(x.0 as f64 / fps)).collect());
    let pos = list(
        all.iter()
            .map(|x| {
                let c = f * x.2 * AE_PIXELS_PER_UNIT;
                format!("[{}, {}, {}]", n(c.x + w / 2.0), n(c.y + h / 2.0), n(c.z))
            })
            .collect(),
    );
    let angle = |a: usize| list(eul.iter().map(|e| n(e[a])).collect());
    let zooms = list(all.iter().map(|x| n(x.3 / o.sensor() * k.width * zoom)).collect());
    let mut s = String::new();
    let _ = writeln!(s, "// The camera solved by WeaveCraft. Run it from File > Scripts > Run Script File.");
    let _ = writeln!(s, "(function () {{\n    app.beginUndoGroup(\"Solved camera\");");
    let _ = writeln!(
        s,
        "    var comp = app.project.items.addComp(\"SolvedCamera\", {}, {}, 1, {}, {});",
        w,
        h,
        n(((last + 1) as f64 / fps).max(1.0 / fps)),
        n(fps)
    );
    let _ = writeln!(s, "    var cam = comp.layers.addCamera(\"SolvedCamera\", [{}, {}]);", n(w / 2.0), n(h / 2.0));
    let _ = writeln!(s, "    cam.autoOrient = AutoOrientType.NO_AUTO_ORIENT;\n    var t = {times};");
    let _ = writeln!(s, "    var xf = cam.property(\"ADBE Transform Group\");");
    let _ = writeln!(s, "    xf.property(\"ADBE Position\").setValuesAtTimes(t, {pos});");
    for (a, prop) in ["ADBE Rotate X", "ADBE Rotate Y", "ADBE Rotate Z"].iter().enumerate() {
        let _ = writeln!(s, "    xf.property(\"{prop}\").setValuesAtTimes(t, {});", angle(a));
    }
    let _ = writeln!(s, "    cam.property(\"ADBE Camera Options Group\").property(\"ADBE Camera Zoom\").setValuesAtTimes(t, {zooms});");
    let _ = writeln!(s, "    comp.openInViewer();\n    app.endUndoGroup();\n}})();");
    Some(s)
}

/// The solved points as an ASCII PLY with colours (Y up, as the other exports).
pub fn ply(sol: &Solution, colours: &BTreeMap<u32, [u8; 3]>) -> String {
    let f = flip();
    let pts: Vec<(Vector3<f64>, [u8; 3])> =
        sol.points.iter().take(MAX_POINTS).map(|(t, p)| (f * p, colours.get(t).copied().unwrap_or([180, 180, 180]))).collect();
    let mut s = format!(
        "ply\nformat ascii 1.0\ncomment WeaveCraft camera solve points\nelement vertex {}\nproperty float x\nproperty float y\nproperty float z\nproperty uchar red\nproperty uchar green\nproperty uchar blue\nend_header\n",
        pts.len()
    );
    for (p, c) in pts {
        let _ = writeln!(s, "{} {} {} {} {} {}", n(p.x), n(p.y), n(p.z), c[0], c[1], c[2]);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::{Intrinsics, Pose};

    fn two_frames() -> Solution {
        let k = Intrinsics::pinhole(1920.0, 1080.0, 1920.0);
        let mut sol = Solution { cameras: vec![k], view_camera: vec![0, 0], ..Solution::default() };
        sol.poses =
            vec![Some(Pose { r: Matrix3::identity(), t: Vector3::new(0.0, 0.0, 5.0) }), Some(Pose { r: Matrix3::identity(), t: Vector3::new(-1.0, 0.0, 5.0) })];
        sol.points.insert(7, Vector3::new(0.0, 2.0, 1.0));
        sol
    }

    #[test]
    fn the_colmap_model_reads_back_into_the_same_cameras_and_points() {
        let sol = two_frames();
        let text = colmap::to_text(&sol, &[], &[], &BTreeMap::from([(7, [10, 20, 30])]));
        let (back, colours) = from_colmap(&text.cameras, &text.images, &text.points);
        assert_eq!(back.poses.len(), 2);
        assert!((back.poses[1].unwrap().t - sol.poses[1].unwrap().t).norm() < 1e-6);
        assert_eq!(back.points.len(), 1);
        assert_eq!(colours.get(&7), Some(&[10, 20, 30]));
    }

    #[test]
    fn blender_and_nuke_place_the_camera_behind_the_origin_y_up() {
        let sol = two_frames();
        let b = blender_script(&sol, &ExportOptions::default()).unwrap();
        // view 0 sits 5 units behind the origin: Y-up z = 5 is Blender's y = -5
        assert!(b.contains("(1, ((1, 0, 0, 0), (0, 0, -1, -5), (0, 1, 0, 0), (0, 0, 0, 1)), 36),"), "{b}");
        assert!(b.contains("points = [(0, 1, -2)]"), "{b}");
        let nk = nuke_camera(&sol, &ExportOptions::default()).unwrap();
        assert!(nk.contains("{curve x1 5 x2 5}"), "the camera's z in the matrix: {nk}");
        assert!(nk.contains("{curve x1 0 x2 1}"), "the second frame is one unit to the right: {nk}");
        assert!(nk.contains("focal {curve x1 36 x2 36}"));
        assert!(blender_script(&Solution::default(), &ExportOptions::default()).is_none());
    }

    #[test]
    fn maya_and_after_effects_key_every_solved_frame() {
        let mut sol = two_frames();
        sol.poses.insert(1, None);
        sol.view_camera.push(0);
        let o = ExportOptions::default();
        let ma = maya_ascii(&sol, &o).unwrap();
        let curves = ma.matches("createNode animCurve").count();
        assert_eq!(ma.matches(&format!("setAttr -s {} \".ktv", sol.solved_views())).count(), curves, "{ma}");
        assert_eq!(ma.matches("connectAttr").count(), curves);
        let jsx = after_effects_jsx(&sol, &o).unwrap();
        let times = jsx.lines().find(|l| l.contains("var t = ")).unwrap();
        assert_eq!(times.matches(',').count() + 1, sol.solved_views(), "{jsx}");
        assert!(maya_ascii(&Solution::default(), &o).is_none() && after_effects_jsx(&Solution::default(), &o).is_none());
    }

    #[test]
    fn euler_angles_rebuild_the_rotation_and_never_jump_a_turn() {
        use nalgebra::Rotation3;
        for (x, y, z) in [(0.3, -0.2, 2.9), (-1.0, 1.2, 0.1), (0.0, std::f64::consts::FRAC_PI_2, 0.4)] {
            let r = Rotation3::from_euler_angles(x, y, z).into_inner();
            let e = euler_xyz(&r).map(f64::to_radians);
            let back = Rotation3::from_axis_angle(&Vector3::z_axis(), e[2])
                * Rotation3::from_axis_angle(&Vector3::y_axis(), e[1])
                * Rotation3::from_axis_angle(&Vector3::x_axis(), e[0]);
            assert!((back.into_inner() - r).norm() < 1e-9, "{e:?}");
        }
        // a camera panning on past the half turn keeps counting up
        let pan: Vec<Matrix3<f64>> = (0..8).map(|i| Rotation3::from_axis_angle(&Vector3::z_axis(), 0.5 * i as f64).into_inner()).collect();
        let track = euler_track(&pan, euler_xyz);
        assert!(track.windows(2).all(|w| w[1][2] > w[0][2] && (w[1][2] - w[0][2]) < 180.0), "{track:?}");
    }

    #[test]
    fn a_ply_header_counts_its_points() {
        let p = ply(&two_frames(), &BTreeMap::new());
        assert!(p.starts_with("ply\nformat ascii 1.0\n") && p.contains("element vertex 1\n") && p.ends_with("0 -2 -1 180 180 180\n"), "{p}");
    }

    #[test]
    fn hostile_model_text_never_panics() {
        for (c, i, p) in
            [("", "", ""), ("1 PINHOLE nan 2 3", "x y z", "0 1 2 3"), ("1 OPENCV 10 10 0 0 0 0", "999999999 1 0 0 0 0 0 0 1 a", "18446744073709551615 1 1 1")]
        {
            let _ = from_colmap(c, i, p);
        }
    }
}
