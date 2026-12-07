//! Camera poses from photogrammetry tools and from our own Track solves, in COLMAP's documented
//! text form (`cameras.txt` and `images.txt`). The GUI's Import Cameras and the
//! `splat_cameras_import` agent tool both use it.

use std::path::Path;

use crate::scene::CameraPose;
use crate::{Command, SplatError};

/// The most cameras one import adds.
pub const MAX_IMPORT: usize = crate::scene::MAX_CAMERAS;

/// A rotation matrix (rows) as a unit quaternion (w, x, y, z).
fn quaternion(m: [[f64; 3]; 3]) -> [f32; 4] {
    let tr = m[0][0] + m[1][1] + m[2][2];
    let q = if tr > 0.0 {
        let s = (tr + 1.0).sqrt() * 2.0;
        [0.25 * s, (m[2][1] - m[1][2]) / s, (m[0][2] - m[2][0]) / s, (m[1][0] - m[0][1]) / s]
    } else if m[0][0] > m[1][1] && m[0][0] > m[2][2] {
        let s = (1.0 + m[0][0] - m[1][1] - m[2][2]).sqrt() * 2.0;
        [(m[2][1] - m[1][2]) / s, 0.25 * s, (m[0][1] + m[1][0]) / s, (m[0][2] + m[2][0]) / s]
    } else if m[1][1] > m[2][2] {
        let s = (1.0 + m[1][1] - m[0][0] - m[2][2]).sqrt() * 2.0;
        [(m[0][2] - m[2][0]) / s, (m[0][1] + m[1][0]) / s, 0.25 * s, (m[1][2] + m[2][1]) / s]
    } else {
        let s = (1.0 + m[2][2] - m[0][0] - m[1][1]).sqrt() * 2.0;
        [(m[1][0] - m[0][1]) / s, (m[0][2] + m[2][0]) / s, (m[1][2] + m[2][1]) / s, 0.25 * s]
    };
    q.map(|v| if v.is_finite() { v as f32 } else { 0.0 })
}

/// The cameras of a COLMAP text model (the form photogrammetry tools and `weavecraft-cli track`
/// write) as one Add Cameras command: each image's camera centre (-Rᵀt), its world-from-camera
/// turn (Rᵀ; the camera looks along +Z) and its vertical field of view from the intrinsics. Also
/// how many lines the reader skipped.
pub fn colmap_cameras(folder: &Path) -> Result<(Command, usize), SplatError> {
    let read = |name: &str| -> Result<String, SplatError> {
        let p = folder.join(name);
        let len = std::fs::metadata(&p).map_err(|e| SplatError::Io(format!("{}: {e}", p.display())))?.len();
        if len > 256 << 20 {
            return Err(SplatError::Io(format!("{} is larger than 256 MB", p.display())));
        }
        std::fs::read_to_string(&p).map_err(|e| SplatError::Io(format!("{}: {e}", p.display())))
    };
    let (parsed, warnings) = weavecraft_vision::colmap::parse(&read("cameras.txt")?, &read("images.txt")?);
    if parsed.images.is_empty() {
        return Err(SplatError::Invalid("the model has no image poses"));
    }
    let mut cameras = Vec::new();
    for (_, cam, name, pose) in parsed.images.iter().take(MAX_IMPORT) {
        let rt = pose.r.transpose();
        let c = -(rt * pose.t);
        let m = [[rt[(0, 0)], rt[(0, 1)], rt[(0, 2)]], [rt[(1, 0)], rt[(1, 1)], rt[(1, 2)]], [rt[(2, 0)], rt[(2, 1)], rt[(2, 2)]]];
        let fov = parsed.cameras.get(cam).map_or(50.0, |k| 2.0 * (k.height / 2.0 / (k.focal * k.aspect).max(1.0e-6)).atan().to_degrees());
        let pos = [c.x as f32, c.y as f32, c.z as f32];
        cameras.push(CameraPose { name: name.clone(), pos, rot: quaternion(m), fov_deg: fov as f32 });
    }
    Ok((Command::AddCameras { cameras }, warnings))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Scene, Session};

    #[test]
    fn a_colmap_model_becomes_one_undo_step_of_cameras() {
        let dir = std::env::temp_dir().join(format!("weavecraft-splat-colmap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("cameras.txt"), "# cameras\n1 PINHOLE 640 480 500 500 320 240\n").unwrap();
        std::fs::write(dir.join("images.txt"), "1 1 0 0 0 0 0 5 1 a.png\n\n2 0.70710678 0 0.70710678 0 0 0 5 1 b.png\n\n").unwrap();
        let (cmd, _) = colmap_cameras(&dir).unwrap();
        let mut s = Session::new(Scene::from_cloud("t", crate::scene::testing::grid(2)));
        assert_eq!(s.apply(&cmd).unwrap().changed, 2);
        assert_eq!(s.scene.cameras.len(), 2);
        s.undo();
        assert!(s.scene.cameras.is_empty(), "one undo takes the whole import back");
        assert!(colmap_cameras(&dir.join("missing")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
