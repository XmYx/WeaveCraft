//! Windows over the app and the ways files come in: opening a file (a `.weave`, a render that
//! carries its graph, or a package), rendering to files, packaging the project and the missing
//! models notice. Dropping a file on the window does what Open does.

use std::path::{Path, PathBuf};

use egui::{Context, Ui};
use weavecraft_media::{carry, models, package, render, sequence};

use crate::app::WeaveApp;
use crate::browse::Pick;
use crate::state::{Dialog, Job};

/// The most bytes read from a dropped or opened file.
const MAX_OPEN_BYTES: u64 = 256 << 20;

fn read_bounded(path: &Path) -> Result<Vec<u8>, String> {
    use std::io::Read as _;
    let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut bytes = Vec::new();
    f.take(MAX_OPEN_BYTES + 1).read_to_end(&mut bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() as u64 > MAX_OPEN_BYTES {
        return Err(tl!("That file is too large").to_string());
    }
    Ok(bytes)
}

impl WeaveApp {
    /// Opens a file: a `.weave` document, a PNG or WAV that a WeaveCraft render wrote (the graph
    /// it carries comes back as a new unsaved document) or a package (unpacked beside itself).
    pub fn open_path(&mut self, path: &Path) {
        let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
        let result: Result<(weavecraft_engine::Session, String), String> = match ext.as_str() {
            "weave" => weavecraft_engine::Session::open(path).map(|s| (s, tlf!("Opened {file}", file = path.display()))).map_err(|e| e.to_string()),
            "zip" => {
                let dir = path.with_extension("");
                package::unpackage(path, &dir).and_then(|p| {
                    weavecraft_engine::Session::open(&p).map(|s| (s, tlf!("Unpacked into {folder}", folder = dir.display()))).map_err(|e| e.to_string())
                })
            }
            _ => read_bounded(path).and_then(|b| self.session_from_bytes(&b, &path.display().to_string())),
        };
        self.finish_open(result);
    }

    /// Opens the graph a file's bytes carry.
    #[cfg(test)]
    pub fn open_bytes(&mut self, bytes: &[u8], name: &str) {
        let r = self.session_from_bytes(bytes, name);
        self.finish_open(r);
    }

    fn session_from_bytes(&self, bytes: &[u8], name: &str) -> Result<(weavecraft_engine::Session, String), String> {
        let doc = carry::extract_document(bytes).map_err(|e| format!("{name}: {e}"))?;
        let s = weavecraft_engine::Session::from_document(doc).map_err(|e| e.to_string())?;
        Ok((s, tlf!("Restored the graph from {file}", file = name)))
    }

    fn finish_open(&mut self, r: Result<(weavecraft_engine::Session, String), String>) {
        match r {
            Ok((s, msg)) => {
                self.workspace = s.document().workspace;
                self.session = s;
                self.rewind();
                self.graph = crate::graph_view::GraphView::default();
                self.selected = None;
                self.status = msg;
                if let Some(p) = self.session.path().map(std::path::Path::to_path_buf) {
                    self.after_open(&p);
                }
                self.ui.models_told = false;
                self.check_models();
            }
            Err(e) => self.status = e,
        }
    }

    /// The models the document needs and the machine lacks (nothing is fetched here).
    pub fn missing_models(&self) -> Vec<models::Needed> {
        models::missing(self.session.document(), weavecraft_ai::runtime())
    }

    /// Opens the models window once per document when something is missing.
    pub fn check_models(&mut self) {
        if !self.ui.models_told && !self.missing_models().is_empty() {
            self.ui.models_told = true;
            self.ui.dialog = Dialog::Models;
        }
    }

    /// Reads files dropped on the window.
    pub fn handle_drops(&mut self, ctx: &Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        if let Some(f) = dropped.into_iter().next() {
            // a dropped file replaces the document: ask first when there are unsaved changes
            let path = f.path().to_path_buf();
            self.guarded(ctx, crate::state::Pending::Open(path));
        }
    }
}

/// Polls the render job; call every frame.
pub fn poll_render(app: &mut WeaveApp, ctx: &Context) {
    let Some(job) = app.ui.render.job.as_mut() else { return };
    match job.poll() {
        Some(Ok(report)) => {
            app.status = match report.get("fps") {
                Some(_) => tlf!(
                    "Rendered {frames} frames at {speed} times real time",
                    frames = report["frames"],
                    speed = format!("{:.1}", report["speed"].as_f64().unwrap_or(0.0))
                ),
                None => tlf!("Rendered {samples} samples", samples = report["samples"]),
            };
            app.ui.render.job = None;
        }
        Some(Err(e)) => {
            app.status = tlf!("Render failed: {error}", error = e);
            app.ui.render.job = None;
        }
        None => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
    }
}

/// Starts recording the live picture, or stops and closes the files.
pub fn toggle_record(app: &mut WeaveApp) {
    if let Some(rec) = app.ui.render.recorder.take() {
        let (written, dropped) = (rec.written(), rec.dropped());
        app.status = match rec.stop() {
            Ok(Some(p)) if dropped > 0 => {
                tlf!("Recorded {frames} frames to {file}; {dropped} were skipped to keep up", frames = written, file = p.display(), dropped = dropped)
            }
            Ok(Some(p)) => tlf!("Recorded {frames} frames to {file}", frames = written, file = p.display()),
            Ok(None) => tl!("Recording stopped; no frames were recorded").to_string(),
            Err(e) => tlf!("Recording failed: {error}", error = e),
        };
        return;
    }
    if app.ui.render.record_path.trim().is_empty() {
        app.ui.render.record_path = home().join("weavecraft-recording").display().to_string();
    }
    let fps = app.session.document().transport.frame_rate;
    let path = PathBuf::from(app.ui.render.record_path.trim());
    match sequence::Recorder::start(&path, app.ui.render.record_format, fps) {
        Ok(r) => {
            app.ui.render.recorder = Some(r);
            app.ui.render.record_seen = app.runner.frames();
            app.status = tlf!("Recording to {file}", file = path.display());
        }
        Err(e) => app.status = tlf!("Recording not started: {error}", error = e),
    }
}

/// Hands each new live picture to the recorder; a failed write stops it. Call every frame.
pub fn poll_record(app: &mut WeaveApp, ctx: &Context) {
    let Some(rec) = app.ui.render.recorder.as_mut() else { return };
    if let Some(e) = rec.problem() {
        app.ui.render.recorder = None;
        app.status = tlf!("Recording stopped: {error}", error = e);
        return;
    }
    let now = app.runner.frames();
    if now != app.ui.render.record_seen {
        app.ui.render.record_seen = now;
        if let Some(img) = app.runner.frame() {
            rec.push(img.clone());
        }
    }
    ctx.request_repaint();
}

/// The Render to Files window's body: what to render, where, and the progress.
fn render_body(app: &mut WeaveApp, ui: &mut Ui) {
    let r = &mut app.ui.render;
    // the first time the window opens, both files get a place in the home folder
    if r.wav.is_empty() && r.png.is_empty() {
        r.wav = home().join("weavecraft-render.wav").display().to_string();
        r.png = home().join("weavecraft-render.png").display().to_string();
    }
    ui.horizontal(|ui| {
        let l = ui.label(tl!("Length (s)")).id;
        ui.add(egui::DragValue::new(&mut r.seconds).range(0.1..=sequence::MAX_SECONDS).speed(0.1)).labelled_by(l);
    });
    path_field(ui, tl!("Sound file"), &mut r.wav, tl!("Where to write the .wav"), Pick::Save);
    let name = |f: Option<sequence::PictureFormat>| match f {
        None => tl!("Last frame (PNG)"),
        Some(f) => tl!(f.label()),
    };
    egui::ComboBox::from_label(tl!("Pictures")).selected_text(name(r.format)).show_ui(ui, |ui| {
        for f in std::iter::once(None).chain(sequence::PictureFormat::ALL.into_iter().map(Some)) {
            ui.selectable_value(&mut r.format, f, name(f));
        }
    });
    if r.format.is_some() {
        ui.horizontal(|ui| {
            let l = ui.label(tl!("Frames per second")).id;
            ui.add(egui::DragValue::new(&mut r.fps).range(1.0..=240.0).speed(0.1)).labelled_by(l);
        });
        ui.label(tl!("Every frame is computed, however long it takes, so nothing is dropped; numbered files go next to the name given."));
    }
    let hint = if r.format == Some(sequence::PictureFormat::ProRes) { tl!("Where to write the .mov") } else { tl!("Where to write the pictures") };
    path_field(ui, tl!("Picture file"), &mut r.png, hint, Pick::Save);
    ui.checkbox(&mut r.embed, tl!("Keep the graph inside the files"));
    let busy = r.job.is_some();
    ui.horizontal(|ui| {
        if ui.add_enabled(!busy, egui::Button::new(tl!("Render"))).clicked() {
            let doc = app.session.document().clone();
            let (secs, embed, fps, format) = (r.seconds, r.embed, r.fps, r.format);
            let wav = non_empty(&r.wav);
            let png = non_empty(&r.png);
            r.cancel.store(false, std::sync::atomic::Ordering::Relaxed);
            let cancel = r.cancel.clone();
            r.job = Some(match format {
                None => Job::spawn(1, move |_| render::render_files(&doc, secs, wav.as_deref(), png.as_deref(), embed)),
                Some(f) => {
                    let total = (secs * fps).round().max(1.0) as usize;
                    let opts = sequence::SequenceOptions { seconds: secs, fps, pictures: png.map(|p| (p, f)), wav, embed };
                    Job::spawn(total, move |done| sequence::render_sequence(&doc, &opts, &done, &cancel))
                }
            });
            app.status = tl!("Rendering").to_string();
        }
        if let Some(job) = r.job.as_ref() {
            ui.add(egui::ProgressBar::new(job.fraction()).desired_width(160.0).show_percentage());
            if ui.button(tl!("Cancel Render")).clicked() {
                r.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
    });
    ui.separator();
    ui.label(tl!("Record the live picture while the show runs:"));
    let r = &mut app.ui.render;
    egui::ComboBox::from_label(tl!("Record as")).selected_text(tl!(r.record_format.label())).show_ui(ui, |ui| {
        for f in sequence::PictureFormat::ALL {
            ui.selectable_value(&mut r.record_format, f, tl!(f.label()));
        }
    });
    let recording = r.recorder.is_some();
    if r.record_path.is_empty() {
        r.record_path = home().join("weavecraft-recording").display().to_string();
    }
    path_field(ui, tl!("Recording file"), &mut r.record_path, tl!("Where to write the recording"), Pick::Save);
    let label = if recording { tl!("Stop Recording") } else { tl!("Start Recording") };
    if ui.button(label).clicked() {
        toggle_record(app);
    }
    if let Some(rec) = app.ui.render.recorder.as_ref() {
        ui.label(tlf!("Recording: {frames} frames written, {dropped} skipped", frames = rec.written(), dropped = rec.dropped()));
    }
}

/// Polls the model download; call every frame.
pub fn poll_models(app: &mut WeaveApp, ctx: &Context) {
    let Some(job) = app.ui.models_job.as_mut() else { return };
    match job.poll() {
        Some(Ok(got)) => {
            app.status = tlf!("Downloaded {count} models", count = got.len());
            app.ui.models_job = None;
        }
        Some(Err(e)) => {
            app.status = tlf!("Models not downloaded: {error}", error = e);
            app.ui.models_job = None;
        }
        None => ctx.request_repaint_after(std::time::Duration::from_millis(200)),
    }
}

fn path_field(ui: &mut Ui, label: &str, value: &mut String, hint: &str, pick: Pick) {
    ui.horizontal(|ui| {
        let l = ui.label(label).id;
        ui.add(egui::TextEdit::singleline(value).hint_text(hint).desired_width(320.0)).labelled_by(l);
        crate::browse::button(ui, label, pick, value);
    });
}

pub(crate) fn home() -> PathBuf {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from).unwrap_or_default()
}

/// The open dialog, whichever is up.
pub fn show(app: &mut WeaveApp, ctx: &Context) {
    app.handle_drops(ctx);
    poll_render(app, ctx);
    poll_record(app, ctx);
    poll_models(app, ctx);
    crate::foley_panels::poll_batch(app, ctx);
    crate::sound_library::poll(app, ctx);
    let mut dialog = app.ui.dialog;
    let mut open = dialog != Dialog::None;
    let title = match dialog {
        Dialog::None => return,
        Dialog::Open => tl!("Open File"),
        Dialog::Render => tl!("Render to Files"),
        Dialog::Package => tl!("Package Project"),
        Dialog::Models => tl!("Models Needed"),
        Dialog::AiModels => tl!("AI Models"),
        Dialog::SaveAs => tl!("Save As"),
        Dialog::Unsaved => tl!("Unsaved Changes"),
    };
    // what the two save windows decide, done after the window is drawn
    let mut proceed = false;
    let mut drop_pending = false;
    egui::Window::new(title)
        .id(egui::Id::unique("weavecraft-dialog"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| match dialog {
            Dialog::Open => {
                ui.label(tl!("A .weave file, a rendered .png or .wav that carries its graph, or a package .zip. You can also drop the file on the window."));
                path_field(ui, tl!("File"), &mut app.ui.open_path, tl!("Path to a file"), Pick::Open);
                if ui.button(tl!("Open")).clicked() {
                    let p = PathBuf::from(app.ui.open_path.trim());
                    app.ui.dialog = Dialog::None;
                    // asks first when the document has unsaved changes
                    app.guarded(ctx, crate::state::Pending::Open(p));
                    dialog = app.ui.dialog;
                }
            }
            Dialog::Render => render_body(app, ui),
            Dialog::Package => {
                if app.ui.package_path.is_empty() {
                    app.ui.package_path = home().join("weavecraft-project.zip").display().to_string();
                }
                ui.label(tl!("The document and every media file it lists, in one zip for another machine."));
                path_field(ui, tl!("Package file"), &mut app.ui.package_path, tl!("Where to write the .zip"), Pick::Save);
                if ui.button(tl!("Package")).clicked() {
                    let base = app.session.path().and_then(Path::parent).map(Path::to_path_buf).unwrap_or_default();
                    app.status = match package::package_with(
                        app.session.document(),
                        &base,
                        Path::new(app.ui.package_path.trim()),
                        app.session.path().map(package::kept_folder).as_deref(),
                    ) {
                        Ok(r) if r.missing.is_empty() => tlf!("Packaged {files} files", files = r.files),
                        Ok(r) => tlf!("Packaged {files} files; missing media: {names}", files = r.files, names = r.missing.join(", ")),
                        Err(e) => tlf!("Not packaged: {error}", error = e),
                    };
                    dialog = Dialog::None;
                }
            }
            Dialog::Models => {
                let missing = app.missing_models();
                let busy = app.ui.models_job.is_some();
                if missing.is_empty() && !busy {
                    ui.label(tl!("Every model this document needs is installed."));
                } else {
                    ui.label(tl!("This document uses models that are not ready on this machine:"));
                    let mut total = 0u64;
                    for n in &missing {
                        if n.downloadable() {
                            total += n.card.bytes();
                        }
                        let line = match &n.status {
                            weavecraft_ai::ModelStatus::Missing { .. } => tlf!("{size} MB", size = n.card.megabytes()),
                            weavecraft_ai::ModelStatus::NoStore => tl!("no model folder").to_string(),
                            weavecraft_ai::ModelStatus::NeedsLicence => tl!("licence not accepted").to_string(),
                            weavecraft_ai::ModelStatus::NoEngine => tl!("no engine in this build").to_string(),
                            weavecraft_ai::ModelStatus::Refused(why) => tlf!("not offered: {why}", why = why),
                            weavecraft_ai::ModelStatus::Ready => tl!("ready").to_string(),
                        };
                        ui.label(format!("• {} ({line}, {}, {})", tl!(n.card.label), n.card.licence, n.card.source));
                    }
                    if total > 0 {
                        ui.label(tl!("Nothing is downloaded until you say so."));
                    }
                    ui.horizontal(|ui| {
                        if total > 0 && ui.add_enabled(!busy, egui::Button::new(tlf!("Download ({size} MB)", size = total / 1_000_000))).clicked() {
                            let doc = app.session.document().clone();
                            let count = missing.iter().filter(|n| n.downloadable()).count();
                            app.ui.models_cancel.store(false, std::sync::atomic::Ordering::Relaxed);
                            let cancel = app.ui.models_cancel.clone();
                            app.ui.models_job = Some(Job::spawn(count, move |progress| {
                                let on = |_: &weavecraft_ai::ModelCard, d: weavecraft_ai::Download| {
                                    if matches!(d, weavecraft_ai::Download::Done) {
                                        progress.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                    }
                                };
                                models::fetch_missing(&doc, weavecraft_ai::runtime(), Some(models::Consent::granted_by_user()), &on, &|| {
                                    !cancel.load(std::sync::atomic::Ordering::Relaxed)
                                })
                            }));
                            app.status = tl!("Downloading models").to_string();
                        }
                        if busy {
                            ui.spinner();
                            if ui.button(tl!("Cancel")).clicked() {
                                app.ui.models_cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                            }
                        } else if ui.button(tl!("Not Now")).clicked() {
                            dialog = Dialog::None;
                        }
                        if missing.iter().any(|n| matches!(n.status, weavecraft_ai::ModelStatus::NeedsLicence))
                            && ui.button(tl!("AI Models…")).on_hover_text(tl!("Read and accept a restricted model's licence")).clicked()
                        {
                            dialog = Dialog::AiModels;
                        }
                    });
                }
            }
            Dialog::AiModels => {
                if crate::ai_models::body(app, ui) {
                    dialog = Dialog::None;
                }
            }
            Dialog::SaveAs => {
                ui.label(tl!("The document is written to this file, which becomes its file. A name without an extension gets .weave."));
                path_field(ui, tl!("Document file"), &mut app.ui.save_path, tl!("Where to write the .weave"), Pick::Save);
                let typed = app.ui.save_path.trim().to_string();
                let target = PathBuf::from(&typed);
                let target = if !typed.is_empty() && target.extension().is_none() { target.with_extension("weave") } else { target };
                let replaces = target.is_file() && app.session.path() != Some(target.as_path());
                if replaces {
                    ui.label(tlf!("{file} exists: saving replaces it.", file = target.display()));
                }
                ui.horizontal(|ui| {
                    if ui.add_enabled(!typed.is_empty(), egui::Button::new(tl!("Save Document"))).clicked() && app.save_as(&target) {
                        dialog = Dialog::None;
                        proceed = true;
                    }
                    if ui.button(tl!("Cancel")).clicked() {
                        dialog = Dialog::None;
                        drop_pending = true;
                    }
                });
            }
            Dialog::Unsaved => {
                let what = match &app.ui.pending {
                    Some(crate::state::Pending::Close) => tl!("Closing the window"),
                    Some(crate::state::Pending::Open(_)) => tl!("Opening another file"),
                    _ => tl!("Starting a new document"),
                };
                ui.label(tlf!("{action} would lose the changes to {title} that are not saved.", action = what, title = app.session.document().title));
                ui.horizontal(|ui| {
                    if ui.button(tl!("Save Changes")).clicked() {
                        if app.session.path().is_some() {
                            app.save();
                            if !app.session.is_dirty() {
                                dialog = Dialog::None;
                                proceed = true;
                            }
                        } else {
                            // no file yet: ask where, and go on from there once it is written
                            app.ask_save_as();
                            dialog = Dialog::SaveAs;
                        }
                    }
                    if ui.button(tl!("Discard Changes")).clicked() {
                        dialog = Dialog::None;
                        proceed = true;
                    }
                    if ui.button(tl!("Keep Editing")).clicked() {
                        dialog = Dialog::None;
                        drop_pending = true;
                    }
                });
            }
            Dialog::None => {}
        });
    if !open {
        // closed by its close box: nothing goes ahead
        if matches!(dialog, Dialog::SaveAs | Dialog::Unsaved) {
            drop_pending = true;
        }
        dialog = Dialog::None;
    }
    app.ui.dialog = dialog;
    if drop_pending {
        app.ui.pending = None;
    } else if proceed && let Some(then) = app.ui.pending.take() {
        app.proceed(ctx, then);
    }
}

fn non_empty(s: &str) -> Option<PathBuf> {
    let t = s.trim();
    (!t.is_empty()).then(|| PathBuf::from(t))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_paths_are_nothing() {
        assert_eq!(non_empty("  "), None);
        assert_eq!(non_empty(" a.wav "), Some(PathBuf::from("a.wav")));
    }
}
