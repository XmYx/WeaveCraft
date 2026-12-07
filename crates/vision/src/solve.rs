//! The camera solve: from 2D tracks to camera poses, intrinsics and a sparse point cloud.
//!
//! Incremental structure from motion over *views* (frames of one shot, frames of several
//! cameras shot together, or unordered photos):
//!
//! 1. Keyframes are picked per camera (all views when there are few).
//! 2. The two keyframes with the most well-spread shared tracks start the solve (essential
//!    matrix, cheirality, triangulation, bundle adjustment).
//! 3. The remaining keyframes are added one by one, the best-connected first (robust resection),
//!    new points are triangulated, and bundle adjustment runs as the solve grows; observations
//!    that stay far off are dropped.
//! 4. A final adjustment refines the free intrinsics (focal length, principal point, squeeze,
//!    distortion) and, when a camera has a rolling shutter, its per-frame motion.
//! 5. Every other view is resected against the points, and the remaining tracks are
//!    triangulated.
//! 6. Survey points and measured distances align and scale the result and constrain a last
//!    adjustment.
//!
//! 7. Rigs: views tied to a lead view (a stereo pair, the six faces of a 360° picture, a
//!    witness camera bolted to the main one) get one offset per mount, estimated from the views
//!    solved on their own or taken as measured; a measured baseline sets the scale, views the
//!    solve missed are placed from their partner, and a last adjustment holds the rig rigid.
//!
//! [`solve_object`] solves a rigid object moving in a solved shot; [`refine`] improves an
//! existing solve (drop bad tracks, re-fit bad frames) without starting over.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use nalgebra::{Vector2, Vector3};

use crate::ba::{self, Distance, Free, Motion, Obs, PointPrior, Problem, Tie, View};
use crate::camera::{Intrinsics, Pose};
use crate::geom::{decompose_essential, essential_ransac, homography_ransac, parallax, pnp_ransac, refine_pose, triangulate, umeyama};
use crate::limits::{MAX_KEYFRAMES, MAX_OBSERVATIONS, MAX_TRACKS, MAX_VIEWS};

/// One 2D observation of a track in a view, in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Observation {
    pub track: u32,
    pub view: u32,
    pub x: f64,
    pub y: f64,
}

/// A surveyed track: its known world position and the survey's accuracy (world units).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Survey {
    pub track: u32,
    pub xyz: [f64; 3],
    pub sigma: f64,
}

/// A measured distance between two tracks (world units).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Measure {
    pub a: u32,
    pub b: u32,
    pub length: f64,
}

/// What the solve may change and how hard it looks for outliers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SolveOptions {
    pub refine_focal: bool,
    pub refine_principal: bool,
    pub refine_aspect: bool,
    pub refine_distortion: bool,
    /// Observations further than this (pixels) from their reprojection are dropped.
    pub max_error: f64,
    /// The most keyframes adjusted together.
    pub keyframes: usize,
    pub seed: u64,
}

impl Default for SolveOptions {
    fn default() -> SolveOptions {
        SolveOptions { refine_focal: true, refine_principal: false, refine_aspect: false, refine_distortion: false, max_error: 3.0, keyframes: 40, seed: 1 }
    }
}

/// A view shot at the same instant as a lead view by a camera fixed to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RigLink {
    pub view: u32,
    pub lead: u32,
    /// Index into [`Rig::mounts`]: links on one mount share one offset.
    pub mount: usize,
}

/// Cameras fixed to each other: each mount's offset (lead camera space to the tied camera's),
/// `Some` when measured, `None` when the solve finds it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rig {
    pub mounts: Vec<Option<Pose>>,
    pub links: Vec<RigLink>,
}

/// Everything a solve starts from.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Input {
    /// One entry per physical camera: the initial guess (or the known intrinsics).
    pub cameras: Vec<Intrinsics>,
    /// The camera of each view; views beyond the list use camera 0.
    pub view_camera: Vec<usize>,
    pub obs: Vec<Observation>,
    pub options: SolveOptions,
    pub survey: Vec<Survey>,
    pub distances: Vec<Measure>,
    /// Views shot together by cameras fixed to each other.
    pub rig: Rig,
}

/// A solved shot.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Solution {
    pub cameras: Vec<Intrinsics>,
    pub view_camera: Vec<usize>,
    /// World-to-camera pose of each view; `None` for views that could not be solved.
    pub poses: Vec<Option<Pose>>,
    /// Rolling-shutter motion of each view (zero for global shutters).
    pub motion: Vec<Motion>,
    /// The 3D position of each solved track.
    pub points: BTreeMap<u32, Vector3<f64>>,
    /// Mean reprojection error per track and per view, in pixels.
    pub track_error: BTreeMap<u32, f64>,
    pub view_error: Vec<f64>,
    /// Root-mean-square reprojection error over every kept observation, in pixels.
    pub rms: f64,
    pub keyframes: Vec<usize>,
    /// Observations dropped as outliers, as `(track, view)`.
    pub rejected: BTreeSet<(u32, u32)>,
    /// Each rig mount's offset as solved (lead camera space to the tied camera's).
    pub mounts: Vec<Option<Pose>>,
}

impl Solution {
    /// The intrinsics of view `v`.
    pub fn camera_of(&self, v: usize) -> Option<&Intrinsics> {
        self.cameras.get(self.view_camera.get(v).copied().unwrap_or(0))
    }

    /// How many views were solved.
    pub fn solved_views(&self) -> usize {
        self.poses.iter().filter(|p| p.is_some()).count()
    }
}

/// Why a solve could not run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SolveError {
    /// Fewer than two views, or no camera.
    TooFewViews,
    /// Not enough tracks seen in two or more views.
    TooFewTracks,
    /// No pair of views has enough shared tracks with parallax to start from.
    NoStartingPair,
    /// More data than the solver takes.
    TooLarge,
    /// The progress callback asked to stop.
    Cancelled,
}

impl fmt::Display for SolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SolveError::TooFewViews => "the shot needs at least two frames and a camera",
            SolveError::TooFewTracks => "too few tracks last over two or more frames; add or extend tracks",
            SolveError::NoStartingPair => "no two frames see enough of the same tracks with enough camera movement; the camera may only rotate (use a nodal solve) or the shot is too short",
            SolveError::TooLarge => "the shot has more tracks, frames or observations than one solve takes",
            SolveError::Cancelled => "the solve was stopped",
        })
    }
}

impl std::error::Error for SolveError {}

/// The working state of a solve.
#[derive(Clone, Debug)]
struct State {
    cams: Vec<Intrinsics>,
    view_camera: Vec<usize>,
    poses: Vec<Option<Pose>>,
    motion: Vec<Motion>,
    points: BTreeMap<u32, Vector3<f64>>,
    /// Each track's observations: view → pixel.
    tracks: BTreeMap<u32, BTreeMap<usize, (f64, f64)>>,
    rejected: BTreeSet<(u32, u32)>,
    options: SolveOptions,
    /// Rig ties `(view, lead, mount)` held in adjustments once the mounts are known.
    ties: Vec<(usize, usize, usize)>,
    mounts: Vec<ba::Mount>,
}

impl State {
    fn cam(&self, v: usize) -> &Intrinsics {
        let c = self.view_camera.get(v).copied().unwrap_or(0);
        self.cams.get(c).or_else(|| self.cams.first()).unwrap_or(&FALLBACK)
    }

    fn norm(&self, v: usize, p: (f64, f64)) -> Vector2<f64> {
        let (x, y) = self.cam(v).normalize(p.0, p.1);
        Vector2::new(x, y)
    }

    /// Normalised error threshold for view `v`.
    fn thr(&self, v: usize) -> f64 {
        self.options.max_error / self.cam(v).focal.max(1.0)
    }

    fn reproj_error(&self, track: u32, v: usize, p: (f64, f64)) -> f64 {
        let (Some(x), Some(Some(pose))) = (self.points.get(&track), self.poses.get(v)) else { return f64::INFINITY };
        let view = View { camera: 0, pose: *pose, fixed: false, motion: self.motion.get(v).copied().unwrap_or_default() };
        let k = self.cam(v);
        let pose = ba::pose_at(&view, k.row_time(p.1));
        k.project(&pose.apply(x)).map_or(f64::INFINITY, |(u, w)| ((u - p.0).powi(2) + (w - p.1).powi(2)).sqrt())
    }

    /// Triangulates every unsolved track seen by two or more registered views with enough
    /// parallax and a consistent reprojection.
    fn triangulate_new(&mut self, min_angle: f64) {
        let mut add = Vec::new();
        for (t, obs) in &self.tracks {
            if self.points.contains_key(t) {
                continue;
            }
            let seen: Vec<(Pose, Vector2<f64>, usize)> = obs
                .iter()
                .filter(|(v, _)| !self.rejected.contains(&(*t, **v as u32)))
                .filter_map(|(v, p)| self.poses.get(*v).copied().flatten().map(|pose| (pose, self.norm(*v, *p), *v)))
                .collect();
            if seen.len() < 2 {
                continue;
            }
            let pairs: Vec<(Pose, Vector2<f64>)> = seen.iter().map(|s| (s.0, s.1)).collect();
            let Some(x) = triangulate(&pairs) else { continue };
            let centers: Vec<Vector3<f64>> = seen.iter().map(|s| s.0.center()).collect();
            if parallax(&x, &centers) < min_angle {
                continue;
            }
            let ok = seen.iter().all(|(pose, n, v)| {
                let c = pose.apply(&x);
                c.z > 0.0 && ((c.x / c.z - n.x).powi(2) + (c.y / c.z - n.y).powi(2)).sqrt() < self.thr(*v) * 2.0
            });
            if ok {
                add.push((*t, x));
            }
        }
        self.points.extend(add);
    }

    /// Bundle adjustment over the registered views in `views` and the points they see.
    fn adjust(&mut self, views: &[usize], free_intrinsics: bool, iterations: usize, survey: &[Survey], distances: &[Measure], anchor: bool) {
        let set: Vec<usize> = views.iter().copied().filter(|v| self.poses.get(*v).is_some_and(Option::is_some)).collect();
        if set.is_empty() {
            return;
        }
        let vindex: BTreeMap<usize, usize> = set.iter().enumerate().map(|(i, v)| (*v, i)).collect();
        let mut p = Problem { cameras: self.cams.clone(), ..Problem::default() };
        let o = self.options;
        let free = if free_intrinsics {
            Free { focal: o.refine_focal, principal: o.refine_principal, aspect: o.refine_aspect, k1: o.refine_distortion, k2: o.refine_distortion }
        } else {
            Free::default()
        };
        // only cameras with views in the adjustment may change
        let used: BTreeSet<usize> = set.iter().map(|v| self.view_camera.get(*v).copied().unwrap_or(0)).collect();
        p.free = (0..self.cams.len()).map(|c| if used.contains(&c) { free } else { Free::default() }).collect();
        // a tied view has no pose of its own, so the anchor is the first untied view
        let tied: BTreeSet<usize> = self.ties.iter().filter(|(v, l, _)| vindex.contains_key(v) && vindex.contains_key(l)).map(|(v, _, _)| *v).collect();
        let first = set.iter().copied().find(|v| !tied.contains(v)).unwrap_or(0);
        for v in &set {
            let pose = self.poses[*v].unwrap_or_default();
            let camera = self.view_camera.get(*v).copied().unwrap_or(0).min(self.cams.len().saturating_sub(1));
            p.views.push(View { camera, pose, fixed: anchor && *v == first, motion: self.motion.get(*v).copied().unwrap_or_default() });
        }
        p.mounts = self.mounts.clone();
        for (v, l, m) in &self.ties {
            if let (Some(vi), Some(li)) = (vindex.get(v), vindex.get(l)) {
                p.ties.push(Tie { view: *vi, lead: *li, mount: *m });
            }
        }
        let mut pindex: BTreeMap<u32, usize> = BTreeMap::new();
        for (t, x) in &self.points {
            let Some(obs) = self.tracks.get(t) else { continue };
            let mine: Vec<(usize, (f64, f64))> =
                obs.iter().filter(|(v, _)| vindex.contains_key(*v) && !self.rejected.contains(&(*t, **v as u32))).map(|(v, q)| (*v, *q)).collect();
            if mine.len() < 2 && !survey.iter().any(|s| s.track == *t) {
                continue;
            }
            if mine.is_empty() {
                continue;
            }
            let pi = p.points.len();
            pindex.insert(*t, pi);
            p.points.push(*x);
            for (v, q) in mine {
                if p.obs.len() >= MAX_OBSERVATIONS {
                    break;
                }
                p.obs.push(Obs { view: vindex[&v], point: pi, x: q.0, y: q.1, weight: 1.0 });
            }
        }
        for s in survey {
            if let Some(pi) = pindex.get(&s.track) {
                p.priors.push(PointPrior { point: *pi, xyz: Vector3::new(s.xyz[0], s.xyz[1], s.xyz[2]), sigma: s.sigma.max(1e-6) });
            }
        }
        for d in distances {
            if let (Some(a), Some(b)) = (pindex.get(&d.a), pindex.get(&d.b)) {
                p.distances.push(Distance { a: *a, b: *b, length: d.length, sigma: 1e-3 * d.length.abs().max(1e-3) });
            }
        }
        ba::bundle_adjust(&mut p, &ba::Options { iterations, huber: o.max_error.max(0.5) });
        self.cams = p.cameras;
        self.mounts = p.mounts;
        for (v, i) in &vindex {
            self.poses[*v] = Some(p.views[*i].pose);
        }
        for (t, i) in &pindex {
            self.points.insert(*t, p.points[*i]);
        }
    }

    /// Drops observations far from their reprojection, and points left with fewer than two.
    fn reject(&mut self, factor: f64) {
        let mut bad = Vec::new();
        for (t, obs) in &self.tracks {
            if !self.points.contains_key(t) {
                continue;
            }
            for (v, p) in obs {
                if self.poses.get(*v).is_some_and(Option::is_some) && self.reproj_error(*t, *v, *p) > self.options.max_error * factor {
                    bad.push((*t, *v as u32));
                }
            }
        }
        self.rejected.extend(bad);
        let mut drop = Vec::new();
        for t in self.points.keys() {
            let n = self
                .tracks
                .get(t)
                .map_or(0, |o| o.keys().filter(|v| self.poses.get(**v).is_some_and(Option::is_some) && !self.rejected.contains(&(*t, **v as u32))).count());
            if n < 2 {
                drop.push(*t);
            }
        }
        for t in drop {
            self.points.remove(&t);
        }
    }

    /// Resects view `v` against the solved points; `guess` seeds it.
    fn resect(&mut self, v: usize, guess: Option<Pose>) -> bool {
        let mut world = Vec::new();
        let mut image = Vec::new();
        let mut ids = Vec::new();
        for (t, obs) in &self.tracks {
            if let (Some(x), Some(p)) = (self.points.get(t), obs.get(&v))
                && !self.rejected.contains(&(*t, v as u32))
            {
                world.push(*x);
                image.push(self.norm(v, *p));
                ids.push(*t);
            }
        }
        if world.len() < 6 {
            return false;
        }
        let Some((pose, inl)) = pnp_ransac(&world, &image, self.thr(v), 200, self.options.seed ^ v as u64, guess) else { return false };
        let count = inl.iter().filter(|b| **b).count();
        if count < 6 || count * 2 < world.len() {
            return false;
        }
        for (t, ok) in ids.iter().zip(&inl) {
            if !ok {
                self.rejected.insert((*t, v as u32));
            }
        }
        self.poses[v] = Some(pose);
        true
    }

    /// The registered view nearest to `v` in index order (for video, the neighbouring frame).
    fn nearest_pose(&self, v: usize) -> Option<Pose> {
        let cam = self.view_camera.get(v).copied().unwrap_or(0);
        (1..self.poses.len()).find_map(|d| {
            let a = v.checked_sub(d).filter(|a| self.view_camera.get(*a).copied().unwrap_or(0) == cam).and_then(|a| self.poses[a]);
            let b = Some(v + d).filter(|b| *b < self.poses.len() && self.view_camera.get(*b).copied().unwrap_or(0) == cam).and_then(|b| self.poses[b]);
            a.or(b)
        })
    }

    /// Per-view rolling-shutter motion from the neighbouring solved frames of the same camera.
    fn update_motion(&mut self) {
        for v in 0..self.poses.len() {
            let cam = self.view_camera.get(v).copied().unwrap_or(0);
            if self.cams.get(cam).is_none_or(|k| k.rolling_shutter == 0.0) {
                continue;
            }
            let same = |a: usize| self.view_camera.get(a).copied().unwrap_or(0) == cam;
            let prev = v.checked_sub(1).filter(|a| same(*a)).and_then(|a| self.poses[a]);
            let next = Some(v + 1).filter(|b| *b < self.poses.len() && same(*b)).and_then(|b| self.poses[b]);
            let Some(cur) = self.poses[v] else { continue };
            let (a, b, span) = match (prev, next) {
                (Some(a), Some(b)) => (a, b, 2.0),
                (Some(a), None) => (a, cur, 1.0),
                (None, Some(b)) => (cur, b, 1.0),
                (None, None) => continue,
            };
            let vel = (b.center() - a.center()) / span;
            let w = crate::camera::axis_angle(&(b.r * a.r.transpose())) / span;
            if let Some(m) = self.motion.get_mut(v) {
                *m = Motion { w, v: vel };
            }
        }
    }

    /// Applies a similarity (`X → s R X + t`) to the points and poses.
    fn transform(&mut self, s: f64, r: &nalgebra::Matrix3<f64>, t: &Vector3<f64>) {
        for x in self.points.values_mut() {
            *x = r * *x * s + t;
        }
        for p in self.poses.iter_mut().flatten() {
            let c = r * p.center() * s + t;
            let rc = p.r * r.transpose();
            *p = Pose { r: rc, t: -(rc * c) };
        }
        for m in &mut self.motion {
            m.v = r * m.v * s;
            m.w = r * m.w;
        }
    }

    fn finish(self, keyframes: Vec<usize>) -> Solution {
        let mut track_sum: BTreeMap<u32, (f64, usize)> = BTreeMap::new();
        let mut view_sum = vec![(0.0, 0usize); self.poses.len()];
        let (mut sq, mut n) = (0.0, 0usize);
        for (t, obs) in &self.tracks {
            if !self.points.contains_key(t) {
                continue;
            }
            for (v, p) in obs {
                if self.rejected.contains(&(*t, *v as u32)) || self.poses.get(*v).is_none_or(Option::is_none) {
                    continue;
                }
                let e = self.reproj_error(*t, *v, *p);
                if !e.is_finite() {
                    continue;
                }
                let ts = track_sum.entry(*t).or_insert((0.0, 0));
                ts.0 += e;
                ts.1 += 1;
                if let Some(vs) = view_sum.get_mut(*v) {
                    vs.0 += e;
                    vs.1 += 1;
                }
                sq += e * e;
                n += 1;
            }
        }
        Solution {
            cameras: self.cams,
            view_camera: self.view_camera,
            poses: self.poses,
            motion: self.motion,
            points: self.points,
            track_error: track_sum.into_iter().map(|(t, (s, c))| (t, s / c.max(1) as f64)).collect(),
            view_error: view_sum.into_iter().map(|(s, c)| if c == 0 { 0.0 } else { s / c as f64 }).collect(),
            rms: if n == 0 { 0.0 } else { (sq / n as f64).sqrt() },
            keyframes,
            rejected: self.rejected,
            mounts: if self.ties.is_empty() { Vec::new() } else { self.mounts.iter().map(|m| Some(m.offset)).collect() },
        }
    }
}

static FALLBACK: Intrinsics = Intrinsics {
    width: 1920.0,
    height: 1080.0,
    focal: 2304.0,
    aspect: 1.0,
    cx: 959.5,
    cy: 539.5,
    lens: weavecraft_core::lens::Lens { model: weavecraft_core::lens::Model::BrownConrady, k1: 0.0, k2: 0.0, k3: 0.0, p1: 0.0, p2: 0.0 },
    rolling_shutter: 0.0,
};

/// Builds the working state from an input, checking its bounds.
fn state(input: &Input) -> Result<State, SolveError> {
    if input.cameras.is_empty() {
        return Err(SolveError::TooFewViews);
    }
    if input.obs.len() > MAX_OBSERVATIONS {
        return Err(SolveError::TooLarge);
    }
    let mut tracks: BTreeMap<u32, BTreeMap<usize, (f64, f64)>> = BTreeMap::new();
    let mut views = 0usize;
    for o in &input.obs {
        if !o.x.is_finite() || !o.y.is_finite() || o.view as usize >= MAX_VIEWS {
            continue;
        }
        views = views.max(o.view as usize + 1);
        tracks.entry(o.track).or_default().insert(o.view as usize, (o.x, o.y));
        if tracks.len() > MAX_TRACKS {
            return Err(SolveError::TooLarge);
        }
    }
    tracks.retain(|_, o| o.len() >= 2);
    if views < 2 {
        return Err(SolveError::TooFewViews);
    }
    if tracks.len() < 8 {
        return Err(SolveError::TooFewTracks);
    }
    let cams: Vec<Intrinsics> = input.cameras.iter().map(|c| c.sanitized()).collect();
    let view_camera: Vec<usize> = (0..views).map(|v| input.view_camera.get(v).copied().unwrap_or(0).min(cams.len() - 1)).collect();
    let mut options = input.options;
    options.max_error = if options.max_error.is_finite() { options.max_error.clamp(0.1, 100.0) } else { 3.0 };
    options.keyframes = options.keyframes.clamp(2, MAX_KEYFRAMES);
    Ok(State {
        cams,
        view_camera,
        poses: vec![None; views],
        motion: vec![Motion::default(); views],
        points: BTreeMap::new(),
        tracks,
        rejected: BTreeSet::new(),
        options,
        ties: Vec::new(),
        mounts: Vec::new(),
    })
}

/// Keyframes: per camera, every view when few, else an even spread including the ends.
fn pick_keyframes(st: &State) -> Vec<usize> {
    let views = st.poses.len();
    let mut per_cam: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut seen = vec![0usize; views];
    for obs in st.tracks.values() {
        for v in obs.keys() {
            if let Some(s) = seen.get_mut(*v) {
                *s += 1;
            }
        }
    }
    for (v, n) in seen.iter().enumerate() {
        if *n >= 6 {
            per_cam.entry(st.view_camera.get(v).copied().unwrap_or(0)).or_default().push(v);
        }
    }
    let total: usize = per_cam.values().map(Vec::len).sum();
    let budget = st.options.keyframes;
    let mut out = Vec::new();
    for list in per_cam.values() {
        let share = if total <= budget { list.len() } else { (budget * list.len() / total.max(1)).max(2).min(list.len()) };
        if share >= list.len() {
            out.extend(list.iter().copied());
            continue;
        }
        for i in 0..share {
            let idx = if share <= 1 { 0 } else { i * (list.len() - 1) / (share - 1) };
            out.push(list[idx]);
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Shared tracks of two views as normalised point pairs.
fn shared(st: &State, a: usize, b: usize) -> (Vec<u32>, Vec<Vector2<f64>>, Vec<Vector2<f64>>) {
    let (mut ids, mut pa, mut pb) = (Vec::new(), Vec::new(), Vec::new());
    for (t, obs) in &st.tracks {
        if let (Some(x), Some(y)) = (obs.get(&a), obs.get(&b)) {
            ids.push(*t);
            pa.push(st.norm(a, *x));
            pb.push(st.norm(b, *y));
        }
    }
    (ids, pa, pb)
}

/// Tracks triangulated by a starting pair.
type Seeds = Vec<(u32, Vector3<f64>)>;

/// Tries to start from views `a` and `b`; returns the score and the start.
fn try_pair(st: &State, a: usize, b: usize) -> Option<(f64, Pose, Seeds)> {
    let (ids, pa, pb) = shared(st, a, b);
    if ids.len() < 12 {
        return None;
    }
    let thr = st.thr(a).max(st.thr(b));
    let (e, inl) = essential_ransac(&pa, &pb, thr, 300, st.options.seed ^ ((a as u64) << 20) ^ b as u64)?;
    let n_in = inl.iter().filter(|x| **x).count();
    if n_in < 12 || n_in * 10 < ids.len() * 6 {
        return None;
    }
    // a pair the homography explains as well carries no depth (pure rotation or a flat scene)
    let src: Vec<(f64, f64)> = pa.iter().map(|p| (p.x, p.y)).collect();
    let dst: Vec<(f64, f64)> = pb.iter().map(|p| (p.x, p.y)).collect();
    let h_in = homography_ransac(&src, &dst, thr, 200, st.options.seed).map_or(0, |(_, i)| i.iter().filter(|x| **x).count());
    let (pose, _) = decompose_essential(&e, &pa, &pb, &inl)?;
    let id = Pose::identity();
    let mut pts = Vec::new();
    let mut angles = Vec::new();
    for k in 0..ids.len() {
        if !inl[k] {
            continue;
        }
        let Some(x) = triangulate(&[(id, pa[k]), (pose, pb[k])]) else { continue };
        if id.apply(&x).z <= 0.0 || pose.apply(&x).z <= 0.0 {
            continue;
        }
        let ang = parallax(&x, &[id.center(), pose.center()]);
        angles.push(ang);
        if ang > 0.25f64.to_radians() {
            pts.push((ids[k], x));
        }
    }
    if pts.len() < 10 || angles.is_empty() {
        return None;
    }
    angles.sort_by(f64::total_cmp);
    let median = angles[angles.len() / 2];
    if median < 0.5f64.to_radians() {
        return None;
    }
    let h_ratio = h_in as f64 / ids.len().max(1) as f64;
    let score = pts.len() as f64 * median.min(8f64.to_radians()) * (1.2 - h_ratio.min(1.0));
    Some((score, pose, pts))
}

/// What a solve is doing, for progress reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Picking the two views to start from.
    Start,
    /// Adding keyframes one by one (`done` of `total` keyframes registered).
    Grow,
    /// The final adjustment of the keyframes.
    Refine,
    /// Solving every other view (`done` of `total` views).
    Resect,
}

/// Solves the cameras and points of a shot.
pub fn solve(input: &Input) -> Result<Solution, SolveError> {
    solve_with(input, &mut |_, _, _| true)
}

/// [`solve`] with a progress report: `progress(stage, done, total)` is called as the solve
/// moves on; returning `false` stops it with [`SolveError::Cancelled`].
pub fn solve_with(input: &Input, progress: &mut dyn FnMut(Stage, usize, usize) -> bool) -> Result<Solution, SolveError> {
    let mut st = state(input)?;
    let keys = pick_keyframes(&st);
    if keys.len() < 2 {
        return Err(SolveError::TooFewViews);
    }
    if !progress(Stage::Start, 0, keys.len()) {
        return Err(SolveError::Cancelled);
    }
    // 2. the starting pair: for long lists only nearby keyframes are compared
    let mut best: Option<(f64, usize, usize, Pose, Seeds)> = None;
    let reach = if keys.len() <= 24 { keys.len() } else { 12 };
    for (i, &a) in keys.iter().enumerate() {
        for &b in keys.iter().skip(i + 1).take(reach) {
            if let Some((s, pose, pts)) = try_pair(&st, a, b)
                && best.as_ref().is_none_or(|bb| s > bb.0)
            {
                best = Some((s, a, b, pose, pts));
            }
        }
    }
    let (_, a, b, pose_b, pts) = best.ok_or(SolveError::NoStartingPair)?;
    st.poses[a] = Some(Pose::identity());
    st.poses[b] = Some(pose_b);
    st.points.extend(pts);
    st.adjust(&[a, b], false, 30, &[], &[], true);
    st.reject(2.0);
    // 3. grow
    let mut registered: Vec<usize> = vec![a, b];
    let mut failed: BTreeSet<usize> = BTreeSet::new();
    let mut since_adjust = 0usize;
    loop {
        let mut cand: Option<(usize, usize)> = None;
        for &k in &keys {
            if registered.contains(&k) || failed.contains(&k) {
                continue;
            }
            let c = st.tracks.iter().filter(|(t, o)| o.contains_key(&k) && st.points.contains_key(*t)).count();
            if c >= 6 && cand.is_none_or(|x| c > x.1) {
                cand = Some((k, c));
            }
        }
        let Some((k, _)) = cand else { break };
        let guess = st.nearest_pose(k);
        if !st.resect(k, guess) {
            failed.insert(k);
            continue;
        }
        registered.push(k);
        if !progress(Stage::Grow, registered.len(), keys.len()) {
            return Err(SolveError::Cancelled);
        }
        // a newly registered view may let a failed one in
        failed.clear();
        st.triangulate_new(1.0f64.to_radians());
        since_adjust += 1;
        if since_adjust >= (registered.len() / 5).max(1) {
            registered.sort_unstable();
            // intrinsics stay put until enough views constrain them
            st.adjust(&registered, registered.len() >= 4, 15, &[], &[], true);
            st.reject(1.5);
            since_adjust = 0;
        }
    }
    registered.sort_unstable();
    if !progress(Stage::Refine, registered.len(), keys.len()) {
        return Err(SolveError::Cancelled);
    }
    // 4. final keyframe adjustment with the free intrinsics, and rolling shutter
    st.adjust(&registered, true, 60, &[], &[], true);
    st.reject(1.0);
    if st.cams.iter().any(|c| c.rolling_shutter != 0.0) {
        for _ in 0..2 {
            st.update_motion();
            st.adjust(&registered, true, 30, &[], &[], true);
        }
    }
    // 5. every other view, then the remaining tracks
    if !progress(Stage::Resect, registered.len(), st.poses.len()) {
        return Err(SolveError::Cancelled);
    }
    resect_all(&mut st);
    if !progress(Stage::Resect, st.poses.len(), st.poses.len()) {
        return Err(SolveError::Cancelled);
    }
    st.triangulate_new(0.5f64.to_radians());
    // 7 (before the survey, which then moves the rig with everything else). rigs
    apply_rig(&mut st, &input.rig, &registered);
    // 6. survey and measured distances
    apply_survey(&mut st, &registered, &input.survey, &input.distances);
    st.reject(1.0);
    Ok(st.finish(registered))
}

/// Resects every unsolved view, walking out from solved neighbours, then polishes each pose
/// against the points.
fn resect_all(st: &mut State) {
    for _ in 0..3 {
        let mut progress = false;
        for v in 0..st.poses.len() {
            if st.poses[v].is_some() {
                continue;
            }
            let guess = st.nearest_pose(v);
            if guess.is_some() && st.resect(v, guess) {
                progress = true;
            }
        }
        if !progress {
            break;
        }
    }
    for v in 0..st.poses.len() {
        let Some(pose) = st.poses[v] else { continue };
        let mut world = Vec::new();
        let mut image = Vec::new();
        for (t, obs) in &st.tracks {
            if let (Some(x), Some(p)) = (st.points.get(t), obs.get(&v))
                && !st.rejected.contains(&(*t, v as u32))
            {
                world.push(*x);
                image.push(st.norm(v, *p));
            }
        }
        if world.len() >= 4 {
            let thr = st.thr(v);
            st.poses[v] = Some(refine_pose(pose, &world, &image, 10, thr));
        }
    }
}

/// The rotation nearest to `m` (Frobenius), for averaging rotations.
fn nearest_rotation(m: &nalgebra::Matrix3<f64>) -> Option<nalgebra::Matrix3<f64>> {
    let svd = m.svd(true, true);
    let (u, vt) = (svd.u?, svd.v_t?);
    let mut r = u * vt;
    if r.determinant() < 0.0 {
        let mut u2 = u;
        u2.column_mut(2).neg_mut();
        r = u2 * vt;
    }
    r.iter().all(|v| v.is_finite()).then_some(r)
}

/// Holds rigged views together: estimates each unmeasured mount from the views solved on their
/// own, scales the solve to a measured baseline, places views the solve missed from their
/// partner, and adjusts the keyframes and their tied views with the rig held rigid.
fn apply_rig(st: &mut State, rig: &Rig, keys: &[usize]) {
    let n = st.poses.len();
    // a mount no link names is unused; one only links name is solved
    let mounts = rig.links.iter().map(|l| l.mount.saturating_add(1)).max().unwrap_or(0).max(rig.mounts.len()).min(64);
    let mut links: Vec<(usize, usize, usize)> = Vec::new();
    let mut tied = BTreeSet::new();
    for l in rig.links.iter().take(MAX_VIEWS) {
        let (v, lead) = (l.view as usize, l.lead as usize);
        if v < n && lead < n && v != lead && l.mount < mounts && tied.insert(v) {
            links.push((v, lead, l.mount));
        }
    }
    // a lead that is itself tied would chain; drop such links
    links.retain(|(_, lead, _)| !tied.contains(lead));
    if links.is_empty() {
        return;
    }
    // 1. each mount: measured, or the mean of the offsets the views solved on their own show
    let mut offsets: Vec<Option<Pose>> = vec![None; mounts];
    let mut scale_votes = Vec::new();
    for (m, slot) in offsets.iter_mut().enumerate() {
        let samples: Vec<Pose> = links
            .iter()
            .filter(|(_, _, lm)| *lm == m)
            .filter_map(|(v, lead, _)| Some(st.poses[*v]?.compose(&st.poses[*lead]?.inverse())))
            .filter(Pose::is_finite)
            .collect();
        let estimate = (!samples.is_empty())
            .then(|| {
                let rsum = samples.iter().fold(nalgebra::Matrix3::zeros(), |a, s| a + s.r);
                let t = samples.iter().fold(Vector3::zeros(), |a, s| a + s.t) / samples.len() as f64;
                nearest_rotation(&rsum).map(|r| Pose { r, t })
            })
            .flatten();
        let known = rig.mounts.get(m).copied().flatten().filter(Pose::is_finite);
        if let (Some(k), Some(e)) = (known, estimate)
            && k.t.norm() > 1e-12
            && e.t.norm() > 1e-12
        {
            scale_votes.push(k.t.norm() / e.t.norm());
        }
        *slot = known.or(estimate);
    }
    // 2. a measured baseline sets the scale
    if !scale_votes.is_empty() {
        scale_votes.sort_by(f64::total_cmp);
        let s = scale_votes[scale_votes.len() / 2];
        if s.is_finite() && s > 1e-9 && s < 1e9 {
            st.transform(s, &nalgebra::Matrix3::identity(), &Vector3::zeros());
        }
    }
    let known_mount = |m: usize| rig.mounts.get(m).copied().flatten().is_some_and(|p| p.is_finite());
    st.mounts = offsets.iter().enumerate().map(|(m, o)| ba::Mount { offset: o.unwrap_or_default(), fixed: known_mount(m) }).collect();
    st.ties = links.iter().copied().filter(|(_, _, m)| offsets[*m].is_some()).collect();
    if st.ties.is_empty() {
        return;
    }
    // 3. a view the solve missed takes its pose from its partner
    let place = |st: &mut State| {
        for &(v, lead, m) in &st.ties.clone() {
            let off = st.mounts[m].offset;
            match (st.poses[v], st.poses[lead]) {
                (_, Some(l)) => st.poses[v] = Some(off.compose(&l)),
                (Some(t), None) => st.poses[lead] = Some(off.inverse().compose(&t)),
                (None, None) => {}
            }
        }
    };
    place(st);
    // 4. the keyframes and their tied views, held rigid
    let key_set: BTreeSet<usize> = keys.iter().copied().collect();
    let mut views: Vec<usize> = keys.to_vec();
    for &(v, lead, _) in &st.ties {
        if key_set.contains(&lead) {
            views.push(v);
        }
    }
    views.sort_unstable();
    views.dedup();
    st.triangulate_new(0.5f64.to_radians());
    st.adjust(&views, true, 40, &[], &[], true);
    st.reject(1.0);
    // the other frames follow the adjusted mounts
    place(st);
    st.triangulate_new(0.5f64.to_radians());
}

/// Aligns and scales the solve to surveyed points and measured distances.
fn apply_survey(st: &mut State, keys: &[usize], survey: &[Survey], distances: &[Measure]) {
    let pairs: Vec<(Vector3<f64>, Vector3<f64>)> = survey
        .iter()
        .filter(|s| s.xyz.iter().all(|v| v.is_finite()))
        .filter_map(|s| st.points.get(&s.track).map(|x| (*x, Vector3::new(s.xyz[0], s.xyz[1], s.xyz[2]))))
        .collect();
    let distances: Vec<Measure> = distances.iter().copied().filter(|d| d.length.is_finite() && d.length > 0.0).collect();
    if pairs.len() >= 3 {
        let (src, dst): (Vec<_>, Vec<_>) = pairs.into_iter().unzip();
        if let Some((s, r, t)) = umeyama(&src, &dst) {
            st.transform(s, &r, &t);
        }
    } else if !distances.is_empty() {
        let ratios: Vec<f64> = distances
            .iter()
            .filter_map(|d| {
                let (a, b) = (st.points.get(&d.a)?, st.points.get(&d.b)?);
                let cur = (a - b).norm();
                (cur > 1e-12).then(|| d.length / cur)
            })
            .collect();
        if !ratios.is_empty() {
            let s = ratios.iter().sum::<f64>() / ratios.len() as f64;
            st.transform(s, &nalgebra::Matrix3::identity(), &Vector3::zeros());
        }
    } else {
        return;
    }
    let survey: Vec<Survey> = survey.iter().copied().filter(|s| s.xyz.iter().all(|v| v.is_finite()) && s.sigma.is_finite()).collect();
    // the survey anchors the solve, so no view is held still
    let anchor = survey.len() < 3;
    st.adjust(keys, true, 40, &survey, &distances, anchor);
    let rest: Vec<usize> = (0..st.poses.len()).filter(|v| !keys.contains(v)).collect();
    for v in rest {
        if st.poses[v].is_some() {
            let g = st.poses[v];
            let _ = st.resect(v, g);
        }
    }
}

/// Refines an existing solve: drops observations above `max_error` pixels, re-fits frames whose
/// mean error is above `max_view_error`, and adjusts again, without a new start.
pub fn refine(input: &Input, sol: &Solution, max_error: f64, max_view_error: f64) -> Result<Solution, SolveError> {
    let mut st = state(input)?;
    st.cams = sol.cameras.iter().map(|c| c.sanitized()).collect();
    if st.cams.is_empty() {
        return Err(SolveError::TooFewViews);
    }
    for (v, p) in sol.poses.iter().enumerate() {
        if let Some(slot) = st.poses.get_mut(v) {
            *slot = *p;
        }
    }
    for (v, m) in sol.motion.iter().enumerate() {
        if let Some(slot) = st.motion.get_mut(v) {
            *slot = *m;
        }
    }
    st.points = sol.points.clone();
    st.rejected = sol.rejected.clone();
    if max_error.is_finite() && max_error > 0.0 {
        st.options.max_error = max_error.clamp(0.1, 100.0);
    }
    st.reject(1.0);
    // bad frames are solved again from their neighbours
    if max_view_error.is_finite() && max_view_error > 0.0 {
        for (v, e) in sol.view_error.iter().enumerate() {
            if *e > max_view_error && st.poses.get(v).is_some_and(Option::is_some) {
                st.poses[v] = None;
            }
        }
    }
    let mut keys: Vec<usize> = sol.keyframes.iter().copied().filter(|k| st.poses.get(*k).is_some_and(Option::is_some)).collect();
    if keys.len() < 2 {
        keys = (0..st.poses.len()).filter(|v| st.poses[*v].is_some()).take(st.options.keyframes).collect();
    }
    st.adjust(&keys, true, 40, &input.survey, &input.distances, input.survey.len() < 3);
    st.reject(1.0);
    resect_all(&mut st);
    st.triangulate_new(0.5f64.to_radians());
    apply_rig(&mut st, &input.rig, &keys);
    Ok(st.finish(keys))
}

/// A rigid object moving through a solved shot.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ObjectSolution {
    /// Object-to-world transform per view (as a pose: `apply` maps object points to world).
    pub poses: Vec<Option<Pose>>,
    /// The object's points in its own space.
    pub points: BTreeMap<u32, Vector3<f64>>,
    pub rms: f64,
}

/// Solves an object's motion from tracks on it (`object.obs`), given the camera solve. The
/// object's scale is unknown from images alone; `scale` sets its units (1 keeps the solver's).
pub fn solve_object(camera: &Solution, object: &Input, scale: f64) -> Result<ObjectSolution, SolveError> {
    // in the object's frame the object is still and the camera moves: a normal solve with the
    // camera's intrinsics held
    let mut input = object.clone();
    input.cameras = camera.cameras.clone();
    input.view_camera = camera.view_camera.clone();
    input.options.refine_focal = false;
    input.options.refine_principal = false;
    input.options.refine_aspect = false;
    input.options.refine_distortion = false;
    input.survey.clear();
    let rel = solve(&input)?;
    let s = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    let mut poses = Vec::with_capacity(rel.poses.len());
    for (v, p) in rel.poses.iter().enumerate() {
        // object → camera is (s⁻¹-scaled) p; camera → world is the camera pose inverted
        let pose = match (p, camera.poses.get(v).copied().flatten()) {
            (Some(o2c), Some(w2c)) => {
                let o2c = Pose { r: o2c.r, t: o2c.t * s };
                Some(w2c.inverse().compose(&o2c))
            }
            _ => None,
        };
        poses.push(pose);
    }
    Ok(ObjectSolution { poses, points: rel.points.into_iter().map(|(t, x)| (t, x * s)).collect(), rms: rel.rms })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::geom::Rng;

    /// A synthetic handheld shot: `frames` views on a dolly arc around a cloud of `points`,
    /// observed with `noise` pixels of jitter, plus a few wild outliers.
    pub fn shot(k: Intrinsics, frames: usize, points: usize, noise: f64, seed: u64) -> (Input, Vec<Pose>, Vec<Vector3<f64>>) {
        let mut rng = Rng::new(seed);
        let mut f = move || (rng.next_u64() % 1_000_000) as f64 / 1_000_000.0;
        let pts: Vec<Vector3<f64>> = (0..points).map(|_| Vector3::new(f() * 6.0 - 3.0, f() * 3.0 - 1.5, f() * 6.0 - 3.0)).collect();
        let poses: Vec<Pose> = (0..frames)
            .map(|i| {
                let a = -0.35 + 0.7 * i as f64 / (frames.max(2) - 1) as f64;
                let eye = Vector3::new(10.0 * a.sin(), -1.0 + 0.3 * (a * 3.0).sin(), -10.0 * a.cos());
                Pose::look_at(eye, Vector3::new(0.0, 0.2 * a, 0.0), Vector3::new(0.0, -1.0, 0.0))
            })
            .collect();
        let mut obs = Vec::new();
        for (v, pose) in poses.iter().enumerate() {
            for (t, x) in pts.iter().enumerate() {
                if let Some((u, w)) = k.project(&pose.apply(x))
                    && (0.0..k.width).contains(&u)
                    && (0.0..k.height).contains(&w)
                {
                    let wild = (t * 7 + v * 13) % 211 == 0;
                    let (du, dw) = if wild { (40.0, -35.0) } else { ((f() - 0.5) * noise, (f() - 0.5) * noise) };
                    obs.push(Observation { track: t as u32, view: v as u32, x: u + du, y: w + dw });
                }
            }
        }
        (Input { cameras: vec![k], view_camera: Vec::new(), obs, options: SolveOptions::default(), ..Input::default() }, poses, pts)
    }

    /// The similarity aligning solved camera centres to the truth.
    fn align(sol: &Solution, truth: &[Pose]) -> (f64, nalgebra::Matrix3<f64>, Vector3<f64>) {
        let (a, b): (Vec<_>, Vec<_>) = sol.poses.iter().zip(truth).filter_map(|(p, t)| p.map(|p| (p.center(), t.center()))).unzip();
        umeyama(&a, &b).unwrap()
    }

    #[test]
    fn a_handheld_shot_solves() {
        let truth_k = Intrinsics::pinhole(1920.0, 1080.0, 1600.0);
        let (mut input, truth, _) = shot(truth_k, 48, 300, 0.5, 4);
        // start from a wrong focal length; the solve finds it
        input.cameras[0].focal = 1800.0;
        input.options.keyframes = 16;
        let sol = solve(&input).unwrap();
        assert_eq!(sol.solved_views(), 48);
        assert!(sol.rms < 0.6, "rms {}", sol.rms);
        assert!((sol.cameras[0].focal - 1600.0).abs() < 25.0, "focal {}", sol.cameras[0].focal);
        let (s, r, t) = align(&sol, &truth);
        for (p, tr) in sol.poses.iter().zip(&truth) {
            let c = r * p.unwrap().center() * s + t;
            assert!((c - tr.center()).norm() < 0.05, "{c:?} vs {:?}", tr.center());
        }
        assert!(!sol.rejected.is_empty(), "the wild observations are dropped");
    }

    #[test]
    fn a_survey_puts_the_solve_in_world_units() {
        let k = Intrinsics::pinhole(1280.0, 720.0, 1100.0);
        let (mut input, truth, pts) = shot(k, 20, 200, 0.3, 5);
        input.options.refine_focal = false;
        input.survey = (0..4).map(|t| Survey { track: t, xyz: [pts[t as usize].x, pts[t as usize].y, pts[t as usize].z], sigma: 0.002 }).collect();
        let sol = solve(&input).unwrap();
        for (p, tr) in sol.poses.iter().zip(&truth) {
            assert!((p.unwrap().center() - tr.center()).norm() < 0.05);
        }
        assert!((sol.points[&10] - pts[10]).norm() < 0.05);
    }

    #[test]
    fn a_distance_sets_the_scale() {
        let k = Intrinsics::pinhole(1280.0, 720.0, 1100.0);
        let (mut input, _, pts) = shot(k, 20, 200, 0.2, 6);
        input.options.refine_focal = false;
        input.distances = vec![Measure { a: 5, b: 9, length: (pts[5] - pts[9]).norm() }];
        let sol = solve(&input).unwrap();
        let d = (sol.points[&20] - sol.points[&30]).norm();
        assert!((d - (pts[20] - pts[30]).norm()).abs() < 0.03, "{d}");
    }

    #[test]
    fn a_witness_camera_joins_the_main_camera() {
        let main = Intrinsics::pinhole(1920.0, 1080.0, 1600.0);
        let witness = Intrinsics::pinhole(1000.0, 1000.0, 700.0);
        let (mut input, _, pts) = shot(main, 24, 250, 0.3, 7);
        input.options.refine_focal = false;
        input.cameras.push(witness);
        // two witness stills from the side
        let wposes = [
            Pose::look_at(Vector3::new(9.0, -2.0, 4.0), Vector3::zeros(), Vector3::new(0.0, -1.0, 0.0)),
            Pose::look_at(Vector3::new(8.0, -3.0, 6.0), Vector3::zeros(), Vector3::new(0.0, -1.0, 0.0)),
        ];
        input.view_camera = vec![0; 24];
        for (i, wp) in wposes.iter().enumerate() {
            input.view_camera.push(1);
            for (t, x) in pts.iter().enumerate() {
                if let Some((u, v)) = witness.project(&wp.apply(x))
                    && (0.0..1000.0).contains(&u)
                    && (0.0..1000.0).contains(&v)
                {
                    input.obs.push(Observation { track: t as u32, view: 24 + i as u32, x: u, y: v });
                }
            }
        }
        let sol = solve(&input).unwrap();
        assert_eq!(sol.solved_views(), 26);
        assert!(sol.view_error[24] < 1.0 && sol.view_error[25] < 1.0, "{:?}", &sol.view_error[24..]);
    }

    /// A shot with a second camera bolted `baseline` to the right of the main one: views
    /// `frames..2*frames` are the second camera's, at the same instants. Frames in `starved` give
    /// the second camera only four tracks, too few to solve on its own.
    fn stereo_shot(frames: usize, baseline: f64, starved: std::ops::Range<usize>) -> (Input, Vec<Pose>, Vec<Vector3<f64>>) {
        let k = Intrinsics::pinhole(1280.0, 720.0, 1000.0);
        let (mut input, truth, pts) = shot(k, frames, 220, 0.2, 11);
        input.options.refine_focal = false;
        let offset = Pose { r: nalgebra::Matrix3::identity(), t: Vector3::new(-baseline, 0.0, 0.0) };
        input.view_camera = vec![0; 2 * frames];
        for (f, pose) in truth.iter().enumerate() {
            let right = offset.compose(pose);
            let mut seen = 0;
            for (t, x) in pts.iter().enumerate() {
                if starved.contains(&f) && seen >= 4 {
                    break;
                }
                if let Some((u, v)) = k.project(&right.apply(x))
                    && (0.0..k.width).contains(&u)
                    && (0.0..k.height).contains(&v)
                {
                    input.obs.push(Observation { track: t as u32, view: (frames + f) as u32, x: u, y: v });
                    seen += 1;
                }
            }
            input.rig.links.push(RigLink { view: (frames + f) as u32, lead: f as u32, mount: 0 });
        }
        (input, truth, pts)
    }

    #[test]
    fn a_measured_stereo_baseline_scales_the_solve() {
        let (mut input, _, pts) = stereo_shot(20, 0.4, 0..0);
        input.rig.mounts = vec![Some(Pose { r: nalgebra::Matrix3::identity(), t: Vector3::new(-0.4, 0.0, 0.0) })];
        let sol = solve(&input).unwrap();
        assert_eq!(sol.solved_views(), 40);
        // no survey: the baseline alone puts the solve in world units
        let d = (sol.points[&20] - sol.points[&30]).norm();
        let truth = (pts[20] - pts[30]).norm();
        assert!((d - truth).abs() < truth * 0.03, "{d} vs {truth}");
        for f in 0..20 {
            let gap = (sol.poses[f].unwrap().center() - sol.poses[20 + f].unwrap().center()).norm();
            assert!((gap - 0.4).abs() < 1e-6, "{gap}");
        }
    }

    #[test]
    fn a_piggyback_camera_is_placed_through_its_mount_where_it_sees_too_little() {
        let (input, _, _) = stereo_shot(20, 0.4, 8..12);
        let sol = solve(&input).unwrap();
        // the starved frames cannot be solved alone; the solved mount places them
        assert_eq!(sol.solved_views(), 40);
        let m = sol.mounts.first().copied().flatten().unwrap();
        // the mount is found up to the solve's scale: a sideways shift, no turn
        assert!(m.axis_angle().norm() < 0.01 && m.t.x < 0.0 && m.t.y.abs() < m.t.x.abs() * 0.05, "{m:?}");
        for f in 8..12 {
            let gap = sol.poses[f].unwrap().center() - sol.poses[20 + f].unwrap().center();
            assert!((gap.norm() - m.t.norm()).abs() < 1e-6);
        }
    }

    #[test]
    fn a_moving_object_is_solved_in_world_space() {
        let k = Intrinsics::pinhole(1280.0, 720.0, 1100.0);
        let (mut input, truth, _) = shot(k, 20, 220, 0.2, 8);
        input.options.refine_focal = false;
        let cam = solve(&input).unwrap();
        let (s, r, t) = align(&cam, &truth);
        // a box of points moving right 0.05 a frame, in the true world
        let obj: Vec<Vector3<f64>> =
            (0..60).map(|i| Vector3::new((i % 4) as f64 * 0.3, ((i / 4) % 4) as f64 * 0.3, (i / 16) as f64 * 0.3) - Vector3::new(0.45, 0.45, 0.45)).collect();
        let mut obs = Vec::new();
        for (v, pose) in truth.iter().enumerate() {
            let shift = Vector3::new(0.05 * v as f64, 0.0, 0.0);
            for (j, x) in obj.iter().enumerate() {
                if let Some((u, w)) = k.project(&pose.apply(&(x + shift))) {
                    obs.push(Observation { track: 10_000 + j as u32, view: v as u32, x: u, y: w });
                }
            }
        }
        let object = Input { cameras: vec![k], obs, options: SolveOptions { refine_focal: false, ..SolveOptions::default() }, ..Input::default() };
        // images alone leave the object's size open; one known dimension (0.3 between two
        // markers, in true units) fixes it
        let unit = solve_object(&cam, &object, 1.0).unwrap();
        let d = (unit.points[&10_000] - unit.points[&10_001]).norm();
        let o = solve_object(&cam, &object, 0.3 / s / d).unwrap();
        // the object's centre moves 0.05 per frame along true x
        let centre = |v: usize| -> Vector3<f64> { r * o.poses[v].unwrap().apply(&Vector3::zeros()) * s + t };
        let step = (centre(19) - centre(0)) / 19.0;
        assert!((step - Vector3::new(0.05, 0.0, 0.0)).norm() < 0.005, "{step:?}");
        assert!(o.rms < 0.5);
    }

    #[test]
    fn refinement_drops_bad_tracks_and_refits() {
        let k = Intrinsics::pinhole(1280.0, 720.0, 1100.0);
        let (mut input, _, _) = shot(k, 16, 160, 0.3, 9);
        input.options.refine_focal = false;
        let sol = solve(&input).unwrap();
        let tighter = refine(&input, &sol, 1.0, 0.0).unwrap();
        assert!(tighter.rms <= sol.rms + 1e-9);
        assert!(tighter.rejected.len() >= sol.rejected.len());
    }

    #[test]
    fn progress_is_reported_and_a_solve_can_be_stopped() {
        let k = Intrinsics::pinhole(1280.0, 720.0, 1100.0);
        let (mut input, _, _) = shot(k, 12, 150, 0.2, 12);
        input.options.refine_focal = false;
        let mut seen = Vec::new();
        let sol = solve_with(&input, &mut |stage, done, total| {
            seen.push((stage, done, total));
            true
        });
        assert!(sol.is_ok());
        assert_eq!(seen.first().map(|s| s.0), Some(Stage::Start));
        assert!(seen.iter().any(|s| s.0 == Stage::Grow) && seen.last().map(|s| s.0) == Some(Stage::Resect));
        let stopped = solve_with(&input, &mut |stage, _, _| stage != Stage::Grow);
        assert_eq!(stopped, Err(SolveError::Cancelled));
    }

    #[test]
    fn hopeless_input_errors() {
        let k = Intrinsics::pinhole(100.0, 100.0, 100.0);
        assert_eq!(solve(&Input::default()), Err(SolveError::TooFewViews));
        let few = Input { cameras: vec![k], obs: (0..4).map(|t| Observation { track: t, view: t % 2, x: 1.0, y: 1.0 }).collect(), ..Input::default() };
        assert!(solve(&few).is_err());
        // a camera that only rotates gives no starting pair
        let pts: Vec<Vector3<f64>> = (0..60).map(|i| Vector3::new((i % 10) as f64 - 5.0, (i / 10) as f64 - 3.0, 20.0)).collect();
        let mut obs = Vec::new();
        for v in 0..6 {
            let p = Pose::from_axis_angle(Vector3::new(0.0, 0.01 * v as f64, 0.0), Vector3::zeros());
            for (t, x) in pts.iter().enumerate() {
                if let Some((u, w)) = Intrinsics::pinhole(1000.0, 1000.0, 800.0).project(&p.apply(x)) {
                    obs.push(Observation { track: t as u32, view: v, x: u, y: w });
                }
            }
        }
        let r = solve(&Input { cameras: vec![Intrinsics::pinhole(1000.0, 1000.0, 800.0)], obs, ..Input::default() });
        assert_eq!(r, Err(SolveError::NoStartingPair));
        assert!(!SolveError::NoStartingPair.to_string().is_empty());
    }
}
