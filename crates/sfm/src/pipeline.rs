//! The whole run: features in every image, matches between the pairs worth matching, checked
//! and joined into tracks, then `weavecraft-vision`'s solver poses the cameras.

use std::collections::BTreeMap;

use weavecraft_vision::Intrinsics;
use weavecraft_vision::solve::{Input, Solution, SolveError, SolveOptions, solve_with};

use crate::features::{self, FeatureOptions, Features, MAX_FEATURES};
use crate::image::{GrayImage, MAX_SIDE};
use crate::matching;
use crate::tracks::{self, Check, Guess};
use crate::{MAX_IMAGES, SfmError};

/// The most images the solver adjusts together.
pub const MAX_SOLVE_KEYFRAMES: usize = 120;

/// Pose-quality presets: more features, iterations and stricter thresholds cost time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    /// Quick previews.
    Fast,
    /// A sensible default.
    Balanced,
    /// Best poses, slowest.
    Accurate,
}

/// Which image pairs are matched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchStrategy {
    /// Every pair (unordered photos).
    Exhaustive,
    /// Each frame with the next `window` frames (video).
    Sequential {
        /// How many following frames each frame is matched with.
        window: usize,
    },
}

/// Settings for [`reconstruct`] and [`crate::select_frames`].
#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    /// The images are consecutive video frames (sequential matching, frame-window selection).
    pub video: bool,
    /// For video: how many following frames each frame is matched with (1 to 100).
    pub sequential_window: usize,
    /// Features per image (16 to 20000).
    pub max_features: usize,
    /// Feature pyramid levels (1 to 8).
    pub pyramid_levels: usize,
    /// Images are shrunk to this longer side for features (64 to 8192).
    pub max_image_side: usize,
    /// Lowe's ratio (0 to 1].
    pub ratio: f32,
    /// Largest Hamming distance of a match (at most 256).
    pub max_hamming: u32,
    /// RANSAC iterations per pair.
    pub ransac_iterations: usize,
    /// Largest epipolar distance of an agreeing match, in pixels.
    pub ransac_threshold_px: f64,
    /// Fewer agreeing matches than this and a pair is not used.
    pub min_pair_inliers: usize,
    /// A known focal length in pixels (else a guess the solve refines).
    pub focal_px: Option<f64>,
    /// Let the solve fit lens distortion.
    pub refine_distortion: bool,
    pub seed: u64,
    /// For video frame selection: frames per window, of which the sharpest is kept.
    pub frame_window: usize,
    /// Photos less sharp than this fraction of the median are dropped.
    pub blur_fraction: f64,
    /// Frames this similar to the last kept one (mean absolute difference of thumbnails) are
    /// dropped as duplicates.
    pub duplicate_threshold: f64,
}

impl Default for Options {
    fn default() -> Self {
        Options::preset(Preset::Balanced, false)
    }
}

fn check(ok: bool, msg: &'static str) -> Result<(), SfmError> {
    if ok { Ok(()) } else { Err(SfmError::InvalidOptions(msg)) }
}

impl Options {
    /// The settings of a preset, for photos or (with `video`) video frames.
    pub fn preset(preset: Preset, video: bool) -> Self {
        let (max_features, pyramid_levels, max_image_side, ratio, ransac_iterations, window) = match preset {
            Preset::Fast => (1500, 3, 1024, 0.8, 300, 5),
            Preset::Balanced => (3000, 4, 1600, 0.8, 600, 8),
            Preset::Accurate => (6000, 5, 2400, 0.75, 1200, 12),
        };
        Options {
            video,
            sequential_window: window,
            max_features,
            pyramid_levels,
            max_image_side,
            ratio,
            max_hamming: 64,
            ransac_iterations,
            ransac_threshold_px: if preset == Preset::Fast { 4.0 } else { 3.0 },
            min_pair_inliers: 20,
            focal_px: None,
            refine_distortion: preset == Preset::Accurate,
            seed: 0x5F3D_2A71,
            frame_window: 3,
            blur_fraction: 0.35,
            duplicate_threshold: 0.01,
        }
    }

    /// The pair matching strategy these options imply.
    pub fn strategy(&self) -> MatchStrategy {
        if self.video { MatchStrategy::Sequential { window: self.sequential_window } } else { MatchStrategy::Exhaustive }
    }

    /// The feature detector settings these options imply.
    pub fn feature_options(&self) -> FeatureOptions {
        FeatureOptions { max_features: self.max_features, levels: self.pyramid_levels, max_side: self.max_image_side, ..FeatureOptions::default() }
    }

    /// Checks every field against its range.
    pub fn validate(&self) -> Result<(), SfmError> {
        check((1..=100).contains(&self.sequential_window), "sequential_window must be 1..=100")?;
        check((16..=MAX_FEATURES).contains(&self.max_features), "max_features must be 16..=20000")?;
        check((1..=8).contains(&self.pyramid_levels), "pyramid_levels must be 1..=8")?;
        check((64..=MAX_SIDE).contains(&self.max_image_side), "max_image_side must be 64..=8192")?;
        check(self.ratio > 0.0 && self.ratio <= 1.0, "ratio must be in (0, 1]")?;
        check(self.max_hamming <= 256, "max_hamming must be at most 256")?;
        check((1..=100_000).contains(&self.ransac_iterations), "ransac_iterations must be 1..=100000")?;
        check(self.ransac_threshold_px > 0.0 && self.ransac_threshold_px <= 100.0, "ransac_threshold_px must be in (0, 100]")?;
        check((8..=100_000).contains(&self.min_pair_inliers), "min_pair_inliers must be 8..=100000")?;
        check(self.focal_px.is_none_or(|f| f.is_finite() && f > 0.0), "focal_px must be positive")?;
        check((1..=100).contains(&self.frame_window), "frame_window must be 1..=100")?;
        check((0.0..=1.0).contains(&self.blur_fraction), "blur_fraction must be in 0..=1")?;
        check((0.0..=1.0).contains(&self.duplicate_threshold), "duplicate_threshold must be in 0..=1")?;
        Ok(())
    }
}

/// What the run is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Features,
    Matching,
    Solving,
    Done,
}

/// Progress: `done` of `total` steps of `stage`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub stage: Stage,
    pub done: usize,
    pub total: usize,
}

/// A solved capture.
#[derive(Clone, Debug, PartialEq)]
pub struct Reconstruction {
    /// The solver's result: cameras, a pose per image (or none), the tracks' points.
    pub solution: Solution,
    /// `(width, height)` of each image.
    pub image_sizes: Vec<(usize, usize)>,
    /// Tracks handed to the solver and their observations.
    pub tracks: usize,
    pub observations: usize,
}

impl Reconstruction {
    /// Images with a pose.
    pub fn registered(&self) -> usize {
        self.solution.solved_views()
    }
}

fn step(cb: &mut dyn FnMut(Progress) -> bool, stage: Stage, done: usize, total: usize) -> Result<(), SfmError> {
    if cb(Progress { stage, done, total }) { Ok(()) } else { Err(SfmError::Cancelled) }
}

/// Poses `images` (a static scene). `progress` is told each step; returning `false` stops the run.
pub fn reconstruct(images: &[GrayImage], opts: &Options, progress: &mut dyn FnMut(Progress) -> bool) -> Result<Reconstruction, SfmError> {
    opts.validate()?;
    match images.len() {
        0 => return Err(SfmError::NoImages),
        1 => return Err(SfmError::NotEnoughImages),
        n if n > MAX_IMAGES => return Err(SfmError::TooManyImages { count: n, max: MAX_IMAGES }),
        _ => {}
    }
    for (index, img) in images.iter().enumerate() {
        img.validate().map_err(|_| SfmError::InvalidImage { index, reason: "empty, too large or not finite" })?;
    }
    // 1. features
    let fo = opts.feature_options();
    let mut feats: Vec<Features> = Vec::with_capacity(images.len());
    for (i, img) in images.iter().enumerate() {
        step(progress, Stage::Features, i, images.len())?;
        feats.push(features::detect_and_describe(img, &fo)?);
    }
    // the cameras: one per image size; principal point at the centre (pixel centres at integers)
    let mut by_size: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    let mut cameras: Vec<Intrinsics> = Vec::new();
    let mut view_camera = Vec::with_capacity(images.len());
    for img in images {
        let key = (img.width, img.height);
        let c = *by_size.entry(key).or_insert_with(|| {
            let (w, h) = (img.width as f64, img.height as f64);
            cameras.push(match opts.focal_px {
                Some(f) => Intrinsics::pinhole(w, h, f),
                None => Intrinsics::guess(w, h),
            });
            cameras.len() - 1
        });
        view_camera.push(c);
    }
    let guess = |v: usize| -> Guess {
        let c = view_camera.get(v).and_then(|&k| cameras.get(k)).copied().unwrap_or_else(|| Intrinsics::guess(1.0, 1.0));
        Guess { focal: c.focal, cx: c.cx, cy: c.cy }
    };
    // 2. matching and checking
    let pairs: Vec<(usize, usize)> = match opts.strategy() {
        MatchStrategy::Exhaustive => (0..images.len()).flat_map(|a| (a + 1..images.len()).map(move |b| (a, b))).collect(),
        MatchStrategy::Sequential { window } => (0..images.len()).flat_map(|a| (a + 1..(a + 1 + window).min(images.len())).map(move |b| (a, b))).collect(),
    };
    let chk = Check { threshold_px: opts.ransac_threshold_px, iterations: opts.ransac_iterations, min_inliers: opts.min_pair_inliers, seed: opts.seed };
    let mut verified = Vec::new();
    for (k, &(a, b)) in pairs.iter().enumerate() {
        step(progress, Stage::Matching, k, pairs.len())?;
        let (Some(fa), Some(fb)) = (feats.get(a), feats.get(b)) else { continue };
        let ms = matching::match_descriptors(&fa.descriptors, &fb.descriptors, opts.ratio, opts.max_hamming);
        let ok = tracks::verify(&fa.keypoints, &fb.keypoints, &guess(a), &guess(b), &ms, &Check { seed: chk.seed ^ (k as u64), ..chk });
        if !ok.is_empty() {
            verified.push((a, b, ok));
        }
    }
    if verified.is_empty() {
        return Err(SfmError::NotEnoughMatches);
    }
    let keypoints: Vec<_> = feats.into_iter().map(|f| f.keypoints).collect();
    let obs = tracks::build(&keypoints, &verified);
    let track_count = obs.iter().map(|o| o.track).max().map_or(0, |t| t as usize + 1);
    // 3. the solve: every image adjusted together, up to the solver's limit
    step(progress, Stage::Solving, 0, 1)?;
    let input = Input {
        cameras,
        view_camera,
        obs: obs.clone(),
        options: SolveOptions {
            keyframes: images.len().clamp(2, MAX_SOLVE_KEYFRAMES),
            refine_distortion: opts.refine_distortion,
            seed: opts.seed,
            ..SolveOptions::default()
        },
        survey: Vec::new(),
        distances: Vec::new(),
        ..Input::default()
    };
    // the solve's own steps (start, growing, refining, resecting) report as one Solving stage
    let solution = solve_with(&input, &mut |_, done, total| progress(Progress { stage: Stage::Solving, done, total })).map_err(|e| match e {
        SolveError::Cancelled => SfmError::Cancelled,
        e => SfmError::Solve(format!("{e:?}")),
    })?;
    step(progress, Stage::Done, 1, 1)?;
    Ok(Reconstruction { solution, image_sizes: images.iter().map(|i| (i.width, i.height)).collect(), tracks: track_count, observations: obs.len() })
}
