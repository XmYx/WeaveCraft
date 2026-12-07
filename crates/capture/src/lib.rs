//! From a capture to splats: photos (or a video's frames, as an image sequence) are loaded,
//! the sharpest and least redundant ones kept, posed by structure from motion
//! (`weavecraft-sfm`), undistorted, and handed to the splat trainer (`weavecraft-splat-gpu`)
//! with the sparse points as starting splats. [`align`] turns a trained scene into WeaveCraft's
//! viewing convention (y up, centred, about unit size).
//!
//! Everything read is hostile: file sizes, image sizes and counts are bounded before anything is
//! allocated, and a failure names the file.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

use nalgebra::Vector3;
use weavecraft_sfm::{GrayImage, Options, Preset, Progress as SfmProgress, Reconstruction};
use weavecraft_splat_gpu::Gaussian;
use weavecraft_splat_gpu::train::{TrainCamera, TrainImage, TrainJob, TrainOptions, init_from_points, init_random, scene_extent};
use weavecraft_vision::{Intrinsics, Pose};

/// The most photos one capture may hold.
pub const MAX_PHOTOS: usize = 5000;
/// The largest file read.
pub const MAX_FILE_BYTES: u64 = 256 << 20;
/// The largest decoded side.
pub const MAX_SIDE: u32 = 16_384;

/// What can go wrong.
#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error("{path}: {message}")]
    File { path: String, message: String },
    #[error("no photos in {0}")]
    Empty(String),
    #[error("more than {MAX_PHOTOS} photos in {0}")]
    TooMany(String),
    #[error("structure from motion: {0}")]
    Sfm(String),
    #[error("only {0} photos could be posed; at least 2 are needed")]
    TooFewPosed(usize),
    #[error("{0}")]
    Train(String),
}

/// One photo: 8-bit RGBA.
#[derive(Clone, Debug, PartialEq)]
pub struct Photo {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Photo {
    fn gray(&self) -> Result<GrayImage, CaptureError> {
        GrayImage::from_rgba8(self.width as usize, self.height as usize, &self.rgba).map_err(|e| CaptureError::Sfm(e.to_string()))
    }

    /// The photo scaled down (box filter) so its longer side is at most `max_side`.
    pub fn downscaled(&self, max_side: u32) -> Photo {
        let long = self.width.max(self.height);
        if max_side == 0 || long <= max_side {
            return self.clone();
        }
        let f = long.div_ceil(max_side).max(1);
        let (w, h) = ((self.width / f).max(1), (self.height / f).max(1));
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let mut acc = [0u32; 4];
                for dy in 0..f {
                    for dx in 0..f {
                        let i = (((y * f + dy) * self.width + x * f + dx) * 4) as usize;
                        for (k, a) in acc.iter_mut().enumerate() {
                            *a += u32::from(self.rgba.get(i + k).copied().unwrap_or(0));
                        }
                    }
                }
                rgba.extend(acc.map(|a| (a / (f * f)) as u8));
            }
        }
        Photo { name: self.name.clone(), width: w, height: h, rgba }
    }
}

fn is_image(p: &Path) -> bool {
    let ext = p.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "tif" | "tiff" | "webp" | "bmp" | "tga" | "exr" | "dpx")
}

/// The image files in `dir`, sorted by name (so a video's numbered frames stay in order).
pub fn image_files(dir: &Path) -> Result<Vec<PathBuf>, CaptureError> {
    let err = |e: std::io::Error| CaptureError::File { path: dir.display().to_string(), message: e.to_string() };
    let mut v: Vec<PathBuf> =
        std::fs::read_dir(dir).map_err(err)?.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.is_file() && is_image(p)).take(MAX_PHOTOS + 1).collect();
    if v.len() > MAX_PHOTOS {
        return Err(CaptureError::TooMany(dir.display().to_string()));
    }
    if v.is_empty() {
        return Err(CaptureError::Empty(dir.display().to_string()));
    }
    v.sort();
    Ok(v)
}

/// Reads one image file into a photo, scaled to at most `max_side`.
pub fn load(path: &Path, max_side: u32) -> Result<Photo, CaptureError> {
    let err = |m: String| CaptureError::File { path: path.display().to_string(), message: m };
    let f = std::fs::File::open(path).map_err(|e| err(e.to_string()))?;
    let bytes = craft_image_codecs::read_bounded(f, MAX_FILE_BYTES).map_err(|e| err(e.to_string()))?;
    let img = craft_image_codecs::decode(&bytes).map_err(|e| err(e.to_string()))?;
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE {
        return Err(err(format!("{w}×{h} is not a usable size")));
    }
    let rgba = img.to_rgba8();
    if rgba.len() != (w as usize) * (h as usize) * 4 {
        return Err(err("the decoded pixels do not match the size".into()));
    }
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
    Ok(Photo { name, width: w, height: h, rgba }.downscaled(max_side))
}

/// The most frames of one movie that become photos.
pub const MAX_MOVIE_PHOTOS: usize = 300;

/// Photos from a movie of `frames` frames: at most [`MAX_MOVIE_PHOTOS`] of them, spread evenly
/// over its length, each scaled to at most `max_side`. `frame(k)` decodes frame `k` to its
/// width, height and 8-bit RGBA. `name` is the movie's name, for errors and the photos' names.
pub fn movie_photos(
    name: &str,
    frames: usize,
    max_side: u32,
    mut frame: impl FnMut(usize) -> Result<(u32, u32, Vec<u8>), String>,
) -> Result<Vec<Photo>, CaptureError> {
    if frames == 0 {
        return Err(CaptureError::Empty(name.to_string()));
    }
    let count = frames.min(MAX_MOVIE_PHOTOS);
    let mut photos = Vec::with_capacity(count);
    for i in 0..count {
        // u128: a hostile frame count times an index cannot wrap
        let k = (i as u128 * frames as u128 / count as u128) as usize;
        let err = |m: String| CaptureError::File { path: format!("{name}, frame {}", k + 1), message: m };
        let (w, h, rgba) = frame(k).map_err(err)?;
        if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE {
            return Err(err(format!("{w}×{h} is not a usable size")));
        }
        if rgba.len() != (w as usize) * (h as usize) * 4 {
            return Err(err("the decoded pixels do not match the size".into()));
        }
        photos.push(Photo { name: format!("frame {:06}", k + 1), width: w, height: h, rgba }.downscaled(max_side));
    }
    Ok(photos)
}

/// Every image in `dir`, scaled to at most `max_side`.
pub fn load_folder(dir: &Path, max_side: u32) -> Result<Vec<Photo>, CaptureError> {
    image_files(dir)?.iter().map(|p| load(p, max_side)).collect()
}

/// A posed capture, ready to train.
#[derive(Clone, Debug)]
pub struct Posed {
    /// The photos kept by frame selection that structure from motion could pose.
    pub images: Vec<TrainImage>,
    /// Their names.
    pub names: Vec<String>,
    /// Sparse points with colours.
    pub points: Vec<([f32; 3], [f32; 3])>,
    /// Photos dropped as blurred or duplicate, by name.
    pub dropped: Vec<String>,
    /// Root-mean-square reprojection error of the solve, in pixels.
    pub rms: f64,
}

/// The photo with lens distortion removed, so a pinhole camera with the same focal length and
/// centre describes it; the photo's alpha mask moves with its pixels and pixels that come from
/// outside the photo get a zero mask. Pixel centres are
/// at integers, as in `weavecraft-vision`.
fn undistort(p: &Photo, c: &Intrinsics) -> Photo {
    if c.lens == Intrinsics::pinhole(1.0, 1.0, 1.0).lens {
        return p.clone();
    }
    let (w, h) = (p.width as usize, p.height as usize);
    let (fx, fy) = (c.focal, c.focal_y());
    let mut out = vec![0u8; w * h * 4];
    let sample = |x: f64, y: f64, k: usize| -> f64 {
        let (x0, y0) = (x.floor(), y.floor());
        let (ax, ay) = (x - x0, y - y0);
        let at = |xi: f64, yi: f64| -> f64 {
            let xi = xi.clamp(0.0, w as f64 - 1.0) as usize;
            let yi = yi.clamp(0.0, h as f64 - 1.0) as usize;
            f64::from(p.rgba.get((yi * w + xi) * 4 + k).copied().unwrap_or(0))
        };
        at(x0, y0) * (1.0 - ax) * (1.0 - ay) + at(x0 + 1.0, y0) * ax * (1.0 - ay) + at(x0, y0 + 1.0) * (1.0 - ax) * ay + at(x0 + 1.0, y0 + 1.0) * ax * ay
    };
    for y in 0..h {
        for x in 0..w {
            let (xd, yd) = c.lens.distort((x as f64 - c.cx) / fx, (y as f64 - c.cy) / fy);
            let (sx, sy) = (c.cx + fx * xd, c.cy + fy * yd);
            let inside = sx >= -0.5 && sy >= -0.5 && sx <= w as f64 - 0.5 && sy <= h as f64 - 0.5;
            for k in 0..4 {
                // alpha is the photo's own mask (an occluder or background painted out), kept;
                // outside the photo nothing is known
                let v = if k == 3 && !inside { 0.0 } else { sample(sx, sy, k) };
                if let Some(o) = out.get_mut((y * w + x) * 4 + k) {
                    *o = v.round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
    Photo { name: p.name.clone(), width: p.width, height: p.height, rgba: out }
}

/// The training camera for a solved view (distortion already removed from the image). The
/// trainer puts pixel centres at half-integers, `weavecraft-vision` at integers.
pub fn train_camera(c: &Intrinsics, pose: &Pose, width: u32, height: u32) -> TrainCamera {
    let r = &pose.r;
    TrainCamera {
        rot: std::array::from_fn(|i| std::array::from_fn(|j| r[(i, j)] as f32)),
        t: [pose.t.x as f32, pose.t.y as f32, pose.t.z as f32],
        fx: c.focal as f32,
        fy: c.focal_y() as f32,
        cx: (c.cx + 0.5) as f32,
        cy: (c.cy + 0.5) as f32,
        width,
        height,
    }
}

/// Keeps the best photos, poses them and prepares training. `progress` returns `false` to cancel.
pub fn solve(photos: &[Photo], preset: Preset, video: bool, progress: &mut dyn FnMut(SfmProgress) -> bool) -> Result<Posed, CaptureError> {
    if photos.is_empty() {
        return Err(CaptureError::Empty("the capture".into()));
    }
    let opts = Options::preset(preset, video);
    let grays: Vec<GrayImage> = photos.iter().map(Photo::gray).collect::<Result<_, _>>()?;
    let sel = weavecraft_sfm::select_frames(&grays, &opts).map_err(|e| CaptureError::Sfm(e.to_string()))?;
    let kept: Vec<usize> = sel.kept.iter().copied().filter(|&i| i < photos.len()).collect();
    let dropped = (0..photos.len()).filter(|i| !kept.contains(i)).filter_map(|i| photos.get(i).map(|p| p.name.clone())).collect();
    let chosen: Vec<GrayImage> = kept.iter().filter_map(|&i| grays.get(i).cloned()).collect();
    let rec: Reconstruction = weavecraft_sfm::reconstruct(&chosen, &opts, progress).map_err(|e| CaptureError::Sfm(e.to_string()))?;
    let sol = &rec.solution;
    let mut images = Vec::new();
    let mut names = Vec::new();
    let mut posed: Vec<(Intrinsics, Pose, &Photo)> = Vec::new();
    for (k, pose) in sol.poses.iter().enumerate() {
        let (Some(pose), Some(p)) = (pose, kept.get(k).and_then(|&i| photos.get(i))) else { continue };
        let Some(c) = sol.view_camera.get(k).and_then(|&ci| sol.cameras.get(ci)) else { continue };
        let clean = undistort(p, c);
        let tc = train_camera(c, pose, clean.width, clean.height);
        if let Ok(img) = TrainImage::from_rgba8(tc, &clean.rgba) {
            images.push(img);
            names.push(p.name.clone());
            posed.push((*c, *pose, p));
        }
    }
    if images.len() < 2 {
        return Err(CaptureError::TooFewPosed(images.len()));
    }
    // each point takes its colour from the first photo that sees it
    let points = sol
        .points
        .values()
        .filter_map(|x: &Vector3<f64>| {
            let pos = [x.x as f32, x.y as f32, x.z as f32];
            posed.iter().find_map(|(c, pose, p)| {
                let (u, v) = c.project(&(pose.r * x + pose.t))?;
                let (u, v) = (u.round(), v.round());
                if u < 0.0 || v < 0.0 || u >= f64::from(p.width) || v >= f64::from(p.height) {
                    return None;
                }
                let i = (v as usize * p.width as usize + u as usize) * 4;
                let col = [p.rgba.get(i)?, p.rgba.get(i + 1)?, p.rgba.get(i + 2)?].map(|b| f32::from(*b) / 255.0);
                Some((pos, col))
            })
        })
        .collect();
    Ok(Posed { images, names, points, dropped, rms: sol.rms })
}

/// Starts training on a posed capture: from its points, or from a random ball when it has too few.
pub fn start_training(posed: &Posed, opts: TrainOptions, preview_every: u32) -> TrainJob {
    let cams: Vec<TrainCamera> = posed.images.iter().map(|i| i.camera).collect();
    let (center, extent) = scene_extent(&cams);
    let params = if posed.points.len() >= 100 { init_from_points(&posed.points, extent) } else { init_random(10_000, center, extent * 0.5, opts.seed) };
    TrainJob::start(posed.images.clone(), params, opts, preview_every)
}

/// How a trained scene sits in WeaveCraft's world: turned so the cameras' up is +y, centred on
/// the cameras' centre, scaled to about unit size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Alignment {
    pub rot: [[f32; 3]; 3],
    pub center: [f32; 3],
    pub scale: f32,
}

fn norm(v: [f32; 3]) -> [f32; 3] {
    let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if n.is_finite() && n > 1e-12 { v.map(|x| x / n) } else { [0.0, 1.0, 0.0] }
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// The alignment for these training cameras.
pub fn alignment(cams: &[TrainCamera]) -> Alignment {
    let (center, extent) = scene_extent(cams);
    // image y points down, so the cameras' up is minus their second row
    let mut up = [0.0f32; 3];
    let mut fwd = [0.0f32; 3];
    for c in cams {
        for k in 0..3 {
            up[k] -= c.rot[1][k];
            fwd[k] += c.rot[2][k];
        }
    }
    let y = norm(up);
    // a ring of cameras looking inward has no mean direction: any horizontal axis will do
    let f = if (fwd[0] * fwd[0] + fwd[1] * fwd[1] + fwd[2] * fwd[2]).sqrt() < 1e-3 { cross(y, [y[1], y[2], y[0]]) } else { fwd };
    let x = norm(cross(y, norm(f)));
    let z = cross(x, y);
    Alignment { rot: [x, y, z], center, scale: 1.0 / extent.max(1e-6) }
}

fn quat_of(m: [[f32; 3]; 3]) -> [f32; 4] {
    let tr = m[0][0] + m[1][1] + m[2][2];
    let q = if tr > 0.0 {
        let s = (tr + 1.0).sqrt() * 2.0;
        [0.25 * s, (m[2][1] - m[1][2]) / s, (m[0][2] - m[2][0]) / s, (m[1][0] - m[0][1]) / s]
    } else if m[0][0] > m[1][1] && m[0][0] > m[2][2] {
        let s = (1.0 + m[0][0] - m[1][1] - m[2][2]).max(1e-12).sqrt() * 2.0;
        [(m[2][1] - m[1][2]) / s, 0.25 * s, (m[0][1] + m[1][0]) / s, (m[0][2] + m[2][0]) / s]
    } else if m[1][1] > m[2][2] {
        let s = (1.0 + m[1][1] - m[0][0] - m[2][2]).max(1e-12).sqrt() * 2.0;
        [(m[0][2] - m[2][0]) / s, (m[0][1] + m[1][0]) / s, 0.25 * s, (m[1][2] + m[2][1]) / s]
    } else {
        let s = (1.0 + m[2][2] - m[0][0] - m[1][1]).max(1e-12).sqrt() * 2.0;
        [(m[1][0] - m[0][1]) / s, (m[0][2] + m[2][0]) / s, (m[1][2] + m[2][1]) / s, 0.25 * s]
    };
    let n = q.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-12);
    q.map(|v| v / n)
}

fn quat_mul(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[0] * b[0] - a[1] * b[1] - a[2] * b[2] - a[3] * b[3],
        a[0] * b[1] + a[1] * b[0] + a[2] * b[3] - a[3] * b[2],
        a[0] * b[2] - a[1] * b[3] + a[2] * b[0] + a[3] * b[1],
        a[0] * b[3] + a[1] * b[2] - a[2] * b[1] + a[3] * b[0],
    ]
}

/// `splats` moved into WeaveCraft's world by `a`.
pub fn align(splats: &[Gaussian], a: &Alignment) -> Vec<Gaussian> {
    let q = quat_of(a.rot);
    splats
        .iter()
        .map(|g| {
            let d = [g.pos[0] - a.center[0], g.pos[1] - a.center[1], g.pos[2] - a.center[2]];
            let pos = a.rot.map(|r| (r[0] * d[0] + r[1] * d[1] + r[2] * d[2]) * a.scale);
            Gaussian { pos, scale: g.scale.map(|s| s * a.scale), rot: quat_mul(q, g.rot), ..*g }
        })
        .collect()
}

/// Trained splats as a cloud the splat file formats hold: each colour becomes the band-0
/// coefficients (no view dependence), scales stay linear and rotations are made unit length.
/// Splats with a number that is not finite are left out.
pub fn to_cloud(splats: &[Gaussian]) -> weavecraft_splat_format::Cloud {
    let mut cloud = weavecraft_splat_format::Cloud::new(0);
    for g in splats {
        let finite = g.pos.iter().chain(&g.scale).chain(&g.rot).chain(&g.color).all(|v| v.is_finite()) && g.opacity.is_finite();
        let norm = g.rot.iter().map(|v| v * v).sum::<f32>().sqrt();
        if !finite || norm <= 1.0e-12 {
            continue;
        }
        let dc = g.color.map(|c| (c.clamp(0.0, 1.0) - 0.5) / weavecraft_splat_format::SH_C0);
        cloud.push(g.pos, g.scale.map(|s| s.abs().max(1.0e-9)), g.rot.map(|v| v / norm), g.opacity.clamp(0.0, 1.0), dc, &[]);
    }
    cloud
}

/// Writes trained splats to `path` in the format its name asks for (`.ply`, `.compressed.ply`
/// or `.spz`; `.ply` when it names none). The file is written whole or not at all. Returns the
/// format's name and how many splats went in.
pub fn save(splats: &[Gaussian], path: &Path) -> Result<(&'static str, usize), String> {
    let cloud = to_cloud(splats);
    if cloud.is_empty() {
        return Err("there are no trained splats to save yet".into());
    }
    let format = weavecraft_splat_format::Format::from_path(path).unwrap_or(weavecraft_splat_format::Format::Ply);
    let bytes = weavecraft_splat_format::write(&cloud, format).map_err(|e| e.to_string())?;
    craft_atomic::atomic_write(path, &bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((format.label(), cloud.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trained_splats_are_written_to_a_file_that_reads_back_the_same() {
        let splats = vec![
            Gaussian { pos: [1.0, 2.0, 3.0], scale: [0.1, 0.2, 0.3], rot: [2.0, 0.0, 0.0, 0.0], color: [0.9, 0.5, 0.1], opacity: 0.8 },
            Gaussian { pos: [-1.0, 0.0, 0.5], scale: [0.05, 0.05, 0.05], rot: [1.0, 0.0, 0.0, 0.0], color: [0.2, 0.4, 0.6], opacity: 0.5 },
            // not a number anywhere: left out, never written
            Gaussian { pos: [f32::NAN, 0.0, 0.0], scale: [0.1; 3], rot: [1.0, 0.0, 0.0, 0.0], color: [0.5; 3], opacity: 0.5 },
        ];
        let cloud = to_cloud(&splats);
        assert_eq!(cloud.len(), 2);
        let c = cloud.base_color(0);
        assert!((c[0] - 0.9).abs() < 1.0e-4 && (c[2] - 0.1).abs() < 1.0e-4, "the colour survives: {c:?}");
        assert!((cloud.rot[0][0] - 1.0).abs() < 1.0e-6, "rotations are unit length");
        for name in ["a.ply", "a.compressed.ply", "a.spz"] {
            let path = std::env::temp_dir().join(format!("weavecraft-capture-{}-{name}", std::process::id()));
            let (_, n) = save(&splats, &path).unwrap();
            assert_eq!(n, 2);
            let bytes = std::fs::read(&path).unwrap();
            let back = weavecraft_splat_format::read(&bytes).unwrap();
            assert_eq!(back.len(), 2, "{name}");
            let p = back.pos[0];
            assert!((p[0] - 1.0).abs() < 0.05 && (p[1] - 2.0).abs() < 0.05 && (p[2] - 3.0).abs() < 0.05, "{name}: {p:?}");
            let _ = std::fs::remove_file(&path);
        }
        assert!(save(&[], Path::new("/tmp/never-written.ply")).is_err(), "nothing trained is an error, not an empty file");
    }

    #[test]
    fn a_movie_gives_evenly_spread_photos_in_order_and_a_bad_frame_is_named() {
        let grey = |k: usize| Ok((4u32, 2u32, vec![(k % 251) as u8; 32]));
        let few = movie_photos("clip.mov", 5, 1600, grey).unwrap();
        assert_eq!(few.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["frame 000001", "frame 000002", "frame 000003", "frame 000004", "frame 000005"]);
        let mut asked = Vec::new();
        let many = movie_photos("clip.mov", 10 * MAX_MOVIE_PHOTOS, 2, |k| {
            asked.push(k);
            grey(k)
        })
        .unwrap();
        assert_eq!(many.len(), MAX_MOVIE_PHOTOS);
        assert!(asked.windows(2).all(|w| w[1] > w[0]), "in order, none twice");
        assert!(asked[asked.len() - 1] >= 9 * MAX_MOVIE_PHOTOS, "the end of the movie is covered");
        assert!(many.iter().all(|p| p.width <= 2 && p.height <= 2), "scaled to the side asked for");
        assert!(matches!(movie_photos("clip.mov", 0, 1600, grey), Err(CaptureError::Empty(_))));
        let e = movie_photos("clip.mov", 3, 1600, |k| if k == 1 { Err("damaged".into()) } else { grey(k) }).unwrap_err().to_string();
        assert!(e.contains("frame 2") && e.contains("damaged"), "{e}");
        assert!(movie_photos("clip.mov", usize::MAX, 1600, |_| Ok((4, 2, vec![0; 3]))).is_err(), "a wrong pixel count is refused");
    }

    #[test]
    fn downscaling_averages_blocks() {
        let p = Photo { name: "a".into(), width: 4, height: 2, rgba: (0..32).map(|v| v as u8 * 8).collect() };
        let d = p.downscaled(2);
        assert_eq!((d.width, d.height), (2, 1));
        // the first block averages pixels 0, 1, 4 and 5 (their first channel: 0, 32, 128, 160)
        assert_eq!(u32::from(d.rgba[0]), (32 + 128 + 160) / 4);
    }

    #[test]
    fn a_missing_or_empty_folder_is_an_error() {
        assert!(load_folder(Path::new("/no/such/folder/anywhere"), 512).is_err());
        let dir = std::env::temp_dir().join(format!("wc-capture-empty-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        assert!(matches!(load_folder(&dir, 512), Err(CaptureError::Empty(_))));
        let _ = std::fs::write(dir.join("bad.png"), b"not a png");
        assert!(matches!(load_folder(&dir, 512), Err(CaptureError::File { .. })));
        let _ = std::fs::remove_file(dir.join("bad.png"));
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn alignment_puts_the_cameras_up_on_plus_y() {
        // cameras on a ring around the origin, upright in a world whose up is -z
        let cams: Vec<TrainCamera> =
            (0..6).map(|k| TrainCamera::look_at([3.0 * (k as f32).cos(), 3.0 * (k as f32).sin(), 0.5], [0.0; 3], [0.0, 0.0, -1.0], 32, 32, 50.0)).collect();
        let al = alignment(&cams);
        let c = al.center;
        let g = Gaussian { pos: [c[0], c[1], c[2] - 1.0], scale: [0.1; 3], rot: [1.0, 0.0, 0.0, 0.0], color: [1.0; 3], opacity: 1.0 };
        let out = align(&[g], &al);
        // world -z (up) lands on +y
        assert!(out[0].pos[1] > 0.0 && out[0].pos[0].abs() < 0.05 && out[0].pos[2].abs() < 0.05, "{:?}", out[0].pos);
    }

    #[test]
    fn undistortion_leaves_a_pinhole_photo_alone_and_masks_the_border() {
        // the left half is painted out in the photo's alpha (an occluder mask)
        let rgba = (0..64).flat_map(|i| [200, 200, 200, if i % 8 < 4 { 0 } else { 255 }]).collect();
        let p = Photo { name: "a".into(), width: 8, height: 8, rgba };
        let mut c = Intrinsics::pinhole(8.0, 8.0, 8.0);
        assert_eq!(undistort(&p, &c), p);
        c.lens.k1 = 0.5;
        let u = undistort(&p, &c);
        // the corners map outside the photo and are masked out; the centre stays
        assert_eq!(u.rgba[3], 0);
        assert_eq!(u.rgba[(4 * 8 + 6) * 4 + 3], 255);
        // the painted-out half stays out of training
        assert_eq!(u.rgba[(4 * 8 + 1) * 4 + 3], 0, "the photo's mask survives undistortion");
    }
}
