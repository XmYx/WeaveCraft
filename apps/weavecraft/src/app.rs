//! The window: the top bar (app mark, menus and the workspace switcher), the toolbar under it (file,
//! history, transport and the searches as icon buttons), the dock of the current workspace, and
//! the status bar. All document changes go through the engine's
//! commands; the workspace switch is view state and is not an undo step.
//!
//! The app owns a [`Runner`] over the document. While playing it advances by the time each frame
//! took, so the preview, the scope and the inspector's output values are live; every applied,
//! undone or redone command recompiles it, keeping running nodes' state. With audio on (the
//! Devices pane, `audio_io`), the real-time host plays the document on the output device and
//! every edit reaches it as a plan swap at a block boundary; otherwise sound is drawn, not heard.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use egui::{Color32, Sense, Stroke, vec2};
use weavecraft_core::Workspace;
use weavecraft_engine::{Applied, Command, Session};
use weavecraft_graph::NodeId;
use weavecraft_sched::Runner;

use crate::Cli;
use crate::dock::Docks;
use crate::theme::Theme;

/// The top bar's height.
pub const TOP_BAR_H: f32 = 32.0;
/// The toolbar's height, under the top bar.
pub const TOOLBAR_H: f32 = 30.0;

pub struct WeaveApp {
    pub session: Session,
    pub workspace: Workspace,
    pub docks: Docks,
    pub light: bool,
    pub theme: Theme,
    /// The last message for the status bar.
    pub status: String,
    /// The engine running the document.
    pub runner: Runner,
    pub playing: bool,
    pub selected: Option<NodeId>,
    pub graph: crate::graph_view::GraphView,
    /// The Splat workspace's scene, viewer and edit history.
    pub splat: crate::splat_view::SplatUi,
    /// The Spectral workspace's recording and spectrogram.
    pub spectral: crate::spectral::SpectralView,
    /// The Spectral workspace's batch of files.
    pub batch: crate::batch_ui::Batch,
    /// The Spectrogram's transcript.
    pub words: crate::words_ui::Words,
    /// The Notes pane's scale, tempo and chord tools.
    pub notes_tools: crate::notes_tools::NotesTools,
    /// The Notes pane's chords mode.
    pub poly: crate::poly_view::PolyEditor,
    /// The Notes pane's other tracks and guide.
    pub tracks: crate::tracks_view::Tracks,
    /// The Spectrogram's wide file.
    pub wide: crate::wide_ui::Wide,
    /// The node library's search text.
    pub lib_filter: String,
    /// The Capture panel: photos to splats.
    pub capture: crate::capture_panel::Capture,
    /// Whether the Footage view draws the tracks.
    pub footage_overlay: bool,
    /// What the console, monitor, dashboard, morph pad and Foley panels keep.
    pub ui: crate::state::UiState,
    /// The Spectral workspace's clip, notes and stems.
    pub clip: crate::clip::ClipState,
    /// The Stems pane's spectrogram texture and what it shows.
    pub clip_spec: Option<((usize, usize, bool), egui::TextureHandle)>,
    /// The audio devices and, while audio is on, the real-time host.
    pub audio: crate::audio_io::AudioIo,
    /// The cameras feeding the live video sources.
    pub video: crate::audio_io::VideoIo,
    /// Hands mode: the tracked hands, their cursors and the gesture reader.
    pub hands: crate::hands::Hands,
    preview: Option<egui::TextureHandle>,
    preview_frame: u64,
    screenshot: Option<PathBuf>,
    frames_until_shot: u32,
    shot_done: Arc<AtomicBool>,
}

impl WeaveApp {
    pub fn new(cc: &eframe::CreationContext<'_>, cli: Cli) -> Self {
        if let Err(e) = crate::framework::install(&cc.egui_ctx) {
            log::error!("{e}");
        }
        Self::with_context(&cc.egui_ctx, cli)
    }

    /// The app on a context: the desktop window's, or a test's (the runtime installed first).
    pub fn with_context(ctx: &egui::Context, cli: Cli) -> Self {
        crate::i18n::install_fonts(ctx);
        // screenshots and tests show the defaults, whatever this machine has chosen
        let isolated = cli.screenshot.is_some() || cfg!(test);
        let theme = Theme::load(isolated, cli.theme.as_deref());
        let light = cli.light || (!isolated && theme.start_light);
        theme.apply(ctx, light);
        let (session, mut status) = match (&cli.file, &cli.template) {
            (Some(p), _) => match Session::open(p) {
                Ok(s) => (s, tlf!("Opened {file}", file = p.display())),
                Err(e) => (Session::new(tl!("Untitled")), tlf!("Could not open {file}: {error}", file = p.display(), error = e)),
            },
            (None, Some(id)) => match weavecraft_nodes::demos::template(id).map(Session::from_document) {
                Some(Ok(s)) => (s, tlf!("New from template: {name}", name = id)),
                _ => (Session::new(tl!("Untitled")), tlf!("No template {name}", name = id)),
            },
            (None, None) => (Session::new(tl!("Untitled")), tl!("Ready").to_string()),
        };
        let mut splat = crate::splat_view::SplatUi::default();
        let mut workspace = if cli.edit.is_some() { Workspace::Spectral } else { cli.workspace.unwrap_or(session.document().workspace) };
        if let Some(p) = &cli.splat {
            workspace = cli.workspace.unwrap_or(Workspace::Splat);
            match splat.open(p) {
                Ok(()) => status = tlf!("Opened {file}", file = p.display()),
                Err(e) => status = tlf!("Could not open {file}: {error}", file = p.display(), error = e),
            }
        } else if cli.template.as_deref() == Some("splat") {
            splat.load_sample();
        }
        let mut runner = Runner::new(session.document(), weavecraft_sched::DEFAULT_BLOCK);
        runner.set_capture(false);
        let mut spectral = crate::spectral::SpectralView::new();
        if !isolated {
            spectral.set_store(crate::store::dir());
        }
        if let Some(req) = &cli.edit {
            status = Self::open_for_host(&mut spectral, req);
        }
        if cli.play {
            // a screenshot shows the graph already running
            let record = workspace == Workspace::Spectral;
            runner.set_probe(record.then_some(None));
            runner.run_for(1.5);
            if record {
                spectral.ingest(&runner.take_probe(), runner.sample_rate());
            }
        }
        // the user's own keys (none in screenshots and tests)
        crate::keys::load(if isolated { None } else { crate::store::dir() }.as_deref());
        let backdrop = cli.backdrop;
        let (cli_app, cli_panel) = (cli.app, cli.panel);
        let mut app = WeaveApp {
            session,
            workspace,
            // screenshots and tests start from the first arrangements and never write them
            docks: Docks::load(if isolated { None } else { crate::store::dir() }.as_deref()),
            light,
            theme,
            status,
            runner,
            playing: cli.play,
            selected: None,
            graph: crate::graph_view::GraphView::default(),
            splat,
            spectral,
            batch: crate::batch_ui::Batch::default(),
            words: crate::words_ui::Words::default(),
            notes_tools: crate::notes_tools::NotesTools::default(),
            poly: crate::poly_view::PolyEditor::default(),
            tracks: crate::tracks_view::Tracks::default(),
            wide: crate::wide_ui::Wide::default(),
            lib_filter: String::new(),
            capture: crate::capture_panel::Capture::default(),
            footage_overlay: true,
            ui: crate::state::UiState::default(),
            clip: crate::clip::ClipState::new(cli.clip.as_deref()),
            clip_spec: None,
            audio: crate::audio_io::AudioIo::default(),
            video: crate::audio_io::VideoIo::default(),
            hands: crate::hands::Hands::default(),
            preview: None,
            preview_frame: u64::MAX,
            frames_until_shot: if cli.screenshot.is_some() { 12 } else { 0 },
            screenshot: cli.screenshot,
            shot_done: Arc::new(AtomicBool::new(false)),
        };
        app.graph.backdrop = backdrop;
        if let Some(p) = app.session.path().map(std::path::Path::to_path_buf) {
            app.after_open(&p);
        }
        if !isolated {
            app.ui.library.root = crate::store::dir().map(|d| d.join("library"));
        }
        app.check_models();
        if cli_app && !app.session.document().extras.app_mode {
            app.apply(Command::SetAppMode { on: true });
        }
        if let Some(pane) = cli_panel {
            app.show_pane(pane);
        }
        app
    }

    /// Opens a host's file in the view at its position and tells the host; the text for the
    /// status bar.
    fn open_for_host(spectral: &mut crate::spectral::SpectralView, req: &crate::bridge::Request) -> String {
        let loaded = match crate::bridge::load(&req.file, crate::spectral::MAX_SECS) {
            Ok(l) => l,
            Err(e) => return e,
        };
        spectral.load(loaded.samples, loaded.sample_rate);
        spectral.host = Some(req.clone());
        let at = req.at.min(spectral.duration());
        spectral.marker = Some(at);
        spectral.start = (at - spectral.window / 2.0).max(0.0);
        spectral.mods.pos = at;
        let told = req.notify.as_deref().map(|a| crate::bridge::notify(a, &crate::bridge::event("opened", &req.file, serde_json::json!({"at": at}))));
        match told {
            Some(Err(e)) => tlf!("Opened {file}, but the host could not be told: {error}", file = req.file.display(), error = e),
            _ => tlf!("Opened {file} at {seconds} s", file = req.file.display(), seconds = format!("{at:.2}")),
        }
    }

    /// Writes the edited audio where the host asked and tells it.
    pub fn send_back(&mut self) {
        let Some(req) = self.spectral.host.clone() else {
            self.status = tl!("No host opened this file").to_string();
            return;
        };
        let path = req.result_path();
        if let Err(e) = crate::bridge::save(&path, &self.spectral.mix(), self.spectral.sample_rate) {
            self.status = tlf!("Not sent back: {error}", error = e);
            return;
        }
        let seconds = self.spectral.duration();
        let told = req.notify.as_deref().map(|a| {
            crate::bridge::notify(a, &crate::bridge::event("saved", &req.file, serde_json::json!({"result": path.display().to_string(), "seconds": seconds})))
        });
        self.status = match told {
            Some(Err(e)) => tlf!("Wrote {file}, but the host could not be told: {error}", file = path.display(), error = e),
            _ => tlf!("Sent back {file}", file = path.display()),
        };
    }

    /// Whether closing or replacing the document would lose work: it has changes that are not in
    /// its file. A new document or a template nobody has touched has nothing to lose.
    pub fn unsaved(&self) -> bool {
        self.session.is_dirty() && (self.session.can_undo() || self.session.path().is_some())
    }

    /// Whether the window stays open because the document has unsaved changes: it then asks
    /// whether to save them. A screenshot run closes without asking.
    pub fn wants_to_hold_close(&mut self) -> bool {
        if self.screenshot.is_some() || self.ui.close_confirmed || !self.unsaved() {
            return false;
        }
        self.ui.pending = Some(crate::state::Pending::Close);
        self.ui.dialog = crate::state::Dialog::Unsaved;
        true
    }

    /// Does `then` now, or asks first when the document has unsaved changes.
    pub fn guarded(&mut self, ctx: &egui::Context, then: crate::state::Pending) {
        if self.unsaved() {
            self.ui.pending = Some(then);
            self.ui.dialog = crate::state::Dialog::Unsaved;
        } else {
            self.proceed(ctx, then);
        }
    }

    /// Does what was waiting for the unsaved-changes answer.
    pub fn proceed(&mut self, ctx: &egui::Context, then: crate::state::Pending) {
        use crate::state::Pending;
        match then {
            Pending::Close => {
                self.ui.close_confirmed = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Pending::New => self.new_document(),
            Pending::Template(id) => self.new_from_template(&id),
            Pending::Open(path) => self.open_path(&path),
        }
    }

    /// Opens the Save As window with a sensible path in its field: the document's own file, or
    /// its title in the home folder.
    pub fn ask_save_as(&mut self) {
        let path = match self.session.path() {
            Some(p) => p.to_path_buf(),
            None => {
                let title = self.session.document().title.trim();
                let stem: String = title.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' || c == ' ' { c } else { '_' }).take(80).collect();
                crate::dialogs::home().join(format!("{}.weave", if stem.trim().is_empty() { "Untitled" } else { stem.trim() }))
            }
        };
        self.ui.save_path = path.display().to_string();
        self.ui.dialog = crate::state::Dialog::SaveAs;
    }

    /// Saves the document to `path` (`.weave` is added when the name has no extension), which
    /// becomes its file. Returns whether it was written.
    pub fn save_as(&mut self, path: &std::path::Path) -> bool {
        if path.as_os_str().is_empty() {
            self.status = tl!("Type where to save the document").to_string();
            return false;
        }
        let path = if path.extension().is_none() { path.with_extension("weave") } else { path.to_path_buf() };
        match self.session.save(Some(&path)) {
            Ok(p) => {
                self.status = tlf!("Saved {file}", file = p.display());
                self.after_save(&p);
                true
            }
            Err(e) => {
                self.status = tlf!("Not saved: {error}", error = e);
                false
            }
        }
    }

    pub fn switch_workspace(&mut self, ws: Workspace) {
        if self.workspace != ws {
            self.workspace = ws;
            self.status = tlf!("Workspace: {workspace}", workspace = tl!(ws.label()));
        }
    }

    pub fn set_light(&mut self, ctx: &egui::Context, light: bool) {
        self.light = light;
        self.theme.apply(ctx, light);
    }

    /// Whether Undo has a step: the splat scene's when the Splat workspace is up, else the document's.
    pub fn can_undo(&self) -> bool {
        (self.workspace == Workspace::Splat && self.splat.can_undo()) || self.session.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        (self.workspace == Workspace::Splat && self.splat.can_redo()) || self.session.can_redo()
    }

    pub fn undo(&mut self) {
        if self.workspace == Workspace::Splat && self.splat.can_undo() {
            self.status = match self.splat.undo() {
                Some(l) => tlf!("Undid {step}", step = tl!(l)),
                None => tl!("Nothing to undo").to_string(),
            };
            return;
        }
        self.status = match self.session.undo() {
            Ok(l) => tlf!("Undid {step}", step = tl!(l)),
            Err(e) => e.to_string(),
        };
        self.sync();
    }

    /// Takes back the document's last `count` steps (the History panel's "go back to here").
    pub fn undo_steps(&mut self, count: usize) {
        let mut done = 0;
        for _ in 0..count {
            if self.session.undo().is_err() {
                break;
            }
            done += 1;
        }
        self.status = tlf!("Went back {count} steps", count = done);
        self.sync();
    }

    pub fn redo(&mut self) {
        if self.workspace == Workspace::Splat && self.splat.can_redo() {
            self.status = match self.splat.redo() {
                Some(l) => tlf!("Redid {step}", step = tl!(l)),
                None => tl!("Nothing to redo").to_string(),
            };
            return;
        }
        self.status = match self.session.redo() {
            Ok(l) => tlf!("Redid {step}", step = tl!(l)),
            Err(e) => e.to_string(),
        };
        self.sync();
    }

    /// Applies one command as one undo step and recompiles the engine; a refused command
    /// changes nothing and says why in the status bar.
    pub fn apply(&mut self, cmd: Command) -> Option<Applied> {
        let label = cmd.label();
        // while leading other machines, the edit goes to them too
        let lead = self.ui.sync.leading().then(|| cmd.clone());
        match self.session.apply(cmd) {
            Ok(a) => {
                self.status = tl!(label).to_string();
                self.sync();
                if let Some(c) = lead {
                    crate::machine_sync::forward(self, &c);
                }
                Some(a)
            }
            Err(e) => {
                self.status = tlf!("{step} refused: {error}", step = tl!(label), error = e);
                None
            }
        }
    }

    /// Brings the engine up to date with the document.
    pub(crate) fn sync(&mut self) {
        self.ui.remote.dirty = true;
        self.runner.update(self.session.document());
        self.audio_sync();
        if self.selected.is_some_and(|id| self.session.document().graph.node(id).is_none()) {
            self.selected = None;
        }
        self.graph.pending = None;
    }

    /// Adds a node of `kind` where the editor is looking, and selects it.
    pub fn add_node(&mut self, kind: &str) {
        self.add_node_at(kind, None);
    }

    /// Adds a node of `kind` at the editor point `at` (the next free place when `None`), and
    /// selects it.
    pub fn add_node_at(&mut self, kind: &str, at: Option<[f32; 2]>) {
        let pos = match at {
            Some(p) if p[0].is_finite() && p[1].is_finite() => self.graph.snapped(p),
            _ => self.graph.next_pos(self.shown_graph().node_count()),
        };
        let Some(spec) = weavecraft_nodes::spec(kind, pos) else { return };
        if let Some(Applied::Node(id)) = self.apply(self.add_here(spec)) {
            self.selected = Some(id);
        }
    }

    /// Brings a panel up in this workspace: reopened where it was when it had been closed, and
    /// made the front tab of its group.
    pub fn show_pane(&mut self, pane: crate::dock::Pane) {
        self.status = match self.docks.set_visible(self.workspace, pane, true) {
            Ok(()) => tlf!("Showing {panel}", panel = pane.label()),
            Err(e) => tlf!("{panel} could not be shown: {error}", panel = pane.label(), error = e),
        };
    }

    /// Replaces the document with a template (unsaved) and shows its workspace.
    pub fn new_from_template(&mut self, id: &str) {
        let Some(doc) = weavecraft_nodes::demos::template(id) else { return };
        match Session::from_document(doc) {
            Ok(s) => {
                self.workspace = s.document().workspace;
                self.session = s;
                self.rewind();
                self.graph = crate::graph_view::GraphView::default();
                self.selected = None;
                self.status = tlf!("New from template: {name}", name = id);
                self.ui.models_told = false;
                self.check_models();
            }
            Err(e) => self.status = e.to_string(),
        }
    }

    /// A new, empty document.
    pub fn new_document(&mut self) {
        self.session = Session::new(tl!("Untitled"));
        self.rewind();
        self.selected = None;
        self.status = tl!("New document").to_string();
    }

    pub fn set_playing(&mut self, on: bool) {
        self.playing = on;
        self.status = if on { tl!("Playing").to_string() } else { tl!("Stopped").to_string() };
    }

    /// Starts the engine over from time zero (every node's state fresh).
    pub fn rewind(&mut self) {
        self.runner = Runner::new(self.session.document(), weavecraft_sched::DEFAULT_BLOCK);
        self.runner.set_capture(false);
        self.preview_frame = u64::MAX;
        // a new run is a new take
        self.spectral.clear();
        self.ui.timeline.clear();
        self.audio_sync();
    }

    /// Advances the engine by the time the last frame took (at most a tenth of a second, so a
    /// stall never makes it race to catch up).
    fn advance(&mut self, ctx: &egui::Context) {
        self.check_audio();
        self.feed_cameras();
        crate::remote_host::tick(self);
        crate::tempo_sync::tick(self);
        crate::run_queue::tick(self);
        crate::machine_sync::tick(self);
        // lazy evaluation keeps what the window shows running
        let shown: Vec<NodeId> = self.selected.into_iter().chain(self.session.document().extras.watchpoints.iter().map(|w| w.node)).collect();
        self.runner.set_views(shown);
        if !self.playing {
            return;
        }
        let dt = f64::from(ctx.input(|i| i.stable_dt)).clamp(0.0, 0.1);
        let record = self.workspace == Workspace::Spectral;
        if self.spectral.source.is_some_and(|id| self.session.document().graph.node(id).is_none()) {
            self.spectral.source = None;
        }
        self.runner.set_probe(record.then_some(self.spectral.source));
        self.advance_runner(dt);
        crate::debugger::check(self);
        crate::cue_list::follow(self);
        if record {
            let heard = self.runner.take_probe();
            self.spectral.ingest(&heard, self.runner.sample_rate());
        }
        // the timeline's lanes: how loud the run is, what it costs and whether audio dropped
        let peak = self.runner.last_block().iter().fold(0.0f32, |m, s| m.max(s.abs()));
        self.ui.timeline.record(self.runner.time(), peak, self.runner.monitor().load(), self.runner.dropped());
        ctx.request_repaint();
    }

    /// The preview texture, updated when the engine has made a new frame.
    pub fn preview_texture(&mut self, ctx: &egui::Context) -> Option<(egui::TextureId, egui::Vec2)> {
        let frame = self.runner.frame()?.clone();
        if self.preview_frame != self.runner.frames() || self.preview.is_none() {
            self.preview_frame = self.runner.frames();
            let img = egui::ColorImage::from_rgba_unmultiplied([frame.width as usize, frame.height as usize], &frame.to_rgba8());
            match self.preview.as_mut() {
                Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                None => self.preview = Some(ctx.load_texture("weavecraft-preview", img, egui::TextureOptions::LINEAR)),
            }
        }
        self.preview.as_ref().map(|t| (t.id(), egui::vec2(frame.width as f32, frame.height as f32)))
    }

    pub fn save(&mut self) {
        self.status = match self.session.save(None) {
            Ok(p) => {
                self.status = tlf!("Saved {file}", file = p.display());
                self.after_save(&p);
                return;
            }
            Err(weavecraft_engine::EngineError::NoPath) => {
                // a document with no file yet: ask where it goes
                self.ask_save_as();
                tl!("Choose where to save the document").to_string()
            }
            Err(e) => tlf!("Not saved: {error}", error = e),
        };
    }

    /// The app's keys: a radial menu that is up takes them all; otherwise every action's
    /// shortcut (`actions.rs`) in the scope it listens in.
    fn shortcuts(&mut self, ctx: &egui::Context) {
        if crate::radial::keys(self, ctx) {
            return;
        }
        // the shortcut editor is waiting for a key: it takes the next one
        if crate::shortcut_overlay::capture(self, ctx) {
            return;
        }
        self.window_shortcuts(ctx);
    }

    /// The whole window, one pass.
    pub fn draw(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let screen = ui.max_rect();
        // before the keys: in Show lock the hands take Space as their clutch
        crate::hands::frame(self, &ctx, screen);
        self.shortcuts(&ctx);
        self.advance(&ctx);
        self.ui.note_frame(ctx.input(|i| i.unstable_dt));
        let pal = self.theme.palette(self.light);
        let bar = egui::Frame::new().fill(pal.chrome).inner_margin(egui::Margin::symmetric(8, 0));
        egui::Panel::top("top-bar").exact_size(TOP_BAR_H).frame(bar).show(ui, |ui| self.top_bar(ui));
        if let Some(pane) = self.ui.pending_pane.take() {
            self.show_pane(pane);
        }
        let app_mode = self.session.document().extras.app_mode;
        if !app_mode {
            let tools = egui::Frame::new().fill(pal.panel).inner_margin(egui::Margin::symmetric(8, 0));
            egui::Panel::top("toolbar").exact_size(TOOLBAR_H).frame(tools).show(ui, |ui| self.toolbar(ui));
        }
        egui::Panel::bottom("status").frame(bar.inner_margin(egui::Margin::symmetric(8, 3))).show(ui, |ui| self.status_bar(ui));
        if app_mode {
            // the control app: its Perform controls and output only
            egui::CentralPanel::default().frame(egui::Frame::NONE.fill(pal.panel)).show(ui, |ui| crate::perform::app_view(self, ui));
        } else {
            egui::CentralPanel::default().frame(egui::Frame::NONE.fill(pal.panel)).show(ui, |ui| crate::dock::show(self, ui));
        }
        crate::dialogs::show(self, &ctx);
        crate::shortcut_overlay::show(self, &ctx);
        crate::palette::show(self, &ctx);
        crate::radial::show(self, &ctx);
        crate::node_search::show(self, &ctx);
        crate::output_window::show(self, &ctx);
        crate::hands_overlay::show(self, &ctx, screen);
    }

    /// The toolbar under the menus: the file, the history and the transport as icon buttons with
    /// the time beside them, then the two searches; warnings, the theme switch and the shortcut
    /// list at the far end.
    fn toolbar(&mut self, ui: &mut egui::Ui) {
        use crate::actions::Action;
        use crate::toolbar::{action_button, rule};
        let pal = self.theme.palette(self.light);
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for (salt, a) in [("tool-new", Action::New), ("tool-open", Action::Open), ("tool-save", Action::Save)] {
                action_button(self, ui, salt, a);
            }
            rule(ui);
            action_button(self, ui, "tool-undo", Action::Undo);
            action_button(self, ui, "tool-redo", Action::Redo);
            rule(ui);
            action_button(self, ui, "tool-rewind", Action::Rewind);
            action_button(self, ui, "tool-play", Action::PlayStop);
            action_button(self, ui, "tool-step", Action::StepBlock);
            let t = self.session.document().transport;
            let clock = crate::timeline::format(self.ui.timeline.display, self.runner.time(), t.bpm, t.frame_rate);
            let colour = if self.playing { pal.text } else { pal.weak };
            ui.label(egui::RichText::new(clock).monospace().color(colour))
                .on_hover_text(tl!("The engine's time; the Timeline panel chooses how it is written"));
            rule(ui);
            action_button(self, ui, "tool-add-node", Action::AddNode);
            action_button(self, ui, "tool-search", Action::Palette);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                action_button(self, ui, "tool-shortcuts", Action::Shortcuts);
                action_button(self, ui, "tool-light", Action::ToggleLight);
                let warnings = self.runner.warnings().len();
                if warnings > 0 {
                    let text = egui::RichText::new(tlf!("{count} warnings", count = warnings)).color(pal.warn);
                    ui.label(text).on_hover_text(self.runner.warnings().join("\n"));
                }
            });
        });
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        let full = ui.max_rect();
        let right = ui
            .scope_builder(egui::UiBuilder::new().max_rect(full).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                self.segments(ui);
                ui.min_rect()
            })
            .inner;
        let left = egui::Rect::from_min_max(full.min, egui::pos2((right.left() - 4.0).max(full.left()), full.bottom()));
        ui.scope_builder(egui::UiBuilder::new().max_rect(left).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            self.mark(ui);
            self.menus(ui);
        });
    }

    /// The app mark: a small accent diamond and the name.
    fn mark(&self, ui: &mut egui::Ui) {
        let pal = self.theme.palette(self.light);
        let (r, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
        let c = r.center();
        let d = 5.5;
        ui.painter().add(egui::Shape::convex_polygon(vec![c + vec2(0.0, -d), c + vec2(d, 0.0), c + vec2(0.0, d), c + vec2(-d, 0.0)], pal.accent, Stroke::NONE));
        ui.label(egui::RichText::new("WeaveCraft").strong());
    }

    /// The menus, in a menu bar so they draw flat like the rest of the suite.
    fn menus(&mut self, ui: &mut egui::Ui) {
        egui::MenuBar::new().ui(ui, |ui| self.menu_items(ui));
    }

    fn menu_items(&mut self, ui: &mut egui::Ui) {
        use crate::actions::Action;
        use crate::toolbar::menu_entry;
        ui.menu_button(tl!("File"), |ui| {
            menu_entry(self, ui, Action::New);
            ui.menu_button(tl!("New from Template"), |ui| {
                for t in weavecraft_nodes::demos::TEMPLATES {
                    if ui.button(tl!(t.title)).on_hover_text(tl!(t.about)).clicked() {
                        let ctx = ui.ctx().clone();
                        self.guarded(&ctx, crate::state::Pending::Template(t.id.to_string()));
                        ui.close();
                    }
                }
            });
            menu_entry(self, ui, Action::Open);
            menu_entry(self, ui, Action::Save);
            menu_entry(self, ui, Action::SaveAs);
            ui.separator();
            for a in [Action::Render, Action::Record, Action::Package, Action::CheckModels] {
                menu_entry(self, ui, a);
            }
            if ui.button(tl!("AI Models…")).on_hover_text(tl!("Every model: status, licences to accept, downloads")).clicked() {
                self.ui.dialog = crate::state::Dialog::AiModels;
                ui.close();
            }
            ui.separator();
            if ui.add_enabled(self.spectral.host.is_some(), egui::Button::new(tl!("Send Back to Host"))).clicked() {
                self.send_back();
                ui.close();
            }
        });
        ui.menu_button(tl!("Edit"), |ui| {
            menu_entry(self, ui, Action::Undo);
            menu_entry(self, ui, Action::Redo);
            ui.separator();
            for a in [Action::AddNode, Action::Duplicate, Action::Delete, Action::DisconnectNode] {
                menu_entry(self, ui, a);
            }
            ui.separator();
            crate::graph_edit::edit_menu(self, ui);
            ui.separator();
            menu_entry(self, ui, Action::Palette);
        });
        ui.menu_button(tl!("Engine"), |ui| {
            menu_entry(self, ui, Action::PlayStop);
            menu_entry(self, ui, Action::Rewind);
            menu_entry(self, ui, Action::StepBlock);
        });
        ui.menu_button(tl!("View"), |ui| {
            menu_entry(self, ui, Action::ToggleLight);
            ui.separator();
            ui.menu_button(tl!("Panels"), |ui| self.panel_rows(ui));
            menu_entry(self, ui, Action::ResetPanels);
            menu_entry(self, ui, Action::ToggleAppMode);
            menu_entry(self, ui, Action::ToggleHands);
            menu_entry(self, ui, Action::ShowLock);
            ui.separator();
            ui.menu_button(tl!("Node Editor"), |ui| {
                for a in [Action::FitView, Action::FrameSelected, Action::ZoomIn, Action::ZoomOut, Action::ZoomReset] {
                    menu_entry(self, ui, a);
                }
                ui.separator();
                for a in [Action::CycleWires, Action::ToggleMinimap, Action::ToggleBackdrop, Action::ToggleSnap, Action::ToggleViewers] {
                    menu_entry(self, ui, a);
                }
            });
            ui.menu_button(tl!("Output Window"), |ui| crate::output_window::menu(self, ui));
            ui.menu_button(tl!("Output Picture"), |ui| {
                let mut view = self.ui.view;
                crate::view_options::menu(&mut view, ui);
                self.ui.view = view;
            });
        });
        ui.menu_button(tl!("Workspace"), |ui| {
            for (i, ws) in Workspace::ALL.into_iter().enumerate() {
                if ui.radio(self.workspace == ws, tl!(ws.label())).on_hover_text(format!("Ctrl+{}", i + 1)).clicked() {
                    self.switch_workspace(ws);
                    ui.close();
                }
            }
        });
        ui.menu_button(tl!("Help"), |ui| {
            menu_entry(self, ui, Action::Shortcuts);
            menu_entry(self, ui, Action::Palette);
        });
    }

    /// View ▸ Panels: one box per panel, on while it is shown in this workspace. A closed panel
    /// comes back where it was; the workspace's main view always stays.
    fn panel_rows(&mut self, ui: &mut egui::Ui) {
        let ws = self.workspace;
        for pane in crate::dock::Pane::ALL {
            let mut on = self.docks.shows(ws, pane);
            let main = pane == crate::dock::main_view(ws);
            if ui.add_enabled(!main, egui::Checkbox::new(&mut on, pane.label())).changed() {
                self.status = match self.docks.set_visible(ws, pane, on) {
                    Ok(()) if on => tlf!("Showing {panel}", panel = pane.label()),
                    Ok(()) => tlf!("{panel} closed", panel = pane.label()),
                    Err(e) => tlf!("{panel} could not be shown: {error}", panel = pane.label(), error = e),
                };
            }
        }
    }

    /// The workspace segments. Each is a radio button for assistive technology; Tab reaches them
    /// and Space or Enter picks one; Ctrl+1…5 too.
    fn segments(&mut self, ui: &mut egui::Ui) {
        let pal = self.theme.palette(self.light);
        let font = egui::TextStyle::Button.resolve(ui.style());
        let galleys: Vec<_> = Workspace::ALL.iter().map(|w| ui.painter().layout_no_wrap(tl!(w.label()).to_string(), font.clone(), pal.text)).collect();
        let pad = 10.0;
        let width: f32 = galleys.iter().map(|g| g.size().x + 2.0 * pad).sum::<f32>() + 4.0;
        let (track, _) = ui.allocate_exact_size(vec2(width, 24.0), Sense::hover());
        ui.painter().rect_filled(track, 4.0, pal.canvas);
        let mut x = track.left() + 2.0;
        let mut picked = None;
        for (i, (ws, galley)) in Workspace::ALL.into_iter().zip(galleys).enumerate() {
            let w = galley.size().x + 2.0 * pad;
            let r = egui::Rect::from_min_size(egui::pos2(x, track.top() + 2.0), vec2(w, track.height() - 4.0));
            x += w;
            let resp = ui.interact(r, egui::Id::unique("weavecraft-workspace-segment").with(ws.id()), Sense::click());
            let on = self.workspace == ws;
            let fill = if on {
                pal.raised
            } else if resp.hovered() {
                pal.raised.gamma_multiply(0.5)
            } else {
                Color32::TRANSPARENT
            };
            ui.painter().rect_filled(r, 3.0, fill);
            if on {
                let y = r.bottom() - 1.0;
                ui.painter().line_segment([egui::pos2(r.left() + 6.0, y), egui::pos2(r.right() - 6.0, y)], Stroke::new(2.0, pal.accent));
            }
            ui.painter().galley(r.center() - galley.size() * 0.5, galley, if on { pal.text } else { pal.weak });
            if resp.has_focus() {
                ui.painter().rect_stroke(r, 3.0, Stroke::new(2.0, pal.focus), egui::StrokeKind::Outside);
            }
            let name = tlf!("{workspace} workspace", workspace = tl!(ws.label()));
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, name.clone()));
            let keyed = resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Space) || i.key_pressed(egui::Key::Enter));
            if resp.on_hover_text(format!("Ctrl+{}", i + 1)).clicked() || keyed {
                picked = Some(ws);
            }
        }
        if let Some(ws) = picked {
            self.switch_workspace(ws);
        }
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let pal = self.theme.palette(self.light);
        ui.horizontal(|ui| {
            // the figures at the right take their room first; the status has what is left and
            // slides when it is longer, so the two never overlap
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let t = self.session.document().transport;
                let dirty = if self.session.is_dirty() { tl!("Edited").to_string() } else { tl!("Saved").to_string() };
                let engine = if self.playing {
                    tlf!("Engine running {seconds} s", seconds = format!("{:.1}", self.runner.time()))
                } else {
                    tl!("Engine stopped").to_string()
                };
                let load = if self.playing {
                    format!(" · {}", tlf!("Load {percent}%", percent = format!("{:.0}", self.runner.monitor().load() * 100.0)))
                } else {
                    String::new()
                };
                let text = format!("{} · {}{} · {} Hz · {} fps · {} BPM · {}", self.theme.name, engine, load, t.sample_rate, t.frame_rate, t.bpm, dirty);
                ui.label(egui::RichText::new(text).color(pal.weak));
                ui.add_space(12.0);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| crate::marquee::show(ui, &self.status, pal.weak));
            });
        });
    }

    fn screenshot_step(&mut self, ctx: &egui::Context) {
        let Some(path) = self.screenshot.clone() else { return };
        if self.shot_done.load(Ordering::SeqCst) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        ctx.request_repaint();
        if self.frames_until_shot > 0 {
            self.frames_until_shot -= 1;
            if self.frames_until_shot == 0 {
                let done = self.shot_done.clone();
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |img| {
                    let data: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
                    let result = craft_image_codecs::Image::from_u8(img.size[0] as u32, img.size[1] as u32, craft_image_codecs::ChannelLayout::Rgba, data)
                        .and_then(|i| craft_image_codecs::encode(&i, craft_image_codecs::Format::Png, &craft_image_codecs::EncodeOptions::default()))
                        .map_err(|e| e.to_string())
                        .and_then(|png| std::fs::write(&path, png).map_err(|e| e.to_string()));
                    match result {
                        Ok(()) => println!("screenshot written to {}", path.display()),
                        Err(e) => eprintln!("screenshot failed: {e}"),
                    }
                    done.store(true, Ordering::SeqCst);
                })));
            }
        }
    }
}

impl eframe::App for WeaveApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.screenshot_step(ctx);
        self.close_path(ctx);
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        self.before_input(ctx);
        self.ui.node_search.take_tab(raw_input);
        crate::hands::before_input(self, raw_input);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        crate::framework::before_ui(ui.ctx(), frame);
        self.draw(ui);
        crate::browse::pump(frame);
    }
}
