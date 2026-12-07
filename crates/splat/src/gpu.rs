//! The Splat View on the graphics card: the whole scene (not thinned to the processor's budget)
//! sorted and blended by `weavecraft-splat-gpu`, or drawn sort-free and stochastic, with
//! anti-aliased splats. A scene larger than the graphics-card budget streams in spatial cells with
//! levels of detail. The viewer keeps its own renderer, so the graph's splat nodes and the Capture
//! preview never overwrite its splats, and opens a new one after a lost device.
//!
//! Colours are seen from the eye of the last build; while the view moves they are kept and
//! rebuilt once it rests, so turning a big scene stays smooth.

use std::time::{Duration, Instant};

use weavecraft_nodes::{Image, OrbitView};
use weavecraft_splat_gpu::stream::{StreamScene, Streamer};
use weavecraft_splat_gpu::{Gaussian, Mode, RenderOptions, Renderer};

use crate::math::{self, V3};
use crate::scene::Scene;
use crate::view::{MAX_GPU_SPLATS, Transparency, ViewSettings, build_capped};

/// How a frame was drawn, for the viewer's readout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Drawn {
    /// Sorted or stochastic (after Automatic picked one).
    pub mode: Mode,
    /// Splats drawn this frame.
    pub splats: usize,
    /// Whether the scene streamed (larger than the budget).
    pub streamed: bool,
}

/// When a frame is drawn: `revision` changes with every edit; `moving` says the view is being
/// turned (colours are kept, Automatic goes stochastic); `highlight` tints the selection.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moment {
    pub revision: u64,
    pub moving: bool,
    pub highlight: V3,
}

/// What the splats on the graphics card were built from.
#[derive(Clone, PartialEq)]
struct Built {
    revision: u64,
    settings: ViewSettings,
    eye: V3,
}

/// How long after a failed open the viewer waits before trying the graphics card again.
const RETRY: Duration = Duration::from_secs(30);

/// The graphics-card viewer.
#[derive(Default)]
pub struct GpuView {
    renderer: Option<Renderer>,
    failed: Option<(String, Instant)>,
    built: Option<Built>,
    splats: Vec<Gaussian>,
    streamer: Option<Streamer>,
    generation: u64,
}

fn mode(t: Transparency) -> Mode {
    match t {
        Transparency::Sorted => Mode::Sorted,
        Transparency::Stochastic => Mode::Stochastic,
        Transparency::Automatic => Mode::Auto,
    }
}

/// The renderer in `slot`, opened (again) when there is none or it was lost.
fn open<'a>(slot: &'a mut Option<Renderer>, failed: &mut Option<(String, Instant)>, streamer: Option<&mut Streamer>) -> Result<&'a mut Renderer, String> {
    if slot.as_ref().is_some_and(Renderer::is_lost) {
        *slot = None;
        if let Some(s) = streamer {
            s.invalidate();
        }
    }
    if slot.is_none() {
        if weavecraft_splat_gpu::disabled() {
            return Err("the graphics card is switched off".into());
        }
        if let Some((e, at)) = failed.as_ref()
            && at.elapsed() < RETRY
        {
            return Err(e.clone());
        }
        match Renderer::new() {
            Ok(r) => {
                *slot = Some(r);
                *failed = None;
            }
            Err(e) => {
                *failed = Some((e.to_string(), Instant::now()));
                return Err(e.to_string());
            }
        }
    }
    slot.as_mut().ok_or_else(|| "no graphics card".to_string())
}

impl Drop for GpuView {
    fn drop(&mut self) {
        // the device goes away in turn with the others (see `device_turn`)
        let _turn = weavecraft_splat_gpu::device_turn();
        self.streamer = None;
        self.renderer = None;
    }
}

impl GpuView {
    /// Why the last attempt to open the graphics card failed, if it did.
    pub fn failure(&self) -> Option<&str> {
        self.failed.as_ref().map(|(e, _)| e.as_str())
    }

    /// Draws `scene` from `view` into a `w`×`h` picture.
    pub fn draw(&mut self, scene: &Scene, s: &ViewSettings, view: &OrbitView, [w, h]: [u32; 2], at: Moment) -> Result<(Image, Drawn), String> {
        let _turn = weavecraft_splat_gpu::device_turn();
        let Moment { revision, moving, highlight } = at;
        let s = s.clone().sanitized();
        let mut v = view.sanitized();
        v.fov_deg = s.fov_deg;
        let eye = v.eye();
        let stale = match &self.built {
            None => true,
            Some(b) if b.revision != revision || b.settings != s => true,
            // the eye moved: colours follow once the view rests
            Some(b) => !moving && math::len(math::sub(b.eye, eye)) > 1.0e-4,
        };
        if stale {
            let items = build_capped(scene, &s, eye, highlight, MAX_GPU_SPLATS).items;
            self.splats = items.iter().map(|p| Gaussian { pos: p.pos, scale: p.scale, rot: p.rot, color: p.color, opacity: p.opacity }).collect();
            let geometry_changed = self.built.as_ref().is_none_or(|b| b.revision != revision || b.settings.gpu_budget != s.gpu_budget);
            self.built = Some(Built { revision, settings: s.clone(), eye });
            self.generation += 1;
            if self.splats.len() > s.gpu_budget {
                // a new stream scene only when what is drawn changed, not for a recolour
                if geometry_changed || self.streamer.is_none() {
                    let cells = StreamScene::build(&self.splats, None).map_err(|e| e.to_string())?;
                    self.streamer = Some(Streamer::new(cells, s.gpu_budget));
                }
            } else {
                self.streamer = None;
            }
        }
        let opts = RenderOptions {
            width: w,
            height: h,
            background: s.background,
            antialias: s.antialias,
            mode: mode(s.transparency),
            samples: 16,
            moving,
            seed: (revision as u32).wrapping_add(1),
        };
        let gv = v.gpu_view(w, h);
        let key = 0x5E1A_0000_0000_0000 ^ self.generation;
        let r = open(&mut self.renderer, &mut self.failed, self.streamer.as_mut())?;
        let (frame, drawn) = match self.streamer.as_mut() {
            Some(st) => {
                let (frame, stats) = st.frame(r, &gv, &opts).map_err(|e| e.to_string())?;
                let mode = frame.mode;
                (frame, Drawn { mode, splats: stats.splats, streamed: true })
            }
            None => {
                r.upload_keyed(key, &self.splats).map_err(|e| e.to_string())?;
                let frame = r.render(&gv, &opts).map_err(|e| e.to_string())?;
                let mode = frame.mode;
                (frame, Drawn { mode, splats: self.splats.len(), streamed: false })
            }
        };
        if frame.px.len() != w as usize * h as usize {
            return Err("the graphics card returned a picture of the wrong size".into());
        }
        Ok((Image { width: w, height: h, px: frame.px }, drawn))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Draws on the graphics card when there is one; `None` on a machine without.
    fn try_draw(g: &mut GpuView, scene: &Scene, s: &ViewSettings) -> Option<(Image, Drawn)> {
        let view = crate::frame(scene.bounds(), s.fov_deg);
        match g.draw(scene, s, &view, [96, 64], Moment { revision: 1, moving: false, highlight: [1.0; 3] }) {
            Ok(d) => Some(d),
            Err(e) => {
                eprintln!("no graphics card here: {e}");
                None
            }
        }
    }

    #[test]
    fn the_viewer_draws_sorted_stochastic_and_streamed_and_matches_the_processor() {
        let scene = crate::demo::scene();
        let mut g = GpuView::default();
        let s = ViewSettings { show_selection: false, ..ViewSettings::default() };
        let Some((img, drawn)) = try_draw(&mut g, &scene, &s) else { return };
        assert_eq!((drawn.mode, drawn.streamed, drawn.splats), (Mode::Sorted, false, scene.splat_count()));
        // the processor's picture of the same view looks the same
        let view = crate::frame(scene.bounds(), s.fov_deg);
        let cpu = crate::render(&scene, &s, &view, 96, 64, [1.0; 3]);
        let diff: f32 = img.px.iter().zip(&cpu.px).map(|(a, b)| (0..3).map(|k| (a[k] - b[k]).abs()).sum::<f32>()).sum::<f32>() / img.px.len() as f32;
        assert!(diff < 0.1, "GPU and CPU pictures differ by {diff}");
        let stochastic = ViewSettings { transparency: Transparency::Stochastic, antialias: true, ..s.clone() };
        let (_, drawn) = try_draw(&mut g, &scene, &stochastic).expect("the graphics card stays open");
        assert_eq!(drawn.mode, Mode::Stochastic);
        // a budget smaller than the scene streams
        let small = ViewSettings { gpu_budget: 1, ..s.clone() }.sanitized();
        let big = Scene::from_cloud("big", crate::scene::testing::grid(50));
        assert!(big.splat_count() > small.gpu_budget);
        let (img, drawn) = try_draw(&mut g, &big, &small).expect("the graphics card stays open");
        assert!(drawn.streamed && drawn.splats <= small.gpu_budget, "{drawn:?}");
        assert!(img.px.iter().any(|p| p[0] > 0.05), "something is drawn");
    }
}
