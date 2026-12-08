//! Writes every camera export for a synthetic shot (a camera dollying past a cloud of points
//! while it zooms) into the folder given as the first argument, for checking in other apps:
//! `cargo run -p weavecraft-vision --example export_shot -- <folder>`.

use std::error::Error;

use nalgebra::{Rotation3, Vector3};
use weavecraft_vision::export::{ExportOptions, after_effects_jsx, blender_script, maya_ascii, nuke_camera};
use weavecraft_vision::solve::Solution;
use weavecraft_vision::{Intrinsics, Pose};

fn main() -> Result<(), Box<dyn Error>> {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).ok_or("give the folder to write into")?);
    std::fs::create_dir_all(&dir)?;
    let views = 48;
    let mut sol = Solution { cameras: Vec::new(), view_camera: Vec::new(), ..Solution::default() };
    for v in 0..views {
        let s = v as f64 / (views - 1) as f64;
        // a zoom from 1500 to 2400 px over a 1920-wide frame
        sol.cameras.push(Intrinsics::pinhole(1920.0, 1080.0, 1500.0 + 900.0 * s));
        sol.view_camera.push(v);
        // world to camera: the camera at (4s - 2, -1, -6) turning a little about Y as it moves
        let r = Rotation3::from_axis_angle(&Vector3::y_axis(), -0.3 + 0.6 * s).into_inner();
        let c = Vector3::new(4.0 * s - 2.0, -1.0, -6.0);
        sol.poses.push(Some(Pose { r: r.transpose(), t: -(r.transpose() * c) }));
    }
    for i in 0..200u32 {
        let a = f64::from(i) * 0.7;
        sol.points.insert(i, Vector3::new(a.sin() * 2.0, (a * 0.3).cos(), 1.0 + (a * 1.3).sin().abs() * 2.0));
    }
    let o = ExportOptions { fps: 24.0, sensor_width_mm: 36.0 };
    std::fs::write(dir.join("shot.fbx"), weavecraft_vision::fbx::to_fbx(&sol, &o).ok_or("no fbx")?)?;
    std::fs::write(dir.join("shot.abc"), weavecraft_vision::abc::to_abc(&sol, &o).ok_or("no abc")?)?;
    std::fs::write(dir.join("shot.ma"), maya_ascii(&sol, &o).ok_or("no ma")?)?;
    std::fs::write(dir.join("shot.jsx"), after_effects_jsx(&sol, &o).ok_or("no jsx")?)?;
    std::fs::write(dir.join("shot_blender.py"), blender_script(&sol, &o).ok_or("no py")?)?;
    std::fs::write(dir.join("shot.nk"), nuke_camera(&sol, &o).ok_or("no nk")?)?;
    let usd = weavecraft_vision::usd::UsdOptions { fps: o.fps, sensor_width_mm: o.sensor_width_mm };
    std::fs::write(dir.join("shot.usda"), weavecraft_vision::usd::to_usda(&sol, &usd).ok_or("no usd")?)?;
    println!("wrote {}", dir.display());
    Ok(())
}
