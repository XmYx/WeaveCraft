//! Render jobs: a still picture, a 360° picture, a numbered PNG sequence or a movie file, with the
//! camera turning about the scene or flying along its camera poses ([`path_view`]). The Splat
//! View's Render section runs one on a thread of its own.
//!
//! Every frame goes through the CPU reference renderer, through the lens ([`Lens`]) when it has
//! an aperture or a shutter, so depth of field and motion blur work in sequences and movies too.

use std::path::{Path, PathBuf};

use weavecraft_nodes::movie::{Codec, MovieWriter};
use weavecraft_nodes::{Image, OrbitView};

use crate::math::{self, V3};
use crate::scene::{CameraPose, Scene};
use crate::still::{Lens, MAX_EQUIRECT_WIDTH, render_equirect, render_lens};
use crate::view::ViewSettings;

/// The widest picture a render job makes.
pub const MAX_SIDE: u32 = 4096;
/// The most frames one job renders.
pub const MAX_FRAMES: usize = 10_000;

/// What a render job writes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Output {
    /// One PNG picture.
    #[default]
    Still,
    /// One 360° equirectangular PNG from the view's target.
    Panorama,
    /// A numbered PNG sequence: `name_0001.png`, `name_0002.png`, …
    Frames,
    /// A `.mov` movie in the codec.
    Movie(Codec),
}

impl Output {
    pub const ALL: [Output; 5] = [Output::Still, Output::Panorama, Output::Frames, Output::Movie(Codec::ProRes), Output::Movie(Codec::MotionJpeg)];

    /// The English name (the caller translates it).
    pub fn label(self) -> &'static str {
        match self {
            Output::Still => "Still picture (PNG)",
            Output::Panorama => "360° picture (PNG)",
            Output::Frames => "Picture sequence (PNG)",
            Output::Movie(Codec::ProRes) => "Movie, ProRes 422 HQ (.mov)",
            Output::Movie(Codec::MotionJpeg) => "Movie, Motion JPEG (.mov)",
        }
    }

    /// Whether the output has more than one frame.
    pub fn moves(self) -> bool {
        matches!(self, Output::Frames | Output::Movie(_))
    }
}

/// How the camera moves over a sequence or movie.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Motion {
    /// Turns about the view's target by this many degrees over the whole range.
    Turn { degrees: f32 },
    /// Flies through the scene's cameras in order.
    CameraPath,
}

impl Default for Motion {
    fn default() -> Self {
        Motion::Turn { degrees: 360.0 }
    }
}

/// A render job.
#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub output: Output,
    pub motion: Motion,
    pub view: OrbitView,
    pub settings: ViewSettings,
    pub width: u32,
    pub height: u32,
    /// Frames of a sequence or movie (a still has one).
    pub frames: usize,
    pub fps: u32,
    pub lens: Lens,
    pub path: PathBuf,
}

/// The view that looks along the unit direction `forward` from `eye`, `distance` short of its
/// target (the viewer's orbit and tilt have no roll, so a camera's roll is dropped).
pub fn look_from(eye: V3, forward: V3, distance: f32, fov_deg: f32) -> OrbitView {
    let f = math::unit(forward).unwrap_or([0.0, 0.0, 1.0]);
    // the orbit view's forward is (-sin orbit, cos orbit · sin tilt, cos orbit · cos tilt)
    let flat = (f[1] * f[1] + f[2] * f[2]).sqrt();
    let (mut orbit, mut tilt) = ((-f[0]).atan2(flat), f[1].atan2(f[2]));
    if tilt.abs() > std::f32::consts::FRAC_PI_2 {
        orbit = (-f[0]).atan2(-flat);
        tilt = (-f[1]).atan2(-f[2]);
    }
    let distance = distance.max(1.0e-3);
    let target = math::add(eye, math::scale(f, distance));
    OrbitView { orbit, tilt, target, distance, fov_deg }
}

/// The direction a camera pose looks along (+Z of the camera, turned into the world).
pub fn camera_forward(c: &CameraPose) -> V3 {
    let m = math::quat_to_mat(c.rot);
    [m[0][2], m[1][2], m[2][2]]
}

/// A point on the smooth path through the cameras at `t` in 0..=1 (Catmull-Rom through their
/// positions, directions and fields of view blended between neighbours), or `None` without
/// cameras.
pub fn path_view(cameras: &[CameraPose], t: f32, distance: f32) -> Option<OrbitView> {
    let first = cameras.first()?;
    if cameras.len() == 1 {
        return Some(look_from(first.pos, camera_forward(first), distance, first.fov_deg));
    }
    let segs = cameras.len() - 1;
    let x = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 } * segs as f32;
    let i = (x.floor() as usize).min(segs - 1);
    let u = x - i as f32;
    let at = |k: isize| cameras.get(k.clamp(0, segs as isize) as usize).unwrap_or(first);
    let (p0, p1, p2, p3) = (at(i as isize - 1), at(i as isize), at(i as isize + 1), at(i as isize + 2));
    let (u2, u3) = (u * u, u * u * u);
    let pos = std::array::from_fn(|k| {
        let (a, b, c, d) = (p0.pos[k], p1.pos[k], p2.pos[k], p3.pos[k]);
        0.5 * (2.0 * b + (c - a) * u + (2.0 * a - 5.0 * b + 4.0 * c - d) * u2 + (3.0 * b - a - 3.0 * c + d) * u3)
    });
    let (f1, f2) = (camera_forward(p1), camera_forward(p2));
    let f = math::unit(math::add(math::scale(f1, 1.0 - u), math::scale(f2, u))).unwrap_or(f1);
    let fov = p1.fov_deg + (p2.fov_deg - p1.fov_deg) * u;
    Some(look_from(pos, f, distance, fov))
}

/// The view for frame `f` of the job.
pub fn view_at(job: &Job, scene: &Scene, f: usize) -> OrbitView {
    let n = if job.output.moves() { job.frames.max(1) } else { 1 };
    let t = if n > 1 { f as f32 / (n - 1) as f32 } else { 0.0 };
    match job.motion {
        Motion::CameraPath if !scene.cameras.is_empty() && n > 1 => {
            let d = scene.bounds().map_or(1.0, |(lo, hi)| 0.25 * math::len(math::sub(hi, lo)));
            path_view(&scene.cameras, t, d).unwrap_or(job.view)
        }
        Motion::Turn { degrees } if n > 1 => {
            let mut v = job.view;
            // a whole turn stops one step short, so a looping movie does not show a frame twice
            let step = if (degrees.abs() - 360.0).abs() < 1.0e-3 { degrees / n as f32 } else { degrees / (n - 1) as f32 };
            v.orbit += (step * f as f32).to_radians();
            v
        }
        _ => job.view,
    }
}

/// What a finished job wrote.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rendered {
    pub files: Vec<PathBuf>,
    pub frames: usize,
}

fn png(img: &Image, path: &Path) -> Result<(), String> {
    let mut bytes = Vec::new();
    craft_png::write_8bit(&mut bytes, img.width, img.height, craft_png::Layout::Rgba, &img.to_rgba8()).map_err(|e| e.to_string())?;
    craft_atomic::atomic_write(path, &bytes).map_err(|e| format!("{}: {e}", path.display()))
}

/// The file of frame `f` of a picture sequence.
pub fn frame_path(path: &Path, f: usize) -> PathBuf {
    let stem = path.file_stem().map_or_else(|| "frame".to_string(), |s| s.to_string_lossy().into_owned());
    path.with_file_name(format!("{stem}_{:04}.png", f + 1))
}

/// Runs the job. `progress(done, total)` is called after each frame and returns `false` to stop
/// (a stopped movie leaves no file; pictures already written stay).
pub fn run(scene: &Scene, job: &Job, progress: &mut dyn FnMut(usize, usize) -> bool) -> Result<Rendered, String> {
    let (w, h) = (job.width.clamp(2, MAX_SIDE), job.height.clamp(2, MAX_SIDE));
    if job.path.as_os_str().is_empty() {
        return Err("no file is named".into());
    }
    if scene.splat_count() == 0 {
        return Err("the scene has no splats".into());
    }
    match job.output {
        Output::Still => {
            let img = render_lens(scene, &job.settings, &job.view, w, h, &job.lens);
            png(&img, &job.path)?;
            progress(1, 1);
            Ok(Rendered { files: vec![job.path.clone()], frames: 1 })
        }
        Output::Panorama => {
            let img = render_equirect(scene, &job.settings, job.view.target, w.min(MAX_EQUIRECT_WIDTH));
            png(&img, &job.path)?;
            progress(1, 1);
            Ok(Rendered { files: vec![job.path.clone()], frames: 1 })
        }
        Output::Frames => {
            let n = job.frames.clamp(1, MAX_FRAMES);
            let mut files = Vec::new();
            for f in 0..n {
                let img = render_lens(scene, &job.settings, &view_at(job, scene, f), w, h, &job.lens);
                let file = frame_path(&job.path, f);
                png(&img, &file)?;
                files.push(file);
                if !progress(f + 1, n) {
                    break;
                }
            }
            let frames = files.len();
            Ok(Rendered { files, frames })
        }
        Output::Movie(codec) => {
            let n = job.frames.clamp(1, MAX_FRAMES);
            // 4:2:2 chroma wants an even width
            let w = w & !1;
            let mut movie = MovieWriter::create(&job.path, codec, w, h, job.fps)?;
            for f in 0..n {
                let img = render_lens(scene, &job.settings, &view_at(job, scene, f), w, h, &job.lens);
                if let Err(e) = movie.write(&img) {
                    movie.cancel();
                    return Err(e);
                }
                if !progress(f + 1, n) {
                    movie.cancel();
                    return Err("stopped".into());
                }
            }
            let frames = movie.finish()?;
            Ok(Rendered { files: vec![job.path.clone()], frames })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn forward_of(v: &OrbitView) -> V3 {
        math::unit(math::sub(v.target, v.eye())).unwrap()
    }

    #[test]
    fn looking_along_a_direction_points_the_view_that_way() {
        for f in [[0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.3, -0.5, -0.8], [-0.2, 0.9, 0.1], [0.0, 0.2, -1.0]] {
            let f = math::unit(f).unwrap();
            let v = look_from([1.0, 2.0, 3.0], f, 2.0, 50.0);
            let back = forward_of(&v);
            assert!(math::len(math::sub(back, f)) < 1.0e-3, "{f:?} → {back:?}");
            assert!(math::len(math::sub(v.eye(), [1.0, 2.0, 3.0])) < 1.0e-3);
        }
    }

    #[test]
    fn the_camera_path_passes_through_every_camera() {
        let cam = |x: f32, f: V3| {
            let q = math::mat_to_quat(math::between([0.0, 0.0, 1.0], math::unit(f).unwrap()));
            CameraPose { name: "c".into(), pos: [x, 0.0, -5.0], rot: q, fov_deg: 40.0 + x }
        };
        let cams = [cam(0.0, [0.0, 0.0, 1.0]), cam(2.0, [0.3, 0.0, 1.0]), cam(4.0, [1.0, 0.0, 1.0])];
        for (t, c) in [(0.0, &cams[0]), (0.5, &cams[1]), (1.0, &cams[2])] {
            let v = path_view(&cams, t, 1.0).unwrap();
            assert!(math::len(math::sub(v.eye(), c.pos)) < 1.0e-3, "t {t}");
            assert!(math::len(math::sub(forward_of(&v), camera_forward(c))) < 1.0e-3, "t {t}");
            assert!((v.fov_deg - c.fov_deg).abs() < 1.0e-3);
        }
        let mid = path_view(&cams, 0.25, 1.0).unwrap().eye();
        assert!(mid[0] > 0.0 && mid[0] < 2.0, "between the first two: {mid:?}");
        assert!(path_view(&[], 0.5, 1.0).is_none());
        assert!(path_view(&cams, f32::NAN, 1.0).is_some(), "a bad time is held, not a crash");
    }

    #[test]
    fn a_movie_and_a_sequence_are_written_and_a_stop_leaves_no_movie() {
        let scene = crate::demo::scene();
        let dir = std::env::temp_dir().join(format!("weavecraft-splat-render-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let view = crate::frame(scene.bounds(), 50.0);
        let job = Job {
            output: Output::Movie(Codec::MotionJpeg),
            motion: Motion::default(),
            view,
            settings: ViewSettings::default(),
            width: 48,
            height: 32,
            frames: 4,
            fps: 12,
            lens: Lens { samples: 1, ..Lens::default() },
            path: dir.join("turn.mov"),
        };
        let r = run(&scene, &job, &mut |_, _| true).unwrap();
        assert_eq!(r.frames, 4);
        assert_eq!(weavecraft_nodes::movie::Movie::open(&job.path).unwrap().frames, 4);
        let a = view_at(&job, &scene, 0);
        let b = view_at(&job, &scene, 2);
        assert!((b.orbit - a.orbit).abs() > 1.0, "the camera turns");
        let seq = Job { output: Output::Frames, frames: 2, path: dir.join("seq.png"), ..job.clone() };
        assert_eq!(run(&scene, &seq, &mut |_, _| true).unwrap().files.len(), 2);
        assert!(frame_path(&seq.path, 1).exists());
        let stopped = Job { path: dir.join("stopped.mov"), ..job.clone() };
        assert!(run(&scene, &stopped, &mut |done, _| done < 2).is_err());
        assert!(!stopped.path.exists(), "a stopped movie leaves nothing under its name");
        assert!(run(&Scene::default(), &job, &mut |_, _| true).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
