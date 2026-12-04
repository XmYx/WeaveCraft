//! The node editor: nodes with their ports, wires coloured by the clock that drives them, and
//! the gestures that edit the graph. Every edit is an engine command (one undo step); dragging a
//! node becomes one Move Node step when it is dropped.
//!
//! Mouse: drag the background to pan, scroll to zoom, drag a node to move it, click an output
//! then an input to wire them, right-click an input to unwire it, right-click an output to watch
//! its value (a probe). Keys: Delete removes the selected node, Escape drops a half-made wire,
//! F fits the whole graph in view. The toolbar in the corner fits the view, hides wires, shows a
//! minimap and keeps bookmarks. A node the engine has trouble with wears a mark you can hover to
//! read what is wrong. Every node and port is a labelled button for assistive technology.

use egui::{Color32, Pos2, Rect, Sense, Stroke, Ui, Vec2, pos2, vec2};
use weavecraft_core::Clock;
use weavecraft_engine::Command;
use weavecraft_graph::{Bookmark, Edge, NodeId, Socket};

use crate::app::WeaveApp;

const NODE_W: f32 = 172.0;
const HEAD: f32 = 24.0;
const ROW: f32 = 18.0;
const PORT: f32 = 12.0;
/// The zoom range.
pub const ZOOM: std::ops::RangeInclusive<f32> = 0.25..=2.0;
/// Below this zoom text is left out: it could not be read.
const TEXT_ZOOM: f32 = 0.55;
const MAP_W: f32 = 168.0;
const MAP_H: f32 = 108.0;

/// Which wires are drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Wires {
    #[default]
    All,
    /// Only the wires of the selected node.
    Selected,
    Hidden,
}

impl Wires {
    pub fn next(self) -> Wires {
        match self {
            Wires::All => Wires::Selected,
            Wires::Selected => Wires::Hidden,
            Wires::Hidden => Wires::All,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Wires::All => "Wires: all",
            Wires::Selected => "Wires: selected",
            Wires::Hidden => "Wires: hidden",
        }
    }
}

/// What the editor remembers between frames.
#[derive(Debug)]
pub struct GraphView {
    pub pan: Vec2,
    pub zoom: f32,
    /// The node being dragged and how far it has moved.
    drag: Option<(NodeId, Vec2)>,
    /// An output picked as the start of a new wire.
    pub pending: Option<Socket>,
    pub wires: Wires,
    pub minimap: bool,
    /// The name field of the bookmark menu.
    pub bookmark_name: String,
    /// The size of the editor last frame, for fitting and bookmarks.
    pub size: Vec2,
    /// Fit the graph in view on the next frame.
    pub fit: bool,
    /// Centre the view on this editor point on the next frame (a bookmark).
    pub goto: Option<[f32; 2]>,
}

impl Default for GraphView {
    fn default() -> Self {
        GraphView {
            pan: Vec2::ZERO,
            zoom: 1.0,
            drag: None,
            pending: None,
            wires: Wires::All,
            minimap: true,
            bookmark_name: String::new(),
            size: vec2(800.0, 500.0),
            fit: false,
            goto: None,
        }
    }
}

impl GraphView {
    /// Where the `count`-th new node lands: on a grid from the top left of what is shown, so new
    /// nodes never cover each other's ports.
    pub fn next_pos(&self, count: usize) -> [f32; 2] {
        let z = self.zoom.max(0.01);
        [(-self.pan.x + 40.0) / z + (count % 4) as f32 * 210.0, (-self.pan.y + 40.0) / z + (count / 4 % 5) as f32 * 160.0]
    }

    /// The editor point at the centre of the view.
    pub fn centre(&self) -> [f32; 2] {
        let z = self.zoom.max(0.01);
        [(self.size.x * 0.5 - self.pan.x) / z, (self.size.y * 0.5 - self.pan.y) / z]
    }

    /// Pans so the editor point `at` is at the centre of the view.
    pub fn centre_on(&mut self, at: [f32; 2]) {
        self.pan = vec2(self.size.x * 0.5 - at[0] * self.zoom, self.size.y * 0.5 - at[1] * self.zoom);
    }

    /// Zooms and pans so the box `min..max` (editor units) fills the view with a margin, never
    /// magnifying past 1:1.
    pub fn fit_box(&mut self, min: [f32; 2], max: [f32; 2]) {
        let (w, h) = ((max[0] - min[0]).max(1.0), (max[1] - min[1]).max(1.0));
        let z = ((self.size.x - 80.0).max(40.0) / w).min((self.size.y - 80.0).max(40.0) / h).clamp(*ZOOM.start(), 1.0);
        self.zoom = z;
        self.centre_on([(min[0] + max[0]) * 0.5, (min[1] + max[1]) * 0.5]);
    }
}

/// One node as drawn.
struct Drawn {
    id: NodeId,
    name: String,
    clock: Clock,
    rect: Rect,
    ins: Vec<String>,
    outs: Vec<String>,
}

fn in_port(r: Rect, k: usize, z: f32) -> Pos2 {
    pos2(r.left(), r.top() + (HEAD + ROW * k as f32 + ROW * 0.5) * z)
}

fn out_port(r: Rect, k: usize, z: f32) -> Pos2 {
    pos2(r.right(), r.top() + (HEAD + ROW * k as f32 + ROW * 0.5) * z)
}

fn wire(painter: &egui::Painter, a: Pos2, b: Pos2, color: Color32) {
    let bend = ((b.x - a.x).abs() * 0.5).clamp(30.0, 160.0);
    let shape = egui::epaint::CubicBezierShape::from_points_stroke(
        [a, a + vec2(bend, 0.0), b - vec2(bend, 0.0), b],
        false,
        Color32::TRANSPARENT,
        Stroke::new(2.0, color),
    );
    painter.add(shape);
}

/// The box around every node, in editor units.
fn bounds(app: &WeaveApp) -> Option<([f32; 2], [f32; 2])> {
    let mut it = app.session.document().graph.nodes().map(|n| {
        let rows = n.inputs.len().max(n.outputs.len()).max(1) as f32;
        (n.pos, [n.pos[0] + NODE_W, n.pos[1] + HEAD + ROW * rows + 6.0])
    });
    let first = it.next()?;
    Some(it.fold(first, |(lo, hi), (a, b)| ([lo[0].min(a[0]), lo[1].min(a[1])], [hi[0].max(b[0]), hi[1].max(b[1])])))
}

pub fn show(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let rect = ui.available_rect_before_wrap();
    app.graph.size = rect.size();
    if app.graph.fit {
        app.graph.fit = false;
        if let Some((lo, hi)) = bounds(app) {
            app.graph.fit_box(lo, hi);
        }
    }
    if let Some(at) = app.graph.goto.take() {
        app.graph.centre_on(at);
    }
    let id = ui.scope_id().with("weave-graph");
    let bg = ui.interact(rect, id, Sense::click_and_drag());
    bg.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, tl!("Node graph")));
    if bg.dragged() {
        app.graph.pan += bg.drag_delta();
    }
    if bg.hovered() {
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll != 0.0
            && let Some(pointer) = ui.ctx().pointer_hover_pos()
        {
            let old = app.graph.zoom;
            let new = (old * (1.0 + scroll * 0.002)).clamp(*ZOOM.start(), *ZOOM.end());
            let rel = pointer - rect.min;
            app.graph.pan = rel - (rel - app.graph.pan) * (new / old);
            app.graph.zoom = new;
        }
    }
    if bg.clicked() {
        app.selected = None;
        app.graph.pending = None;
    }
    let z = app.graph.zoom;
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, pal.canvas);
    // the dot grid moves and scales with the view
    let dot = pal.weak.gamma_multiply(0.35);
    let step = (24.0 * z).max(8.0);
    let off = vec2(app.graph.pan.x.rem_euclid(step), app.graph.pan.y.rem_euclid(step));
    let mut y = rect.top() + off.y;
    let mut dots = 0usize;
    while y < rect.bottom() && dots < 20_000 {
        let mut x = rect.left() + off.x;
        while x < rect.right() && dots < 20_000 {
            painter.circle_filled(pos2(x, y), 1.0, dot);
            x += step;
            dots += 1;
        }
        y += step;
    }

    let origin = rect.min.to_vec2() + app.graph.pan;
    let dragging = app.graph.drag;
    let doc = app.session.document();
    let drawn: Vec<Drawn> = doc
        .graph
        .nodes()
        .map(|n| {
            let by = dragging.filter(|(d, _)| *d == n.id).map_or(Vec2::ZERO, |(_, by)| by);
            let rows = n.inputs.len().max(n.outputs.len()).max(1) as f32;
            Drawn {
                id: n.id,
                name: n.name.clone(),
                clock: n.clock,
                rect: Rect::from_min_size(pos2(n.pos[0], n.pos[1]) * z + origin + by, vec2(NODE_W, HEAD + ROW * rows + 6.0) * z),
                ins: n.inputs.iter().map(|p| p.name.clone()).collect(),
                outs: n.outputs.iter().map(|p| p.name.clone()).collect(),
            }
        })
        .collect();
    let edges: Vec<Edge> = doc.graph.edges().to_vec();
    let find = |id: NodeId| drawn.iter().find(|d| d.id == id);

    // wires under the nodes
    for e in &edges {
        let shown = match app.graph.wires {
            Wires::All => true,
            Wires::Selected => app.selected.is_some_and(|s| e.from.node == s || e.to.node == s),
            Wires::Hidden => false,
        };
        if !shown {
            continue;
        }
        let (Some(a), Some(b)) = (find(e.from.node), find(e.to.node)) else { continue };
        wire(&painter, out_port(a.rect, usize::from(e.from.port), z), in_port(b.rect, usize::from(e.to.port), z), pal.clock(a.clock));
    }
    if let (Some(from), Some(pointer)) = (app.graph.pending, ui.ctx().pointer_latest_pos())
        && let Some(a) = find(from.node)
    {
        wire(&painter, out_port(a.rect, usize::from(from.port), z), pointer, pal.accent);
    }

    let mut cmds: Vec<Command> = Vec::new();
    let mut select = None;
    let mut probe_toggles: Vec<(NodeId, usize)> = Vec::new();
    let mut small = egui::TextStyle::Small.resolve(ui.style());
    let mut body = egui::TextStyle::Body.resolve(ui.style());
    small.size *= z;
    body.size *= z;
    let text_on = z >= TEXT_ZOOM;
    // the clock legend, under the nodes, when the panel has room for it
    if rect.height() > 260.0 {
        let mut x = rect.left() + 10.0;
        let ly = rect.bottom() - 14.0;
        let legend = egui::TextStyle::Small.resolve(ui.style());
        for c in Clock::ALL {
            painter.circle_filled(pos2(x + 4.0, ly), 4.0, pal.clock(c));
            let g = painter.layout_no_wrap(tl!(c.label()).to_string(), legend.clone(), pal.weak);
            let w = g.size().x;
            painter.galley(pos2(x + 12.0, ly - g.size().y * 0.5), g, pal.weak);
            x += w + 26.0;
        }
    }
    let port_hit = vec2(PORT, PORT) * z.max(0.7);
    for d in &drawn {
        if !rect.intersects(d.rect) {
            continue;
        }
        let resp = ui.interact(d.rect, id.with(("node", d.id.0)), Sense::click_and_drag());
        let label = tlf!("{name} node", name = d.name);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label.clone()));
        if resp.drag_started() {
            app.graph.drag = Some((d.id, Vec2::ZERO));
        }
        if resp.dragged()
            && let Some((_, by)) = app.graph.drag.as_mut()
        {
            *by += resp.drag_delta();
        }
        if resp.drag_stopped()
            && let Some((n, _)) = app.graph.drag.take()
        {
            let p = (d.rect.min - origin) / z;
            cmds.push(Command::MoveNode { id: n, pos: [p.x, p.y] });
        }
        if resp.clicked() || resp.drag_started() {
            select = Some(d.id);
        }
        let clock = pal.clock(d.clock);
        let problem = app.runner.problems().get(&d.id).cloned();
        let radius = 6.0 * z;
        painter.rect_filled(d.rect, radius, pal.raised);
        let head = Rect::from_min_size(d.rect.min, vec2(d.rect.width(), HEAD * z));
        painter.rect_filled(head, egui::CornerRadius { nw: radius as u8, ne: radius as u8, sw: 0, se: 0 }, clock.gamma_multiply(0.28));
        painter.rect_filled(Rect::from_min_size(d.rect.min + vec2(0.0, (HEAD - 2.0) * z), vec2(d.rect.width(), 2.0 * z)), 0.0, clock);
        let edge = match (&problem, app.selected == Some(d.id)) {
            (_, true) => Stroke::new(2.0, pal.accent),
            (Some(p), _) => Stroke::new(2.0, if p.error { pal.bad } else { pal.warn }),
            _ => Stroke::new(1.0, pal.line),
        };
        painter.rect_stroke(d.rect, radius, edge, egui::StrokeKind::Inside);
        if resp.has_focus() {
            painter.rect_stroke(d.rect.expand(2.0), radius + 1.0, Stroke::new(2.0, pal.focus), egui::StrokeKind::Outside);
        }
        if text_on {
            painter.text(head.left_center() + vec2(8.0 * z, 0.0), egui::Align2::LEFT_CENTER, &d.name, body.clone(), pal.text);
        }
        if let Some(p) = problem {
            let c = pos2(head.right() - 12.0 * z.max(0.7), head.center().y);
            let r = Rect::from_center_size(c, vec2(16.0, 16.0) * z.max(0.7));
            let mark = ui.interact(r, id.with(("problem", d.id.0)), Sense::hover());
            let label = tlf!("{node} has a problem: {text}", node = d.name, text = p.text);
            mark.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label.clone()));
            let color = if p.error { pal.bad } else { pal.warn };
            painter.circle_filled(c, 7.0 * z.max(0.7), color);
            painter.text(c, egui::Align2::CENTER_CENTER, "!", egui::FontId::proportional(11.0 * z.max(0.7)), pal.canvas);
            mark.on_hover_text(format!("{}: {}", d.name, p.text));
        }
        for (k, name) in d.ins.iter().enumerate() {
            let p = in_port(d.rect, k, z);
            if text_on {
                painter.text(p + vec2(10.0 * z, 0.0), egui::Align2::LEFT_CENTER, tl!(name.as_str()), small.clone(), pal.weak);
            }
            let pr = ui.interact(Rect::from_center_size(p, port_hit), id.with(("in", d.id.0, k)), Sense::click());
            let label = tlf!("{node} input {port}", node = d.name, port = name);
            pr.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label.clone()));
            let wired = edges.iter().find(|e| e.to.node == d.id && usize::from(e.to.port) == k).copied();
            painter.circle(p, 4.5 * z.max(0.7), if wired.is_some() { clock } else { pal.panel }, Stroke::new(1.5, clock));
            if pr.hovered() {
                painter.circle_stroke(p, 7.0 * z.max(0.7), Stroke::new(1.5, pal.accent));
            }
            let port = u16::try_from(k).unwrap_or(u16::MAX);
            if pr.clicked()
                && let Some(from) = app.graph.pending.take()
            {
                if let Some(old) = wired {
                    cmds.push(Command::Disconnect { edge: old });
                }
                cmds.push(Command::Connect { edge: Edge { from, to: Socket { node: d.id, port } } });
            }
            if pr.secondary_clicked()
                && let Some(old) = wired
            {
                cmds.push(Command::Disconnect { edge: old });
            }
        }
        for (k, name) in d.outs.iter().enumerate() {
            let p = out_port(d.rect, k, z);
            let label_w = if text_on {
                painter.text(p - vec2(10.0 * z, 0.0), egui::Align2::RIGHT_CENTER, tl!(name.as_str()), small.clone(), pal.weak).width()
            } else {
                0.0
            };
            let pr = ui.interact(Rect::from_center_size(p, port_hit), id.with(("out", d.id.0, k)), Sense::click());
            let label = tlf!("{node} output {port}", node = d.name, port = name);
            pr.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label.clone()));
            let socket = Socket { node: d.id, port: u16::try_from(k).unwrap_or(u16::MAX) };
            let picked = app.graph.pending == Some(socket);
            painter.circle(p, 4.5 * z.max(0.7), if picked { pal.accent } else { clock }, Stroke::new(1.5, clock));
            if app.runner.is_watched(d.id, k) {
                painter.circle_stroke(p, 8.0 * z.max(0.7), Stroke::new(1.5, pal.accent));
                if text_on {
                    let v = app.runner.output(d.id, k).map_or_else(|| "-".to_string(), |v| v.scalar().map_or_else(|| v.describe(), |s| format!("{s:.3}")));
                    painter.text(p - vec2(16.0 * z + label_w, 0.0), egui::Align2::RIGHT_CENTER, v, small.clone(), pal.accent);
                }
            }
            if pr.hovered() {
                painter.circle_stroke(p, 7.0 * z.max(0.7), Stroke::new(1.5, pal.accent));
            }
            if pr.clicked() {
                app.graph.pending = if picked { None } else { Some(socket) };
            }
            if pr.secondary_clicked() {
                probe_toggles.push((d.id, k));
            }
            pr.on_hover_text(tl!("Click to wire; right-click to watch this output"));
        }
    }

    if drawn.is_empty() {
        let hint = tl!("Empty graph: add nodes from the Browser, or start from a template in the File menu.");
        painter.text(rect.center(), egui::Align2::CENTER_CENTER, hint, egui::TextStyle::Body.resolve(ui.style()), pal.weak);
    }
    if let Some(s) = select {
        app.selected = Some(s);
    }
    let keys_free = !ui.ctx().egui_wants_keyboard_input();
    if keys_free && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.graph.pending = None;
    }
    if keys_free && ui.input(|i| i.key_pressed(egui::Key::F)) {
        app.graph.fit = true;
    }
    if keys_free
        && ui.input(|i| i.key_pressed(egui::Key::Delete))
        && let Some(n) = app.selected.take()
    {
        cmds.push(Command::RemoveNode { id: n });
    }
    for (id, k) in probe_toggles {
        if app.runner.is_watched(id, k) {
            app.runner.unwatch(id, k);
        } else if !app.runner.watch(id, k) {
            app.status = tl!("Too many outputs are being watched").to_string();
        }
    }
    if app.graph.minimap && !drawn.is_empty() {
        minimap(app, ui, rect, &drawn, origin);
    }
    toolbar(app, ui, rect, &mut cmds);
    for c in cmds {
        app.apply(c);
    }
}

/// The overview in the corner: every node as a small box and the part in view as an outline;
/// click or drag in it to move the view there.
fn minimap(app: &mut WeaveApp, ui: &mut Ui, rect: Rect, drawn: &[Drawn], origin: Vec2) {
    let pal = app.theme.palette(app.light);
    let z = app.graph.zoom;
    let map = Rect::from_min_size(pos2(rect.right() - MAP_W - 10.0, rect.bottom() - MAP_H - 10.0), vec2(MAP_W, MAP_H));
    // the editor box the map shows: every node and the view
    let mut lo = [f32::MAX; 2];
    let mut hi = [f32::MIN; 2];
    let view_lo = [-app.graph.pan.x / z, -app.graph.pan.y / z];
    let view_hi = [view_lo[0] + rect.width() / z, view_lo[1] + rect.height() / z];
    for d in drawn {
        let a = (d.rect.min - origin) / z;
        let b = (d.rect.max - origin) / z;
        lo = [lo[0].min(a.x), lo[1].min(a.y)];
        hi = [hi[0].max(b.x), hi[1].max(b.y)];
    }
    lo = [lo[0].min(view_lo[0]), lo[1].min(view_lo[1])];
    hi = [hi[0].max(view_hi[0]), hi[1].max(view_hi[1])];
    let (w, h) = ((hi[0] - lo[0]).max(1.0), (hi[1] - lo[1]).max(1.0));
    let s = ((map.width() - 8.0) / w).min((map.height() - 8.0) / h);
    let to_map = |x: f32, y: f32| pos2(map.left() + 4.0 + (x - lo[0]) * s, map.top() + 4.0 + (y - lo[1]) * s);
    let resp = ui.interact(map, ui.scope_id().with("minimap"), Sense::click_and_drag());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, tl!("Minimap")));
    let painter = ui.painter_at(rect);
    painter.rect_filled(map, 4.0, pal.sunken.gamma_multiply(0.92));
    painter.rect_stroke(map, 4.0, Stroke::new(1.0, pal.line), egui::StrokeKind::Inside);
    for d in drawn {
        let a = (d.rect.min - origin) / z;
        let b = (d.rect.max - origin) / z;
        let r = Rect::from_min_max(to_map(a.x, a.y), to_map(b.x, b.y));
        let c = if app.selected == Some(d.id) { pal.accent } else { pal.clock(d.clock) };
        painter.rect_filled(r, 1.0, c);
    }
    painter.rect_stroke(
        Rect::from_min_max(to_map(view_lo[0], view_lo[1]), to_map(view_hi[0], view_hi[1])).intersect(map),
        0.0,
        Stroke::new(1.5, pal.text),
        egui::StrokeKind::Inside,
    );
    if (resp.clicked() || resp.dragged())
        && let Some(p) = resp.interact_pointer_pos()
        && s > 0.0
    {
        let at = [lo[0] + (p.x - map.left() - 4.0) / s, lo[1] + (p.y - map.top() - 4.0) / s];
        app.graph.centre_on(at);
    }
}

/// The corner toolbar: fit, wires, minimap and bookmarks.
fn toolbar(app: &mut WeaveApp, ui: &mut Ui, rect: Rect, cmds: &mut Vec<Command>) {
    let bar = Rect::from_min_max(pos2(rect.right() - 460.0, rect.top() + 6.0), pos2(rect.right() - 8.0, rect.top() + 30.0));
    let mut jump = None;
    ui.scope_builder(egui::UiBuilder::new().max_rect(bar).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.menu_button(tl!("Bookmarks"), |ui| {
            ui.set_min_width(190.0);
            ui.horizontal(|ui| {
                let name_id = ui.label(tl!("Name")).id;
                ui.add(egui::TextEdit::singleline(&mut app.graph.bookmark_name).hint_text(tl!("Bookmark name")).desired_width(110.0)).labelled_by(name_id);
                if ui.button(tl!("Add Bookmark")).on_hover_text(tl!("Remember this place in the graph")).clicked() {
                    let n = app.session.document().extras.bookmarks.len() + 1;
                    let name = if app.graph.bookmark_name.trim().is_empty() {
                        tlf!("Bookmark {number}", number = n)
                    } else {
                        app.graph.bookmark_name.trim().to_string()
                    };
                    cmds.push(Command::AddBookmark { bookmark: Bookmark { name, pan: app.graph.centre() } });
                    app.graph.bookmark_name.clear();
                }
            });
            for b in &app.session.document().extras.bookmarks {
                ui.horizontal(|ui| {
                    if ui.button(&b.name).on_hover_text(tl!("Go to this place")).clicked() {
                        jump = Some(b.pan);
                        ui.close();
                    }
                    let del = ui.small_button("×");
                    del.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tlf!("Delete bookmark {name}", name = b.name)));
                    if del.clicked() {
                        cmds.push(Command::RemoveBookmark { name: b.name.clone() });
                    }
                });
            }
            if app.session.document().extras.bookmarks.is_empty() {
                ui.label(egui::RichText::new(tl!("No bookmarks yet")).color(app.theme.palette(app.light).weak));
            }
        });
        let mm = if app.graph.minimap { tl!("Hide Minimap") } else { tl!("Show Minimap") };
        if ui.button(mm).clicked() {
            app.graph.minimap = !app.graph.minimap;
        }
        if ui.button(tl!(app.graph.wires.label())).on_hover_text(tl!("Show all wires, only the selected node's, or none")).clicked() {
            app.graph.wires = app.graph.wires.next();
        }
        if ui.button(tl!("Fit View")).on_hover_text("F").clicked() {
            app.graph.fit = true;
        }
    });
    if let Some(at) = jump {
        app.graph.goto = Some(at);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fitting_a_box_centres_it_and_never_magnifies() {
        let mut v = GraphView { size: vec2(800.0, 600.0), ..GraphView::default() };
        v.fit_box([0.0, 0.0], [100.0, 50.0]);
        assert_eq!(v.zoom, 1.0, "a small graph is not blown up");
        let c = v.centre();
        assert!((c[0] - 50.0).abs() < 0.01 && (c[1] - 25.0).abs() < 0.01, "{c:?}");
        v.fit_box([0.0, 0.0], [4000.0, 3000.0]);
        assert_eq!(v.zoom, *ZOOM.start(), "held to the smallest zoom");
        let c = v.centre();
        assert!((c[0] - 2000.0).abs() < 0.5 && (c[1] - 1500.0).abs() < 0.5, "{c:?}");
    }

    #[test]
    fn centre_on_and_centre_agree() {
        let mut v = GraphView { size: vec2(500.0, 400.0), zoom: 0.5, ..GraphView::default() };
        v.centre_on([123.0, -45.0]);
        let c = v.centre();
        assert!((c[0] - 123.0).abs() < 1.0e-3 && (c[1] + 45.0).abs() < 1.0e-3);
    }

    #[test]
    fn wires_cycle_through_all_selected_hidden() {
        assert_eq!(Wires::All.next(), Wires::Selected);
        assert_eq!(Wires::Selected.next(), Wires::Hidden);
        assert_eq!(Wires::Hidden.next(), Wires::All);
    }
}
