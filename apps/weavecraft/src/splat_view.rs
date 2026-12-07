//! The Splat workspace: a viewer with an orbit camera over a splat scene, and the Selection panel
//! beside it.
//!
//! Mouse in the viewer: drag to orbit, right or middle drag to pan, wheel to zoom, double-click
//! to frame the scene. With the Select tool a click picks the splat under the pointer (Shift adds,
//! Ctrl removes) and a drag draws a box around the splats to select. Keys: F frames, A selects
//! all, I inverts, D clears the measurement or the selection, H hides the selection, L locks it, Delete removes it, and Undo
//! and Redo take back and redo scene edits. Every edit is a `weavecraft_splat::Command`, the same
//! commands the MCP tools send.
//!
//! The picture comes from the CPU reference renderer, at most 720 pixels on its long side and
//! only when something it shows has changed; the wgpu renderer replaces it later.

use std::path::Path;

use egui::{Color32, Pos2, Rect, Sense, Stroke, Ui, pos2, vec2};
use weavecraft_splat::{Command, Mode, OrbitView, Segment, Session, Shape, ViewSettings};

use crate::app::WeaveApp;

/// The longest side of the picture the viewer draws, in pixels.
const MAX_PICTURE: f32 = 720.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tool {
    /// Drag to orbit.
    #[default]
    Orbit,
    /// Click or box-select splats.
    Select,
    /// Click points to measure distances and angles.
    Measure,
    /// Click to pin a note.
    Note,
}

impl Tool {
    /// The English name (the caller translates it).
    pub fn label(self) -> &'static str {
        match self {
            Tool::Orbit => "Orbit Tool",
            Tool::Select => "Select Tool",
            Tool::Measure => "Measure Tool",
            Tool::Note => "Note Tool",
        }
    }
}

/// What the picture on the texture was drawn from.
#[derive(Clone, PartialEq)]
struct Shown {
    revision: u64,
    view: OrbitView,
    settings: ViewSettings,
    size: [u32; 2],
    accent: [u8; 3],
}

pub struct SplatUi {
    pub session: Session,
    pub settings: ViewSettings,
    pub view: OrbitView,
    pub tool: Tool,
    /// Bumped by every change to the scene or its selection, so the picture is redrawn.
    pub revision: u64,
    /// The object the panel's commands work on.
    pub active: usize,
    pub open_path: String,
    pub export_path: String,
    pub selected_only: bool,
    pub faint: f32,
    pub large: f32,
    pub translate: [f32; 3],
    pub rotate: [f32; 3],
    pub scale: f32,
    /// The points picked with the Measure tool.
    pub measure: Vec<[f32; 3]>,
    pub note_text: String,
    pub known_length: f32,
    pub geo: [f64; 3],
    pub collision_path: String,
    pub web_path: String,
    pub cell: f32,
    pub agent_height: f32,
    /// The active object's new name, typed in the Objects section.
    pub rename: String,
    /// The object the active one merges into.
    pub merge_into: usize,
    /// A second splat file to add as an object.
    pub add_path: String,
    /// The COLMAP text folder Import Cameras reads.
    pub cameras_path: String,
    /// Adjust Colour: brightness and saturation factors, hue turn (degrees), tint per channel.
    pub brightness: f32,
    pub saturation: f32,
    pub hue_deg: f32,
    pub tint: [f32; 3],
    texture: Option<egui::TextureHandle>,
    shown: Option<Shown>,
    marquee: Option<Pos2>,
}

impl Default for SplatUi {
    fn default() -> Self {
        SplatUi {
            session: Session::default(),
            settings: ViewSettings::default(),
            view: OrbitView::default(),
            tool: Tool::Orbit,
            revision: 0,
            active: 0,
            open_path: String::new(),
            export_path: "export.spz".to_string(),
            selected_only: false,
            faint: 0.1,
            large: 0.5,
            translate: [0.0; 3],
            rotate: [0.0; 3],
            scale: 1.0,
            measure: Vec::new(),
            note_text: "Note".to_string(),
            known_length: 1.0,
            geo: [0.0; 3],
            collision_path: "collision.wcvx".to_string(),
            web_path: "viewer.html".to_string(),
            cell: 0.1,
            agent_height: 1.7,
            rename: String::new(),
            merge_into: 0,
            add_path: String::new(),
            cameras_path: String::new(),
            brightness: 1.0,
            saturation: 1.0,
            hue_deg: 0.0,
            tint: [1.0; 3],
            texture: None,
            shown: None,
            marquee: None,
        }
    }
}

impl SplatUi {
    pub fn has_scene(&self) -> bool {
        self.session.scene.splat_count() > 0
    }

    pub fn can_undo(&self) -> bool {
        self.session.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.session.can_redo()
    }

    /// Shows `scene`, framed.
    pub fn set_scene(&mut self, scene: weavecraft_splat::Scene) {
        self.view = weavecraft_splat::frame(scene.bounds(), self.settings.fov_deg);
        self.session.replace(scene);
        self.active = 0;
        self.measure.clear();
        self.revision += 1;
    }

    pub fn frame(&mut self) {
        self.view = weavecraft_splat::frame(self.session.scene.bounds(), self.settings.fov_deg);
        self.revision += 1;
    }

    /// Opens a PLY, compressed PLY or SPZ file.
    pub fn open(&mut self, path: &Path) -> Result<(), String> {
        let scene = weavecraft_splat::open(path).map_err(|e| e.to_string())?;
        self.set_scene(scene);
        Ok(())
    }

    /// Adds the splats of another PLY, compressed PLY or SPZ file as a new object (one undo step,
    /// "Add Object"), so two scenes can be lined up and merged. Returns the new object.
    pub fn add_file(&mut self, path: &Path) -> Result<usize, String> {
        let scene = weavecraft_splat::open(path).map_err(|e| e.to_string())?;
        let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Scene").to_string();
        let at = self.session.add_object(&name, scene.to_cloud()).map_err(|e| e.to_string())?;
        self.active = at;
        self.revision += 1;
        Ok(at)
    }

    pub fn load_sample(&mut self) {
        self.set_scene(weavecraft_splat::demo::scene());
    }

    /// Applies a command; the picture is redrawn either way. Returns what it did, or why not.
    pub fn run(&mut self, cmd: &Command) -> Result<weavecraft_splat::Applied, String> {
        self.revision += 1;
        self.session.apply(cmd).map_err(|e| e.to_string())
    }

    pub fn undo(&mut self) -> Option<&'static str> {
        self.revision += 1;
        self.session.undo()
    }

    pub fn redo(&mut self) -> Option<&'static str> {
        self.revision += 1;
        self.session.redo()
    }
}

/// An orbit drag of `d` pixels: a full turn is about 600 pixels.
pub fn orbit_by(v: &mut OrbitView, d: egui::Vec2) {
    v.orbit -= d.x * 0.01;
    v.tilt = (v.tilt + d.y * 0.01).clamp(-1.5, 1.5);
}

/// Dollying by `scroll` points: each 100 is about a fifth closer.
pub fn zoom_by(v: &mut OrbitView, scroll: f32) {
    v.distance = (v.distance * (-scroll * 0.002).exp()).clamp(1e-3, 1.0e6);
}

fn rgb(c: Color32) -> [f32; 3] {
    [f32::from(c.r()) / 255.0, f32::from(c.g()) / 255.0, f32::from(c.b()) / 255.0]
}

/// Runs a command for the app: the status bar says what happened or why not.
fn run(app: &mut WeaveApp, cmd: Command) -> bool {
    let label = cmd.label();
    match app.splat.run(&cmd) {
        Ok(a) => {
            app.status = match cmd {
                Command::Select { .. } => tlf!("{count} splats selected", count = app.splat.session.scene.selected_count()),
                _ => tlf!("{step}: {count} splats", step = tl!(label), count = a.changed),
            };
            true
        }
        Err(e) => {
            app.status = tlf!("{step} refused: {error}", step = tl!(label), error = e);
            false
        }
    }
}

pub(crate) fn selected(app: &WeaveApp) -> usize {
    app.splat.session.scene.selected_count()
}

/// Selects `lists` (splat indices per object), replacing, adding or removing.
fn select_lists(app: &mut WeaveApp, lists: Vec<Vec<usize>>, mode: Mode) {
    for (object, list) in lists.into_iter().enumerate() {
        if mode != Mode::Replace && list.is_empty() {
            continue;
        }
        run(app, Command::Select { object, shape: Shape::Indices { list }, mode });
    }
}

pub(crate) fn select_all_objects(app: &mut WeaveApp, shape: Shape) {
    for object in 0..app.splat.session.scene.objects.len() {
        run(app, Command::Select { object, shape: shape.clone(), mode: Mode::Replace });
    }
}

/// The splats whose centres fall inside `r` (picture pixels), per object.
fn inside(app: &WeaveApp, r: Rect, w: u32, h: u32) -> Vec<Vec<usize>> {
    let mut view = app.splat.view.sanitized();
    view.fov_deg = app.splat.settings.fov_deg;
    app.splat
        .session
        .scene
        .objects
        .iter()
        .map(|o| {
            if !o.visible {
                return Vec::new();
            }
            o.shown()
                .filter(|i| o.live(*i) && o.cloud.pos.get(*i).and_then(|p| view.project(w, h, *p)).is_some_and(|([x, y], _)| r.contains(pos2(x, y))))
                .collect()
        })
        .collect()
}

fn mode_of(m: egui::Modifiers) -> Mode {
    if m.shift {
        Mode::Add
    } else if m.command {
        Mode::Remove
    } else {
        Mode::Replace
    }
}

/// The viewer: the toolbar over the picture, or the empty state.
pub fn view(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    // a file dropped on the window opens
    let dropped = ui.ctx().input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf()));
    if let Some(path) = dropped {
        app.status = match app.splat.open(&path) {
            Ok(()) => tlf!("Opened {file}", file = path.display()),
            Err(e) => tlf!("Could not open {file}: {error}", file = path.display(), error = e),
        };
    }
    egui::Frame::new().inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| toolbar(app, ui));
    if !app.splat.has_scene() {
        empty_state(app, ui);
        return;
    }
    let rect = ui.available_rect_before_wrap();
    let resp = ui.allocate_rect(rect, Sense::click_and_drag());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, tl!("Splat viewport")));
    ui.painter().rect_filled(rect, 0.0, Color32::from_gray((app.splat.settings.background * 255.0) as u8));
    let k = (MAX_PICTURE / rect.width().max(rect.height()).max(1.0)).min(1.0);
    let (w, h) = (((rect.width() * k) as u32).max(8), ((rect.height() * k) as u32).max(8));
    input(app, ui, &resp, rect, k, w, h);
    viewport_menu(app, ui, &resp);
    draw(app, ui, rect, k, w, h);
    let text = tlf!("{count} splats · {selected} selected", count = app.splat.session.scene.splat_count(), selected = selected(app));
    ui.painter().text(rect.left_bottom() + vec2(10.0, -8.0), egui::Align2::LEFT_BOTTOM, text, egui::TextStyle::Small.resolve(ui.style()), pal.weak);
}

/// The viewport's context menu (a right click that does not drag, or the Menu key): the tools,
/// framing and the overlays.
fn viewport_menu(app: &mut WeaveApp, ui: &mut Ui, resp: &egui::Response) {
    let mut tool = app.splat.tool;
    let mut s = app.splat.settings.clone();
    let mut frame = false;
    crate::context_menu::attach(ui, resp, |ui| {
        for t in [Tool::Orbit, Tool::Select, Tool::Measure, Tool::Note] {
            if ui.radio(tool == t, tl!(t.label())).clicked() {
                tool = t;
                ui.close();
            }
        }
        ui.separator();
        if ui.button(tl!("Frame All")).clicked() {
            frame = true;
            ui.close();
        }
        ui.separator();
        ui.checkbox(&mut s.show_grid, tl!("Grid"));
        ui.checkbox(&mut s.show_bounds, tl!("Bounding box"));
        ui.checkbox(&mut s.show_cameras, tl!("Camera poses"));
        ui.checkbox(&mut s.show_selection, tl!("Tint selection"));
    });
    app.splat.tool = tool;
    if s != app.splat.settings {
        app.splat.settings = s;
    }
    if frame {
        app.splat.frame();
    }
}

fn toolbar(app: &mut WeaveApp, ui: &mut Ui) {
    ui.horizontal(|ui| {
        let mut tool = app.splat.tool;
        for (t, salt, glyph, tip) in [
            (Tool::Orbit, "splat-orbit", "compass", tl!("Drag to orbit, right-drag to pan, scroll to zoom")),
            (Tool::Select, "splat-select", "marquee_rect", tl!("Click to pick a splat, drag to box-select; Shift adds, Ctrl removes")),
            (Tool::Measure, "splat-measure", "ruler", tl!("Click points to measure the distance between them, and the angle at three")),
            (Tool::Note, "splat-note", "note", tl!("Click to pin the note text to a point")),
        ] {
            let label = tl!(t.label());
            if crate::toolbar::icon_toggle(ui, salt, glyph, label, &format!("{label}\n{tip}"), tool == t) {
                tool = t;
            }
        }
        app.splat.tool = tool;
        ui.separator();
        let why = (!app.splat.has_scene()).then(|| tl!("Open a splat scene first"));
        if crate::toolbar::icon_button_if(ui, "splat-frame", "maximize_2", tl!("Frame All"), &format!("{} (F)", tl!("Frame All")), why) {
            app.splat.frame();
        }
        // stays open while settings are changed; a click outside closes it
        let config = egui::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        egui::menu::MenuButton::new(tl!("Display")).config(config).ui(ui, |ui| display_menu(app, ui));
    });
}

fn display_menu(app: &mut WeaveApp, ui: &mut Ui) {
    let mut s = app.splat.settings.clone();
    let mut changed = false;
    let bands = [tl!("Colour only"), tl!("Up to band 1"), tl!("Up to band 2"), tl!("Up to band 3")];
    egui::ComboBox::from_label(tl!("Spherical harmonics")).selected_text(bands[usize::from(s.sh_degree.min(3))].to_string()).show_ui(ui, |ui| {
        for (d, name) in bands.iter().enumerate() {
            changed |= ui.selectable_value(&mut s.sh_degree, d as u8, name.to_string()).changed();
        }
    });
    egui::ComboBox::from_label(tl!("Tone mapping")).selected_text(tl!(s.tone.label())).show_ui(ui, |ui| {
        for t in weavecraft_splat::ToneMap::ALL {
            changed |= ui.selectable_value(&mut s.tone, t, tl!(t.label())).changed();
        }
    });
    changed |= ui.add(egui::Slider::new(&mut s.exposure, -4.0..=4.0).text(tl!("Exposure (stops)"))).changed();
    changed |= ui.add(egui::Slider::new(&mut s.fov_deg, 10.0..=120.0).text(tl!("Field of view (°)"))).changed();
    changed |= ui.add(egui::Slider::new(&mut s.background, 0.0..=1.0).text(tl!("Background"))).changed();
    egui::ComboBox::from_label(tl!("Draw splats as")).selected_text(tl!(s.look.label())).show_ui(ui, |ui| {
        for l in weavecraft_splat::Look::ALL {
            changed |= ui.selectable_value(&mut s.look, l, tl!(l.label())).changed();
        }
    });
    ui.separator();
    changed |= ui.checkbox(&mut s.show_grid, tl!("Grid")).changed();
    egui::ComboBox::from_label(tl!("Grid plane")).selected_text(tl!(s.grid_plane.label())).show_ui(ui, |ui| {
        for p in weavecraft_splat::GridPlane::ALL {
            changed |= ui.selectable_value(&mut s.grid_plane, p, tl!(p.label())).changed();
        }
    });
    changed |= ui.checkbox(&mut s.show_bounds, tl!("Bounding box")).changed();
    changed |= ui.checkbox(&mut s.show_cameras, tl!("Camera poses")).changed();
    changed |= ui.checkbox(&mut s.show_selection, tl!("Tint selection")).changed();
    if changed {
        app.splat.settings = s;
    }
}

fn empty_state(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    egui::Frame::new().inner_margin(egui::Margin::symmetric(16, 12)).show(ui, |ui| {
        ui.label(egui::RichText::new(tl!("Open a splat scene to look around it.")).strong().color(pal.text));
        ui.label(egui::RichText::new(tl!("Drop a .ply, .compressed.ply or .spz file on the window, or type its path.")).color(pal.weak));
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let label = ui.label(tl!("File path")).id;
            let edit = ui.add(egui::TextEdit::singleline(&mut app.splat.open_path).desired_width(360.0)).labelled_by(label);
            let go = ui.add_enabled(!app.splat.open_path.trim().is_empty(), egui::Button::new(tl!("Open Splat File"))).clicked();
            if go || (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !app.splat.open_path.trim().is_empty()) {
                let path = std::path::PathBuf::from(app.splat.open_path.trim());
                app.status = match app.splat.open(&path) {
                    Ok(()) => tlf!("Opened {file}", file = path.display()),
                    Err(e) => tlf!("Could not open {file}: {error}", file = path.display(), error = e),
                };
            }
        });
        ui.add_space(4.0);
        if ui.button(tl!("Use Sample Scene")).on_hover_text(tl!("A small made-up scene to try the viewer")).clicked() {
            app.splat.load_sample();
            app.status = tl!("Sample scene").to_string();
        }
    });
}

/// Mouse and keys over the picture.
fn input(app: &mut WeaveApp, ui: &mut Ui, resp: &egui::Response, rect: Rect, k: f32, w: u32, h: u32) {
    let to_px = |p: Pos2| pos2((p.x - rect.left()) * k, (p.y - rect.top()) * k);
    let (mods, scroll) = ui.input(|i| (i.modifiers, i.smooth_scroll_delta.y));
    if resp.hovered() && scroll != 0.0 {
        zoom_by(&mut app.splat.view, scroll);
    }
    let pan = resp.dragged_by(egui::PointerButton::Secondary) || resp.dragged_by(egui::PointerButton::Middle);
    let primary = resp.dragged_by(egui::PointerButton::Primary);
    if pan {
        let d = resp.drag_delta() * k;
        app.splat.view.pan(d.x, d.y, h);
    } else if primary && (app.splat.tool != Tool::Select || mods.alt) {
        orbit_by(&mut app.splat.view, resp.drag_delta());
    } else if primary && resp.drag_started() {
        app.splat.marquee = resp.interact_pointer_pos();
    }
    if resp.drag_stopped()
        && let (Some(start), Some(end)) = (app.splat.marquee.take(), resp.interact_pointer_pos())
    {
        let lists = inside(app, Rect::from_two_pos(to_px(start), to_px(end)), w, h);
        select_lists(app, lists, mode_of(mods));
    }
    if resp.double_clicked() {
        app.splat.frame();
    } else if resp.clicked_by(egui::PointerButton::Primary)
        && app.splat.tool == Tool::Select
        && let Some(p) = resp.interact_pointer_pos()
    {
        let mut view = app.splat.view.sanitized();
        view.fov_deg = app.splat.settings.fov_deg;
        let px = to_px(p);
        let hit = weavecraft_splat::pick(&app.splat.session.scene, &app.splat.settings, &view, w, h, [px.x, px.y]);
        let mut lists = vec![Vec::new(); app.splat.session.scene.objects.len()];
        if let Some(hit) = hit
            && let Some(l) = lists.get_mut(hit.object)
        {
            l.push(hit.index);
        }
        select_lists(app, lists, mode_of(mods));
    }
    if resp.clicked_by(egui::PointerButton::Primary)
        && matches!(app.splat.tool, Tool::Measure | Tool::Note)
        && let Some(p) = resp.interact_pointer_pos()
    {
        let mut view = app.splat.view.sanitized();
        view.fov_deg = app.splat.settings.fov_deg;
        let px = to_px(p);
        if let Some(hit) = weavecraft_splat::pick(&app.splat.session.scene, &app.splat.settings, &view, w, h, [px.x, px.y]) {
            if app.splat.tool == Tool::Measure {
                if app.splat.measure.len() >= 8 {
                    app.splat.measure.clear();
                }
                app.splat.measure.push(hit.pos);
                app.splat.revision += 1;
                app.status = measurement_text(app);
            } else {
                let text = app.splat.note_text.clone();
                run(app, Command::AddNote { pos: hit.pos, text });
                save_notes_hint(app);
            }
        } else {
            app.status = tl!("Nothing there to pick: click on a splat").to_string();
        }
    }
}

/// The measurement so far, as a sentence for the status bar.
fn measurement_text(app: &WeaveApp) -> String {
    let m = &app.splat.measure;
    let metres = app.splat.session.scene.in_metres;
    let total = weavecraft_splat::measure::format_length(weavecraft_splat::measure::path_length(m), metres);
    match m.as_slice() {
        [_] => tl!("Click a second point").to_string(),
        [a, b, c] => match weavecraft_splat::measure::angle_deg(*a, *b, *c) {
            Some(deg) => tlf!("Length {length}, angle {angle}°", length = total, angle = format!("{deg:.1}")),
            None => tlf!("Length {length}", length = total),
        },
        _ => tlf!("Length {length}", length = total),
    }
}

fn save_notes_hint(app: &mut WeaveApp) {
    app.status = tl!("Note added; it is saved beside the file when you export").to_string();
}

/// Select None (D in the viewer, `actions.rs`): drops the measurement, or when there is none the
/// selection. (The UI runtime keeps Escape for itself.)
pub(crate) fn clear(app: &mut WeaveApp) {
    if app.splat.measure.is_empty() {
        select_all_objects(app, Shape::None);
    } else {
        app.splat.measure.clear();
        app.splat.revision += 1;
    }
}

/// Runs `make` on every object that has a selection.
fn each_selected(app: &mut WeaveApp, make: impl Fn(usize) -> Command) {
    let with: Vec<usize> = app.splat.session.scene.objects.iter().enumerate().filter(|(_, o)| !o.selected().is_empty()).map(|(i, _)| i).collect();
    // from the last object down, so a split or duplicate never shifts one still to come
    for i in with.into_iter().rev() {
        run(app, make(i));
    }
}

pub(crate) fn hide_selected(app: &mut WeaveApp) {
    each_selected(app, |object| Command::Hide { object, hidden: true });
}

pub(crate) fn lock_selected(app: &mut WeaveApp) {
    each_selected(app, |object| Command::Lock { object, locked: true });
}

pub(crate) fn delete_selected(app: &mut WeaveApp) {
    each_selected(app, |object| Command::Delete { object });
}

/// Draws the picture and the overlays.
fn draw(app: &mut WeaveApp, ui: &mut Ui, rect: Rect, k: f32, w: u32, h: u32) {
    let pal = app.theme.palette(app.light);
    let accent = [pal.accent.r(), pal.accent.g(), pal.accent.b()];
    let mut view = app.splat.view.sanitized();
    view.fov_deg = app.splat.settings.fov_deg;
    let now = Shown { revision: app.splat.revision, view, settings: app.splat.settings.clone(), size: [w, h], accent };
    if app.splat.shown.as_ref() != Some(&now) || app.splat.texture.is_none() {
        let img = weavecraft_splat::render(&app.splat.session.scene, &app.splat.settings, &view, w, h, rgb(pal.accent));
        let color = egui::ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &img.to_rgba8());
        match app.splat.texture.as_mut() {
            Some(t) => t.set(color, egui::TextureOptions::LINEAR),
            None => app.splat.texture = Some(ui.ctx().load_texture("weavecraft-splat-view", color, egui::TextureOptions::LINEAR)),
        }
        app.splat.shown = Some(now);
    }
    let painter = ui.painter_at(rect);
    if let Some(t) = &app.splat.texture {
        painter.image(t.id(), rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    }
    let scene = &app.splat.session.scene;
    let s = &app.splat.settings;
    let bounds = scene.bounds();
    let to_screen = |p: [f32; 3]| view.project(w, h, p).map(|([x, y], _)| pos2(rect.left() + x / k, rect.top() + y / k));
    let lines = |segs: Vec<Segment>, stroke: Stroke| {
        for (a, b) in segs {
            if let (Some(a), Some(b)) = (to_screen(a), to_screen(b)) {
                painter.line_segment([a, b], stroke);
            }
        }
    };
    if s.look == weavecraft_splat::Look::Rings {
        let stroke = Stroke::new(1.0, pal.text.gamma_multiply(0.7));
        for ring in weavecraft_splat::ring_loops(scene) {
            let pts: Vec<Pos2> = ring.iter().filter_map(|p| to_screen(*p)).collect();
            if pts.len() == ring.len() {
                painter.add(egui::Shape::line(pts, stroke));
            }
        }
    }
    if s.show_grid {
        lines(weavecraft_splat::grid_segments(bounds, s.grid_plane), Stroke::new(1.0, pal.line.gamma_multiply(0.8)));
    }
    if s.show_bounds
        && let Some((lo, hi)) = bounds
    {
        lines(weavecraft_splat::bounds_segments(lo, hi), Stroke::new(1.0, pal.weak));
    }
    if s.show_cameras {
        let size = weavecraft_splat::camera_size(bounds);
        for c in &scene.cameras {
            lines(weavecraft_splat::camera_segments(c, size), Stroke::new(1.5, pal.accent));
        }
    }
    let font = egui::TextStyle::Small.resolve(ui.style());
    for n in &scene.annotations {
        if let Some(p) = to_screen(n.pos) {
            painter.circle_filled(p, 4.0, pal.accent);
            painter.circle_stroke(p, 4.0, Stroke::new(1.0, pal.text));
            painter.text(p + vec2(7.0, -2.0), egui::Align2::LEFT_BOTTOM, &n.text, font.clone(), pal.text);
        }
    }
    let m = &app.splat.measure;
    let metres = scene.in_metres;
    for pair in m.windows(2) {
        if let (Some(a), Some(b)) = (to_screen(pair[0]), to_screen(pair[1])) {
            painter.line_segment([a, b], Stroke::new(2.0, pal.accent));
            let text = weavecraft_splat::measure::format_length(weavecraft_splat::measure::distance(pair[0], pair[1]), metres);
            painter.text(a.lerp(b, 0.5) + vec2(0.0, -6.0), egui::Align2::CENTER_BOTTOM, text, font.clone(), pal.text);
        }
    }
    for p in m.iter().filter_map(|p| to_screen(*p)) {
        painter.circle_filled(p, 4.0, pal.accent);
    }
    if let (Some(start), Some(now)) = (app.splat.marquee, ui.input(|i| i.pointer.hover_pos())) {
        let r = Rect::from_two_pos(start, now);
        painter.rect_filled(r, 0.0, pal.accent.gamma_multiply(0.15));
        painter.rect_stroke(r, 0.0, Stroke::new(1.0, pal.accent), egui::StrokeKind::Inside);
    }
}

/// The Selection panel: the scene's objects, selecting, editing the selection, transforming and
/// exporting.
pub fn selection_panel(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    if !app.splat.has_scene() {
        ui.label(egui::RichText::new(tl!("Open a splat scene to select and edit it.")).color(pal.weak));
        return;
    }
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        objects(app, ui);
        ui.add_space(6.0);
        egui::CollapsingHeader::new(tl!("Select")).default_open(true).show(ui, |ui| select_section(app, ui));
        egui::CollapsingHeader::new(tl!("Edit Selection")).default_open(true).show(ui, |ui| edit_section(app, ui));
        egui::CollapsingHeader::new(tl!("Transform")).default_open(false).show(ui, |ui| transform_section(app, ui));
        egui::CollapsingHeader::new(tl!("Adjust Colour")).default_open(false).show(ui, |ui| colour_section(app, ui));
        egui::CollapsingHeader::new(tl!("Measure and Notes")).default_open(false).show(ui, |ui| measure_section(app, ui));
        egui::CollapsingHeader::new(tl!("Place in the World")).default_open(false).show(ui, |ui| world_section(app, ui));
        egui::CollapsingHeader::new(tl!("Export")).default_open(false).show(ui, |ui| export_section(app, ui));
    });
}

fn objects(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    ui.label(egui::RichText::new(tl!("Objects")).strong().color(pal.text));
    let n = app.splat.session.scene.objects.len();
    app.splat.active = app.splat.active.min(n.saturating_sub(1));
    let mut cmds = Vec::new();
    for i in 0..n {
        let Some(o) = app.splat.session.scene.objects.get(i) else { continue };
        let (name, len, visible, hidden, locked) = (o.name.clone(), o.len(), o.visible, o.count(weavecraft_splat::HIDDEN), o.count(weavecraft_splat::LOCKED));
        ui.horizontal(|ui| {
            let mut v = visible;
            if ui.checkbox(&mut v, tlf!("Show {name}", name = name)).changed() {
                cmds.push(Command::SetVisible { object: i, visible: v });
            }
            let extra = [(hidden > 0).then(|| tlf!("{count} hidden", count = hidden)), (locked > 0).then(|| tlf!("{count} locked", count = locked))]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(", ");
            let text = if extra.is_empty() { tlf!("{count} splats", count = len) } else { format!("{} · {extra}", tlf!("{count} splats", count = len)) };
            if ui.selectable_label(app.splat.active == i, text).on_hover_text(tlf!("Work on {name}", name = name)).clicked() {
                app.splat.active = i;
            }
        });
    }
    for c in cmds {
        run(app, c);
    }
    object_tools(app, ui);
}

/// Rename, merge and remove the active object, and add another file as an object.
fn object_tools(app: &mut WeaveApp, ui: &mut Ui) {
    let n = app.splat.session.scene.objects.len();
    let active = app.splat.active;
    let name = app.splat.session.scene.objects.get(active).map(|o| o.name.clone()).unwrap_or_default();
    ui.horizontal(|ui| {
        let l = ui.label(tl!("Object name")).id;
        ui.add(egui::TextEdit::singleline(&mut app.splat.rename).hint_text(name.clone()).desired_width(140.0)).labelled_by(l);
        let new = app.splat.rename.trim().to_string();
        if ui.add_enabled(!new.is_empty(), egui::Button::new(tl!("Rename Object"))).clicked() {
            if run(app, Command::Rename { object: active, name: new }) {
                app.splat.rename.clear();
            }
        }
    });
    if n > 1 {
        if app.splat.merge_into >= n || app.splat.merge_into == active {
            app.splat.merge_into = usize::from(active == 0);
        }
        let target = app.splat.session.scene.objects.get(app.splat.merge_into).map(|o| o.name.clone()).unwrap_or_default();
        ui.horizontal(|ui| {
            egui::ComboBox::from_label(tl!("Merge into")).selected_text(target).show_ui(ui, |ui| {
                for (i, o) in app.splat.session.scene.objects.iter().enumerate() {
                    if i != active {
                        ui.selectable_value(&mut app.splat.merge_into, i, o.name.clone());
                    }
                }
            });
            if ui.button(tl!("Merge Objects")).on_hover_text(tlf!("Move every splat of {name} into the chosen object", name = name)).clicked() {
                let into = app.splat.merge_into;
                if run(app, Command::Merge { from: active, into }) {
                    app.splat.active = if into > active { into - 1 } else { into };
                }
            }
        });
        if ui.button(tl!("Remove Object")).on_hover_text(tlf!("Take {name} out of the scene", name = name)).clicked()
            && run(app, Command::RemoveObject { object: active })
        {
            app.splat.active = active.saturating_sub(1);
        }
    }
    ui.horizontal(|ui| {
        let l = ui.label(tl!("Add file")).id;
        ui.add(egui::TextEdit::singleline(&mut app.splat.add_path).hint_text(tl!("Another .ply, .compressed.ply or .spz")).desired_width(180.0)).labelled_by(l);
        let path = app.splat.add_path.trim().to_string();
        if ui.add_enabled(!path.is_empty(), egui::Button::new(tl!("Add as Object"))).clicked() {
            let path = std::path::PathBuf::from(path);
            app.status = match app.splat.add_file(&path) {
                Ok(_) => tlf!("Added {file} as an object", file = path.display()),
                Err(e) => tlf!("Could not open {file}: {error}", file = path.display(), error = e),
            };
        }
    });
}

/// Brightness, saturation, hue and tint for the selection (the active object when nothing is
/// selected), applied as one Adjust Colour step.
fn colour_section(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let any = selected(app) > 0;
    ui.label(
        egui::RichText::new(if any { tl!("Changes the selected splats.") } else { tl!("Nothing is selected: changes the whole active object.") })
            .color(pal.weak),
    );
    let s = &mut app.splat;
    ui.add(egui::Slider::new(&mut s.brightness, 0.0..=4.0).text(tl!("Brightness")));
    ui.add(egui::Slider::new(&mut s.saturation, 0.0..=4.0).text(tl!("Saturation")));
    ui.add(egui::Slider::new(&mut s.hue_deg, -180.0..=180.0).text(tl!("Hue turn (°)")));
    for (k, name) in [tl!("Tint red"), tl!("Tint green"), tl!("Tint blue")].into_iter().enumerate() {
        ui.add(egui::Slider::new(&mut s.tint[k], 0.0..=2.0).text(name));
    }
    ui.horizontal(|ui| {
        if ui.button(tl!("Apply Colour")).clicked() {
            let (brightness, saturation, hue_deg, tint) = (app.splat.brightness, app.splat.saturation, app.splat.hue_deg, app.splat.tint);
            let make = |object| Command::AdjustColor { object, brightness, saturation, hue_deg, tint };
            if any {
                each_selected(app, make);
            } else {
                let object = app.splat.active;
                run(app, make(object));
            }
        }
        if ui.button(tl!("Reset Sliders")).clicked() {
            app.splat.brightness = 1.0;
            app.splat.saturation = 1.0;
            app.splat.hue_deg = 0.0;
            app.splat.tint = [1.0; 3];
        }
    });
}

fn select_section(app: &mut WeaveApp, ui: &mut Ui) {
    ui.horizontal_wrapped(|ui| {
        if ui.button(tl!("Select All")).on_hover_text("A").clicked() {
            select_all_objects(app, Shape::All);
        }
        if ui.button(tl!("Select None")).on_hover_text("D").clicked() {
            select_all_objects(app, Shape::None);
        }
        if ui.button(tl!("Invert Selection")).on_hover_text("I").clicked() {
            select_all_objects(app, Shape::Invert);
        }
    });
    ui.add(egui::Slider::new(&mut app.splat.faint, 0.0..=1.0).text(tl!("Fainter than")));
    if ui.button(tl!("Select Faint Splats")).on_hover_text(tl!("Floaters: splats more transparent than the slider")).clicked() {
        select_all_objects(app, Shape::Opacity { below: app.splat.faint });
    }
    ui.add(egui::Slider::new(&mut app.splat.large, 0.01..=5.0).logarithmic(true).text(tl!("Larger than")));
    if ui.button(tl!("Select Large Splats")).on_hover_text(tl!("Splats whose biggest axis is longer than the slider")).clicked() {
        select_all_objects(app, Shape::Size { above: app.splat.large });
    }
}

fn edit_section(app: &mut WeaveApp, ui: &mut Ui) {
    let any = selected(app) > 0;
    ui.horizontal_wrapped(|ui| {
        if ui.add_enabled(any, egui::Button::new(tl!("Hide Selection"))).on_hover_text("H").clicked() {
            hide_selected(app);
        }
        if ui.add_enabled(any, egui::Button::new(tl!("Lock Selection"))).on_hover_text("L").clicked() {
            lock_selected(app);
        }
    });
    ui.horizontal_wrapped(|ui| {
        if ui.button(tl!("Show All Hidden")).clicked() {
            for object in 0..app.splat.session.scene.objects.len() {
                run(app, Command::Hide { object, hidden: false });
            }
        }
        if ui.button(tl!("Unlock All")).clicked() {
            for object in 0..app.splat.session.scene.objects.len() {
                run(app, Command::Lock { object, locked: false });
            }
        }
    });
    ui.horizontal_wrapped(|ui| {
        if ui.add_enabled(any, egui::Button::new(tl!("Split Selection"))).on_hover_text(tl!("Move the selection into its own object")).clicked() {
            each_selected(app, |object| Command::Split { object, name: None });
        }
        if ui.add_enabled(any, egui::Button::new(tl!("Duplicate Selection"))).on_hover_text(tl!("Copy the selection into a new object")).clicked() {
            each_selected(app, |object| Command::Duplicate { object, offset: [0.0; 3] });
        }
        if ui.add_enabled(any, egui::Button::new(tl!("Delete Selection"))).on_hover_text("Delete").clicked() {
            delete_selected(app);
        }
    });
    ui.horizontal(|ui| {
        if ui.add_enabled(app.splat.can_undo(), egui::Button::new(tl!("Undo Edit"))).clicked() {
            app.undo();
        }
        if ui.add_enabled(app.splat.can_redo(), egui::Button::new(tl!("Redo Edit"))).clicked() {
            app.redo();
        }
    });
}

fn transform_section(app: &mut WeaveApp, ui: &mut Ui) {
    let any = selected(app) > 0;
    let s = &mut app.splat;
    for (axis, name) in ["X", "Y", "Z"].into_iter().enumerate() {
        ui.horizontal(|ui| {
            let l = ui.label(tlf!("Move {axis}", axis = name)).id;
            ui.add(egui::DragValue::new(&mut s.translate[axis]).speed(0.02)).labelled_by(l);
            let l = ui.label(tlf!("Rotate {axis} (°)", axis = name)).id;
            ui.add(egui::DragValue::new(&mut s.rotate[axis]).speed(0.5)).labelled_by(l);
        });
    }
    ui.horizontal(|ui| {
        let l = ui.label(tl!("Scale")).id;
        ui.add(egui::DragValue::new(&mut s.scale).speed(0.01).range(0.001..=1000.0)).labelled_by(l);
    });
    if ui.add_enabled(any, egui::Button::new(tl!("Apply Transform"))).on_hover_text(tl!("Turn, scale and move the selection about its centre")).clicked() {
        let (t, r, sc) = (app.splat.translate, app.splat.rotate, app.splat.scale);
        each_selected(app, |object| Command::Transform { object, translate: t, rotate_deg: r, scale: sc });
        app.splat.translate = [0.0; 3];
        app.splat.rotate = [0.0; 3];
        app.splat.scale = 1.0;
    }
}

fn measure_section(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    ui.label(egui::RichText::new(tl!("With the Measure tool, click points in the scene.")).color(pal.weak));
    if app.splat.measure.is_empty() {
        ui.label(egui::RichText::new(tl!("No points picked.")).color(pal.weak));
    } else {
        ui.label(measurement_text(app));
    }
    if ui.add_enabled(!app.splat.measure.is_empty(), egui::Button::new(tl!("Clear Measurement"))).on_hover_text("D").clicked() {
        app.splat.measure.clear();
        app.splat.revision += 1;
    }
    ui.separator();
    let l = ui.label(tl!("Note text")).id;
    ui.add(egui::TextEdit::singleline(&mut app.splat.note_text).desired_width(f32::INFINITY)).labelled_by(l);
    ui.label(egui::RichText::new(tl!("With the Note tool, click a point to pin the note.")).color(pal.weak));
    let mut remove = None;
    for (i, n) in app.splat.session.scene.annotations.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.label(&n.text);
            if ui.small_button(tlf!("Remove note {n}", n = i + 1)).clicked() {
                remove = Some(i);
            }
        });
    }
    if let Some(index) = remove {
        run(app, Command::RemoveNote { index });
    }
    if ui
        .button(tl!("Add Camera at View"))
        .on_hover_text(tl!("Keep the current view as a camera pose; poses show in the scene and in the web viewer's tour"))
        .clicked()
    {
        let mut view = app.splat.view.sanitized();
        view.fov_deg = app.splat.settings.fov_deg;
        // the camera looks along +Z, turned by the orbit and tilt
        let q = {
            let (so, co) = (view.orbit * 0.5).sin_cos();
            let (st, ct) = (view.tilt * 0.5).sin_cos();
            // R = Ry(orbit) * Rx(tilt), then the camera is the inverse (world from view)
            let qy = [co, 0.0, so, 0.0];
            let qx = [ct, st, 0.0, 0.0];
            let r = weavecraft_splat::math::quat_mul(qy, qx);
            [r[0], -r[1], -r[2], -r[3]]
        };
        let name = tlf!("Camera {n}", n = app.splat.session.scene.cameras.len() + 1);
        run(app, Command::AddCamera { name, pos: view.eye(), rot: q, fov_deg: view.fov_deg });
    }
    cameras_section(app, ui);
}

/// The scene's cameras, with Import Cameras from a photogrammetry model or a Track solve.
fn cameras_section(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    ui.separator();
    ui.label(egui::RichText::new(tlf!("{count} cameras", count = app.splat.session.scene.cameras.len())).color(pal.text));
    let mut remove = None;
    for (i, c) in app.splat.session.scene.cameras.iter().enumerate().take(50) {
        ui.horizontal(|ui| {
            ui.label(&c.name);
            if ui.small_button(tlf!("Remove camera {n}", n = i + 1)).clicked() {
                remove = Some(i);
            }
        });
    }
    if let Some(index) = remove {
        run(app, Command::RemoveCamera { index });
    }
    let l = ui.label(tl!("Camera model folder")).id;
    ui.add(egui::TextEdit::singleline(&mut app.splat.cameras_path).hint_text(tl!("A folder with cameras.txt and images.txt")).desired_width(f32::INFINITY))
        .labelled_by(l);
    let folder = app.splat.cameras_path.trim().to_string();
    if ui
        .add_enabled(!folder.is_empty(), egui::Button::new(tl!("Import Cameras")))
        .on_hover_text(tl!("Adds the camera of every photo in a COLMAP text model, as photogrammetry tools and Track solves write it"))
        .clicked()
    {
        let folder = std::path::PathBuf::from(folder);
        match weavecraft_splat::import::colmap_cameras(&folder) {
            Ok((cmd, skipped)) => {
                if run(app, cmd) {
                    let count = app.splat.session.scene.cameras.len();
                    app.status = if skipped > 0 {
                        tlf!("Imported cameras: the scene has {count}; {skipped} unreadable lines skipped", count = count, skipped = skipped)
                    } else {
                        tlf!("Imported cameras: the scene has {count}", count = count)
                    };
                }
            }
            Err(e) => app.status = tlf!("Cameras not imported: {error}", error = e),
        }
    }
}

fn world_section(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let metres = app.splat.session.scene.in_metres;
    ui.label(egui::RichText::new(if metres { tl!("The scene is in metres.") } else { tl!("The scene is in its own units.") }).color(pal.weak));
    let points = app.splat.measure.clone();
    ui.horizontal(|ui| {
        let l = ui.label(tl!("Known length (m)")).id;
        ui.add(egui::DragValue::new(&mut app.splat.known_length).speed(0.01).range(0.001..=100_000.0)).labelled_by(l);
    });
    if ui
        .add_enabled(points.len() >= 2, egui::Button::new(tl!("Set Scale from First Two Points")))
        .on_hover_text(tl!("Measure something of known size, then give its length"))
        .clicked()
        && let [a, b, ..] = points.as_slice()
    {
        let length = app.splat.known_length;
        if run(app, Command::SetScale { from: *a, to: *b, length }) {
            app.splat.measure.clear();
        }
    }
    if ui
        .add_enabled(points.len() >= 3, egui::Button::new(tl!("Level Ground from First Three Points")))
        .on_hover_text(tl!("Pick three points on the floor"))
        .clicked()
        && let [a, b, c, ..] = points.as_slice()
    {
        if run(app, Command::LevelGround { points: [*a, *b, *c] }) {
            app.splat.measure.clear();
        }
        app.splat.frame();
    }
    if ui.add_enabled(!points.is_empty(), egui::Button::new(tl!("Set Origin to Last Point"))).clicked()
        && let Some(p) = points.last()
    {
        if run(app, Command::SetOrigin { pos: *p }) {
            app.splat.measure.clear();
        }
        app.splat.frame();
    }
    ui.separator();
    ui.label(egui::RichText::new(tl!("Where the origin is on Earth")).color(pal.weak));
    for (k, name) in [tl!("Latitude (°)"), tl!("Longitude (°)"), tl!("Height (m)")].into_iter().enumerate() {
        ui.horizontal(|ui| {
            let l = ui.label(name).id;
            ui.add(egui::DragValue::new(&mut app.splat.geo[k]).speed(0.0001)).labelled_by(l);
        });
    }
    ui.horizontal(|ui| {
        if ui.button(tl!("Set Location")).clicked() {
            let [lat, lon, alt] = app.splat.geo;
            run(app, Command::SetLocation { lat, lon, alt });
        }
        if ui.add_enabled(app.splat.session.scene.geo.is_some(), egui::Button::new(tl!("Clear Location"))).clicked() {
            run(app, Command::ClearLocation);
        }
    });
    if let (Some(anchor), Some(p)) = (app.splat.session.scene.geo, points.last()) {
        let (lat, lon, alt) = weavecraft_splat::measure::geo_from_scene(&anchor, *p);
        ui.label(tlf!("Last point: {lat}, {lon}, {alt} m", lat = format!("{lat:.6}"), lon = format!("{lon:.6}"), alt = format!("{alt:.1}")));
    }
}

fn export_section(app: &mut WeaveApp, ui: &mut Ui) {
    let l = ui.label(tl!("Write to")).id;
    ui.add(egui::TextEdit::singleline(&mut app.splat.export_path).desired_width(f32::INFINITY)).labelled_by(l);
    ui.checkbox(&mut app.splat.selected_only, tl!("Selected splats only"));
    ui.label(egui::RichText::new(tl!("The file name picks the format: .ply, .compressed.ply or .spz.")).color(app.theme.palette(app.light).weak));
    if ui.add_enabled(!app.splat.export_path.trim().is_empty(), egui::Button::new(tl!("Export Scene"))).clicked() {
        let path = std::path::PathBuf::from(app.splat.export_path.trim());
        let scene = &app.splat.session.scene;
        let r = if app.splat.selected_only { weavecraft_splat::export_selection(scene, &path) } else { weavecraft_splat::export(scene, &path) };
        app.status = match r {
            Ok(f) => tlf!("Wrote {file} as {format}", file = path.display(), format = f.label()),
            Err(e) => tlf!("Not exported: {error}", error = e),
        };
    }
    ui.separator();
    let l = ui.label(tl!("Collision file")).id;
    ui.add(egui::TextEdit::singleline(&mut app.splat.collision_path).desired_width(f32::INFINITY)).labelled_by(l);
    ui.horizontal(|ui| {
        let l = ui.label(tl!("Cell size")).id;
        ui.add(egui::DragValue::new(&mut app.splat.cell).speed(0.01).range(0.01..=10.0)).labelled_by(l);
        let l = ui.label(tl!("Head room")).id;
        ui.add(egui::DragValue::new(&mut app.splat.agent_height).speed(0.05).range(0.1..=10.0)).labelled_by(l);
    });
    if ui
        .add_enabled(!app.splat.collision_path.trim().is_empty(), egui::Button::new(tl!("Export Collision Voxels")))
        .on_hover_text(tl!("Solid cells and the columns a person can walk on"))
        .clicked()
    {
        let path = std::path::PathBuf::from(app.splat.collision_path.trim());
        let o = weavecraft_splat::voxel::Options { cell: app.splat.cell, agent_height: app.splat.agent_height, ..Default::default() };
        app.status = match weavecraft_splat::voxel::export(&app.splat.session.scene, &o, &path) {
            Ok(d) => tlf!("Wrote {file}: {solid} solid cells, {walkable} walkable columns", file = path.display(), solid = d.solid, walkable = d.walkable),
            Err(e) => tlf!("Not exported: {error}", error = e),
        };
    }
    ui.separator();
    let l = ui.label(tl!("Web page")).id;
    ui.add(egui::TextEdit::singleline(&mut app.splat.web_path).desired_width(f32::INFINITY)).labelled_by(l);
    if ui
        .add_enabled(!app.splat.web_path.trim().is_empty(), egui::Button::new(tl!("Export Web Viewer")))
        .on_hover_text(tl!("One HTML file that shows the scene in a browser"))
        .clicked()
    {
        let path = std::path::PathBuf::from(app.splat.web_path.trim());
        let o =
            weavecraft_splat::web::WebOptions { title: path.file_stem().and_then(|s| s.to_str()).unwrap_or("Splat scene").to_string(), ..Default::default() };
        app.status = match weavecraft_splat::web::export(&app.splat.session.scene, &o, &path) {
            Ok(bytes) => tlf!("Wrote {file} ({kb} KB)", file = path.display(), kb = bytes / 1024),
            Err(e) => tlf!("Not exported: {error}", error = e),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_splat::SELECTED;

    #[test]
    fn dragging_orbits_and_the_wheel_zooms() {
        let mut v = OrbitView::default();
        let before = v;
        orbit_by(&mut v, vec2(100.0, 50.0));
        assert!(v.orbit < before.orbit && v.tilt > before.tilt);
        orbit_by(&mut v, vec2(0.0, 1.0e6));
        assert!(v.tilt <= 1.5, "looking straight down is held short");
        let d = v.distance;
        zoom_by(&mut v, 100.0);
        assert!(v.distance < d);
        zoom_by(&mut v, -1.0e9);
        assert!(v.distance.is_finite() && v.distance <= 1.0e6);
    }

    #[test]
    fn the_selected_flag_is_what_the_panel_counts() {
        let mut s = SplatUi::default();
        s.load_sample();
        assert!(s.has_scene());
        assert_eq!(s.session.scene.selected_count(), 0);
        s.run(&Command::Select { object: 0, shape: Shape::All, mode: Mode::Replace }).unwrap();
        assert_eq!(s.session.scene.selected_count(), s.session.scene.splat_count());
        assert!(s.session.scene.objects[0].flag(0, SELECTED));
    }
}
