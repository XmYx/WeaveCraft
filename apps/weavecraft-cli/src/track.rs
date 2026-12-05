//! `weavecraft-cli track`: tracks and solves a shot from a folder of frames, without a window,
//! and writes the solved cameras as a COLMAP text model (for training splats) with the solve's
//! summary on stdout as JSON. Exit code 0 means the camera solved.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::json;
use weavecraft_vision::camera::Intrinsics;
use weavecraft_vision::colmap;
use weavecraft_vision::image::Gray;
use weavecraft_vision::klt::{PointTracker, State, TrackerParams};
use weavecraft_vision::solve::{Input, Observation, SolveOptions, refine, solve};

/// The most frames one run reads.
const MAX_FRAMES: usize = 20_000;
/// The largest frame file read.
const MAX_FRAME_BYTES: u64 = 512 << 20;

/// Options for one run.
pub struct Options {
    pub frames: PathBuf,
    pub out: PathBuf,
    pub fov: Option<f64>,
    pub features: usize,
    pub distortion: bool,
    pub max_error: f64,
    /// Frames per second of the shot, for the USD camera's time codes.
    pub fps: f64,
}

/// The frame files in a folder, by name.
fn frame_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let rd = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut v: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "tif" | "tiff" | "bmp" | "exr" | "webp"))
        })
        .take(MAX_FRAMES + 1)
        .collect();
    if v.len() > MAX_FRAMES {
        return Err(format!("more than {MAX_FRAMES} frames in {}", dir.display()));
    }
    v.sort();
    Ok(v)
}

/// One frame as luminance and 8-bit sRGB colour.
fn load(path: &Path) -> Result<(Gray, Vec<u8>), String> {
    let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let bytes = craft_image_codecs::read_bounded(f, MAX_FRAME_BYTES).map_err(|e| format!("{}: {e}", path.display()))?;
    let img = craft_image_codecs::decode(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    let (w, h) = (img.width() as usize, img.height() as usize);
    let rgba = img.to_rgba8();
    let luma: Vec<f32> =
        rgba.as_chunks::<4>().0.iter().map(|p| (0.2126 * f32::from(p[0]) + 0.7152 * f32::from(p[1]) + 0.0722 * f32::from(p[2])) / 255.0).collect();
    Ok((Gray::from_vec(w, h, &luma), rgba))
}

/// Runs the track and the solve, writes the model and returns the summary.
pub fn run(o: &Options) -> Result<serde_json::Value, String> {
    let files = frame_files(&o.frames)?;
    if files.len() < 2 {
        return Err(format!("{} holds fewer than two frames", o.frames.display()));
    }
    let mut tracker = PointTracker::new(TrackerParams::default());
    let mut obs = Vec::new();
    let mut colours: BTreeMap<u32, [u8; 3]> = BTreeMap::new();
    let mut size = (0usize, 0usize);
    let names: Vec<String> = files.iter().map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).collect();
    for (v, f) in files.iter().enumerate() {
        let (g, rgba) = load(f)?;
        if v == 0 {
            size = (g.width, g.height);
        } else if size != (g.width, g.height) {
            return Err(format!("{} is {}×{}, the shot is {}×{}", f.display(), g.width, g.height, size.0, size.1));
        }
        tracker.step(&g);
        tracker.prune();
        tracker.top_up(o.features, (g.width.max(g.height) as f64 / 60.0).max(6.0));
        for t in tracker.tracks().iter().filter(|t| t.state == State::Tracked) {
            obs.push(Observation { track: t.id, view: v as u32, x: t.x, y: t.y });
            colours.entry(t.id).or_insert_with(|| {
                let i = (t.y.round().max(0.0) as usize).min(g.height - 1) * g.width + (t.x.round().max(0.0) as usize).min(g.width - 1);
                [rgba.get(4 * i).copied().unwrap_or(128), rgba.get(4 * i + 1).copied().unwrap_or(128), rgba.get(4 * i + 2).copied().unwrap_or(128)]
            });
        }
    }
    let (w, h) = (size.0 as f64, size.1 as f64);
    let k = match o.fov {
        Some(fov) if fov.is_finite() && fov > 1.0 && fov < 170.0 => Intrinsics::pinhole(w, h, w * 0.5 / (fov.to_radians() * 0.5).tan()),
        _ => Intrinsics::guess(w, h),
    };
    let input = Input {
        cameras: vec![k],
        obs,
        options: SolveOptions { refine_focal: true, refine_distortion: o.distortion, max_error: o.max_error, keyframes: 60, ..SolveOptions::default() },
        ..Input::default()
    };
    let first = solve(&input).map_err(|e| e.to_string())?;
    let sol = refine(&input, &first, o.max_error, o.max_error * 2.0).unwrap_or(first);
    let text = colmap::to_text(&sol, &input.obs, &names, &colours);
    std::fs::create_dir_all(&o.out).map_err(|e| format!("{}: {e}", o.out.display()))?;
    for (name, body) in [("cameras.txt", &text.cameras), ("images.txt", &text.images), ("points3D.txt", &text.points)] {
        let p = o.out.join(name);
        craft_atomic::atomic_write(&p, body.as_bytes()).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    // the same camera for 3D and compositing apps: an animated USD camera with the points
    let usd = weavecraft_vision::usd::to_usda(&sol, &weavecraft_vision::usd::UsdOptions { fps: o.fps, ..Default::default() });
    let usd_path = o.out.join("shot.usda");
    if let Some(text) = &usd {
        craft_atomic::atomic_write(&usd_path, text.as_bytes()).map_err(|e| format!("{}: {e}", usd_path.display()))?;
    }
    let cam = sol.cameras.first().copied().unwrap_or(k);
    Ok(json!({
        "frames": files.len(),
        "solved": sol.solved_views(),
        "points": sol.points.len(),
        "rms_px": sol.rms,
        "focal_px": cam.focal,
        "fov_deg": cam.fov_x(),
        "k1": cam.lens.k1,
        "k2": cam.lens.k2,
        "out": o.out.display().to_string(),
        "usd": usd.is_some().then(|| usd_path.display().to_string()),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_folder_is_an_error() {
        let o = Options {
            frames: PathBuf::from("/nonexistent/weavecraft-frames"),
            out: std::env::temp_dir(),
            fov: None,
            features: 100,
            distortion: false,
            max_error: 3.0,
            fps: 24.0,
        };
        assert!(run(&o).is_err());
    }
}
