//! The window: the top bar (app mark, menus, the workspace switcher, undo and redo), the dock of
//! the current workspace, and the status bar. All document changes go through the engine's
//! commands; the workspace switch is view state and is not an undo step.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use egui::{Color32, Sense, Stroke, vec2};
use weavecraft_core::Workspace;
use weavecraft_engine::Session;

use crate::Cli;
use crate::dock::Docks;
use crate::theme::Theme;

/// The top bar's height.
pub const TOP_BAR_H: f32 = 32.0;

pub struct WeaveApp {
    pub session: Session,
    pub workspace: Workspace,
    pub docks: Docks,
    pub light: bool,
    pub theme: Theme,
    /// The last message for the status bar.
    pub status: String,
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
        let (session, status) = match &cli.file {
            Some(p) => match Session::open(p) {
                Ok(s) => (s, tlf!("Opened {file}", file = p.display())),
                Err(e) => (Session::new(tl!("Untitled")), tlf!("Could not open {file}: {error}", file = p.display(), error = e)),
            },
            None => (Session::new(tl!("Untitled")), tl!("Ready").to_string()),
        };
        let workspace = cli.workspace.unwrap_or(session.document().workspace);
        WeaveApp {
            session,
            workspace,
            docks: Docks::default(),
            light,
            theme,
            status,
            frames_until_shot: if cli.screenshot.is_some() { 12 } else { 0 },
            screenshot: cli.screenshot,
            shot_done: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Unsaved work would hold the window open while a prompt asks (phase 2); screenshots close.
    pub fn wants_to_hold_close(&self) -> bool {
        false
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

    pub fn undo(&mut self) {
        self.status = match self.session.undo() {
            Ok(l) => tlf!("Undid {step}", step = tl!(l)),
            Err(e) => e.to_string(),
        };
    }

    pub fn redo(&mut self) {
        self.status = match self.session.redo() {
            Ok(l) => tlf!("Redid {step}", step = tl!(l)),
            Err(e) => e.to_string(),
        };
    }

    pub fn save(&mut self) {
        self.status = match self.session.save(None) {
            Ok(p) => tlf!("Saved {file}", file = p.display()),
            Err(weavecraft_engine::EngineError::NoPath) => tl!("This document has no file yet: create one with weavecraft-cli new, then open it").to_string(),
            Err(e) => tlf!("Not saved: {error}", error = e),
        };
    }

    /// The app's keys: undo, redo, save, and Ctrl+1…5 for the workspaces.
    fn shortcuts(&mut self, ctx: &egui::Context) {
        use egui::{Key, KeyboardShortcut, Modifiers};
        let cmd = Modifiers::COMMAND;
        if ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(cmd | Modifiers::SHIFT, Key::Z))) {
            self.redo();
        }
        if ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(cmd, Key::Z))) {
            self.undo();
        }
        if ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(cmd, Key::S))) {
            self.save();
        }
        let keys = [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5];
        for (ws, key) in Workspace::ALL.into_iter().zip(keys) {
            if ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(cmd, key))) {
                self.switch_workspace(ws);
            }
        }
    }

    /// The whole window, one pass.
    pub fn draw(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.shortcuts(&ctx);
        let pal = self.theme.palette(self.light);
        let bar = egui::Frame::new().fill(pal.chrome).inner_margin(egui::Margin::symmetric(8, 0));
        egui::Panel::top("top-bar").exact_size(TOP_BAR_H).frame(bar).show(ui, |ui| self.top_bar(ui));
        egui::Panel::bottom("status").frame(bar.inner_margin(egui::Margin::symmetric(8, 3))).show(ui, |ui| self.status_bar(ui));
        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(pal.panel)).show(ui, |ui| crate::dock::show(self, ui));
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        let full = ui.max_rect();
        let right = ui
            .scope_builder(egui::UiBuilder::new().max_rect(full).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                self.undo_redo(ui);
                ui.separator();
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
        ui.menu_button(tl!("File"), |ui| {
            if ui.button(tl!("Save")).on_hover_text("Ctrl+S").clicked() {
                self.save();
                ui.close();
            }
        });
        ui.menu_button(tl!("Edit"), |ui| {
            if ui.add_enabled(self.session.can_undo(), egui::Button::new(tl!("Undo"))).on_hover_text("Ctrl+Z").clicked() {
                self.undo();
                ui.close();
            }
            if ui.add_enabled(self.session.can_redo(), egui::Button::new(tl!("Redo"))).on_hover_text("Ctrl+Shift+Z").clicked() {
                self.redo();
                ui.close();
            }
        });
        ui.menu_button(tl!("View"), |ui| {
            let mut light = self.light;
            if ui.checkbox(&mut light, tl!("Light Mode")).changed() {
                let ctx = ui.ctx().clone();
                self.set_light(&ctx, light);
            }
            if ui.button(tl!("Reset Panels")).on_hover_text(tl!("This workspace's panels back in their first places")).clicked() {
                self.docks.reset(self.workspace);
                ui.close();
            }
        });
        ui.menu_button(tl!("Workspace"), |ui| {
            for ws in Workspace::ALL {
                if ui.radio(self.workspace == ws, tl!(ws.label())).clicked() {
                    self.switch_workspace(ws);
                    ui.close();
                }
            }
        });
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

    /// Undo and redo (laid out right to left: redo first).
    fn undo_redo(&mut self, ui: &mut egui::Ui) {
        let redo = ui.add_enabled(self.session.can_redo(), egui::Button::new(tl!("Redo")).small()).on_hover_text("Ctrl+Shift+Z");
        if redo.clicked() {
            self.redo();
        }
        let undo = ui.add_enabled(self.session.can_undo(), egui::Button::new(tl!("Undo")).small()).on_hover_text("Ctrl+Z");
        if undo.clicked() {
            self.undo();
        }
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let pal = self.theme.palette(self.light);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(&self.status).color(pal.weak));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let t = self.session.document().transport;
                let dirty = if self.session.is_dirty() { tl!("Edited").to_string() } else { tl!("Saved").to_string() };
                let text = format!("{} · {} · {} Hz · {} fps · {} BPM · {}", self.theme.name, tl!("Engine stopped"), t.sample_rate, t.frame_rate, t.bpm, dirty);
                ui.label(egui::RichText::new(text).color(pal.weak));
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

    fn raw_input_hook(&mut self, ctx: &egui::Context, _raw_input: &mut egui::RawInput) {
        self.before_input(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        crate::framework::before_ui(ui.ctx(), frame);
        self.draw(ui);
    }
}
