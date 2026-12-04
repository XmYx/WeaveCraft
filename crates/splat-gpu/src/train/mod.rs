//! Training Gaussian splats from posed photos, on the GPU (wgpu compute) with a CPU fallback.
//!
//! - [`TrainImage`]: one photo (8-bit RGB, with an optional occluder mask in alpha: 0 means "do
//!   not learn from this pixel") and its [`TrainCamera`].
//! - [`Trainer`]: owns the splats and runs iterations ([`Trainer::step`]): projection, tile
//!   binning with the GPU radix sort, per-tile compositing, an L1 loss, the backward pass and
//!   Adam, then densification every few hundred iterations.
//! - [`TrainOptions`] holds the controls: the densification [`Strategy`], the splat budget (also
//!   changeable while training runs through [`Control`]), the background model ([`Background`]:
//!   fixed, learned colour, or a learned sky map), per-image exposure and vignetting
//!   compensation.
//! - [`TrainJob`] runs a trainer on its own thread and publishes snapshots for a live preview.

pub mod cpu;
mod densify;
mod gpu;
pub mod model;

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

pub use densify::Rng;
pub use model::TrainCamera;

use self::densify::{Adaptive, State};
use self::gpu::GpuTrainer;
use self::model::{P_COLOR, P_OPACITY, P_POS, P_ROT, P_SCALE, STRIDE, logit, sigmoid};
use crate::{Error, Gaussian};

/// The most splats training may hold.
pub const MAX_TRAIN_SPLATS: usize = 1 << 25;
/// The most training images.
pub const MAX_IMAGES: usize = 10_000;
/// The largest training image side (16-pixel tiles, at most 65 536 of them).
pub const MAX_TRAIN_SIDE: u32 = 4096;

/// One training photo: 8-bit RGB with the mask weight in alpha, packed little-endian.
#[derive(Clone, Debug, PartialEq)]
pub struct TrainImage {
    pub camera: TrainCamera,
    pub pixels: Vec<u32>,
}

impl TrainImage {
    /// From RGBA8 bytes; alpha is the mask (255 = learn from this pixel, 0 = ignore it).
    pub fn from_rgba8(camera: TrainCamera, rgba: &[u8]) -> Result<TrainImage, Error> {
        let n = camera.width as usize * camera.height as usize;
        if camera.width == 0 || camera.height == 0 || camera.width > MAX_TRAIN_SIDE || camera.height > MAX_TRAIN_SIDE || rgba.len() != n * 4 {
            return Err(Error::BadSize);
        }
        let ok = [camera.fx, camera.fy, camera.cx, camera.cy].iter().chain(camera.t.iter()).chain(camera.rot.iter().flatten()).all(|v| v.is_finite());
        if !ok || camera.fx <= 0.0 || camera.fy <= 0.0 {
            return Err(Error::Gpu("the camera has non-finite or negative values".into()));
        }
        let pixels = rgba.as_chunks::<4>().0.iter().map(|p| u32::from_le_bytes(*p)).collect();
        Ok(TrainImage { camera, pixels })
    }

    /// The image's colour at pixel `i` (0..1) and its mask weight.
    pub fn at(&self, i: usize) -> ([f32; 3], f32) {
        let w = self.pixels.get(i).copied().unwrap_or(0);
        let b = |k: u32| ((w >> (8 * k)) & 0xff) as f32 / 255.0;
        ([b(0), b(1), b(2)], b(3))
    }
}

/// Where new splats come from and old ones go.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Strategy {
    /// Clone, split and prune by screen-space gradient.
    #[default]
    Adaptive,
    /// Relocate faint splats onto live ones and grow toward the budget, with exploration noise.
    Relocate,
}

/// What is behind the splats.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Background {
    /// A fixed colour.
    Fixed([f32; 3]),
    /// One colour, learned.
    Learned,
    /// A learned sky: a low-resolution panorama looked up by view direction.
    Sky,
}

/// Training settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrainOptions {
    pub iterations: u32,
    pub strategy: Strategy,
    /// The most splats densification may make.
    pub budget: usize,
    pub background: Background,
    /// Learn a gain and offset per image (lighting and exposure changes between photos).
    pub exposure: bool,
    /// Learn the lens's radial darkening.
    pub vignette: bool,
    pub densify_every: u32,
    pub densify_from: u32,
    pub densify_until: u32,
    /// Opacity reset period for the adaptive strategy (0 = never).
    pub reset_every: u32,
    pub seed: u64,
    /// Use the CPU even when there is a GPU (tests, and machines without one).
    pub cpu: bool,
}

impl Default for TrainOptions {
    fn default() -> Self {
        TrainOptions {
            iterations: 7000,
            strategy: Strategy::Adaptive,
            budget: 1_000_000,
            background: Background::Fixed([0.0; 3]),
            exposure: false,
            vignette: false,
            densify_every: 100,
            densify_from: 500,
            densify_until: 15_000,
            reset_every: 3000,
            seed: 1,
            cpu: false,
        }
    }
}

/// Learning rates for one iteration.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lr {
    /// Per parameter (14 used; padded to 16 for the GPU).
    pub per_param: [f32; 16],
    pub background: f32,
    pub vignette: f32,
    pub sky: f32,
    pub exposure: f32,
}

impl Lr {
    /// The 3D Gaussian Splatting paper's rates, with the position rate scaled by the scene
    /// and decayed over training.
    pub fn at(iteration: u32, iterations: u32, extent: f32) -> Lr {
        let t = (iteration as f32 / iterations.max(1) as f32).clamp(0.0, 1.0);
        let pos = extent * (1.6e-4f32.ln() * (1.0 - t) + 1.6e-6f32.ln() * t).exp();
        let mut per_param = [0.0f32; 16];
        for (k, v) in per_param.iter_mut().enumerate().take(STRIDE) {
            *v = match k {
                0..=2 => pos,
                3..=5 => 5e-3,
                6..=9 => 1e-3,
                10..=12 => 2.5e-3,
                _ => 0.05,
            };
        }
        Lr { per_param, background: 1e-2, vignette: 1e-3, sky: 1e-2, exposure: 1e-3 }
    }
}

/// The extra parameters' layout and starting values.
#[derive(Clone, Debug, PartialEq)]
pub struct Extras {
    pub flags: u32,
    pub off_bg: u32,
    pub off_vig: u32,
    pub off_sky: u32,
    pub off_exp: u32,
    pub sky_w: u32,
    pub sky_h: u32,
    pub images: u32,
    pub initial: Vec<f32>,
}

/// Sky panorama size.
pub const SKY_W: u32 = 64;
pub const SKY_H: u32 = 32;

impl Extras {
    fn new(o: &TrainOptions, images: u32) -> Extras {
        let mut flags = 0;
        let bg = match o.background {
            Background::Fixed(c) => c,
            Background::Learned => {
                flags |= 2;
                [0.5; 3]
            }
            Background::Sky => {
                flags |= 1;
                [0.5; 3]
            }
        };
        if o.exposure {
            flags |= 4;
        }
        if o.vignette {
            flags |= 8;
        }
        if o.strategy == Strategy::Relocate {
            flags |= 16;
        }
        let off_sky = 5;
        let off_exp = off_sky + SKY_W * SKY_H * 3;
        let len = off_exp + images * 6;
        let mut initial = vec![0.0f32; len as usize];
        for (k, c) in bg.iter().enumerate() {
            if let Some(v) = initial.get_mut(k) {
                *v = *c;
            }
        }
        if let Some(sky) = initial.get_mut(off_sky as usize..off_exp as usize) {
            for v in sky.iter_mut() {
                *v = 0.5;
            }
        }
        Extras { flags, off_bg: 0, off_vig: 3, off_sky, off_exp, sky_w: SKY_W, sky_h: SKY_H, images, initial }
    }

    pub fn len(&self) -> u32 {
        self.off_exp + self.images * 6
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Controls a running training, from any thread.
#[derive(Clone, Debug, Default)]
pub struct Control(Arc<ControlInner>);

#[derive(Debug, Default)]
struct ControlInner {
    stop: AtomicBool,
    pause: AtomicBool,
    budget: AtomicUsize,
    strategy: AtomicU8,
}

impl Control {
    pub fn new(budget: usize, strategy: Strategy) -> Control {
        let c = Control::default();
        c.set_budget(budget);
        c.set_strategy(strategy);
        c
    }
    pub fn stop(&self) {
        self.0.stop.store(true, Ordering::Relaxed);
    }
    pub fn stopped(&self) -> bool {
        self.0.stop.load(Ordering::Relaxed)
    }
    pub fn set_paused(&self, p: bool) {
        self.0.pause.store(p, Ordering::Relaxed);
    }
    pub fn paused(&self) -> bool {
        self.0.pause.load(Ordering::Relaxed)
    }
    /// The splat budget; takes effect at the next densification.
    pub fn set_budget(&self, b: usize) {
        self.0.budget.store(b.clamp(1, MAX_TRAIN_SPLATS), Ordering::Relaxed);
    }
    pub fn budget(&self) -> usize {
        self.0.budget.load(Ordering::Relaxed)
    }
    pub fn set_strategy(&self, s: Strategy) {
        self.0.strategy.store(u8::from(s == Strategy::Relocate), Ordering::Relaxed);
    }
    pub fn strategy(&self) -> Strategy {
        if self.0.strategy.load(Ordering::Relaxed) == 1 { Strategy::Relocate } else { Strategy::Adaptive }
    }
}

/// Where training is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Progress {
    pub iteration: u32,
    pub iterations: u32,
    /// Mean L1 loss of the last iteration's image.
    pub loss: f32,
    pub splats: usize,
    /// Whether the GPU does the work.
    pub on_gpu: bool,
}

/// The scene's centre and radius, from the cameras (1.1 × the farthest camera from their mean,
/// as the 3D Gaussian Splatting paper scales its rates).
pub fn scene_extent(cameras: &[TrainCamera]) -> ([f32; 3], f32) {
    if cameras.is_empty() {
        return ([0.0; 3], 1.0);
    }
    let cs: Vec<[f32; 3]> = cameras.iter().map(TrainCamera::center).collect();
    let n = cs.len() as f32;
    let c = [cs.iter().map(|p| p[0]).sum::<f32>() / n, cs.iter().map(|p| p[1]).sum::<f32>() / n, cs.iter().map(|p| p[2]).sum::<f32>() / n];
    let r = cs.iter().map(|p| ((p[0] - c[0]).powi(2) + (p[1] - c[1]).powi(2) + (p[2] - c[2]).powi(2)).sqrt()).fold(0.0f32, f32::max);
    (c, if r.is_finite() && r > 1e-6 { r * 1.1 } else { 1.0 })
}

/// One splat's parameters at `pos` with colour `color`, round, of size `size`.
pub fn splat_params(pos: [f32; 3], color: [f32; 3], size: f32, opacity: f32) -> [f32; STRIDE] {
    let mut p = [0.0f32; STRIDE];
    p[P_POS..P_POS + 3].copy_from_slice(&pos);
    let ls = size.max(1e-7).ln();
    p[P_SCALE..P_SCALE + 3].copy_from_slice(&[ls; 3]);
    p[P_ROT] = 1.0;
    p[P_COLOR..P_COLOR + 3].copy_from_slice(&color);
    p[P_OPACITY] = logit(opacity);
    p
}

/// Starting splats from a point cloud (from structure from motion): one per point, sized by the
/// distance to its nearest neighbours.
pub fn init_from_points(points: &[([f32; 3], [f32; 3])], extent: f32) -> Vec<f32> {
    let pts: Vec<&([f32; 3], [f32; 3])> = points.iter().filter(|(p, c)| p.iter().chain(c.iter()).all(|v| v.is_finite())).take(MAX_TRAIN_SPLATS).collect();
    let cell = (extent / 64.0).max(1e-6);
    let key = |p: [f32; 3]| [(p[0] / cell).floor() as i64, (p[1] / cell).floor() as i64, (p[2] / cell).floor() as i64];
    let mut grid: std::collections::HashMap<[i64; 3], Vec<usize>> = std::collections::HashMap::new();
    for (i, (p, _)) in pts.iter().enumerate() {
        grid.entry(key(*p)).or_default().push(i);
    }
    let mut out = Vec::with_capacity(pts.len() * STRIDE);
    for (p, c) in &pts {
        let k = key(*p);
        let mut near: Vec<f32> = Vec::new();
        for dz in -1..=1 {
            for dy in -1..=1 {
                for dx in -1..=1 {
                    for &j in grid.get(&[k[0] + dx, k[1] + dy, k[2] + dz]).map(Vec::as_slice).unwrap_or(&[]).iter().take(64) {
                        let q = pts.get(j).map(|x| x.0).unwrap_or(*p);
                        let d = ((q[0] - p[0]).powi(2) + (q[1] - p[1]).powi(2) + (q[2] - p[2]).powi(2)).sqrt();
                        if d > 0.0 {
                            near.push(d);
                        }
                    }
                }
            }
        }
        near.sort_by(f32::total_cmp);
        let size = if near.is_empty() { cell } else { near.iter().take(3).sum::<f32>() / near.len().min(3) as f32 };
        out.extend_from_slice(&splat_params(*p, *c, size.max(extent * 1e-5), 0.1));
    }
    out
}

/// Starting splats in a ball (when there is no point cloud).
pub fn init_random(count: usize, center: [f32; 3], radius: f32, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(count.min(MAX_TRAIN_SPLATS) * STRIDE);
    for _ in 0..count.min(MAX_TRAIN_SPLATS) {
        let p = [rng.unit() * 2.0 - 1.0, rng.unit() * 2.0 - 1.0, rng.unit() * 2.0 - 1.0].map(|v| v * radius);
        let pos = [center[0] + p[0], center[1] + p[1], center[2] + p[2]];
        out.extend_from_slice(&splat_params(pos, [rng.unit(), rng.unit(), rng.unit()], radius * 0.02, 0.1));
    }
    out
}

/// Trained parameters as drawable splats (in the training cameras' world).
pub fn to_gaussians(params: &[f32]) -> Vec<Gaussian> {
    params
        .as_chunks::<STRIDE>()
        .0
        .iter()
        .filter(|p| p.iter().all(|v| v.is_finite()))
        .map(|p| Gaussian {
            pos: [p[P_POS], p[P_POS + 1], p[P_POS + 2]],
            scale: [p[P_SCALE].clamp(-30.0, 10.0).exp(), p[P_SCALE + 1].clamp(-30.0, 10.0).exp(), p[P_SCALE + 2].clamp(-30.0, 10.0).exp()],
            rot: [p[P_ROT], p[P_ROT + 1], p[P_ROT + 2], p[P_ROT + 3]],
            color: [p[P_COLOR].clamp(0.0, 1.0), p[P_COLOR + 1].clamp(0.0, 1.0), p[P_COLOR + 2].clamp(0.0, 1.0)],
            opacity: sigmoid(p[P_OPACITY]),
        })
        .collect()
}

/// The CPU fallback trainer's state.
struct CpuTrainer {
    s: State,
    extras: Vec<f32>,
    extras_m: Vec<f32>,
    extras_v: Vec<f32>,
}

enum Backend {
    Gpu(Box<GpuTrainer>),
    Cpu(CpuTrainer),
}

/// A training run.
pub struct Trainer {
    backend: Backend,
    images: Vec<TrainImage>,
    opts: TrainOptions,
    control: Control,
    iteration: u32,
    order: Vec<usize>,
    rng: Rng,
    center: [f32; 3],
    extent: f32,
    last_loss: f32,
}

impl Trainer {
    /// Starts from `params` (from [`init_from_points`] or [`init_random`]).
    pub fn new(images: Vec<TrainImage>, params: Vec<f32>, opts: TrainOptions, control: Control) -> Result<Trainer, Error> {
        if images.is_empty() || images.len() > MAX_IMAGES {
            return Err(Error::BadSize);
        }
        if !params.len().is_multiple_of(STRIDE) || params.len() / STRIDE > MAX_TRAIN_SPLATS || params.is_empty() {
            return Err(Error::TooMany { count: params.len() / STRIDE, capacity: MAX_TRAIN_SPLATS });
        }
        let cams: Vec<TrainCamera> = images.iter().map(|i| i.camera).collect();
        let (center, extent) = scene_extent(&cams);
        let extras = Extras::new(&opts, images.len() as u32);
        let backend = if opts.cpu || crate::disabled() {
            Backend::Cpu(cpu_trainer(params, &extras))
        } else {
            match GpuTrainer::new(&images, &params, extras.clone()) {
                Ok(g) => Backend::Gpu(Box::new(g)),
                Err(e) => {
                    log::warn!("training on the CPU: {e}");
                    Backend::Cpu(cpu_trainer(params, &extras))
                }
            }
        };
        let order = (0..images.len()).collect();
        Ok(Trainer { backend, images, opts, control, iteration: 0, order, rng: Rng(opts.seed), center, extent, last_loss: 0.0 })
    }

    pub fn on_gpu(&self) -> bool {
        matches!(self.backend, Backend::Gpu(_))
    }

    pub fn control(&self) -> &Control {
        &self.control
    }

    pub fn progress(&self) -> Progress {
        Progress { iteration: self.iteration, iterations: self.opts.iterations, loss: self.last_loss, splats: self.count(), on_gpu: self.on_gpu() }
    }

    pub fn count(&self) -> usize {
        match &self.backend {
            Backend::Gpu(g) => g.count as usize,
            Backend::Cpu(c) => c.s.count(),
        }
    }

    pub fn done(&self) -> bool {
        self.iteration >= self.opts.iterations || self.control.stopped()
    }

    fn far(&self, cam: &TrainCamera) -> f32 {
        let c = cam.center();
        let d = ((c[0] - self.center[0]).powi(2) + (c[1] - self.center[1]).powi(2) + (c[2] - self.center[2]).powi(2)).sqrt();
        (d + 3.0 * self.extent).max(1.0)
    }

    /// One iteration (and densification when it is due).
    pub fn step(&mut self) -> Result<Progress, Error> {
        if self.done() {
            return Ok(self.progress());
        }
        // a fresh random order of the images each pass over them
        let k = (self.iteration as usize) % self.images.len();
        if k == 0 {
            for i in (1..self.order.len()).rev() {
                let j = (self.rng.next_u64() % (i as u64 + 1)) as usize;
                self.order.swap(i, j);
            }
        }
        let index = self.order.get(k).copied().unwrap_or(0);
        let Some(image) = self.images.get(index) else { return Err(Error::BadSize) };
        let lr = Lr::at(self.iteration, self.opts.iterations, self.extent);
        let far = self.far(&image.camera);
        let noise = if self.control.strategy() == Strategy::Relocate { 5e5 * lr.per_param[0] } else { 0.0 };
        let seed = self.rng.next_u64() as u32;
        self.last_loss = match &mut self.backend {
            Backend::Gpu(g) => g.step(image, index as u32, &lr, self.iteration, far, noise, seed)?,
            Backend::Cpu(c) => cpu_step(c, image, &self.opts, &lr, self.iteration, far),
        };
        self.iteration += 1;
        let o = &self.opts;
        let it = self.iteration;
        if it >= o.densify_from && it <= o.densify_until && o.densify_every > 0 && it.is_multiple_of(o.densify_every) {
            self.densify()?;
        }
        Ok(self.progress())
    }

    fn densify(&mut self) -> Result<(), Error> {
        let budget = self.control.budget();
        let strategy = self.control.strategy();
        let reset = self.opts.reset_every > 0 && self.iteration.is_multiple_of(self.opts.reset_every) && strategy == Strategy::Adaptive;
        let mut state = match &self.backend {
            Backend::Gpu(g) => {
                let (params, m, v, stats) = g.read_all()?;
                State { params, m, v, stats }
            }
            Backend::Cpu(c) => State { params: c.s.params.clone(), m: c.s.m.clone(), v: c.s.v.clone(), stats: c.s.stats.clone() },
        };
        match strategy {
            Strategy::Adaptive => {
                densify::adaptive(&mut state, &Adaptive::default(), self.extent, budget, &mut self.rng);
                if reset {
                    densify::reset_opacity(&mut state, 0.01);
                }
            }
            Strategy::Relocate => {
                densify::relocate(&mut state, budget, 0.05, 0.005, &mut self.rng);
            }
        }
        if state.count() == 0 {
            // never train nothing: put one splat back at the centre
            state.params = splat_params(self.center, [0.5; 3], self.extent * 0.1, 0.1).to_vec();
            state.m = vec![0.0; STRIDE];
            state.v = vec![0.0; STRIDE];
            state.stats = vec![0.0; 2];
        }
        match &mut self.backend {
            Backend::Gpu(g) => {
                g.set_params(&state.params, Some((&state.m, &state.v)))?;
                g.clear_stats();
            }
            Backend::Cpu(c) => c.s = state,
        }
        Ok(())
    }

    /// The current parameters.
    pub fn params(&self) -> Result<Vec<f32>, Error> {
        match &self.backend {
            Backend::Gpu(g) => Ok(g.read_all()?.0),
            Backend::Cpu(c) => Ok(c.s.params.clone()),
        }
    }

    /// The learned extra parameters: background (3), vignetting (2), sky, then 6 per image.
    pub fn extras(&self) -> Result<Vec<f32>, Error> {
        match &self.backend {
            Backend::Gpu(g) => g.read_extras(),
            Backend::Cpu(c) => Ok(c.extras.clone()),
        }
    }

    /// Adam's first moments (tests read gradients from them after one step).
    pub fn first_moments(&self) -> Result<Vec<f32>, Error> {
        match &self.backend {
            Backend::Gpu(g) => Ok(g.read_all()?.1),
            Backend::Cpu(c) => Ok(c.s.m.clone()),
        }
    }
}

fn cpu_trainer(params: Vec<f32>, extras: &Extras) -> CpuTrainer {
    let n = params.len() / STRIDE;
    let len = extras.len() as usize;
    let mut init = extras.initial.clone();
    init.resize(len, 0.0);
    CpuTrainer {
        s: State { params, m: vec![0.0; n * STRIDE], v: vec![0.0; n * STRIDE], stats: vec![0.0; n * 2] },
        extras: init,
        extras_m: vec![0.0; len],
        extras_v: vec![0.0; len],
    }
}

/// The L1 loss of `rendered` against `image` and its gradient (mask-weighted, mean over pixels
/// and channels).
pub fn l1(rendered: &[[f32; 3]], image: &TrainImage) -> (f32, Vec<[f32; 3]>) {
    let n = (rendered.len().max(1) * 3) as f32;
    let mut loss = 0.0;
    let grad = rendered
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let (gt, w) = image.at(i);
            std::array::from_fn(|ch| {
                let d = c[ch] - gt[ch];
                loss += w * d.abs() / n;
                // f32::signum gives 1 at 0; the GPU's sign gives 0
                let s = if d > 0.0 {
                    1.0
                } else if d < 0.0 {
                    -1.0
                } else {
                    0.0
                };
                w * s / n
            })
        })
        .collect();
    (loss, grad)
}

fn adam(p: &mut f32, m: &mut f32, v: &mut f32, g: f32, lr: f32, t: u32) {
    let (b1, b2, eps) = (0.9f32, 0.999f32, 1e-15f32);
    let g = if g.is_finite() { g } else { 0.0 };
    *m = b1 * *m + (1.0 - b1) * g;
    *v = b2 * *v + (1.0 - b2) * g * g;
    let ti = t.saturating_add(1) as i32;
    let mh = *m / (1.0 - b1.powi(ti)).max(1e-12);
    let vh = *v / (1.0 - b2.powi(ti)).max(1e-12);
    *p -= lr * mh / (vh.sqrt() + eps);
}

/// One CPU iteration (fixed or learned background; exposure, vignetting and the sky map are
/// GPU-only).
fn cpu_step(c: &mut CpuTrainer, image: &TrainImage, o: &TrainOptions, lr: &Lr, iteration: u32, far: f32) -> f32 {
    let bg = [c.extras.first().copied().unwrap_or(0.0), c.extras.get(1).copied().unwrap_or(0.0), c.extras.get(2).copied().unwrap_or(0.0)];
    let fwd = cpu::forward(&c.s.params, &image.camera, bg, far);
    let (loss, dl) = l1(&fwd.color, image);
    let back = cpu::backward(&c.s.params, &image.camera, bg, &fwd, &dl);
    let scale = 0.5 * image.camera.width.max(image.camera.height) as f32;
    for (i, g) in back.mean2d.iter().enumerate() {
        if fwd.proj.get(i).is_some_and(|p| p.as_ref().is_some_and(|(p, _)| p.tile_count() > 0)) {
            if let Some(s) = c.s.stats.get_mut(i * 2) {
                *s += g * scale;
            }
            if let Some(s) = c.s.stats.get_mut(i * 2 + 1) {
                *s += 1.0;
            }
        }
    }
    for (k, ((p, (m, v)), g)) in c.s.params.iter_mut().zip(c.s.m.iter_mut().zip(c.s.v.iter_mut())).zip(&back.params).enumerate() {
        adam(p, m, v, *g, lr.per_param.get(k % STRIDE).copied().unwrap_or(0.0), iteration);
    }
    if o.background == Background::Learned {
        for ch in 0..3 {
            if let (Some(p), Some(m), Some(v)) = (c.extras.get_mut(ch), c.extras_m.get_mut(ch), c.extras_v.get_mut(ch)) {
                adam(p, m, v, back.background[ch], lr.background, iteration);
            }
        }
    }
    loss
}

/// A snapshot of a running job.
#[derive(Clone, Debug, Default)]
pub struct JobState {
    pub progress: Progress,
    /// The latest splats (in the training cameras' world) and a counter that changes with them.
    pub splats: Option<Arc<Vec<Gaussian>>>,
    pub version: u64,
    pub error: Option<String>,
    pub finished: bool,
}

/// Training on a thread of its own, publishing a snapshot every `preview_every` iterations.
pub struct TrainJob {
    control: Control,
    state: Arc<Mutex<JobState>>,
    handle: Option<JoinHandle<()>>,
}

impl TrainJob {
    pub fn start(images: Vec<TrainImage>, params: Vec<f32>, opts: TrainOptions, preview_every: u32) -> TrainJob {
        let control = Control::new(opts.budget, opts.strategy);
        let state = Arc::new(Mutex::new(JobState::default()));
        let (c, s) = (control.clone(), Arc::clone(&state));
        let handle = std::thread::Builder::new().name("splat training".into()).spawn(move || run_job(images, params, opts, c, s, preview_every.max(1))).ok();
        if handle.is_none() {
            let mut st = state.lock().unwrap_or_else(|p| p.into_inner());
            st.error = Some("could not start the training thread".into());
            st.finished = true;
        }
        TrainJob { control, state, handle }
    }

    pub fn control(&self) -> &Control {
        &self.control
    }

    /// The latest state (cheap: the splats are shared).
    pub fn state(&self) -> JobState {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

impl Drop for TrainJob {
    fn drop(&mut self) {
        self.control.stop();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn publish(trainer: &Trainer, state: &Mutex<JobState>) {
    let splats = trainer.params().ok().map(|p| Arc::new(to_gaussians(&p)));
    let mut st = state.lock().unwrap_or_else(|p| p.into_inner());
    st.progress = trainer.progress();
    if splats.is_some() {
        st.splats = splats;
        st.version += 1;
    }
}

fn run_job(images: Vec<TrainImage>, params: Vec<f32>, opts: TrainOptions, control: Control, state: Arc<Mutex<JobState>>, every: u32) {
    let fail = |e: String| {
        let mut st = state.lock().unwrap_or_else(|p| p.into_inner());
        st.error = Some(e);
        st.finished = true;
    };
    let mut trainer = match Trainer::new(images, params, opts, control.clone()) {
        Ok(t) => t,
        Err(e) => return fail(e.to_string()),
    };
    publish(&trainer, &state);
    while !trainer.done() {
        if control.paused() {
            std::thread::sleep(std::time::Duration::from_millis(50));
            continue;
        }
        if let Err(e) = trainer.step() {
            return fail(e.to_string());
        }
        if trainer.iteration.is_multiple_of(every) {
            publish(&trainer, &state);
        } else if let Ok(mut st) = state.lock() {
            st.progress = trainer.progress();
        }
    }
    publish(&trainer, &state);
    state.lock().unwrap_or_else(|p| p.into_inner()).finished = true;
}

#[cfg(test)]
mod tests;
