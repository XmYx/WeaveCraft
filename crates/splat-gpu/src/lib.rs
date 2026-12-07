//! WeaveCraft's GPU Gaussian-splat renderer, on wgpu through craft-gpu-device.
//!
//! - Splats are packed to 32 bytes each ([`pack`]) and spread over up to four storage buffers, so
//!   a desktop GPU holds tens of millions of them ([`Renderer::capacity`] says how many).
//! - A compute pass projects every splat's 3D covariance to the screen (EWA splatting) and writes
//!   a depth key; a stable GPU radix sort ([`sort`]) orders them back to front; one instanced quad
//!   per splat is blended in that order. The result matches the CPU reference renderer in
//!   `weavecraft-nodes` (its tests compare the two).
//! - [`Mode::Stochastic`] draws without sorting: each splat covers a pixel with probability equal
//!   to its alpha and the nearest covering splat wins a depth test, which in expectation is the
//!   sorted blend; several samples are averaged. [`Mode::Auto`] picks it for very large scenes and
//!   while the view is moving.
//! - Anti-aliased splats ([`RenderOptions::antialias`]) keep each splat's total weight when the
//!   screen-space low-pass widens it, so thin and distant splats do not grow brighter.
//! - A lost or failed device is reported as [`Error::DeviceLost`]; [`with_shared`] rebuilds the
//!   process-wide renderer on its next use, and the caller uploads its splats again.
//!
//! Nothing here depends on WeaveCraft's other crates; the types are plain data.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

mod gpu;
pub mod pack;
pub mod points;
mod render;
pub mod shader;
pub mod sort;
pub mod stream;
pub mod train;

use std::sync::Mutex;
use std::time::{Duration, Instant};

pub use craft_gpu_device::Preference;
pub use render::{AUTO_STOCHASTIC_ABOVE, LOW_PASS, MAX_SIDE, Renderer};

/// One 3D Gaussian.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Gaussian {
    pub pos: [f32; 3],
    /// Standard deviation along each local axis.
    pub scale: [f32; 3],
    /// Orientation quaternion (w, x, y, z).
    pub rot: [f32; 4],
    /// Linear RGB.
    pub color: [f32; 3],
    pub opacity: f32,
}

/// Where the camera looks from: a point `p` is seen at `m · p + t`, then a pinhole camera
/// `distance` in front of the origin on the -Z axis projects it (screen y down), as in the CPU
/// reference renderer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub m: [[f32; 3]; 3],
    pub t: [f32; 3],
    /// Focal length in pixels.
    pub focal: f32,
    pub cx: f32,
    pub cy: f32,
    pub distance: f32,
}

impl View {
    /// A camera `distance` from the origin with a vertical field of view of `fov_deg`, for an
    /// image `w`×`h`, turned by `m`.
    pub fn orbit(m: [[f32; 3]; 3], w: u32, h: u32, distance: f32, fov_deg: f32) -> View {
        let fov = fov_deg.clamp(1.0, 170.0).to_radians();
        View { m, t: [0.0; 3], focal: h as f32 * 0.5 / (fov * 0.5).tan(), cx: w as f32 * 0.5, cy: h as f32 * 0.5, distance: distance.max(1e-3) }
    }
}

/// How transparency is resolved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// Back-to-front blending after a GPU sort: exact.
    #[default]
    Sorted,
    /// Sort-free stochastic transparency, averaged over [`RenderOptions::samples`] samples.
    Stochastic,
    /// Stochastic above [`AUTO_STOCHASTIC_ABOVE`] splats or while the view moves, else sorted.
    Auto,
}

impl Mode {
    /// The mode actually used for `count` splats.
    pub fn resolve(self, count: usize, moving: bool) -> Mode {
        match self {
            Mode::Auto if moving || count > AUTO_STOCHASTIC_ABOVE => Mode::Stochastic,
            Mode::Auto => Mode::Sorted,
            m => m,
        }
    }
}

/// One frame's settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderOptions {
    pub width: u32,
    pub height: u32,
    /// Background grey.
    pub background: f32,
    pub antialias: bool,
    pub mode: Mode,
    /// Stochastic samples averaged per frame.
    pub samples: u32,
    /// Whether the view is changing (for [`Mode::Auto`]).
    pub moving: bool,
    pub seed: u32,
}

impl Default for RenderOptions {
    fn default() -> Self {
        RenderOptions { width: 512, height: 512, background: 0.0, antialias: false, mode: Mode::Sorted, samples: 16, moving: false, seed: 1 }
    }
}

/// A rendered image: linear RGBA, rows top to bottom.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub px: Vec<[f32; 4]>,
    /// The mode it was drawn in.
    pub mode: Mode,
}

/// What can go wrong on the GPU.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("no GPU to draw splats with: {0}")]
    NoDevice(String),
    #[error("the GPU was lost; it is reopened on the next frame")]
    DeviceLost,
    #[error("{count} splats is more than this GPU holds ({capacity})")]
    TooMany { count: usize, capacity: usize },
    #[error("image size out of range")]
    BadSize,
    #[error("GPU error: {0}")]
    Gpu(String),
}

/// The process-wide renderer, opened on first use.
struct Shared {
    renderer: Option<Renderer>,
    failed: Option<(Error, Instant)>,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared { renderer: None, failed: None });

/// How long after a failed open the next try waits, so a machine without a GPU does not retry
/// every frame.
const RETRY: Duration = Duration::from_secs(30);

static DEVICE: Mutex<()> = Mutex::new(());

/// Held while a renderer of this process is opened, used or dropped. Some drivers (OpenGL ES over
/// EGL) fail inside wgpu when two threads drive devices at once, so every renderer in the process
/// takes turns.
pub fn device_turn() -> std::sync::MutexGuard<'static, ()> {
    // a panic elsewhere while holding the lock leaves nothing behind to repair
    DEVICE.lock().unwrap_or_else(|p| p.into_inner())
}

/// Whether the GPU renderer is switched off (`WEAVECRAFT_SPLAT_GPU=off`).
pub fn disabled() -> bool {
    std::env::var("WEAVECRAFT_SPLAT_GPU").is_ok_and(|v| v.eq_ignore_ascii_case("off") || v == "0")
}

/// Runs `f` on the process-wide renderer, opening it first if needed. A lost device is dropped
/// so the next call opens a new one; the caller re-uploads (a new renderer has no upload key).
pub fn with_shared<T>(f: impl FnOnce(&mut Renderer) -> Result<T, Error>) -> Result<T, Error> {
    if disabled() {
        return Err(Error::NoDevice("switched off".into()));
    }
    // a panic elsewhere while holding the lock leaves usable state behind
    let mut shared = SHARED.lock().unwrap_or_else(|p| p.into_inner());
    let _turn = device_turn();
    if shared.renderer.as_ref().is_some_and(Renderer::is_lost) {
        log::warn!("splat renderer: the GPU was lost; reopening");
        shared.renderer = None;
    }
    if shared.renderer.is_none() {
        if let Some((e, at)) = &shared.failed
            && at.elapsed() < RETRY
        {
            return Err(e.clone());
        }
        match Renderer::new() {
            Ok(r) => {
                shared.renderer = Some(r);
                shared.failed = None;
            }
            Err(e) => {
                shared.failed = Some((e.clone(), Instant::now()));
                return Err(e);
            }
        }
    }
    let Some(r) = shared.renderer.as_mut() else { return Err(Error::NoDevice("not open".into())) };
    let out = f(r);
    if matches!(out, Err(Error::DeviceLost)) {
        shared.renderer = None;
    }
    out
}

/// Sorts `keys` with their `vals` on `renderer`'s GPU (stable, ascending).
pub fn gpu_sort(renderer: &Renderer, keys: &[u32], vals: &[u32]) -> Result<(Vec<u32>, Vec<u32>), Error> {
    sort::sort_pairs(renderer.gpu(), renderer.sort_pipelines(), keys, vals)
}

#[cfg(test)]
mod tests;
