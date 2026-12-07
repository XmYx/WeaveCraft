//! The show's outputs: any number of windows, each showing the main picture or one node's
//! texture, windowed or borderless full screen on a display chosen by number (in the system's
//! order; a number past the last display leaves the window where it is, so an unplugged display
//! never stops the show), through its own projection mapping.
//!
//! The mapping (`weavecraft_graph::outputs`) is drawn as a textured mesh, so the graphics card
//! does the warp: the slice of the picture it shows, a corner pin with perspective or a mesh warp
//! of up to 9 × 9 points, soft edges faded with a gamma-corrected curve for blending overlapping
//! projectors, and rectangle or ellipse masks (inverted or feathered). An unmapped output keeps
//! the picture's shape; a mapped one is laid out in fractions of its window.
//!
//! The Outputs window lists and edits them; every change is one `SetOutputs` command (a drag or a
//! typed name becomes one step when it ends). "Edit Mapping" puts handles on an output's warp
//! points: drag them, or Tab to one and move it with the arrow keys (Shift for larger steps).

use egui::{Color32, Mesh, Pos2, Rect, Sense, Shape, Ui, pos2, vec2};
use weavecraft_core::DataKind;
use weavecraft_engine::Command;
use weavecraft_graph::outputs::{MAX_DISPLAYS, MAX_GRID, MAX_MASKS, MAX_OUTPUTS};
use weavecraft_graph::{Mapping, Mask, MaskShape, NodeId, Output, OutputSource};

use crate::app::WeaveApp;

/// The displays the View menu offers.
pub const MAX_DISPLAY: usize = 8;
/// Handle size, in points.
const HANDLE: f32 = 14.0;

/// The outputs' view state (what is saved is in the document).
#[derive(Default)]
pub struct OutputWindowUi {
    /// The Outputs window is up.
    pub panel: bool,
    /// The output whose mapping shows its handles.
    pub editing: Option<usize>,
    /// The warp point last picked.
    pub point: usize,
    /// The outputs while a drag or a typed name is under way (applied as one step when it ends).
    pub draft: Option<Vec<Output>>,
    /// Each output's texture and what it was made from (the image's address and frame count).
    textures: Vec<Option<(egui::TextureHandle, (usize, u64))>>,
}

/// The largest rectangle of `size`'s shape that fits in `area`, centred. Empty or hostile sizes
/// give an empty rectangle at the centre.
pub fn fit(area: Rect, size: egui::Vec2) -> Rect {
    let ok = |v: f32| v.is_finite() && v > 0.0;
    if !(ok(size.x) && ok(size.y) && ok(area.width()) && ok(area.height())) {
        return Rect::from_center_size(area.center(), egui::Vec2::ZERO);
    }
    let scale = (area.width() / size.x).min(area.height() / size.y);
    Rect::from_center_size(area.center(), size * scale)
}

/// The outputs as shown now: the draft while one is under way, else the document's.
fn current(app: &WeaveApp) -> Vec<Output> {
    app.ui.output_window.draft.clone().unwrap_or_else(|| app.session.document().extras.outputs.clone())
}

fn set(app: &mut WeaveApp, outputs: Vec<Output>) {
    app.ui.output_window.draft = None;
    if outputs != app.session.document().extras.outputs {
        app.apply(Command::SetOutputs { outputs });
    }
}

/// Changes the first output (made when there is none), for the View menu's entries.
fn first(app: &mut WeaveApp, f: impl FnOnce(&mut Output)) {
    let mut outs = app.session.document().extras.outputs.clone();
    if outs.is_empty() {
        outs.push(Output { enabled: false, ..Output::new(tl!("Output 1"), 0) });
    }
    if let Some(o) = outs.first_mut() {
        f(o);
    }
    set(app, outs);
}

/// View ▸ Show Output Window: opens or closes the first output.
pub fn toggle_first(app: &mut WeaveApp) {
    first(app, |o| o.enabled = !o.enabled);
}

/// View ▸ Full Screen Output: the first output fills its display, or leaves full screen.
pub fn toggle_first_fullscreen(app: &mut WeaveApp) {
    first(app, |o| {
        o.fullscreen = !o.fullscreen;
        o.enabled |= o.fullscreen;
    });
}

pub fn first_open(app: &WeaveApp) -> bool {
    app.session.document().extras.outputs.first().is_some_and(|o| o.enabled)
}

pub fn first_fullscreen(app: &WeaveApp) -> bool {
    app.session.document().extras.outputs.first().is_some_and(|o| o.enabled && o.fullscreen)
}

/// Shows every open output's window and the Outputs window (each pass, from [`WeaveApp::draw`]).
pub fn show(app: &mut WeaveApp, ctx: &egui::Context) {
    if app.ui.output_window.panel {
        panel(app, ctx);
    }
    let outs = current(app);
    app.ui.output_window.textures.resize_with(outs.len(), || None);
    if app.ui.output_window.editing.is_some_and(|i| outs.get(i).is_none_or(|o| !o.enabled)) {
        app.ui.output_window.editing = None;
    }
    for (i, o) in outs.iter().enumerate() {
        if !o.enabled {
            if let Some(t) = app.ui.output_window.textures.get_mut(i) {
                *t = None;
            }
            continue;
        }
        let title = tlf!("WeaveCraft Output: {name}", name = o.name);
        let mut builder = egui::ViewportBuilder::default().with_title(title).with_inner_size([960.0, 540.0]).with_fullscreen(o.fullscreen);
        if o.fullscreen {
            builder = builder.with_monitor(usize::from(o.display));
        }
        let id = egui::ViewportId::from_hash_of(("weavecraft-output-window", i));
        ctx.show_viewport_immediate(id, builder, |ui, _class| body(app, ui, i));
    }
}

/// The picture output `i` shows, uploaded when it changed.
fn texture(app: &mut WeaveApp, ctx: &egui::Context, i: usize, source: OutputSource) -> Option<(egui::TextureId, egui::Vec2)> {
    let img = match source {
        OutputSource::Main => app.runner.frame().cloned(),
        OutputSource::Node { node, port } => match app.runner.output(node, usize::from(port)) {
            Some(weavecraft_nodes::Value::Texture(t)) => Some(t.clone()),
            _ => None,
        },
    }?;
    let key = (std::sync::Arc::as_ptr(&img) as usize, app.runner.frames());
    let slot = app.ui.output_window.textures.get_mut(i)?;
    if slot.as_ref().is_none_or(|(_, k)| *k != key) {
        let pic = egui::ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &img.to_rgba8());
        match slot.as_mut() {
            Some((t, k)) => {
                t.set(pic, egui::TextureOptions::LINEAR);
                *k = key;
            }
            None => *slot = Some((ctx.load_texture(format!("weavecraft-output-{i}"), pic, egui::TextureOptions::LINEAR), key)),
        }
    }
    slot.as_ref().map(|(t, _)| (t.id(), vec2(img.width as f32, img.height as f32)))
}

fn body(app: &mut WeaveApp, ui: &mut Ui, i: usize) {
    let ctx = ui.ctx().clone();
    let Some(out) = current(app).get(i).cloned() else { return };
    if ctx.input(|inp| inp.viewport().close_requested()) {
        let mut outs = current(app);
        if let Some(o) = outs.get_mut(i) {
            o.enabled = false;
        }
        set(app, outs);
        return;
    }
    let editing = app.ui.output_window.editing == Some(i);
    if ctx.input(|inp| inp.key_pressed(egui::Key::Escape)) {
        if editing {
            app.ui.output_window.editing = None;
        } else if out.fullscreen {
            let mut outs = current(app);
            if let Some(o) = outs.get_mut(i) {
                o.fullscreen = false;
            }
            set(app, outs);
        }
    }
    let pal = app.theme.palette(app.light);
    let tex = texture(app, &ctx, i, out.source);
    egui::CentralPanel::default().frame(egui::Frame::NONE.fill(Color32::BLACK)).show(ui, |ui| {
        let area = ui.max_rect();
        let resp = ui.allocate_rect(area, Sense::hover());
        let name = tlf!("Output picture, {name}", name = out.name);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, name.clone()));
        match tex {
            Some((id, size)) => {
                let frame = if out.mapping.is_plain() { fit(area, size) } else { area };
                ui.painter().add(Shape::mesh(picture_mesh(&out.mapping, frame, id)));
                for m in &out.mapping.masks {
                    ui.painter().add(Shape::mesh(mask_mesh(m, area)));
                }
            }
            None => {
                let text = tl!("No picture yet: press Play, and give the graph a Texture Out node.");
                ui.painter().text(area.center(), egui::Align2::CENTER_CENTER, text, egui::TextStyle::Body.resolve(ui.style()), pal.weak);
            }
        }
        if editing {
            handles(app, ui, i, &out, area, pal.accent, pal.text);
        }
    });
}

/// Where the mesh samples the picture across one side: an even spread, closer together inside
/// the soft edges `a` (at 0) and `b` (at 1) so the fade is smooth.
fn samples(a: f32, b: f32) -> Vec<f32> {
    let mut v: Vec<f32> = (0..=24).map(|k| k as f32 / 24.0).collect();
    for k in 1..12 {
        let t = k as f32 / 12.0;
        if a > 0.0 {
            v.push(a * t);
        }
        if b > 0.0 {
            v.push(1.0 - b * t);
        }
    }
    v.retain(|x| x.is_finite());
    v.sort_by(f32::total_cmp);
    v.dedup_by(|x, y| (*x - *y).abs() < 1.0e-5);
    v
}

/// The picture as a mesh on `frame`: warped by the mapping, sampled from its slice and darkened
/// towards its soft edges.
pub fn picture_mesh(m: &Mapping, frame: Rect, tex: egui::TextureId) -> Mesh {
    let mut mesh = Mesh::with_texture(tex);
    let (us, vs) = (samples(m.edges[0], m.edges[1]), samples(m.edges[2], m.edges[3]));
    let [sx, sy, sw, sh] = m.slice;
    for &v in &vs {
        for &u in &us {
            let [x, y] = m.warp(u, v);
            let pos = frame.min + vec2(x * frame.width(), y * frame.height());
            let g = (m.blend(u, v) * 255.0).round().clamp(0.0, 255.0) as u8;
            mesh.vertices.push(egui::epaint::Vertex { pos, uv: pos2(sx + u * sw, sy + v * sh), color: Color32::from_gray(g) });
        }
    }
    let w = us.len() as u32;
    for j in 0..vs.len().saturating_sub(1) as u32 {
        for k in 0..w.saturating_sub(1) {
            let a = j * w + k;
            mesh.add_triangle(a, a + 1, a + w);
            mesh.add_triangle(a + 1, a + w + 1, a + w);
        }
    }
    mesh
}

/// A mask as a black mesh over `area`: the shape filled (or, inverted, everything around it),
/// with its feather fading over a ring outside the shape (inside the black, when inverted).
pub fn mask_mesh(m: &Mask, area: Rect) -> Mesh {
    let at = |p: [f32; 2]| area.min + vec2(p[0] * area.width(), p[1] * area.height());
    let c = at(m.centre());
    let pts: Vec<Pos2> = m.outline().into_iter().map(at).collect();
    let feather = m.feather * area.width().max(area.height());
    let far = 4.0 * area.size().length().max(1.0);
    let dir = |p: Pos2| {
        let d = p - c;
        let l = d.length();
        if l > 1.0e-6 && l.is_finite() { d / l } else { vec2(1.0, 0.0) }
    };
    let (black, clear) = (Color32::BLACK, Color32::TRANSPARENT);
    let n = pts.len() as u32;
    let mut mesh = Mesh::default();
    // A band between two loops of points: colour `ca` on the first, `cb` on the second.
    let ring = |mesh: &mut Mesh, a: &[Pos2], ca: Color32, b: &[Pos2], cb: Color32| {
        let base = mesh.vertices.len() as u32;
        for p in a {
            mesh.colored_vertex(*p, ca);
        }
        for p in b {
            mesh.colored_vertex(*p, cb);
        }
        for k in 0..n {
            let k2 = (k + 1) % n;
            mesh.add_triangle(base + k, base + k2, base + n + k);
            mesh.add_triangle(base + k2, base + n + k2, base + n + k);
        }
    };
    let out = |r: f32| pts.iter().map(|p| *p + dir(*p) * r).collect::<Vec<_>>();
    if m.invert {
        let edge = out(feather);
        ring(&mut mesh, &pts, if feather > 0.0 { clear } else { black }, &edge, black);
        ring(&mut mesh, &edge, black, &out(far), black);
    } else {
        let base = mesh.vertices.len() as u32;
        mesh.colored_vertex(c, black);
        for p in &pts {
            mesh.colored_vertex(*p, black);
        }
        for k in 0..n {
            mesh.add_triangle(base, base + 1 + k, base + 1 + (k + 1) % n);
        }
        if feather > 0.0 {
            ring(&mut mesh, &pts, black, &out(feather), clear);
        }
    }
    mesh
}

/// The warp points of output `i` as handles: drag them, or move the focused one with the arrow
/// keys. A finished drag or each key press is one undo step.
fn handles(app: &mut WeaveApp, ui: &mut Ui, i: usize, out: &Output, area: Rect, accent: Color32, text: Color32) {
    let m = &out.mapping;
    let at = |p: [f32; 2]| area.min + vec2(p[0] * area.width(), p[1] * area.height());
    let (cols, rows) = (usize::from(m.cols), usize::from(m.rows));
    let stroke = egui::Stroke::new(1.5, accent);
    for j in 0..rows {
        for k in 0..cols {
            if k + 1 < cols {
                ui.painter().line_segment([at(m.point(k, j)), at(m.point(k + 1, j))], stroke);
            }
            if j + 1 < rows {
                ui.painter().line_segment([at(m.point(k, j)), at(m.point(k, j + 1))], stroke);
            }
        }
    }
    let hint = tl!("Mapping: drag the points, or Tab to one and move it with the arrow keys (Shift for larger steps). Escape ends.");
    let galley = ui.painter().layout(hint.to_string(), egui::TextStyle::Body.resolve(ui.style()), text, (area.width() - 24.0).max(40.0));
    let r = Rect::from_min_size(area.min + vec2(12.0, 12.0), galley.size()).expand(6.0);
    ui.painter().rect_filled(r, 4.0, Color32::from_black_alpha(200));
    ui.painter().galley(r.min + vec2(6.0, 6.0), galley, text);
    let total = m.points.len();
    let mut commit: Option<Mapping> = None;
    for (n, p) in m.points.iter().enumerate() {
        let id = ui.scope_id().with(("warp-point", i, n));
        let rect = Rect::from_center_size(at(*p), vec2(HANDLE, HANDLE));
        let resp = ui.interact(rect, id, Sense::click_and_drag());
        let (row, col) = (n / cols.max(1) + 1, n % cols.max(1) + 1);
        let label = tlf!("Warp point {number} of {total}, row {row}, column {column}", number = n + 1, total = total, row = row, column = col);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label.clone()));
        if resp.clicked() || resp.drag_started() {
            app.ui.output_window.point = n;
            resp.request_focus();
        }
        if resp.has_focus() {
            app.ui.output_window.point = n;
            let arrows = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() };
            ui.memory_mut(|mem| mem.set_focus_lock_filter(id, arrows));
            let (dx, dy, big) = ui.input(|inp| {
                let d = |a: egui::Key, b: egui::Key| f32::from(u8::from(inp.key_pressed(b))) - f32::from(u8::from(inp.key_pressed(a)));
                (d(egui::Key::ArrowLeft, egui::Key::ArrowRight), d(egui::Key::ArrowUp, egui::Key::ArrowDown), inp.modifiers.shift)
            });
            if dx != 0.0 || dy != 0.0 {
                let step = if big { 10.0 } else { 1.0 };
                let mut nm = m.clone();
                if let Some(q) = nm.points.get_mut(n) {
                    q[0] += dx * step / area.width().max(1.0);
                    q[1] += dy * step / area.height().max(1.0);
                }
                commit = Some(nm);
            }
        }
        if resp.dragged() {
            let d = resp.drag_delta();
            let mut nm = m.clone();
            if let Some(q) = nm.points.get_mut(n) {
                q[0] += d.x / area.width().max(1.0);
                q[1] += d.y / area.height().max(1.0);
            }
            let mut outs = current(app);
            if let Some(o) = outs.get_mut(i) {
                o.mapping = nm.sanitized();
            }
            app.ui.output_window.draft = Some(outs);
        }
        if resp.drag_stopped() {
            commit = Some(m.clone());
        }
        let c = at(*p);
        if app.ui.output_window.point == n || resp.has_focus() {
            ui.painter().circle_filled(c, HANDLE * 0.5, accent);
            ui.painter().circle_stroke(c, HANDLE * 0.5 + 2.0, egui::Stroke::new(2.0, text));
        } else {
            ui.painter().circle_stroke(c, HANDLE * 0.5, egui::Stroke::new(2.0, accent));
        }
    }
    if let Some(nm) = commit {
        let mut outs = current(app);
        if let Some(o) = outs.get_mut(i) {
            o.mapping = nm;
        }
        set(app, outs);
    }
}

/// View ▸ Output Window's rows: the Outputs window, the first output, full screen and its
/// display.
pub fn menu(app: &mut WeaveApp, ui: &mut Ui) {
    use crate::actions::Action;
    crate::toolbar::menu_entry(app, ui, Action::Outputs);
    crate::toolbar::menu_entry(app, ui, Action::OutputWindow);
    crate::toolbar::menu_entry(app, ui, Action::OutputFullscreen);
    ui.menu_button(tl!("Output Display"), |ui| {
        let now = app.session.document().extras.outputs.first().map_or(0, |o| usize::from(o.display));
        for d in 0..MAX_DISPLAY {
            if ui.radio(now == d, tlf!("Display {number}", number = d + 1)).clicked() {
                first(app, |o| o.display = d as u8);
                ui.close();
            }
        }
    });
}

/// What an output can show: the main picture and every texture output in the graph.
fn texture_sources(app: &WeaveApp) -> Vec<(OutputSource, String)> {
    let mut v = vec![(OutputSource::Main, tl!("Main picture").to_string())];
    for n in app.session.document().graph.nodes() {
        for (p, port) in n.outputs.iter().enumerate() {
            if port.kind == DataKind::Texture {
                v.push((OutputSource::Node { node: n.id, port: p as u16 }, format!("{}: {}", n.name, port.name)));
            }
        }
    }
    v
}

fn source_name(sources: &[(OutputSource, String)], s: OutputSource) -> String {
    match sources.iter().find(|(k, _)| *k == s) {
        Some((_, n)) => n.clone(),
        None => match s {
            OutputSource::Node { node: NodeId(id), .. } => tlf!("Missing node {id}", id = id),
            OutputSource::Main => tl!("Main picture").to_string(),
        },
    }
}

/// What the widgets of one pass of the Outputs window did.
#[derive(Default)]
struct Edit {
    changed: bool,
    /// A drag or a text field is still under way: hold the change as a draft.
    holding: bool,
}

impl Edit {
    fn note(&mut self, r: &egui::Response) {
        self.changed |= r.changed();
        self.holding |= r.dragged();
    }
}

fn number(ui: &mut Ui, e: &mut Edit, label: &str, v: &mut f32, range: std::ops::RangeInclusive<f32>) {
    ui.horizontal(|ui| {
        let l = ui.label(label).id;
        let r = ui.add(egui::DragValue::new(v).range(range).speed(0.002).max_decimals(3)).labelled_by(l);
        e.note(&r);
        e.holding |= r.has_focus() && r.changed();
    });
}

const GRIDS: [(u8, &str); 5] = [(2, "Corner pin"), (3, "3 × 3 mesh"), (4, "4 × 4 mesh"), (5, "5 × 5 mesh"), (MAX_GRID, "9 × 9 mesh")];

/// The Outputs window: add, remove and set up outputs and their mapping.
fn panel(app: &mut WeaveApp, ctx: &egui::Context) {
    let mut open = true;
    let mut outs = current(app);
    let sources = texture_sources(app);
    let editing = app.ui.output_window.editing;
    let mut e = Edit::default();
    let mut remove: Option<usize> = None;
    let mut edit_mapping: Option<Option<usize>> = None;
    egui::Window::new(tl!("Outputs")).id(egui::Id::unique("weavecraft-outputs")).open(&mut open).default_width(380.0).vscroll(true).show(ctx, |ui| {
        ui.label(tl!("Each output is a window you can put full screen on a display, with its own mapping for projectors."));
        for (i, o) in outs.iter_mut().enumerate() {
            ui.push_id(("output", i), |ui| {
                ui.separator();
                ui.horizontal(|ui| {
                    let l = ui.label(tl!("Name")).id;
                    let r = ui.add(egui::TextEdit::singleline(&mut o.name).desired_width(160.0)).labelled_by(l);
                    e.changed |= r.changed();
                    e.holding |= r.has_focus();
                });
                ui.horizontal(|ui| {
                    e.note(&ui.checkbox(&mut o.enabled, tl!("Open")));
                    e.note(&ui.checkbox(&mut o.fullscreen, tl!("Full screen")));
                });
                ui.horizontal(|ui| {
                    egui::ComboBox::from_label(tl!("Display")).selected_text(tlf!("Display {number}", number = o.display + 1)).show_ui(ui, |ui| {
                        for d in 0..MAX_DISPLAYS {
                            e.note(&ui.selectable_value(&mut o.display, d, tlf!("Display {number}", number = d + 1)));
                        }
                    });
                });
                ui.horizontal(|ui| {
                    egui::ComboBox::from_label(tl!("Shows")).selected_text(source_name(&sources, o.source)).show_ui(ui, |ui| {
                        for (s, name) in &sources {
                            e.note(&ui.selectable_value(&mut o.source, *s, name.as_str()));
                        }
                    });
                });
                ui.horizontal(|ui| {
                    let now = GRIDS.iter().find(|(n, _)| *n == o.mapping.cols).map_or("", |(_, l)| *l);
                    egui::ComboBox::from_label(tl!("Warp")).selected_text(tl!(now)).show_ui(ui, |ui| {
                        for (n, label) in GRIDS {
                            if ui.selectable_label(o.mapping.cols == n && o.mapping.rows == n, tl!(label)).clicked() {
                                o.mapping = o.mapping.with_grid(n, n);
                                e.changed = true;
                            }
                        }
                    });
                });
                ui.horizontal(|ui| {
                    let on = editing == Some(i);
                    let label = if on { tl!("Stop Editing Mapping") } else { tl!("Edit Mapping") };
                    if ui.add_enabled(o.enabled, egui::Button::new(label)).clicked() {
                        edit_mapping = Some(if on { None } else { Some(i) });
                    }
                    if ui.button(tl!("Reset Mapping")).clicked() {
                        o.mapping = Mapping::default();
                        e.changed = true;
                    }
                });
                egui::CollapsingHeader::new(tl!("Slice and soft edges")).id_salt("edges").show(ui, |ui| {
                    let m = &mut o.mapping;
                    number(ui, &mut e, tl!("Slice left"), &mut m.slice[0], 0.0..=0.999);
                    number(ui, &mut e, tl!("Slice top"), &mut m.slice[1], 0.0..=0.999);
                    number(ui, &mut e, tl!("Slice width"), &mut m.slice[2], 0.001..=1.0);
                    number(ui, &mut e, tl!("Slice height"), &mut m.slice[3], 0.001..=1.0);
                    number(ui, &mut e, tl!("Soft edge left"), &mut m.edges[0], 0.0..=0.5);
                    number(ui, &mut e, tl!("Soft edge right"), &mut m.edges[1], 0.0..=0.5);
                    number(ui, &mut e, tl!("Soft edge top"), &mut m.edges[2], 0.0..=0.5);
                    number(ui, &mut e, tl!("Soft edge bottom"), &mut m.edges[3], 0.0..=0.5);
                    number(ui, &mut e, tl!("Blend curve"), &mut m.curve, 1.0..=8.0);
                    number(ui, &mut e, tl!("Blend gamma"), &mut m.gamma, 1.0..=3.0);
                });
                egui::CollapsingHeader::new(tlf!("Masks ({count})", count = o.mapping.masks.len())).id_salt("masks").show(ui, |ui| {
                    let mut drop: Option<usize> = None;
                    for (k, mask) in o.mapping.masks.iter_mut().enumerate() {
                        ui.push_id(("mask", k), |ui| {
                            ui.horizontal(|ui| {
                                e.note(&ui.selectable_value(&mut mask.shape, MaskShape::Rectangle, tl!("Rectangle")));
                                e.note(&ui.selectable_value(&mut mask.shape, MaskShape::Ellipse, tl!("Ellipse")));
                                e.note(&ui.checkbox(&mut mask.invert, tl!("Invert")));
                                if ui.button(tl!("Remove Mask")).clicked() {
                                    drop = Some(k);
                                }
                            });
                            number(ui, &mut e, tl!("Mask left"), &mut mask.rect[0], -1.0..=2.0);
                            number(ui, &mut e, tl!("Mask top"), &mut mask.rect[1], -1.0..=2.0);
                            number(ui, &mut e, tl!("Mask width"), &mut mask.rect[2], 0.0..=3.0);
                            number(ui, &mut e, tl!("Mask height"), &mut mask.rect[3], 0.0..=3.0);
                            number(ui, &mut e, tl!("Feather"), &mut mask.feather, 0.0..=0.5);
                        });
                    }
                    if let Some(k) = drop {
                        o.mapping.masks.remove(k);
                        e.changed = true;
                    }
                    if ui.add_enabled(o.mapping.masks.len() < MAX_MASKS, egui::Button::new(tl!("Add Mask"))).clicked() {
                        o.mapping.masks.push(Mask::default());
                        e.changed = true;
                    }
                });
                if ui.button(tl!("Remove Output")).clicked() {
                    remove = Some(i);
                }
            });
        }
        ui.separator();
        if ui.add_enabled(outs.len() < MAX_OUTPUTS, egui::Button::new(tl!("Add Output"))).clicked() {
            let n = outs.len();
            outs.push(Output::new(&tlf!("Output {number}", number = n + 1), n.min(usize::from(MAX_DISPLAYS) - 1) as u8));
            e.changed = true;
        }
    });
    if let Some(i) = remove {
        outs.remove(i);
        e.changed = true;
        e.holding = false;
        app.ui.output_window.editing = None;
        app.ui.output_window.textures.clear();
    }
    if let Some(on) = edit_mapping {
        app.ui.output_window.editing = on;
        app.ui.output_window.point = 0;
    }
    if e.holding {
        app.ui.output_window.draft = Some(outs);
    } else if e.changed || app.ui.output_window.draft.is_some() {
        set(app, outs);
    }
    if !open {
        app.ui.output_window.panel = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picture_fits_inside_keeping_its_shape_and_hostile_sizes_are_empty() {
        let area = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(1920.0, 1080.0));
        for size in [egui::vec2(640.0, 480.0), egui::vec2(4000.0, 500.0), egui::vec2(10.0, 3000.0)] {
            let r = fit(area, size);
            assert!(area.expand(0.01).contains_rect(r), "{size:?}");
            assert!(((r.width() / r.height()) - size.x / size.y).abs() < 1.0e-3, "keeps its shape");
            assert!((r.width() - area.width()).abs() < 0.01 || (r.height() - area.height()).abs() < 0.01, "fills one side");
        }
        for bad in [egui::vec2(0.0, 10.0), egui::vec2(f32::NAN, 1.0), egui::vec2(-4.0, 3.0)] {
            assert_eq!(fit(area, bad).area(), 0.0);
        }
    }

    fn bounds(mesh: &Mesh) -> Rect {
        let mut r = Rect::NOTHING;
        for v in &mesh.vertices {
            r.extend_with(v.pos);
        }
        r
    }

    #[test]
    fn the_picture_mesh_follows_the_warp_and_darkens_only_towards_soft_edges() {
        let area = Rect::from_min_size(pos2(100.0, 50.0), vec2(800.0, 600.0));
        let plain = picture_mesh(&Mapping::default(), area, egui::TextureId::default());
        assert!(bounds(&plain).min.distance(area.min) < 0.01 && bounds(&plain).max.distance(area.max) < 0.01, "covers its frame");
        assert!(plain.vertices.iter().all(|v| v.color == Color32::WHITE), "nothing faded");
        assert!(plain.is_valid());
        let mut m = Mapping { edges: [0.0, 0.25, 0.0, 0.0], ..Mapping::default() };
        m.points[1] = [0.6, 0.1];
        m.points[3] = [0.6, 0.9];
        let warped = picture_mesh(&m, area, egui::TextureId::default());
        assert!(warped.is_valid());
        assert!(bounds(&warped).max.x < area.max.x, "the pulled-in corners narrow the picture");
        let right_edge = warped.vertices.iter().filter(|v| (v.uv.x - 1.0).abs() < 1.0e-5).all(|v| v.color.r() == 0);
        let left_edge = warped.vertices.iter().filter(|v| v.uv.x.abs() < 1.0e-5).all(|v| v.color.r() == 255);
        assert!(right_edge && left_edge, "black at the soft edge, full brightness at the hard one");
        // the slice picks the part of the picture sampled
        let s = Mapping { slice: [0.5, 0.0, 0.5, 1.0], ..Mapping::default() };
        let sliced = picture_mesh(&s, area, egui::TextureId::default());
        assert!(sliced.vertices.iter().all(|v| v.uv.x >= 0.5 - 1.0e-5));
    }

    #[test]
    fn a_mask_covers_its_shape_and_an_inverted_one_covers_the_rest() {
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 300.0));
        let m = Mask { shape: MaskShape::Ellipse, rect: [0.25, 0.25, 0.5, 0.5], feather: 0.05, invert: false };
        let inside = mask_mesh(&m, area);
        assert!(inside.is_valid());
        let b = bounds(&inside);
        assert!(b.contains(pos2(200.0, 150.0)) && !b.contains(pos2(5.0, 5.0)), "the shape and its feather only");
        let inv = mask_mesh(&Mask { invert: true, ..m }, area);
        assert!(inv.is_valid());
        assert!(bounds(&inv).contains_rect(area), "inverted, it reaches past every corner of the window");
        assert!(inv.vertices.iter().any(|v| v.color == Color32::TRANSPARENT), "the feather fades into the shape");
    }

    #[test]
    fn mesh_samples_crowd_into_the_soft_edges() {
        let s = samples(0.1, 0.0);
        assert!(s.first() == Some(&0.0) && s.last() == Some(&1.0));
        assert!(s.windows(2).all(|w| w[0] < w[1]));
        let near = s.iter().filter(|x| **x <= 0.1).count();
        assert!(near > samples(0.0, 0.0).iter().filter(|x| **x <= 0.1).count(), "more samples inside the soft edge");
    }
}
