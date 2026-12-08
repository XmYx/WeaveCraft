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
use weavecraft_vision::solve::{Input, ObjectSolution, Observation, RigLink, Solution, SolveOptions, refine, solve, solve_object};
use weavecraft_vision::sphere;

use crate::track_witness::{Pair, link, witness_id};

use crate::solve_report::{self, SurveyText};

use crate::texture::line;
use crate::vis::{gray, pixels, tracks};
use weavecraft_graph::footage::MAX_CAMERAS;

use crate::{Cx, Family, Image, NodeDef, Place, Points, Processor, Setup, Value, count, ctl, input, pv, set};

const fn place() -> Place {
    Place { family: Family::Track, workspace: Workspace::Track, clock: Clock::Render }
}

/// What the second camera input is: off, a witness filming the same instants from elsewhere,
/// a camera fixed to the main one (offset solved), or the other eye of a stereo pair with a
/// measured baseline.
pub const SECOND: [&str; 4] = ["None", "Witness camera", "Fixed to the main camera", "Stereo pair (measured baseline)"];
/// What the footage is.
pub const FOOTAGE: [&str; 2] = ["Flat", "360° (equirectangular)"];
/// Output slots read by the app, in the order of the node's outputs.
pub const OUT_ERROR: usize = 10;
pub const OUT_COLMAP: usize = 11;
pub const OUT_REPORT: usize = 12;
/// The object's x, y, z, pan, tilt and roll, from here on.
pub const OUT_OBJECT: usize = 13;
pub const OUT_OBJECT_ERROR: usize = 19;
pub const OUT_LENS: usize = 20;
/// Frame pairs of the two cameras matched to join their tracks.
const PAIRS: usize = 6;

/// Lines separating the files in the `colmap` output.
pub const COLMAP_FILES: [&str; 3] = ["cameras.txt", "images.txt", "points3D.txt"];

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "track.solve",
            "Camera Solve",
            place(),
            "Collects a shot's tracks, solves the moving camera and a point cloud (and a moving object from its own tracks), then plays the camera back with the solve drawn over the footage; a change of Refinements refines the kept solve, a survey change solves the kept shot again. 360° footage solves as a cube of six faces; a second camera (witness, fixed to the main one, or a stereo eye) on the witness inputs solves together with the main camera at the same frames.",
            solver,
        )
        .i("tracks", K::Track)
        .i("in", K::Texture)
        .i("camera", K::Control)
        .i("object", K::Track)
        .i("fov", K::Control)
        .i("markers", K::Track)
        .i("witness", K::Track)
        .i("witness_in", K::Texture)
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
        .o("report", K::Data)
        .o("object_x", K::Control)
        .o("object_y", K::Control)
        .o("object_z", K::Control)
        .o("object_pan", K::Control)
        .o("object_tilt", K::Control)
        .o("object_roll", K::Control)
        .o("object_error", K::Control)
        .o("lens", K::Data)
        .p("frames", "Shot length (frames)", 90.0, 4.0, 5000.0)
        .p("fov", "Field of view guess (°)", 50.0, 5.0, 150.0)
        .p("refine_focal", "Solve focal length", 1.0, 0.0, 1.0)
        .p("distortion", "Solve distortion", 0.0, 0.0, 1.0)
        .p("max_error", "Max error (px)", 3.0, 0.3, 50.0)
        .p("dense", "Dense depth", 0.0, 0.0, 1.0)
        .p("refine", "Refinements", 0.0, 0.0, 1_000_000.0)
        .p("frame_error", "Refine: max frame error (px)", 6.0, 0.3, 100.0)
        .p("object_scale", "Object scale", 1.0, 0.001, 1000.0)
        .p("choose_lens", "Choose lens model", 0.0, 0.0, 1.0)
        .p("zoom", "Zooming lens", 0.0, 0.0, 1.0)
        .p("zoom_block", "Zoom: frames per focal length", 8.0, 2.0, 200.0)
        .p("marker_size", "Printed marker size (units)", 0.1, 0.0001, 1000.0)
        .c("footage", "Footage", 0, &FOOTAGE)
        .c("second", "Second camera", 0, &SECOND)
        .p("baseline", "Stereo baseline (units)", 0.065, 0.0001, 1000.0)
        .t("survey", "Survey", "", true),
    );
}

/// Everything a solve, a refinement or a re-solve starts from, kept with the result.
struct Job {
    input: Input,
    frames: Vec<Arc<Gray>>,
    colours: BTreeMap<u32, [u8; 3]>,
    dense: bool,
    /// Tracks on a moving object, solved against the camera after it.
    object: Vec<Observation>,
    object_scale: f64,
    /// Fit the lens models to the first solve's own tracks and keep the best.
    choose_lens: bool,
    /// An equirectangular shot's picture size: the input is the cube solve of it.
    equirect: Option<(f64, f64)>,
    /// Frames of the main camera; views from here on are the second camera's.
    length: usize,
}

/// What the background solve returns.
struct Solved {
    solution: Solution,
    cloud: Points,
    colmap: Arc<str>,
    report: Arc<str>,
    /// The lens model the solve chose, when asked to.
    lens: Option<String>,
    /// The moving object's solve, or why it failed; `None` without object tracks.
    object: Option<Result<ObjectSolution, String>>,
    /// A 360° shot's cube solve, which refinement works on (`solution` is it folded to one
    /// view per frame).
    raw: Option<Solution>,
    job: Arc<Job>,
}

#[derive(Clone, Copy)]
enum WorkKind {
    Solve,
    Refine,
}

/// What a background job does.
enum Work {
    Solve,
    /// Refine the kept solution: drop observations over the solve's error limit and re-fit frames
    /// over the given frame error.
    Refine(Box<Solution>, f64),
}

enum Phase {
    Collecting,
    Solving(Receiver<Result<Solved, String>>),
    Done(Arc<Solved>),
    Failed(String),
}

struct Solver {
    obs: Vec<Observation>,
    object: Vec<Observation>,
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
    survey: SurveyText,
    /// The survey changed since the kept solve was made.
    survey_changed: bool,
    /// The Refinements value last seen; a change refines the kept solve once.
    refined: Option<f64>,
    /// Why the last refinement or re-solve failed (the kept solve stays).
    note: Option<String>,
    /// The solve shown while a refinement or re-solve runs.
    kept: Option<Arc<Solved>>,
    /// The second camera's observations (raw track ids, view = frame) and picture size.
    witness: Vec<Observation>,
    witness_size: Option<(usize, usize)>,
    /// Frames of both cameras at the same instants, for joining their tracks.
    pairs: Vec<Pair>,
}

fn solver(_: &Setup) -> Box<dyn Processor> {
    Box::new(Solver {
        obs: Vec::new(),
        object: Vec::new(),
        frames: Vec::new(),
        colours: BTreeMap::new(),
        frame: 0,
        size: (1920, 1080),
        phase: Phase::Collecting,
        key: Vec::new(),
        view_camera: Vec::new(),
        camera_size: Vec::new(),
        survey: SurveyText::default(),
        survey_changed: false,
        refined: None,
        note: None,
        kept: None,
        witness: Vec::new(),
        witness_size: None,
        pairs: Vec::new(),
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

/// Fits the lens models to the solve's own tracks (each kept observation against its point's
/// projection without distortion), puts the best on every camera and refines with it held.
fn choose_lens(input: &Input, sol: Solution) -> (Solution, Option<String>) {
    let mut pairs: Vec<([f64; 2], [f64; 2])> = Vec::new();
    for o in input.obs.iter().take(200_000) {
        if sol.rejected.contains(&(o.track, o.view)) {
            continue;
        }
        let v = o.view as usize;
        let (Some(Some(pose)), Some(k), Some(x)) = (sol.poses.get(v), sol.camera_of(v), sol.points.get(&o.track)) else { continue };
        let c = pose.apply(x);
        if c.z <= 1e-9 {
            continue;
        }
        let f = k.focal.max(1e-9);
        pairs.push(([c.x / c.z, c.y / c.z], [(o.x - k.cx) / f, (o.y - k.cy) / (f * k.aspect.max(1e-9))]));
        if pairs.len() >= 20_000 {
            break;
        }
    }
    let Some(choice) = weavecraft_core::lens_auto::choose(&pairs) else { return (sol, None) };
    let mut with = sol.clone();
    for k in &mut with.cameras {
        k.lens = choice.best.lens;
    }
    let mut held = input.clone();
    held.options.refine_distortion = false;
    match refine(&held, &with, input.options.max_error, 0.0) {
        Ok(r) if r.rms.is_finite() && r.rms <= sol.rms * 1.5 + 0.1 => (r, Some(choice.best.name.to_string())),
        _ => (sol, Some(format!("{} (not used: the refit was worse)", choice.best.name))),
    }
}

fn run(job: Arc<Job>, work: Work) -> Result<Solved, String> {
    let input = &job.input;
    let work_kind = match work {
        Work::Solve => WorkKind::Solve,
        Work::Refine(..) => WorkKind::Refine,
    };
    let solution = match work {
        Work::Solve => solve(input),
        Work::Refine(kept, frame_error) => refine(input, &kept, input.options.max_error, frame_error),
    }
    .map_err(|e| e.to_string())?;
    // a 360° shot plays back one view per frame: the cube's front face
    let (solution, raw, flat) = match job.equirect {
        Some(_) => {
            let flat: Vec<Observation> =
                input.obs.iter().filter(|o| o.view % sphere::FACES as u32 == 0).map(|o| Observation { view: o.view / sphere::FACES as u32, ..*o }).collect();
            (sphere::fold(&solution), Some(solution), Some(Input { cameras: input.cameras.clone(), obs: flat, options: input.options, ..Input::default() }))
        }
        None => (solution, None, None),
    };
    let input = flat.as_ref().unwrap_or(input);
    let (solution, lens) = if job.choose_lens && matches!(work_kind, WorkKind::Solve) { choose_lens(input, solution) } else { (solution, None) };
    let mut cloud = Points::default();
    for (t, x) in &solution.points {
        let c = job.colours.get(t).copied().unwrap_or([180, 180, 180]);
        cloud.pos.push([x.x as f32, x.y as f32, x.z as f32]);
        cloud.color.push([f32::from(c[0]) / 255.0, f32::from(c[1]) / 255.0, f32::from(c[2]) / 255.0, 1.0]);
    }
    if job.dense
        && let Some(dense) = dense_cloud(&solution, &job.frames)
    {
        cloud = dense;
    }
    let text = weavecraft_vision::colmap::to_text(&solution, &input.obs, &[], &job.colours);
    let colmap: Arc<str> =
        format!("#@ {}\n{}#@ {}\n{}#@ {}\n{}", COLMAP_FILES[0], text.cameras, COLMAP_FILES[1], text.images, COLMAP_FILES[2], text.points).into();
    let report: Arc<str> = solve_report::report(input, &solution, input.options.max_error).into();
    let object = (!job.object.is_empty()).then(|| {
        let obj = Input { obs: job.object.clone(), options: input.options, ..Input::default() };
        solve_object(&solution, &obj, job.object_scale).map_err(|e| e.to_string())
    });
    Ok(Solved { solution, cloud, colmap, report, lens, object, raw, job })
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
        self.object.clear();
        self.frames.clear();
        self.colours.clear();
        self.frame = 0;
        self.phase = Phase::Collecting;
        self.view_camera.clear();
        self.camera_size.clear();
        self.survey_changed = false;
        self.note = None;
        self.kept = None;
        self.witness.clear();
        self.witness_size = None;
        self.pairs.clear();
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

    /// Runs `work` on a background thread; the result replaces the phase when it arrives.
    fn spawn(&mut self, job: Arc<Job>, work: Work) {
        let (tx, rx) = channel();
        let spawned = std::thread::Builder::new().name("weavecraft-solve".into()).spawn(move || {
            let _ = tx.send(run(job, work));
        });
        self.phase = match spawned {
            Ok(_) => Phase::Solving(rx),
            Err(e) => Phase::Failed(e.to_string()),
        };
    }

    /// Starts the solve of the collected shot; `fov` (degrees, from the `fov` input) replaces the
    /// guess when given.
    fn start(&mut self, p: &[f64], fov: Option<f64>) {
        let (w, h) = self.size;
        self.note = None;
        let fov = fov.filter(|f| f.is_finite() && *f > 0.0).unwrap_or(pv(p, 1)).clamp(5.0, 150.0).to_radians();
        // one lens per camera, each from its own picture size
        let guess = |(w, h): (usize, usize)| {
            let mut k = Intrinsics::pinhole(w as f64, h as f64, w as f64 * 0.5 / (fov * 0.5).tan());
            k.lens = weavecraft_core::lens::Lens::default();
            k
        };
        let cameras: Vec<Intrinsics> =
            if self.camera_size.is_empty() { vec![guess((w, h))] } else { self.camera_size.iter().map(|(_, s)| guess(*s)).collect() };
        let mut view_camera: Vec<usize> = self.view_camera.iter().map(|c| self.camera_size.iter().position(|(k, _)| k == c).unwrap_or(0)).collect();
        // a zooming lens: each run of frames of each camera gets a focal length of its own
        let cameras = if pv(p, 10) >= 0.5 {
            let block = count(pv(p, 11), 200).max(2);
            let mut keys: Vec<(usize, usize)> = Vec::new();
            for (v, c) in view_camera.iter_mut().enumerate() {
                let key = (*c, v / block);
                let at = keys.iter().position(|k| *k == key).unwrap_or_else(|| {
                    keys.push(key);
                    keys.len() - 1
                });
                *c = at;
            }
            keys.iter().map(|(c, _)| cameras.get(*c).copied().unwrap_or_else(|| guess((w, h)))).collect()
        } else {
            cameras
        };
        let input = Input {
            cameras,
            view_camera,
            obs: std::mem::take(&mut self.obs),
            options: SolveOptions { refine_focal: pv(p, 2) >= 0.5, refine_distortion: pv(p, 3) >= 0.5, max_error: pv(p, 4), ..SolveOptions::default() },
            survey: self.survey.points.clone(),
            distances: self.survey.distances.clone(),
            ..Input::default()
        };
        // a printed marker seen whole sets the ground, the origin and the scale, unless the
        // survey already places the solve
        let mut input = input;
        if input.survey.len() < 3 {
            input.survey.extend(solve_report::marker_survey(&input.obs, pv(p, 12)));
        }
        self.survey_changed = false;
        let length = count(pv(p, 0), 5000).max(4);
        let mut job = Job {
            input,
            frames: std::mem::take(&mut self.frames),
            colours: self.colours.clone(),
            dense: pv(p, 5) >= 0.5,
            object: std::mem::take(&mut self.object),
            object_scale: pv(p, 8),
            choose_lens: pv(p, 9) >= 0.5,
            equirect: None,
            length,
        };
        let second = pv(p, 14).round() as usize;
        if pv(p, 13) >= 0.5 {
            // 360°: the cube of faces holds its own lens; depth, lens choice and objects work
            // on flat frames only
            job.input = sphere::cube_input(&job.input, w as f64, h as f64);
            job.equirect = Some((w as f64, h as f64));
            let dropped = [(job.dense, "dense depth"), (job.choose_lens, "lens choice"), (!job.object.is_empty(), "the object solve")];
            let off: Vec<&str> = dropped.iter().filter(|d| d.0).map(|d| d.1).collect();
            if !off.is_empty() {
                self.note = Some(format!("360° footage solves without {}", off.join(", ")));
            }
            job.dense = false;
            job.choose_lens = false;
            job.object.clear();
            if second > 0 && !self.witness.is_empty() {
                self.note = Some("a second camera joins flat footage only; 360° footage solves alone".into());
            }
        } else if second > 0 {
            self.add_second(&mut job, second, pv(p, 15), fov);
        }
        self.spawn(Arc::new(job), Work::Solve);
    }

    /// Adds the second camera's views after the main camera's (view `length + frame`), its
    /// tracks joined to the main camera's, and for a fixed camera or a stereo eye a rig tying
    /// each of its frames to the main camera's frame at the same instant.
    fn add_second(&mut self, job: &mut Job, second: usize, baseline: f64, fov: f64) {
        let Some((ww, wh)) = self.witness_size.filter(|_| !self.witness.is_empty()) else {
            self.note = Some("the second camera sent no tracks: wire its tracker to witness and its footage to witness_in".into());
            return;
        };
        let links = link(&self.pairs);
        let length = job.length;
        let input = &mut job.input;
        let cam = input.cameras.len();
        let mut k = Intrinsics::pinhole(ww as f64, wh as f64, ww as f64 * 0.5 / (fov * 0.5).tan());
        k.lens = weavecraft_core::lens::Lens::default();
        input.cameras.push(k);
        input.view_camera.resize(length, 0);
        input.view_camera.extend(std::iter::repeat_n(cam, length));
        for o in self.witness.drain(..) {
            if (o.view as usize) < length && input.obs.len() < 4_000_000 {
                input.obs.push(Observation { track: witness_id(&links, o.track), view: (length + o.view as usize) as u32, ..o });
            }
        }
        if second >= 2 {
            let known =
                (second == 3 && baseline.is_finite() && baseline > 0.0).then(|| Pose { r: Matrix3::identity(), t: Vector3::new(-baseline.min(1e6), 0.0, 0.0) });
            input.rig.mounts = vec![known];
            input.rig.links = (0..length).map(|f| RigLink { view: (length + f) as u32, lead: f as u32, mount: 0 }).collect();
        }
        if links.is_empty() {
            self.note = Some("no tracks of the second camera matched the main camera's; it solves on its own tracks only".into());
        }
    }

    /// Solves the kept shot again with the current survey, without collecting it again.
    fn resolve(&mut self, s: &Solved) {
        let old = &s.job;
        let mut input = old.input.clone();
        let markers: Vec<_> = input.survey.iter().filter(|p| p.track >= crate::fiducial::CORNER_BASE).copied().collect();
        input.survey = self.survey.points.clone();
        if input.survey.len() < 3 {
            input.survey.extend(markers);
        }
        input.distances = self.survey.distances.clone();
        let job = Job {
            input,
            frames: old.frames.clone(),
            colours: old.colours.clone(),
            dense: old.dense,
            object: old.object.clone(),
            object_scale: old.object_scale,
            choose_lens: old.choose_lens,
            equirect: old.equirect,
            length: old.length,
        };
        self.spawn(Arc::new(job), Work::Solve);
    }
}

impl Processor for Solver {
    fn set_texts(&mut self, texts: &[String]) {
        let survey = solve_report::parse_survey(texts.first().map_or("", String::as_str));
        if survey != self.survey {
            self.survey = survey;
            self.survey_changed = true;
        }
    }

    fn problem(&self) -> Option<String> {
        if !self.survey.bad_lines.is_empty() {
            let lines: Vec<String> = self.survey.bad_lines.iter().take(8).map(usize::to_string).collect();
            return Some(format!("survey lines not understood: {}", lines.join(", ")));
        }
        self.note.clone()
    }

    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        // Refinements and the frame error limit act on the kept solve; they never start over
        let key: Vec<f64> = p.iter().enumerate().filter(|(k, _)| *k != 6 && *k != 7).map(|(_, v)| *v).collect();
        if self.key != key {
            self.key = key;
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
            if let Some(t) = input(i, 5).track() {
                for (id, x, y, score) in pixels(t, w, h) {
                    if score > 0.0 && id >= crate::fiducial::CORNER_BASE && self.obs.len() < 2_000_000 {
                        self.obs.push(Observation { track: id, view: index as u32, x, y });
                    }
                }
            }
            if pv(p, 14) >= 0.5
                && let (Some(t), Some(wimg)) = (input(i, 6).track(), input(i, 7).texture())
            {
                let (ww, wh) = (wimg.width as usize, wimg.height as usize);
                if self.witness_size.is_some_and(|s| s != (ww, wh)) {
                    self.phase = Phase::Failed("the second camera's picture changed size during the shot".into());
                } else {
                    self.witness_size = Some((ww, wh));
                    let seen: Vec<(u32, f64, f64)> = pixels(t, ww, wh).into_iter().filter(|q| q.3 > 0.0).map(|(id, x, y, _)| (id, x, y)).collect();
                    for (id, x, y) in &seen {
                        if self.witness.len() < 2_000_000 {
                            self.witness.push(Observation { track: *id, view: index as u32, x: *x, y: *y });
                        }
                    }
                    // a few frame pairs spread over the shot join the two cameras' tracks
                    if let Some(img) = img
                        && self.pairs.len() < PAIRS
                        && index.is_multiple_of((length / PAIRS).max(1))
                    {
                        let main_tracks: Vec<(u32, f64, f64)> = input(i, 0)
                            .track()
                            .map(|m| pixels(m, w, h).into_iter().filter(|q| q.3 > 0.0).map(|(id, x, y, _)| (id, x, y)).collect())
                            .unwrap_or_default();
                        self.pairs.push(Pair { main: gray(img), witness: gray(wimg), main_tracks, witness_tracks: seen });
                    }
                }
            }
            if let Some(t) = input(i, 3).track() {
                for (id, x, y, score) in pixels(t, w, h) {
                    if score > 0.0 && self.object.len() < 500_000 {
                        self.object.push(Observation { track: id, view: index as u32, x, y });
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
                let fov = input(i, 4).control();
                self.start(p, fov);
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
        // a refinement or a survey change works on the kept solve; if it fails, the kept solve stays
        let refine_now = self.refined.is_some_and(|r| r != pv(p, 6));
        self.refined = Some(pv(p, 6));
        if let Phase::Done(s) = &self.phase {
            let s = s.clone();
            if self.survey_changed {
                self.survey_changed = false;
                self.resolve(&s);
            } else if refine_now {
                let job = s.job.clone();
                let kept = s.raw.clone().unwrap_or_else(|| s.solution.clone());
                self.spawn(job, Work::Refine(Box::new(kept), pv(p, 7)));
            }
            if let Phase::Solving(_) = self.phase {
                self.note = None;
                // keep showing the kept solve until the new one arrives
                self.kept = Some(s);
            }
        }
        if let Phase::Failed(e) = &self.phase
            && let Some(s) = self.kept.take()
        {
            self.note = Some(format!("the refinement failed, the last solve is kept: {e}"));
            self.phase = Phase::Done(s);
        }
        if let Phase::Done(_) = self.phase {
            self.kept = None;
        }
        self.frame = self.frame.wrapping_add(1);
        let mut overlay = img.map(|im| (**im).clone());
        let shown = match &self.phase {
            Phase::Done(s) => Some(s.clone()),
            _ => self.kept.clone(),
        };
        match (&self.phase, shown) {
            (_, Some(s)) => {
                let sol = &s.solution;
                set(o, 1, Value::Geometry(Arc::new(s.cloud.clone())));
                set(o, OUT_COLMAP, Value::Data(s.colmap.clone()));
                set(o, OUT_REPORT, Value::Data(s.report.clone()));
                set(o, OUT_LENS, s.lens.as_deref().map_or(Value::None, |l| Value::Data(Arc::from(l))));
                set(o, OUT_ERROR, Value::Control(sol.rms));
                if let (Some(pose), Some(k)) = (sol.poses.get(index).copied().flatten(), sol.camera_of(index)) {
                    let c = pose.center();
                    let (pan, tilt, roll) = euler(&pose.r.transpose());
                    for (slot, v) in [(3, c.x), (4, c.y), (5, c.z), (6, pan), (7, tilt), (8, roll), (9, k.fov_x())] {
                        set(o, slot, Value::Control(v));
                    }
                    if let Some((ew, eh)) = s.job.equirect {
                        let proj: Vec<(u32, f64, f64, f32)> =
                            sol.points.iter().filter_map(|(t, x)| sphere::project(&pose, x, ew, eh).map(|(u, v)| (*t, u, v, 1.0))).collect();
                        if let Some(ov) = overlay.as_mut() {
                            let flat = Intrinsics::pinhole(ew, eh, ew);
                            draw_solve(ov, &proj, &Solution::default(), &pose, &flat);
                        }
                        set(o, 2, tracks(proj, w, h));
                    } else {
                        let proj: Vec<(u32, f64, f64, f32)> =
                            sol.points.iter().filter_map(|(t, x)| k.project(&pose.apply(x)).map(|(u, v)| (*t, u, v, 1.0))).collect();
                        if let Some(ov) = overlay.as_mut() {
                            draw_solve(ov, &proj, sol, &pose, k);
                        }
                        set(o, 2, tracks(proj, w, h));
                    }
                }
                match &s.object {
                    Some(Ok(obj)) => {
                        set(o, OUT_OBJECT_ERROR, Value::Control(obj.rms));
                        if let Some(pose) = obj.poses.get(index).copied().flatten() {
                            // the object's pose maps object points to world: its origin is the translation
                            let (pan, tilt, roll) = euler(&pose.r);
                            for (k, v) in [pose.t.x, pose.t.y, pose.t.z, pan, tilt, roll].into_iter().enumerate() {
                                let slot = OUT_OBJECT + k;
                                set(o, slot, Value::Control(v));
                            }
                        }
                    }
                    Some(Err(_)) | None => set(o, OUT_OBJECT_ERROR, Value::Control(-1.0)),
                }
            }
            (Phase::Failed(e), None) => {
                set(o, OUT_COLMAP, Value::Data(Arc::from(format!("error: {e}"))));
                set(o, OUT_ERROR, Value::Control(-1.0));
                set(o, OUT_OBJECT_ERROR, Value::Control(-1.0));
            }
            _ => {
                set(o, OUT_ERROR, Value::Control(-1.0));
                set(o, OUT_OBJECT_ERROR, Value::Control(-1.0));
            }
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
        let model = |o: &[Value]| match &o[OUT_COLMAP] {
            Value::Data(d) => d.to_string(),
            _ => String::new(),
        };
        for (second, fails) in [(0.0, true), (1.0, false)] {
            let mut node = solver(&Setup { sample_rate: 48_000.0, frame_rate: 30.0, seed: 0 });
            let mut o = vec![Value::None; 21];
            for (w, cam) in [(64, 0.0), (64, 0.0), (32, second)] {
                let img = Value::Texture(Arc::new(Image::filled(w, 32, [0.1, 0.1, 0.1, 1.0])));
                node.process(&Cx::at(0.0, 0.03, 0), &params, &[&crate::NONE, &img, &Value::Control(cam)], &mut o);
            }
            let m = model(&o);
            assert_eq!(m.contains("changed picture size from 64×32 to 32×32"), fails, "{m}");
        }
    }

    #[test]
    fn the_lens_model_is_chosen_from_the_shots_own_tracks() {
        // a shot through a barrel-distorting lens, solved as if the lens were straight
        let straight = Intrinsics::pinhole(640.0, 360.0, 500.0);
        let mut bent = straight;
        bent.lens = weavecraft_core::lens::Lens { k1: -0.15, k2: 0.02, ..Default::default() };
        let pts: Vec<Vector3<f64>> = (0..200)
            .map(|i| Vector3::new(((i * 37) % 100) as f64 / 20.0 - 2.5, ((i * 53) % 100) as f64 / 33.0 - 1.5, ((i * 71) % 100) as f64 / 25.0 - 2.0))
            .collect();
        let poses: Vec<Pose> = (0..8)
            .map(|f| {
                let a = -0.3 + 0.6 * f64::from(f) / 7.0;
                Pose::look_at(Vector3::new(6.0 * a.sin(), -0.5, -6.0 * a.cos()), Vector3::zeros(), Vector3::new(0.0, -1.0, 0.0))
            })
            .collect();
        let mut obs = Vec::new();
        for (v, pose) in poses.iter().enumerate() {
            for (t, x) in pts.iter().enumerate() {
                if let Some((u, w)) = bent.project(&pose.apply(x)) {
                    obs.push(Observation { track: t as u32, view: v as u32, x: u, y: w });
                }
            }
        }
        let input = Input { cameras: vec![straight], obs, options: SolveOptions { refine_focal: false, ..SolveOptions::default() }, ..Input::default() };
        let sol = Solution {
            cameras: vec![straight],
            view_camera: vec![0; poses.len()],
            poses: poses.iter().copied().map(Some).collect(),
            points: pts.iter().enumerate().map(|(t, x)| (t as u32, *x)).collect(),
            keyframes: (0..poses.len()).collect(),
            ..Solution::default()
        };
        let (_, name) = choose_lens(&input, sol);
        let name = name.unwrap_or_default();
        assert!(!name.is_empty() && !name.starts_with("none"), "{name}");
    }

    #[test]
    fn a_360_shot_solves_and_plays_back_one_camera_per_frame() {
        // points on every side of a camera walking forward, tracked on an equirectangular frame
        let (w, h) = (1024.0, 512.0);
        let pts: Vec<Vector3<f64>> = (0..300)
            .map(|i| {
                let a = i as f64 * 2.399;
                let z = 1.0 - 2.0 * (i as f64 + 0.5) / 300.0;
                let r = (1.0 - z * z).sqrt();
                Vector3::new(r * a.cos(), z, r * a.sin()) * (4.0 + (i % 7) as f64 * 0.4)
            })
            .collect();
        let n = 16;
        let poses: Vec<Pose> =
            (0..n).map(|f| Pose::from_axis_angle(Vector3::new(0.0, 0.015 * f as f64, 0.0), Vector3::new(0.0, 0.0, -0.1 * f as f64))).collect();
        let def = crate::def("track.solve").unwrap();
        let mut params = def.resolve(&Default::default());
        params[0] = n as f64;
        params[13] = 1.0;
        let mut node = solver(&Setup { sample_rate: 48_000.0, frame_rate: 30.0, seed: 0 });
        let frame = Value::Texture(Arc::new(Image::filled(w as u32, h as u32, [0.1, 0.1, 0.1, 1.0])));
        let track_frame = |pose: &Pose| {
            let points = pts
                .iter()
                .enumerate()
                .filter_map(|(i, x)| {
                    sphere::project(pose, x, w, h).map(|(u, v)| TrackPoint { id: i as u32, x: ((u + 0.5) / w) as f32, y: ((v + 0.5) / h) as f32, score: 1.0 })
                })
                .collect();
            Value::Track(Arc::new(Tracks { points }))
        };
        let mut o = vec![Value::None; 21];
        for pose in &poses {
            node.process(&Cx::at(0.0, 0.03, 0), &params, &[&track_frame(pose), &frame], &mut o);
        }
        let mut done = false;
        for _ in 0..1500 {
            node.process(&Cx::at(0.0, 0.03, 0), &params, &[&track_frame(&poses[0]), &frame], &mut o);
            if o[OUT_ERROR].control().is_some_and(|e| e >= 0.0) {
                done = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(done, "{:?}", o[OUT_COLMAP]);
        assert!(o[OUT_ERROR].control().unwrap() < 1.0);
        // played back frame by frame: the camera moves along its path over the shot
        // (the solve's axes follow the face it started from, so the move is measured in 3D)
        let mut path = Vec::new();
        for _ in 0..n {
            node.process(&Cx::at(0.0, 0.03, 0), &params, &[&track_frame(&poses[0]), &frame], &mut o);
            path.push(Vector3::new(o[3].control().unwrap(), o[4].control().unwrap(), o[5].control().unwrap()));
        }
        let span = path.iter().map(|c| (c - path[0]).norm()).fold(0.0, f64::max);
        let rms = o[OUT_ERROR].control().unwrap();
        assert!(span > 1e-3 && span.is_finite(), "{path:?} (rms {rms})");
        let Value::Data(colmap) = &o[OUT_COLMAP] else { panic!("no model") };
        assert!(colmap.contains("PINHOLE 256 256"), "the shot's camera is the cube's front face");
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
        let mut o = vec![Value::None; 21];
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
            if o[OUT_ERROR].control().is_some_and(|e| e >= 0.0) {
                done = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(done, "{:?}", o[OUT_COLMAP]);
        assert!(o[OUT_ERROR].control().unwrap() < 0.5);
        assert!(o[1].geometry().is_some_and(|g| g.pos.len() > 100));
        let Value::Data(colmap) = &o[OUT_COLMAP] else { panic!("no model") };
        assert!(colmap.contains("#@ cameras.txt") && colmap.contains("PINHOLE 640 360"));
        assert!((o[9].control().unwrap() - params[1]).abs() < 0.5);
        assert!(o[0].texture().is_some());

        // the per-track report is in pixels and lists the solved tracks
        let Value::Data(report) = &o[OUT_REPORT] else { panic!("no report") };
        assert!(report.contains("\"unit\":\"px\"") && report.contains("\"id\":"), "{report}");

        // a measured distance solves the kept shot again at that scale, without collecting it again
        let gap = |o: &[Value]| -> Option<f64> {
            let Value::Data(m) = &o[OUT_COLMAP] else { return None };
            let points = m.split("#@ points3D.txt").nth(1)?;
            let at = |id: &str| -> Option<Vector3<f64>> {
                let l = points.lines().find(|l| l.split_whitespace().next() == Some(id))?;
                let v: Vec<f64> = l.split_whitespace().skip(1).take(3).filter_map(|x| x.parse().ok()).collect();
                Some(Vector3::new(*v.first()?, *v.get(1)?, *v.get(2)?))
            };
            Some((at("1")? - at("2")?).norm())
        };
        let before = gap(&o).unwrap();
        assert!((before - 10.0).abs() > 0.5, "the test needs a solve not already at the measured scale");
        node.set_texts(&["distance 0 1 10".to_string()]);
        let mut scaled = false;
        for _ in 0..600 {
            node.process(&Cx::at(0.0, 0.03, 0), &params, &[&track_frame(&poses[0]), &frame], &mut o);
            assert!(o[OUT_ERROR].control().is_some_and(|e| e >= 0.0), "the kept solve shows while solving again");
            if gap(&o).is_some_and(|g| (g - 10.0).abs() < 0.1) {
                scaled = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(scaled, "{:?}", gap(&o));

        // a refinement keeps showing a solve throughout and keeps the survey's scale
        params[6] = 1.0;
        for _ in 0..100 {
            node.process(&Cx::at(0.0, 0.03, 0), &params, &[&track_frame(&poses[0]), &frame], &mut o);
            assert!(o[OUT_ERROR].control().is_some_and(|e| e >= 0.0));
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(node.problem().is_none(), "{:?}", node.problem());
        assert!(gap(&o).is_some_and(|g| (g - 10.0).abs() < 0.5), "{:?}", gap(&o));
    }
}
