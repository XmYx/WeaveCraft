//! The Track workspace's main view: the footage with every track in the graph drawn over it
//! (feature tracks, plane corners, mesh vertices, roto shapes and the solved 3D points), and
//! the camera export for training splats.
//!
//! The strip above the picture switches the overlay, the track numbers and the trails (where
//! each point has been over the last frames), fits the picture and lists the layers so one can
//! be hidden. Scroll to zoom in on the pointer, drag to move the zoomed picture, double-click to
//! fit it again. Hovering a point reads its layer, number, place and score; clicking picks the
//! track, which the Tracks panel then graphs.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use egui::{Color32, Pos2, Rect, Sense, Stroke, Ui, Vec2, pos2, vec2};
use weavecraft_core::DataKind;
use weavecraft_graph::NodeId;
use weavecraft_nodes::Value;
use weavecraft_nodes::track_solve::COLMAP_FILES;

use crate::app::WeaveApp;

/// How far the picture can be magnified.
pub const ZOOM: std::ops::RangeInclusive<f32> = 1.0..=16.0;
/// The frames a trail reaches back.
const TRAIL_FRAMES: usize = 16;
/// The most points whose trail is kept per frame.
const TRAIL_POINTS: usize = 4000;
/// The most points drawn or searched per layer.
const MAX_POINTS: usize = 50_000;
/// How near the pointer must be to a point to read or pick it, in screen points.
const NEAR: f32 = 12.0;

/// How a layer's points are drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    /// Crosses, dimmed while hidden.
    Points,
    /// A closed outline through the points in id order (plane corners).
    Quad,
    /// Outlines per shape (`id / 10000`).
    Shapes,
    /// Rings: solved 3D points seen from the solved camera.
    Solved,
}

fn style(kind: &str, port: &str) -> Style {
    match (kind, port) {
        ("track.plane", _) => Style::Quad,
        ("track.roto", "shapes") => Style::Shapes,
        ("track.solve", "solved") => Style::Solved,
        _ => Style::Points,
    }
}

/// One tracked point: `(id, x, y, score)`.
pub type Point = (u32, f32, f32, f32);

/// Where the points of one engine frame were, by (layer, id).
type Places = BTreeMap<(usize, u32), [f32; 2]>;

/// One track output to draw: the node it comes from, its label, how to draw it and its points.
#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub node: NodeId,
    /// The node's output the layer comes from.
    pub port: usize,
    pub label: String,
    pub style: Style,
    pub points: Vec<Point>,
}

/// Every track output in the graph that has a value, as a layer.
pub fn layers(app: &WeaveApp) -> Vec<Layer> {
    app.session
        .document()
        .graph
        .nodes()
        .flat_map(|n| {
            n.outputs.iter().enumerate().filter(|(_, p)| p.kind == DataKind::Track).map(move |(i, p)| (n.id, n.kind.clone(), n.name.clone(), i, p.name.clone()))
        })
        .filter_map(|(id, kind, name, i, port)| match app.runner.output(id, i) {
            Some(Value::Track(t)) => Some(Layer {
                node: id,
                port: i,
                label: format!("{name} · {port}"),
                style: style(&kind, &port),
                points: t.points.iter().take(MAX_POINTS).map(|p| (p.id, p.x, p.y, p.score)).collect(),
            }),
            _ => None,
        })
        .collect()
}

/// The camera solve in the graph, if there is one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Solve {
    pub node: Option<NodeId>,
    /// The solved model as text, or `error: …`.
    pub model: Option<String>,
    /// The average error in pixels; negative until there is one.
    pub error: Option<f64>,
}

impl Solve {
    pub fn of(app: &WeaveApp) -> Solve {
        let node = app.session.document().graph.nodes().find(|n| n.kind == "track.solve").map(|n| n.id);
        let model = node.and_then(|id| match app.runner.output(id, weavecraft_nodes::track_solve::OUT_COLMAP) {
            Some(Value::Data(s)) => Some(s.to_string()),
            _ => None,
        });
        let error = node.and_then(|id| app.runner.output(id, weavecraft_nodes::track_solve::OUT_ERROR).and_then(Value::control));
        Solve { node, model, error }
    }

    /// One line on where the solve stands.
    pub fn status(&self) -> String {
        match (&self.model, self.error) {
            (Some(m), _) if m.starts_with("error:") => tlf!("Solve failed: {reason}", reason = m.trim_start_matches("error:").trim()),
            (_, Some(e)) if e >= 0.0 => tlf!("Solved: {error} px average error", error = format!("{e:.2}")),
            (_, _) if self.node.is_some() => tl!("Collecting the shot for the solve…").to_string(),
            _ => tl!("Add a Camera Solve node to solve the camera.").to_string(),
        }
    }

    /// Whether there is a model to export.
    pub fn ready(&self) -> bool {
        self.model.as_ref().is_some_and(|m| !m.starts_with("error:"))
    }
}

/// What the Track page remembers between frames.
pub struct TrackUi {
    /// The track picked in the footage or the error list.
    pub pick: Option<u32>,
    /// The labels of the layers that are not drawn.
    pub hidden: BTreeSet<String>,
    /// How much the picture is magnified past fitting.
    pub zoom: f32,
    /// How far the magnified picture is moved from the middle.
    pub pan: Vec2,
    /// Each point's number is written beside it.
    pub ids: bool,
    /// Each point's last places are joined by a line.
    pub trails: bool,
    /// The last frames' points by (layer, id), oldest first.
    trail: VecDeque<(u64, Places)>,
    pub sort: crate::track_errors::Sort,
    /// The error list shows only tracks above the limit.
    pub only_bad: bool,
    /// The Footage File field: a movie, a folder of pictures or a numbered name.
    pub footage_path: String,
    /// The footage bin, the chain and the chain strip.
    pub bin: crate::footage_bin::BinUi,
    /// The error list shows the camera solve's reprojection error instead of the tracker jumps.
    pub solve_errors: bool,
    /// The survey editor's fields: a position, another track and a distance.
    pub survey_xyz: [f64; 3],
    pub survey_other: u32,
    pub survey_length: f64,
    /// The footage handle being dragged, and the one the keys move.
    pub grab: Option<crate::footage_handles::Grab>,
    pub handle: usize,
    /// The Track Curves section.
    pub curves: crate::track_curves::CurvesUi,
    /// The sensor width the exports express focal lengths against.
    pub sensor_mm: f64,
    /// The chain editor's fields.
    pub chain: crate::track_chain_ui::ChainUi,
}

impl Default for TrackUi {
    fn default() -> Self {
        TrackUi {
            pick: None,
            hidden: BTreeSet::new(),
            zoom: 1.0,
            pan: Vec2::ZERO,
            ids: false,
            trails: false,
            trail: VecDeque::new(),
            sort: crate::track_errors::Sort::default(),
            only_bad: false,
            footage_path: String::new(),
            bin: crate::footage_bin::BinUi::default(),
            solve_errors: false,
            survey_xyz: [0.0; 3],
            survey_other: 0,
            survey_length: 1.0,
            grab: None,
            handle: 0,
            curves: crate::track_curves::CurvesUi::default(),
            sensor_mm: 36.0,
            chain: crate::track_chain_ui::ChainUi::default(),
        }
    }
}

impl TrackUi {
    /// The picture fitted again.
    pub fn reset_view(&mut self) {
        self.zoom = 1.0;
        self.pan = Vec2::ZERO;
    }

    /// Where the picture is drawn, given where it sits when fitted.
    pub fn image_rect(&self, fitted: Rect) -> Rect {
        Rect::from_center_size(fitted.center() + self.pan, fitted.size() * self.zoom)
    }

    /// Keeps the magnified picture over the fitted one: it can be moved, never off the view.
    fn hold(&mut self, fitted: Rect) {
        self.zoom = if self.zoom.is_finite() { self.zoom.clamp(*ZOOM.start(), *ZOOM.end()) } else { 1.0 };
        let slack = fitted.size() * (self.zoom - 1.0) * 0.5;
        let fin = |v: f32, lim: f32| if v.is_finite() { v.clamp(-lim, lim) } else { 0.0 };
        self.pan = vec2(fin(self.pan.x, slack.x), fin(self.pan.y, slack.y));
    }

    /// Magnifies by `factor`, keeping the picture point under `pointer` where it is.
    pub fn zoom_at(&mut self, fitted: Rect, pointer: Pos2, factor: f32) {
        let before = self.image_rect(fitted);
        if before.width() <= 0.0 || before.height() <= 0.0 || !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let u = vec2((pointer.x - before.left()) / before.width(), (pointer.y - before.top()) / before.height());
        self.zoom = (self.zoom * factor).clamp(*ZOOM.start(), *ZOOM.end());
        let size = fitted.size() * self.zoom;
        self.pan = pointer - fitted.center() - vec2((u.x - 0.5) * size.x, (u.y - 0.5) * size.y);
        self.hold(fitted);
    }

    /// Notes where the points are on engine frame `frame`, for the trails.
    fn remember(&mut self, frame: u64, layers: &[Layer]) {
        if self.trail.back().is_some_and(|(f, _)| *f == frame) {
            return;
        }
        // a run that started over has no past
        if self.trail.back().is_some_and(|(f, _)| *f > frame) {
            self.trail.clear();
        }
        let mut now = BTreeMap::new();
        for (k, l) in layers.iter().enumerate().filter(|(_, l)| l.style == Style::Points) {
            for &(id, x, y, _) in l.points.iter().take(TRAIL_POINTS.saturating_sub(now.len())) {
                now.insert((k, id), [x, y]);
            }
        }
        self.trail.push_back((frame, now));
        while self.trail.len() > TRAIL_FRAMES {
            self.trail.pop_front();
        }
    }
}

/// The nearest point of the shown layers to `pointer`, within reach: its layer and the point.
fn nearest(layers: &[Layer], hidden: &BTreeSet<String>, at: &dyn Fn(f32, f32) -> Pos2, pointer: Pos2) -> Option<(usize, Point)> {
    let mut best: Option<(f32, usize, Point)> = None;
    for (k, l) in layers.iter().enumerate().filter(|(_, l)| !hidden.contains(&l.label)) {
        for p in &l.points {
            let d = at(p.1, p.2).distance_sq(pointer);
            if d <= NEAR * NEAR && best.is_none_or(|b| d < b.0) {
                best = Some((d, k, *p));
            }
        }
    }
    best.map(|(_, k, p)| (k, p))
}

/// The strip above the footage.
fn header(app: &mut WeaveApp, ui: &mut Ui, all: &[Layer], solve: &Solve) {
    let pal = app.theme.palette(app.light);
    let mut export = false;
    let mut open = false;
    crate::toolbar::bar(ui, pal.panel, |ui| {
        let tip = tl!("Draws the tracks, shapes and solved points over the footage");
        if crate::toolbar::icon_toggle(ui, "footage-overlay", "eye", tl!("Show tracks"), tip, app.footage_overlay) {
            app.footage_overlay = !app.footage_overlay;
        }
        if crate::toolbar::icon_toggle(ui, "footage-ids", "list_numbered", tl!("Track Numbers"), tl!("Writes each point's number beside it"), app.ui.track.ids)
        {
            app.ui.track.ids = !app.ui.track.ids;
        }
        let tip = tl!("Joins each point's last places with a line, so a jump shows");
        if crate::toolbar::icon_toggle(ui, "footage-trails", "spline", tl!("Track Trails"), tip, app.ui.track.trails) {
            app.ui.track.trails = !app.ui.track.trails;
        }
        crate::toolbar::rule(ui);
        if crate::toolbar::icon_button(
            ui,
            "footage-fit",
            "frame_placeholder",
            tl!("Fit Footage"),
            tl!("Shows the whole picture again (double-click the footage)"),
        ) {
            app.ui.track.reset_view();
        }
        ui.label(egui::RichText::new(format!("{:.0}%", app.ui.track.zoom * 100.0)).monospace().color(pal.weak));
        crate::toolbar::rule(ui);
        let tip = tl!("Shows the footage bin and the chain: several clips played one after the other");
        if crate::toolbar::icon_toggle(ui, "footage-bin", "folder", tl!("Footage Bin"), tip, app.ui.track.bin.open) {
            app.ui.track.bin.open = !app.ui.track.bin.open;
        }
        // both menus hold fields and boxes, so they stay open until a click outside
        let config = egui::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        let stays_open = egui::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        egui::menu::MenuButton::new(tl!("Footage File")).config(stays_open).ui(ui, |ui| {
            ui.set_min_width(360.0);
            ui.label(tl!("A .mov or .mp4 movie (ProRes or Motion JPEG), a folder of numbered pictures, or a name with #### for the number."));
            let l = ui.label(tl!("Footage")).id;
            ui.horizontal(|ui| {
                let w = (ui.available_width() - 80.0).max(60.0);
                ui.add(egui::TextEdit::singleline(&mut app.ui.track.footage_path).hint_text(tl!("Path to the footage")).desired_width(w)).labelled_by(l);
                crate::browse::button(ui, "track-footage", crate::browse::Pick::Open, &mut app.ui.track.footage_path);
            });
            if ui.add_enabled(!app.ui.track.footage_path.trim().is_empty(), egui::Button::new(tl!("Open Footage"))).clicked() {
                open = true;
                ui.close();
            }
        });
        egui::menu::MenuButton::new(tl!("Track Layers")).config(config).ui(ui, |ui| layer_rows(app, ui, all));
        ui.label(egui::RichText::new(solve.status()).color(pal.weak));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let tip = tl!("Writes the solved cameras and points as a COLMAP text model next to the document, for training splats.");
            export = ui.add_enabled(solve.ready(), egui::Button::new(tl!("Export cameras"))).on_hover_text(tip).clicked();
            let menu = egui::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
            egui::menu::MenuButton::new(tl!("Export Shot")).config(menu).ui(ui, |ui| crate::track_export::menu(app, ui));
        });
    });
    if export && let Some(m) = &solve.model {
        app.status = export_model(app, m);
    }
    if open {
        let spec = app.ui.track.footage_path.clone();
        app.open_footage(&spec);
    }
}

/// The movie extensions the Movie File node reads.
const MOVIES: [&str; 4] = ["mov", "mp4", "m4v", "qt"];

/// Whether `spec` names a movie file (by its extension) and not a picture sequence.
pub fn is_movie(spec: &str) -> bool {
    std::path::Path::new(spec.trim()).extension().and_then(|e| e.to_str()).is_some_and(|e| MOVIES.contains(&e.to_ascii_lowercase().as_str()))
}

impl WeaveApp {
    /// Brings footage into the graph: a movie file, a folder of numbered pictures or a `####`
    /// name. It is checked first, so footage that cannot be read changes nothing and says why.
    /// The footage node of that kind is reused when there is one (its path is replaced), else
    /// one is added; it is wired to the Texture Out when that has no picture (one is added when
    /// the graph has none) and to every tracker whose picture input is free. Each of those is
    /// one undo step.
    pub fn open_footage(&mut self, spec: &str) {
        use weavecraft_engine::{Applied, Command};
        use weavecraft_graph::{Edge, Socket};
        let spec = spec.trim();
        if spec.is_empty() {
            self.status = tl!("Type the path of the footage").to_string();
            return;
        }
        let movie = is_movie(spec);
        let checked = if movie {
            weavecraft_nodes::movie::Movie::open(std::path::Path::new(spec)).map(|m| m.frames)
        } else {
            weavecraft_nodes::sequence::list(spec).map(|f| f.len())
        };
        let frames = match checked {
            Ok(n) if n > 0 => n,
            Ok(_) => {
                self.status = tlf!("Footage not opened: {error}", error = tl!("no pictures were found there"));
                return;
            }
            Err(e) => {
                self.status = tlf!("Footage not opened: {error}", error = e);
                return;
            }
        };
        let (kind, key) = if movie { ("texture.movie", "file") } else { ("texture.sequence", "frames") };
        let existing = self.session.document().graph.nodes().find(|n| n.kind == kind).map(|n| n.id);
        let source = match existing {
            Some(id) => id,
            None => {
                let pos = self.graph.next_pos(self.session.document().graph.node_count());
                let Some(node) = weavecraft_nodes::spec(kind, pos) else { return };
                let Some(Applied::Node(id)) = self.apply(Command::AddNode { node }) else { return };
                id
            }
        };
        self.apply(Command::SetText { id: source, key: key.to_string(), value: Some(spec.to_string()) });
        // somewhere to see it: the document's picture output
        let out = self.session.document().graph.nodes().find(|n| n.kind == "texture.out").map(|n| n.id);
        let out = match out {
            Some(id) => Some(id),
            None => {
                let pos = self.graph.next_pos(self.session.document().graph.node_count());
                weavecraft_nodes::spec("texture.out", pos).and_then(|node| match self.apply(Command::AddNode { node }) {
                    Some(Applied::Node(id)) => Some(id),
                    _ => None,
                })
            }
        };
        // the free picture inputs the footage feeds: the output's, and each tracker's first one
        let mut wires: Vec<Socket> = Vec::new();
        {
            let g = &self.session.document().graph;
            let free = |node, port: usize| !g.edges().iter().any(|e| e.to.node == node && usize::from(e.to.port) == port);
            if let Some(id) = out
                && free(id, 0)
            {
                wires.push(Socket { node: id, port: 0 });
            }
            for n in g.nodes().filter(|n| n.id != source) {
                let tracker = weavecraft_nodes::def(&n.kind).is_some_and(|d| d.family == weavecraft_nodes::Family::Track);
                let picture = n.inputs.iter().position(|p| p.kind == DataKind::Texture);
                if let (true, Some(port)) = (tracker, picture)
                    && free(n.id, port)
                    && let Ok(port) = u16::try_from(port)
                {
                    wires.push(Socket { node: n.id, port });
                }
            }
        }
        let wired = wires.len();
        for to in wires {
            self.apply(Command::Connect { edge: Edge { from: Socket { node: source, port: 0 }, to } });
        }
        self.selected = Some(source);
        self.status = tlf!("Footage opened: {frames} frames, wired to {count} inputs. Press Play to run it.", frames = frames, count = wired);
    }
}

/// One check box per layer: off hides it. Shared by the strip's menu and the footage's context
/// menu.
fn layer_rows(app: &mut WeaveApp, ui: &mut Ui, all: &[Layer]) {
    let pal = app.theme.palette(app.light);
    if all.is_empty() {
        ui.label(egui::RichText::new(tl!("Layers appear here once the graph runs.")).color(pal.weak));
    }
    for l in all {
        let mut on = !app.ui.track.hidden.contains(&l.label);
        if ui.checkbox(&mut on, l.label.as_str()).changed() {
            if on {
                app.ui.track.hidden.remove(&l.label);
            } else {
                app.ui.track.hidden.insert(l.label.clone());
            }
        }
    }
}

/// The colour a layer is drawn in.
pub fn layer_colour(pal: &crate::theme::Palette, k: usize) -> Color32 {
    pal.clocks.get(k % 5).copied().unwrap_or(pal.accent)
}

/// The footage with the tracks over it.
pub fn footage(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let all = layers(app);
    let solve = Solve::of(app);
    header(app, ui, &all, &solve);
    let mut rect = ui.available_rect_before_wrap();
    // the bin beside the picture, the chain strip under it
    if app.ui.track.bin.open {
        let left = Rect::from_min_size(rect.min, vec2((rect.width() * 0.45).min(320.0), rect.height()));
        ui.scope_builder(egui::UiBuilder::new().max_rect(left.shrink(4.0)), |ui| crate::footage_bin::bin(app, ui));
        rect.min.x = left.right() + 4.0;
    }
    if !app.session.document().extras.footage.chain.is_empty() && rect.height() > 80.0 {
        let strip = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 30.0), rect.max);
        crate::footage_bin::strip(app, ui, strip);
        rect.max.y = strip.top() - 4.0;
    }
    let resp = ui.allocate_rect(rect, Sense::click_and_drag());
    let shown = all.iter().map(|l| l.points.len()).sum::<usize>();
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, tlf!("Footage with {count} tracked points", count = shown)));
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, Color32::BLACK);
    let small = egui::TextStyle::Small.resolve(ui.style());
    // while stopped, a frame picked on the chain strip is shown instead of the run's picture
    let scrubbed = crate::footage_bin::scrub_texture(app, ui.ctx());
    let Some((tex, size)) = scrubbed.or_else(|| app.preview_texture(ui.ctx())) else {
        let hint = if app.playing { tl!("Nothing on a Texture Out node yet.") } else { tl!("Press Play to run the graph.") };
        painter.text(rect.center(), egui::Align2::CENTER_CENTER, hint, egui::TextStyle::Body.resolve(ui.style()), pal.weak);
        return;
    };
    let scale = (rect.width() / size.x.max(1.0)).min(rect.height() / size.y.max(1.0)).max(0.0);
    let fitted = Rect::from_center_size(rect.center(), size * scale);
    // scroll magnifies around the pointer, a drag moves the magnified picture, a double click fits
    if resp.hovered() {
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll != 0.0
            && let Some(p) = resp.hover_pos()
        {
            app.ui.track.zoom_at(fitted, p, 1.0 + scroll * 0.004);
        }
    }
    if resp.double_clicked() {
        app.ui.track.reset_view();
    }
    app.ui.track.hold(fitted);
    let r = app.ui.track.image_rect(fitted);
    painter.image(tex, r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    // the selected node's handles take a drag that starts on them; any other drag moves the picture
    let grabbed = crate::footage_handles::show(app, ui, &resp, r);
    if resp.dragged() && !grabbed {
        app.ui.track.pan += resp.drag_delta();
    }
    if app.ui.track.trails {
        app.ui.track.remember(app.runner.frames(), &all);
    } else {
        app.ui.track.trail.clear();
    }
    // the footage's own menu: the same switches as the strip, and the layers
    let (mut overlay, mut ids, mut trails, mut fit) = (app.footage_overlay, app.ui.track.ids, app.ui.track.trails, false);
    crate::context_menu::attach(ui, &resp, |ui| {
        ui.checkbox(&mut overlay, tl!("Show tracks"));
        ui.checkbox(&mut ids, tl!("Track Numbers"));
        ui.checkbox(&mut trails, tl!("Track Trails"));
        if ui.button(tl!("Fit Footage")).clicked() {
            fit = true;
            ui.close();
        }
        ui.separator();
        layer_rows(app, ui, &all);
    });
    app.footage_overlay = overlay;
    app.ui.track.ids = ids;
    app.ui.track.trails = trails;
    if fit {
        app.ui.track.reset_view();
    }
    // the tracks belong to the run's frame, not to a scrubbed one
    if !app.footage_overlay || scrubbed.is_some() {
        return;
    }
    let at = |x: f32, y: f32| pos2(r.left() + x * r.width(), r.top() + y * r.height());
    let track = &app.ui.track;
    // trails under the points: older steps fainter
    if track.trails {
        let frames: Vec<&Places> = track.trail.iter().map(|(_, m)| m).collect();
        let steps = frames.len().saturating_sub(1).max(1) as f32;
        for (i, pair) in frames.windows(2).enumerate() {
            let fade = 0.25 + 0.75 * (i as f32 + 1.0) / steps;
            for (key, b) in pair[1] {
                let (Some(a), Some(l)) = (pair[0].get(key), all.get(key.0)) else { continue };
                if track.hidden.contains(&l.label) {
                    continue;
                }
                painter.line_segment([at(a[0], a[1]), at(b[0], b[1])], Stroke::new(1.0, layer_colour(&pal, key.0).gamma_multiply(fade)));
            }
        }
    }
    let mut legend = 0;
    for (k, l) in all.iter().enumerate() {
        if track.hidden.contains(&l.label) {
            continue;
        }
        let c = layer_colour(&pal, k);
        match l.style {
            Style::Points => {
                for &(id, x, y, s) in &l.points {
                    let col = if s > 0.0 { c } else { c.gamma_multiply(0.4) };
                    let p = at(x, y);
                    if !rect.contains(p) {
                        continue;
                    }
                    painter.line_segment([p - vec2(3.0, 0.0), p + vec2(3.0, 0.0)], Stroke::new(1.0, col));
                    painter.line_segment([p - vec2(0.0, 3.0), p + vec2(0.0, 3.0)], Stroke::new(1.0, col));
                    if track.pick == Some(id) {
                        // the picked track: a ring and its number, whatever the number switch says
                        painter.circle_stroke(p, 7.0, Stroke::new(2.0, pal.accent));
                        painter.text(p + vec2(9.0, -9.0), egui::Align2::LEFT_BOTTOM, id.to_string(), small.clone(), pal.accent);
                    } else if track.ids && l.points.len() <= 600 {
                        painter.text(p + vec2(5.0, -4.0), egui::Align2::LEFT_BOTTOM, id.to_string(), small.clone(), col);
                    }
                }
            }
            Style::Quad => {
                let poly: Vec<Pos2> = l.points.iter().map(|q| at(q.1, q.2)).collect();
                painter.add(egui::Shape::closed_line(poly, Stroke::new(1.5, c)));
            }
            Style::Shapes => {
                let pts = &l.points;
                let mut start = 0;
                while start < pts.len() {
                    let shape = pts[start].0 / 10_000;
                    let end = pts[start..].iter().position(|q| q.0 / 10_000 != shape).map_or(pts.len(), |e| start + e);
                    let poly: Vec<Pos2> = pts[start..end].iter().map(|q| at(q.1, q.2)).collect();
                    painter.add(egui::Shape::closed_line(poly, Stroke::new(1.5, c)));
                    start = end;
                }
            }
            Style::Solved => {
                for &(_, x, y, _) in &l.points {
                    painter.circle_stroke(at(x, y), 3.0, Stroke::new(1.0, c));
                }
            }
        }
        // a small legend, top left of the view
        let text = format!("{} ({})", l.label, l.points.len());
        painter.text(pos2(rect.left() + 8.0, rect.top() + 8.0 + 14.0 * legend as f32), egui::Align2::LEFT_TOP, text, small.clone(), c);
        legend += 1;
    }
    // what is under the pointer, and a click picks it
    let near = resp.hover_pos().and_then(|p| nearest(&all, &track.hidden, &at, p));
    if let Some((k, (id, x, y, score))) = near
        && let Some(l) = all.get(k)
    {
        let text = tlf!(
            "{layer} · track {id} · x {x} y {y} · score {score}",
            layer = l.label,
            id = id,
            x = format!("{x:.3}"),
            y = format!("{y:.3}"),
            score = format!("{score:.2}")
        );
        let where_ = rect.left_bottom() + vec2(8.0, -8.0);
        let galley = painter.layout_no_wrap(text, small.clone(), pal.text);
        let back = Rect::from_min_size(where_ - vec2(4.0, galley.size().y + 3.0), galley.size() + vec2(8.0, 6.0));
        painter.rect_filled(back, 3.0, Color32::BLACK.gamma_multiply(0.7));
        painter.galley(where_ - vec2(0.0, galley.size().y), galley, pal.text);
        painter.circle_stroke(at(x, y), 6.0, Stroke::new(1.5, pal.text));
    }
    if resp.clicked() {
        let pick = near.map(|(_, p)| p.0);
        app.status = match pick {
            Some(id) => tlf!("Track {id} picked", id = id),
            None => tl!("No track there").to_string(),
        };
        app.ui.track.pick = pick;
    }
}

/// Writes the solve's COLMAP model into `<document>-cameras/` next to the saved document.
pub(crate) fn export_model(app: &WeaveApp, model: &str) -> String {
    let Some(doc) = app.session.path() else {
        return tl!("Save the document first; the cameras are written next to it.").to_string();
    };
    let stem = doc.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "shot".into());
    let dir = doc.with_file_name(format!("{stem}-cameras"));
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return tlf!("Could not export the cameras: {reason}", reason = e.to_string());
    }
    for (name, body) in split(model) {
        if let Err(e) = craft_atomic::atomic_write(&dir.join(name), body.as_bytes()) {
            return tlf!("Could not export the cameras: {reason}", reason = e.to_string());
        }
    }
    tlf!("Cameras exported to {folder}", folder = dir.display().to_string())
}

/// The files in the solve node's model text (sections start with `#@ <file name>`).
pub(crate) fn split(model: &str) -> Vec<(&'static str, String)> {
    let mut out: Vec<(&'static str, String)> = Vec::new();
    // lines under an unknown heading are dropped, not added to the file before it
    let mut open = false;
    for line in model.lines() {
        if let Some(name) = line.strip_prefix("#@ ") {
            open = match COLMAP_FILES.iter().find(|f| **f == name.trim()) {
                Some(n) if !out.iter().any(|o| o.0 == *n) => {
                    out.push((n, String::new()));
                    true
                }
                _ => false,
            };
            continue;
        }
        if open && let Some(last) = out.last_mut() {
            last.1.push_str(line);
            last.1.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_model_text_splits_into_its_files() {
        let files = split("#@ cameras.txt\n1 PINHOLE 2 2 1 1 1 1\n#@ images.txt\n\n#@ evil/../../x\nnope\n#@ points3D.txt\n");
        let names: Vec<&str> = files.iter().map(|f| f.0).collect();
        assert_eq!(names, ["cameras.txt", "images.txt", "points3D.txt"]);
        assert_eq!(files[0].1, "1 PINHOLE 2 2 1 1 1 1\n");
        assert_eq!(files[1].1, "\n");
    }

    fn fitted() -> Rect {
        Rect::from_min_size(pos2(100.0, 50.0), vec2(400.0, 300.0))
    }

    #[test]
    fn zooming_keeps_the_point_under_the_pointer_and_the_picture_over_the_view() {
        let mut t = TrackUi::default();
        let pointer = pos2(200.0, 120.0);
        let before = t.image_rect(fitted());
        let u = (pointer - before.min) / before.size();
        t.zoom_at(fitted(), pointer, 2.0);
        assert!(t.zoom > 1.0);
        let after = t.image_rect(fitted());
        let back = after.min + u * after.size();
        assert!((back - pointer).length() < 0.5, "{back:?}");
        assert!(after.contains_rect(fitted()), "the magnified picture still covers the view");
        // hostile factors change nothing; a huge one stops at the limit
        for f in [f32::NAN, 0.0, -2.0] {
            let z = t.zoom;
            t.zoom_at(fitted(), pointer, f);
            assert_eq!(t.zoom, z);
        }
        t.zoom_at(fitted(), pointer, 1.0e9);
        assert_eq!(t.zoom, *ZOOM.end());
        t.pan = vec2(1.0e9, f32::NAN);
        t.hold(fitted());
        assert!(t.image_rect(fitted()).contains_rect(fitted()));
        t.reset_view();
        assert_eq!(t.image_rect(fitted()), fitted());
    }

    fn layer(points: Vec<Point>) -> Layer {
        Layer { node: NodeId(1), port: 0, label: "Auto Track · tracks".into(), style: Style::Points, points }
    }

    #[test]
    fn the_nearest_point_within_reach_is_found_and_hidden_layers_are_skipped() {
        let all = vec![layer(vec![(1, 0.1, 0.1, 1.0), (2, 0.5, 0.5, 1.0)])];
        let at = |x: f32, y: f32| pos2(x * 1000.0, y * 1000.0);
        let none = BTreeSet::new();
        assert_eq!(nearest(&all, &none, &at, pos2(503.0, 498.0)).map(|n| n.1.0), Some(2));
        assert_eq!(nearest(&all, &none, &at, pos2(300.0, 300.0)), None, "nothing within reach");
        let hidden: BTreeSet<String> = [all[0].label.clone()].into();
        assert_eq!(nearest(&all, &hidden, &at, pos2(503.0, 498.0)), None);
    }

    #[test]
    fn trails_keep_a_bounded_past_and_start_over_with_the_run() {
        let mut t = TrackUi::default();
        for f in 0..40u64 {
            t.remember(f, &[layer(vec![(7, f as f32 * 0.01, 0.5, 1.0)])]);
        }
        assert_eq!(t.trail.len(), TRAIL_FRAMES);
        t.remember(39, &[layer(vec![(7, 0.9, 0.9, 1.0)])]);
        assert_eq!(t.trail.len(), TRAIL_FRAMES, "the same frame is noted once");
        t.remember(2, &[layer(vec![(7, 0.0, 0.5, 1.0)])]);
        assert_eq!(t.trail.len(), 1, "a run that started over has no past");
    }
}
