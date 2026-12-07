//! The camera solve as a node: it collects a shot's 2D tracks, solves the camera (and, if
//! asked, dense depth) on a background thread, then plays the solved camera back frame by
//! frame, draws the solve over the footage and hands out the COLMAP model for training splats.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use nalgebra::{Matrix3, SymmetricEigen, Vector3};
use weavecraft_core::{Clock, DataKind as K, Workspace};
use weavecraft_vision::camera::{Intrinsics, Pose};
use weavecraft_vision::depth::{SweepParams, SweepView, sweep, to_points};
use weavecraft_vision::image::Gray;
use weavecraft_vision::solve::{Input, Observation, Solution, SolveOptions, solve};

use crate::texture::line;
use crate::vis::{gray, pixels, tracks};
use weavecraft_graph::footage::MAX_CAMERAS;

use crate::{Cx, Family, Image, NodeDef, Place, Points, Processor, Setup, Value, count, ctl, input, pv, set};

const fn place() -> Place {
    Place { family: Family::Track, workspace: Workspace::Track, clock: Clock::Render }
}

/// Lines separating the files in the `colmap` output.
pub const COLMAP_FILES: [&str; 3] = ["cameras.txt", "images.txt", "points3D.txt"];

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "track.solve",
            "Camera Solve",
            place(),
            "Collects a shot's tracks, solves the moving camera and a point cloud, then plays the camera back with the solve drawn over the footage.",
            solver,
        )
        .i("tracks", K::Track)
        .i("in", K::Texture)
        .i("camera", K::Control)
        .o("overlay", K::Texture)
        .o("points", K::Geometry)
        .o("solved", K::Track)
        .o("x", K::Control)
        .o("y", K::Control)
        .o("z", K::Control)
        .o("pan", K::Control)
        .o("tilt", K::Control)
        .o("roll", K::Control)
        .o("fov", K::Control)
        .o("error", K::Control)
        .o("colmap", K::Data)
        .p("frames", "Shot length (frames)", 90.0, 4.0, 5000.0)
        .p("fov", "Field of view guess (°)", 50.0, 5.0, 150.0)
        .p("refine_focal", "Solve focal length", 1.0, 0.0, 1.0)
        .p("distortion", "Solve distortion", 0.0, 0.0, 1.0)
        .p("max_error", "Max error (px)", 3.0, 0.3, 50.0)
        .p("dense", "Dense depth", 0.0, 0.0, 1.0),
    );
}

/// What the background solve returns.
struct Solved {
    solution: Solution,
    cloud: Points,
    colmap: Arc<str>,
}

enum Phase {
    Collecting,
    Solving(Receiver<Result<Solved, String>>),
    Done(Arc<Solved>),
    Failed(String),
}

struct Solver {
    obs: Vec<Observation>,
    frames: Vec<Arc<Gray>>,
    colours: BTreeMap<u32, [u8; 3]>,
    frame: usize,
    size: (usize, usize),
    phase: Phase,
    key: Vec<f64>,
    /// The camera of each collected view (from a Footage Chain's `camera`; 0 without one).
    view_camera: Vec<u32>,
    /// Each camera's picture size, in the order the cameras first showed.
    camera_size: Vec<(u32, (usize, usize))>,
}

fn solver(_: &Setup) -> Box<dyn Processor> {
    Box::new(Solver {
        obs: Vec::new(),
        frames: Vec::new(),
        colours: BTreeMap::new(),
        frame: 0,
        size: (1920, 1080),
        phase: Phase::Collecting,
        key: Vec::new(),
        view_camera: Vec::new(),
        camera_size: Vec::new(),
    })
}

/// Pan, tilt and roll (degrees) of a camera whose camera-to-world rotation is `r`.
fn euler(r: &Matrix3<f64>) -> (f64, f64, f64) {
    // camera axes in world: forward is the third column
    let f = r.column(2);
    let pan = f.x.atan2(f.z).to_degrees();
    let tilt = (-f.y).clamp(-1.0, 1.0).asin().to_degrees();
    let right = r.column(0);
    let roll = right.y.atan2((right.x * right.x + right.z * right.z).sqrt()).to_degrees();
    (pan, tilt, roll)
}

fn run(input: Input, frames: Vec<Arc<Gray>>, colours: BTreeMap<u32, [u8; 3]>, dense: bool) -> Result<Solved, String> {
    let solution = solve(&input).map_err(|e| e.to_string())?;
    let mut cloud = Points::default();
    for (t, x) in &solution.points {
        let c = colours.get(t).copied().unwrap_or([180, 180, 180]);
        cloud.pos.push([x.x as f32, x.y as f32, x.z as f32]);
        cloud.color.push([f32::from(c[0]) / 255.0, f32::from(c[1]) / 255.0, f32::from(c[2]) / 255.0, 1.0]);
    }
    if dense && let Some(dense) = dense_cloud(&solution, &frames) {
        cloud = dense;
    }
    let text = weavecraft_vision::colmap::to_text(&solution, &input.obs, &[], &colours);
    let colmap: Arc<str> =
        format!("#@ {}\n{}#@ {}\n{}#@ {}\n{}", COLMAP_FILES[0], text.cameras, COLMAP_FILES[1], text.images, COLMAP_FILES[2], text.points).into();
    Ok(Solved { solution, cloud, colmap })
}

/// Dense depth of the middle solved frame against two neighbours, as a point cloud.
fn dense_cloud(sol: &Solution, frames: &[Arc<Gray>]) -> Option<Points> {
    let solved: Vec<usize> = (0..sol.poses.len().min(frames.len())).filter(|v| sol.poses[*v].is_some()).collect();
    let mid = *solved.get(solved.len() / 2)?;
    let k = *sol.camera_of(mid)?;
    let img = frames.get(mid)?;
    // the frames are stored small; scale the camera to match
    let s = img.width as f64 / k.width;
    let ks = Intrinsics { width: k.width * s, height: k.height * s, focal: k.focal * s, cx: (k.cx + 0.5) * s - 0.5, cy: (k.cy + 0.5) * s - 0.5, ..k };
    let gap = (solved.len() / 8).max(1);
    let pick = |off: isize| -> Option<usize> { solved.get((solved.len() / 2).checked_add_signed(off)?).copied() };
    let neighbours: Vec<usize> = [pick(-(gap as isize)), pick(gap as isize)].into_iter().flatten().collect();
    let pose = sol.poses[mid]?;
    let views: Vec<SweepView<'_>> =
        neighbours.iter().filter_map(|n| Some(SweepView { image: frames.get(*n)?.as_ref(), camera: ks, pose: sol.poses[*n]? })).collect();
    let mut depths: Vec<f64> = sol.points.values().map(|x| pose.apply(x).z).filter(|z| *z > 0.0).collect();
    depths.sort_by(f64::total_cmp);
    let (near, far) = (*depths.get(depths.len() / 20)? * 0.7, *depths.get(depths.len() * 19 / 20)? * 1.5);
    let d = sweep(&SweepView { image: img, camera: ks, pose }, &views, &SweepParams { near, far, planes: 64, window: 2, confidence: 0.1 }).ok()?;
    let pts = to_points(&d, &ks, &pose, None);
    let mut cloud = Points::default();
    for (p, c) in pts.into_iter().take(500_000) {
        cloud.pos.push(p);
        cloud.color.push(c);
    }
    Some(cloud)
}

impl Solver {
    fn restart(&mut self) {
        self.obs.clear();
        self.frames.clear();
        self.colours.clear();
        self.frame = 0;
        self.phase = Phase::Collecting;
        self.view_camera.clear();
        self.camera_size.clear();
    }

    /// Notes view `index`'s camera and picture size. A camera whose pictures change size cannot
    /// be one lens: that is an error naming both sizes.
    fn note_camera(&mut self, index: usize, camera: u32, size: (usize, usize)) -> Result<(), String> {
        match self.camera_size.iter().find(|(c, _)| *c == camera) {
            Some((_, first)) if *first != size => {
                return Err(format!(
                    "camera {} changed picture size from {}×{} to {}×{} at frame {}: give footage of another size its own camera in the footage bin",
                    camera + 1,
                    first.0,
                    first.1,
                    size.0,
                    size.1,
                    index + 1
                ));
            }
            Some(_) => {}
            None => self.camera_size.push((camera, size)),
        }
        if self.view_camera.len() <= index {
            self.view_camera.resize(index + 1, camera);
        }
        if let Some(slot) = self.view_camera.get_mut(index) {
            *slot = camera;
        }
        Ok(())
    }
}

impl Processor for Solver {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        if self.key != p {
            self.key = p.to_vec();
            self.restart();
        }
        let length = count(pv(p, 0), 5000).max(4);
        let img = input(i, 1).texture();
        if let Some(img) = img {
            self.size = (img.width as usize, img.height as usize);
        }
        let (w, h) = self.size;
        let index = self.frame % length;
        if matches!(self.phase, Phase::Collecting) {
            let camera = ctl(i, 2, 0.0);
            let camera = if camera.is_finite() { camera.clamp(0.0, f64::from(MAX_CAMERAS - 1)) as u32 } else { 0 };
            if let Err(e) = self.note_camera(index, camera, (w, h)) {
                self.phase = Phase::Failed(e);
            }
        }
        if matches!(self.phase, Phase::Collecting) {
            if let Some(t) = input(i, 0).track() {
                for (id, x, y, score) in pixels(t, w, h) {
                    if score > 0.0 && self.obs.len() < 2_000_000 {
                        self.obs.push(Observation { track: id, view: index as u32, x, y });
                        if let Some(img) = img
                            && !self.colours.contains_key(&id)
                        {
                            let c = img.get(x.round() as i64, y.round() as i64);
                            let q = |v: f32| (crate::value::linear_to_srgb(v) * 255.0 + 0.5) as u8;
                            self.colours.insert(id, [q(c[0]), q(c[1]), q(c[2])]);
                        }
                    }
                }
            }
            if pv(p, 5) >= 0.5
                && let Some(img) = img
            {
                // dense depth works on small frames
                let mut g = gray(img);
                while g.width > 400 {
                    g = g.half();
                }
                self.frames.push(Arc::new(g));
            }
            if index + 1 == length {
                let fov = pv(p, 1).clamp(5.0, 150.0).to_radians();
                // one lens per camera, each from its own picture size
                let guess = |(w, h): (usize, usize)| {
                    let mut k = Intrinsics::pinhole(w as f64, h as f64, w as f64 * 0.5 / (fov * 0.5).tan());
                    k.lens = weavecraft_core::lens::Lens::default();
                    k
                };
                let cameras: Vec<Intrinsics> =
                    if self.camera_size.is_empty() { vec![guess((w, h))] } else { self.camera_size.iter().map(|(_, s)| guess(*s)).collect() };
                let view_camera: Vec<usize> = self.view_camera.iter().map(|c| self.camera_size.iter().position(|(k, _)| k == c).unwrap_or(0)).collect();
                let input = Input {
                    cameras,
                    view_camera,
                    obs: std::mem::take(&mut self.obs),
                    options: SolveOptions { refine_focal: pv(p, 2) >= 0.5, refine_distortion: pv(p, 3) >= 0.5, max_error: pv(p, 4), ..SolveOptions::default() },
                    ..Input::default()
                };
                let (tx, rx) = channel();
                let frames = std::mem::take(&mut self.frames);
                let colours = self.colours.clone();
                let dense = pv(p, 5) >= 0.5;
                let spawned = std::thread::Builder::new().name("weavecraft-solve".into()).spawn(move || {
                    let _ = tx.send(run(input, frames, colours, dense));
                });
                self.phase = match spawned {
                    Ok(_) => Phase::Solving(rx),
                    Err(e) => Phase::Failed(e.to_string()),
                };
            }
        }
        if let Phase::Solving(rx) = &self.phase {
            match rx.try_recv() {
                Ok(Ok(s)) => self.phase = Phase::Done(Arc::new(s)),
                Ok(Err(e)) => self.phase = Phase::Failed(e),
                Err(TryRecvError::Disconnected) => self.phase = Phase::Failed("the solve stopped unexpectedly".into()),
                Err(TryRecvError::Empty) => {}
            }
        }
        self.frame = self.frame.wrapping_add(1);
        let mut overlay = img.map(|im| (**im).clone());
        match &self.phase {
            Phase::Done(s) => {
                let sol = &s.solution;
                set(o, 1, Value::Geometry(Arc::new(s.cloud.clone())));
                set(o, 12, Value::Data(s.colmap.clone()));
                set(o, 11, Value::Control(sol.rms));
                if let (Some(pose), Some(k)) = (sol.poses.get(index).copied().flatten(), sol.camera_of(index)) {
                    let c = pose.center();
                    let (pan, tilt, roll) = euler(&pose.r.transpose());
                    for (slot, v) in [(3, c.x), (4, c.y), (5, c.z), (6, pan), (7, tilt), (8, roll), (9, k.fov_x())] {
                        set(o, slot, Value::Control(v));
                    }
                    let proj: Vec<(u32, f64, f64, f32)> =
                        sol.points.iter().filter_map(|(t, x)| k.project(&pose.apply(x)).map(|(u, v)| (*t, u, v, 1.0))).collect();
                    if let Some(ov) = overlay.as_mut() {
                        draw_solve(ov, &proj, sol, &pose, k);
                    }
                    set(o, 2, tracks(proj, w, h));
                }
            }
            Phase::Failed(e) => {
                set(o, 12, Value::Data(Arc::from(format!("error: {e}"))));
                set(o, 11, Value::Control(-1.0));
            }
            _ => set(o, 11, Value::Control(-1.0)),
        }
        if let Some(ov) = overlay {
            set(o, 0, Value::Texture(Arc::new(ov)));
        }
    }
}

/// Draws the solved points (crosses) and a grid on the scene's main plane.
fn draw_solve(img: &mut Image, proj: &[(u32, f64, f64, f32)], sol: &Solution, pose: &Pose, k: &Intrinsics) {
    let (sx, sy) = (f64::from(img.width) / k.width, f64::from(img.height) / k.height);
    let green = [0.2, 1.0, 0.35, 1.0];
    for (_, u, v, _) in proj.iter().take(20_000) {
        let (x, y) = ((u * sx) as f32, (v * sy) as f32);
        line(img, (x - 2.0, y), (x + 2.0, y), green);
        line(img, (x, y - 2.0), (x, y + 2.0), green);
    }
    // the plane through most points: centroid and the two widest directions
    let pts: Vec<Vector3<f64>> = sol.points.values().copied().take(20_000).collect();
    if pts.len() < 3 {
        return;
    }
    let c = pts.iter().fold(Vector3::zeros(), |a, p| a + p) / pts.len() as f64;
    let mut cov = Matrix3::zeros();
    for p in &pts {
        cov += (p - c) * (p - c).transpose();
    }
    let e = SymmetricEigen::new(cov / pts.len() as f64);
    let mut order = [0usize, 1, 2];
    order.sort_by(|a, b| e.eigenvalues[*b].total_cmp(&e.eigenvalues[*a]));
    let (a1, a2) = (e.eigenvectors.column(order[0]).into_owned(), e.eigenvectors.column(order[1]).into_owned());
    let extent = e.eigenvalues[order[0]].max(0.0).sqrt() * 2.0;
    let cyan = [0.2, 0.8, 1.0, 1.0];
    let to_px = |p: Vector3<f64>| k.project(&pose.apply(&p)).map(|(u, v)| ((u * sx) as f32, (v * sy) as f32));
    for n in -4..=4 {
        let t = extent * f64::from(n) / 4.0;
        for (dir, across) in [(a1, a2), (a2, a1)] {
            let (p0, p1) = (c + across * t - dir * extent, c + across * t + dir * extent);
            if let (Some(q0), Some(q1)) = (to_px(p0), to_px(p1)) {
                line(img, q0, q1, cyan);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TrackPoint, Tracks};

    #[test]
    fn a_camera_that_changes_picture_size_is_an_error_and_another_camera_may() {
        let def = crate::def("track.solve").unwrap();
        let mut params = def.resolve(&Default::default());
        params[0] = 4.0;
        let model = |o: &[Value]| match &o[12] {
            Value::Data(d) => d.to_string(),
            _ => String::new(),
        };
        for (second, fails) in [(0.0, true), (1.0, false)] {
            let mut node = solver(&Setup { sample_rate: 48_000.0, frame_rate: 30.0, seed: 0 });
            let mut o = vec![Value::None; 13];
            for (w, cam) in [(64, 0.0), (64, 0.0), (32, second)] {
                let img = Value::Texture(Arc::new(Image::filled(w, 32, [0.1, 0.1, 0.1, 1.0])));
                node.process(&Cx::at(0.0, 0.03, 0), &params, &[&crate::NONE, &img, &Value::Control(cam)], &mut o);
            }
            let m = model(&o);
            assert_eq!(m.contains("changed picture size from 64×32 to 32×32"), fails, "{m}");
        }
    }

    #[test]
    fn a_synthetic_shot_solves_in_the_background_and_plays_back() {
        // a camera dollying past a cloud of points, as tracks
        let k = Intrinsics::pinhole(640.0, 360.0, 500.0);
        let pts: Vec<Vector3<f64>> = (0..150)
            .map(|i| Vector3::new(((i * 37) % 100) as f64 / 25.0 - 2.0, ((i * 53) % 100) as f64 / 50.0 - 1.0, ((i * 71) % 100) as f64 / 25.0 - 2.0))
            .collect();
        let n = 24;
        let poses: Vec<Pose> = (0..n)
            .map(|f| {
                let a = -0.3 + 0.6 * f as f64 / (n - 1) as f64;
                Pose::look_at(Vector3::new(8.0 * a.sin(), -0.5, -8.0 * a.cos()), Vector3::zeros(), Vector3::new(0.0, -1.0, 0.0))
            })
            .collect();
        let def = crate::def("track.solve").unwrap();
        let mut params = def.resolve(&Default::default());
        params[0] = n as f64;
        params[1] = (2.0 * (320.0f64 / 500.0).atan()).to_degrees();
        params[2] = 0.0;
        let mut node = solver(&Setup { sample_rate: 48_000.0, frame_rate: 30.0, seed: 0 });
        let frame = Value::Texture(Arc::new(Image::filled(640, 360, [0.1, 0.1, 0.1, 1.0])));
        let mut o = vec![Value::None; 13];
        let track_frame = |pose: &Pose| {
            let points = pts
                .iter()
                .enumerate()
                .filter_map(|(i, x)| {
                    k.project(&pose.apply(x)).map(|(u, v)| TrackPoint {
                        id: i as u32,
                        x: ((u + 0.5) / 640.0) as f32,
                        y: ((v + 0.5) / 360.0) as f32,
                        score: 1.0,
                    })
                })
                .collect();
            Value::Track(Arc::new(Tracks { points }))
        };
        for pose in &poses {
            node.process(&Cx::at(0.0, 0.03, 0), &params, &[&track_frame(pose), &frame], &mut o);
        }
        // let the background solve finish, playing frames meanwhile
        let mut done = false;
        for _ in 0..600 {
            node.process(&Cx::at(0.0, 0.03, 0), &params, &[&track_frame(&poses[0]), &frame], &mut o);
            if o[11].control().is_some_and(|e| e >= 0.0) {
                done = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(done, "{:?}", o[12]);
        assert!(o[11].control().unwrap() < 0.5);
        assert!(o[1].geometry().is_some_and(|g| g.pos.len() > 100));
        let Value::Data(colmap) = &o[12] else { panic!("no model") };
        assert!(colmap.contains("#@ cameras.txt") && colmap.contains("PINHOLE 640 360"));
        assert!((o[9].control().unwrap() - params[1]).abs() < 0.5);
        assert!(o[0].texture().is_some());
    }
}
