//! The Capture panel (Splat workspace): photos or video frames in a folder → posed by structure
//! from motion → trained into splats, with the training controls and a live preview that turns
//! when dragged. The work runs on a thread of its own; the panel only reads its state.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use egui::{Color32, Rect, Sense, Ui, pos2, vec2};
use weavecraft_capture::{Alignment, align, alignment, load_folder, solve, start_training};
use weavecraft_sfm::Preset;
use weavecraft_splat_gpu::train::{Background, Strategy, TrainJob, TrainOptions};
use weavecraft_splat_gpu::{Gaussian, RenderOptions, View};

use crate::app::WeaveApp;

/// Where a run is.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Stage {
    #[default]
    Idle,
    Loading,
    Posing(String),
    Training,
    Done,
    Failed(String),
}

#[derive(Default)]
struct Shared {
    stage: Stage,
    job: Option<TrainJob>,
    alignment: Option<Alignment>,
    posed: usize,
    dropped: usize,
}

fn lock(m: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// The panel's settings and its running capture.
pub struct Capture {
    pub folder: String,
    pub video: bool,
    pub preset: Preset,
    pub iterations: u32,
    pub strategy: Strategy,
    pub budget: usize,
    /// 0 black, 1 white, 2 learned, 3 sky.
    pub background: usize,
    pub exposure: bool,
    pub vignette: bool,
    /// Where Save Splats writes; empty until a folder is chosen (then `<folder>/splats.ply`).
    pub save_path: String,
    shared: Arc<Mutex<Shared>>,
    orbit: f32,
    preview: Option<egui::TextureHandle>,
    preview_key: (u64, i32),
}

impl Default for Capture {
    fn default() -> Self {
        Capture {
            folder: String::new(),
            video: false,
            preset: Preset::Balanced,
            iterations: 7000,
            strategy: Strategy::Adaptive,
            budget: 1_000_000,
            background: 0,
            exposure: false,
            vignette: false,
            save_path: String::new(),
            shared: Arc::new(Mutex::new(Shared::default())),
            orbit: 0.0,
            preview: None,
            preview_key: (u64::MAX, 0),
        }
    }
}

impl Capture {
    /// The stage of the current run.
    pub fn stage(&self) -> Stage {
        lock(&self.shared).stage.clone()
    }

    fn options(&self) -> TrainOptions {
        TrainOptions {
            iterations: self.iterations.clamp(1, 1_000_000),
            strategy: self.strategy,
            budget: self.budget,
            background: match self.background {
                1 => Background::Fixed([1.0; 3]),
                2 => Background::Learned,
                3 => Background::Sky,
                _ => Background::Fixed([0.0; 3]),
            },
            exposure: self.exposure,
            vignette: self.vignette,
            densify_until: self.iterations.saturating_mul(2) / 3,
            ..TrainOptions::default()
        }
    }

    fn running(&self) -> bool {
        matches!(self.stage(), Stage::Loading | Stage::Posing(_) | Stage::Training)
    }

    /// The splats trained so far, turned upright, centred and scaled as the preview shows them;
    /// `None` before the first snapshot.
    pub fn trained(&self) -> Option<Vec<Gaussian>> {
        let s = lock(&self.shared);
        let al = s.alignment?;
        let splats = s.job.as_ref()?.state().splats?;
        Some(align(&splats, &al))
    }

    /// Starts posing and training the folder's photos, or the movie's frames, on a thread.
    pub fn start(&mut self) {
        let folder = PathBuf::from(self.folder.trim());
        if self.save_path.trim().is_empty() {
            // beside a movie file, inside a folder of photos
            let home = if folder.is_file() { folder.parent().map(PathBuf::from).unwrap_or_default() } else { folder.clone() };
            self.save_path = home.join("splats.ply").display().to_string();
        }
        let (preset, video, opts) = (self.preset, self.video, self.options());
        let shared = Arc::new(Mutex::new(Shared { stage: Stage::Loading, ..Shared::default() }));
        self.shared = Arc::clone(&shared);
        self.preview_key = (u64::MAX, 0);
        let spawned = std::thread::Builder::new().name("capture".into()).spawn(move || {
            let photos = match photos(&folder) {
                Ok(p) => p,
                Err(e) => {
                    lock(&shared).stage = Stage::Failed(e);
                    return;
                }
            };
            // a movie's frames are one moving camera's, whatever the tick box says
            let video = video || folder.is_file();
            let posed = solve(&photos, preset, video, &mut |p| {
                let step = match p.stage {
                    weavecraft_sfm::Stage::Features => tl!("finding features"),
                    weavecraft_sfm::Stage::Matching => tl!("matching photos"),
                    weavecraft_sfm::Stage::Solving | weavecraft_sfm::Stage::Done => tl!("solving the cameras"),
                };
                lock(&shared).stage = Stage::Posing(tlf!("{step}, {done} of {total}", step = step, done = p.done, total = p.total));
                true
            });
            let posed = match posed {
                Ok(p) => p,
                Err(e) => {
                    lock(&shared).stage = Stage::Failed(e.to_string());
                    return;
                }
            };
            let al = alignment(&posed.images.iter().map(|i| i.camera).collect::<Vec<_>>());
            let job = start_training(&posed, opts, 50);
            let mut s = lock(&shared);
            s.posed = posed.images.len();
            s.dropped = posed.dropped.len();
            s.alignment = Some(al);
            s.job = Some(job);
            s.stage = Stage::Training;
        });
        if spawned.is_err() {
            lock(&self.shared).stage = Stage::Failed(tl!("Could not start the capture.").to_string());
        }
    }
}

/// The preview view: turned `orbit` degrees around the vertical axis, tilted a little.
fn view(w: u32, h: u32, orbit: f32) -> View {
    let (s, c) = orbit.to_radians().sin_cos();
    let (st, ct) = 15f32.to_radians().sin_cos();
    let m = [[c, 0.0, s], [st * s, ct, -st * c], [-ct * s, st, ct * c]];
    View::orbit(m, w, h, 2.5, 50.0)
}

fn render_preview(splats: &[Gaussian], key: u64, w: u32, h: u32, orbit: f32) -> Option<egui::ColorImage> {
    let opts = RenderOptions { width: w, height: h, background: 0.08, ..RenderOptions::default() };
    let frame = weavecraft_splat_gpu::with_shared(|r| {
        r.upload_keyed(key, splats)?;
        r.render(&view(w, h, orbit), &opts)
    })
    .ok()?;
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0) as u8;
    let px: Vec<Color32> = frame.px.iter().map(|p| Color32::from_rgb(byte(p[0]), byte(p[1]), byte(p[2]))).collect();
    Some(egui::ColorImage::new([w as usize, h as usize], px))
}

fn labelled_value<T: egui::emath::Numeric>(ui: &mut Ui, label: &str, value: &mut T, range: std::ops::RangeInclusive<T>) -> egui::Response {
    ui.horizontal(|ui| {
        let l = ui.label(label).id;
        ui.add(egui::DragValue::new(value).range(range)).labelled_by(l)
    })
    .inner
}

/// A key for the preview upload: the job's snapshot, apart from every other upload.
const PREVIEW_KEY: u64 = 0xC4F7_0000_0000_0000;

/// The panel body.
pub fn show(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let c = &mut app.capture;
    let running = c.running();
    // what the save row asks for, done once the panel is drawn
    let mut save = false;
    let mut open = false;
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        ui.add_enabled_ui(!running, |ui| {
            let l = ui.label(tl!("Photos or movie")).id;
            ui.horizontal(|ui| {
                let w = (ui.available_width() - 80.0).max(60.0);
                ui.add(egui::TextEdit::singleline(&mut c.folder).hint_text(tl!("A folder of photos or frames, or a movie file")).desired_width(w))
                    .labelled_by(l)
                    .on_hover_text(tl!("A movie file (ProRes or Motion JPEG) gives up to 300 frames spread over its length."));
                crate::browse::button(ui, "capture-photos", crate::browse::Pick::Folder, &mut c.folder);
            });
            ui.checkbox(&mut c.video, tl!("Frames from a video"));
            ui.horizontal(|ui| {
                ui.label(tl!("Pose quality"));
                for (p, name) in [(Preset::Fast, tl!("Fast")), (Preset::Balanced, tl!("Balanced")), (Preset::Accurate, tl!("Accurate"))] {
                    ui.radio_value(&mut c.preset, p, name);
                }
            });
            labelled_value(ui, tl!("Iterations"), &mut c.iterations, 100..=200_000);
            ui.horizontal(|ui| {
                ui.label(tl!("Background"));
                for (k, name) in [tl!("Black"), tl!("White"), tl!("Learned"), tl!("Sky")].into_iter().enumerate() {
                    ui.radio_value(&mut c.background, k, name);
                }
            });
            ui.checkbox(&mut c.exposure, tl!("Even out exposure between photos"));
            ui.checkbox(&mut c.vignette, tl!("Remove lens vignetting"));
            ui.label(
                egui::RichText::new(tl!("Transparent pixels in PNG photos are masks: people, sky or anything painted out is left out of training."))
                    .color(pal.weak),
            );
        });
        // these two also change a running training
        let control = lock(&c.shared).job.as_ref().map(|j| j.control().clone());
        ui.horizontal(|ui| {
            ui.label(tl!("Densify"));
            let a = ui.radio_value(&mut c.strategy, Strategy::Adaptive, tl!("Clone and split"));
            let b = ui.radio_value(&mut c.strategy, Strategy::Relocate, tl!("Relocate"));
            if (a.changed() || b.changed())
                && let Some(ctl) = &control
            {
                ctl.set_strategy(c.strategy);
            }
        });
        if labelled_value(ui, tl!("Splat budget"), &mut c.budget, 1000..=30_000_000).changed()
            && let Some(ctl) = &control
        {
            ctl.set_budget(c.budget);
        }
        ui.horizontal(|ui| {
            if !running {
                let ready = !c.folder.trim().is_empty();
                if ui.add_enabled(ready, egui::Button::new(tl!("Pose and train"))).clicked() {
                    c.start();
                }
            } else if let Some(ctl) = &control {
                let label = if ctl.paused() { tl!("Resume") } else { tl!("Pause") };
                if ui.button(label).clicked() {
                    ctl.set_paused(!ctl.paused());
                }
                if ui.button(tl!("Stop")).clicked() {
                    ctl.stop();
                }
            }
        });
        let (stage, state, posed, dropped, al) = {
            let s = lock(&c.shared);
            (s.stage.clone(), s.job.as_ref().map(TrainJob::state), s.posed, s.dropped, s.alignment)
        };
        let text = match &stage {
            Stage::Idle => tl!("Choose a folder or a movie, then Pose and train.").to_string(),
            Stage::Loading => tl!("Loading photos…").to_string(),
            Stage::Posing(m) => tlf!("Posing: {progress}", progress = m),
            Stage::Training => tlf!("{posed} photos posed, {dropped} left out (blurred or repeated)", posed = posed, dropped = dropped),
            Stage::Done => tl!("Done.").to_string(),
            Stage::Failed(e) => e.clone(),
        };
        ui.label(egui::RichText::new(text).color(if matches!(stage, Stage::Failed(_)) { pal.text } else { pal.weak }));
        if let Some(st) = &state {
            let p = st.progress;
            let frac = p.iteration as f32 / p.iterations.max(1) as f32;
            ui.add(egui::ProgressBar::new(frac).text(tlf!("{it} of {all}", it = p.iteration, all = p.iterations)));
            let device = if p.on_gpu { tl!("GPU") } else { tl!("CPU") };
            ui.label(tlf!("Loss {loss}, {splats} splats, on the {device}", loss = format!("{:.4}", p.loss), splats = p.splats, device = device));
            if st.finished && stage == Stage::Training {
                lock(&c.shared).stage = match &st.error {
                    Some(e) => Stage::Failed(e.clone()),
                    None => Stage::Done,
                };
            }
        }
        // live preview: drag to turn it
        let side = ui.available_width().max(64.0);
        let (rect, resp) = ui.allocate_exact_size(vec2(side, side * 0.6), Sense::drag());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, tl!("Training preview")));
        if resp.dragged() {
            c.orbit += resp.drag_delta().x * 0.5;
        }
        ui.painter().rect_filled(rect, 4.0, pal.sunken);
        if let (Some(st), Some(al)) = (&state, al)
            && let Some(splats) = &st.splats
        {
            let key = (st.version, c.orbit.round() as i32);
            if key != c.preview_key {
                let (w, h) = ((rect.width() as u32).clamp(32, 640), (rect.height() as u32).clamp(32, 480));
                let aligned = align(splats, &al);
                if let Some(img) = render_preview(&aligned, PREVIEW_KEY ^ st.version, w, h, c.orbit) {
                    c.preview = Some(ui.ctx().load_texture("capture preview", img, egui::TextureOptions::LINEAR));
                }
                c.preview_key = key;
            }
        }
        match &c.preview {
            Some(tex) => {
                ui.painter().image(tex.id(), rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            }
            None => {
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    tl!("The trained splats appear here."),
                    egui::TextStyle::Body.resolve(ui.style()),
                    pal.weak,
                );
            }
        }
        // keeping the result: a file, or the Splat View (and its exports) straight away
        ui.add_space(6.0);
        let have = state.as_ref().is_some_and(|st| st.splats.is_some());
        let l = ui.label(tl!("Save splats to")).id;
        ui.horizontal(|ui| {
            let w = (ui.available_width() - 80.0).max(60.0);
            ui.add(egui::TextEdit::singleline(&mut c.save_path).hint_text(tl!("A .ply, .compressed.ply, .spz or .glb file")).desired_width(w)).labelled_by(l);
            crate::browse::button(ui, "capture-save", crate::browse::Pick::Save, &mut c.save_path);
        });
        ui.horizontal(|ui| {
            let ready = have && !c.save_path.trim().is_empty();
            save = ui
                .add_enabled(ready, egui::Button::new(tl!("Save Splats")))
                .on_hover_text(tl!("Writes the splats trained so far; the file name picks the format"))
                .on_disabled_hover_text(tl!("Nothing is trained yet, or no file is named"))
                .clicked();
            open = ui
                .add_enabled(have, egui::Button::new(tl!("Open in Splat View")))
                .on_hover_text(tl!("Shows the splats trained so far as the Splat View's scene, to edit and export"))
                .on_disabled_hover_text(tl!("Nothing is trained yet"))
                .clicked();
        });
        if running && have {
            ui.label(egui::RichText::new(tl!("Training is still running: this saves the splats as they are now.")).color(pal.weak));
        }
    });
    if save || open {
        let Some(splats) = app.capture.trained() else {
            app.status = tl!("Nothing is trained yet").to_string();
            return;
        };
        if save {
            let path = PathBuf::from(app.capture.save_path.trim());
            app.status = match weavecraft_capture::save(&splats, &path) {
                Ok((format, count)) => tlf!("Saved {count} splats to {file} as {format}", count = count, file = path.display(), format = format),
                Err(e) => tlf!("Splats not saved: {error}", error = e),
            };
        }
        if open {
            let cloud = weavecraft_capture::to_cloud(&splats);
            let count = cloud.len();
            app.splat.set_scene(weavecraft_splat::Scene::from_cloud(tl!("Captured Splats"), cloud));
            app.status = tlf!("{count} trained splats are now the Splat View's scene", count = count);
        }
    }
}

/// The photos `path` names: a folder's pictures, or frames spread over a movie file.
pub(crate) fn photos(path: &std::path::Path) -> Result<Vec<weavecraft_capture::Photo>, String> {
    if !path.is_file() {
        return load_folder(path, 1600).map_err(|e| e.to_string());
    }
    let movie = weavecraft_nodes::movie::Movie::open(path)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("movie");
    weavecraft_capture::movie_photos(name, movie.frames, 1600, |k| movie.frame(k).map(|i| (i.width, i.height, i.to_rgba8()))).map_err(|e| e.to_string())
}
