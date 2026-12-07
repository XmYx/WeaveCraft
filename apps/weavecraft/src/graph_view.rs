//! The node editor: nodes with their ports, wires coloured by the clock that drives them, and
//! the gestures that edit the graph. Every edit is an engine command (one undo step); dragging a
//! node becomes one Move Node step when it is dropped.
//!
//! Mouse: drag the background (or middle-drag anywhere) to pan, scroll to zoom, drag a node to
//! move it, drag from an output to an input to wire them (or click the output, then the input),
//! right-click an input to unwire it, right-click an output to watch its value (a probe).
//! A double click on the background, Shift+A or the context menu opens the node search and puts
//! the new node where the pointer is. A right click (or the Menu key on a focused node) opens
//! the context menu of a node or of the editor.
//!
//! The strip above the editor adds a node, fits and zooms the view, chooses which wires show,
//! shows the minimap, puts the live output behind the graph (the output backdrop), snaps moved
//! nodes to the grid and keeps bookmarks. A node the engine has trouble with wears a mark you can
//! hover to read what is wrong. Every node and port is a labelled button for assistive technology.

use craft_ui::contract::{Props as _, Show as _};
use egui::{Color32, PointerButton, Pos2, Rect, Sense, Stroke, Ui, Vec2, pos2, vec2};
use weavecraft_core::{Clock, DataKind};
use weavecraft_engine::Command;
use weavecraft_graph::{Bookmark, Edge, NodeId, Socket};

use crate::actions::Action;
use crate::app::WeaveApp;
use crate::context_menu::Request;

pub(crate) const NODE_W: f32 = 172.0;
const HEAD: f32 = 24.0;
const ROW: f32 = 18.0;
const PORT: f32 = 12.0;
/// The zoom range.
pub const ZOOM: std::ops::RangeInclusive<f32> = 0.25..=2.0;
/// Below this zoom text is left out: it could not be read.
const TEXT_ZOOM: f32 = 0.55;
const MAP_W: f32 = 168.0;
const MAP_H: f32 = 108.0;
/// The grid a moved node snaps to, in editor units (half the dot grid).
pub const SNAP: f32 = 12.0;
/// How much of the output shows through when it is the editor's backdrop.
const BACKDROP: f32 = 0.45;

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
    pub const ALL: [Wires; 3] = [Wires::All, Wires::Selected, Wires::Hidden];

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
    /// The half-made wire is being dragged: letting go off an input drops it.
    wire_drag: bool,
    pub wires: Wires,
    pub minimap: bool,
    /// The live output is drawn behind the graph.
    pub backdrop: bool,
    /// A moved node lands on the grid.
    pub snap: bool,
    /// The name field of the bookmark menu.
    pub bookmark_name: String,
    /// The size of the editor last frame, for fitting and bookmarks.
    pub size: Vec2,
    /// Fit the graph in view on the next frame.
    pub fit: bool,
    /// Bring the selected node to the middle of the view on the next frame.
    pub frame_selected: bool,
    /// Centre the view on this editor point on the next frame (a bookmark).
    pub goto: Option<[f32; 2]>,
    /// The editor point a context menu or the node search was opened at: a node added from
    /// there lands on it.
    pub menu_at: Option<[f32; 2]>,
}

impl Default for GraphView {
    fn default() -> Self {
        GraphView {
            pan: Vec2::ZERO,
            zoom: 1.0,
            drag: None,
            pending: None,
            wire_drag: false,
            wires: Wires::All,
            minimap: true,
            backdrop: false,
            snap: true,
            bookmark_name: String::new(),
            size: vec2(800.0, 500.0),
            fit: false,
            frame_selected: false,
            goto: None,
            menu_at: None,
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

    /// Zooms by `factor` (inside the zoom range), keeping the middle of the view where it is.
    pub fn zoom_by(&mut self, factor: f32) {
        let c = self.centre();
        let z = self.zoom * if factor.is_finite() && factor > 0.0 { factor } else { 1.0 };
        self.zoom = z.clamp(*ZOOM.start(), *ZOOM.end());
        self.centre_on(c);
    }

    /// The node a pointer is dragging, if any.
    pub fn dragging(&self) -> Option<NodeId> {
        self.drag.map(|d| d.0)
    }

    /// Drops an unfinished node drag or wire, as Escape does: nothing is moved or connected.
    pub fn cancel_drag(&mut self) {
        self.drag = None;
        self.pending = None;
        self.wire_drag = false;
    }

    /// `pos` on the snap grid when snapping is on, unchanged otherwise.
    pub fn snapped(&self, pos: [f32; 2]) -> [f32; 2] {
        if self.snap { [(pos[0] / SNAP).round() * SNAP, (pos[1] / SNAP).round() * SNAP] } else { pos }
    }

    /// The editor point under the window point `p`, for an editor drawn at `min`.
    pub(crate) fn editor_point(&self, min: Pos2, p: Pos2) -> [f32; 2] {
        let z = self.zoom.max(0.01);
        [(p.x - min.x - self.pan.x) / z, (p.y - min.y - self.pan.y) / z]
    }
}

/// One node as drawn.
struct Drawn {
    id: NodeId,
    name: String,
    clock: Clock,
    rect: Rect,
    ins: Vec<(String, DataKind)>,
    outs: Vec<(String, DataKind)>,
}

fn in_port(r: Rect, k: usize, z: f32) -> Pos2 {
    pos2(r.left(), r.top() + (HEAD + ROW * k as f32 + ROW * 0.5) * z)
}

fn out_port(r: Rect, k: usize, z: f32) -> Pos2 {
    pos2(r.right(), r.top() + (HEAD + ROW * k as f32 + ROW * 0.5) * z)
}

fn wire(painter: &egui::Painter, a: Pos2, b: Pos2, color: Color32, width: f32) {
    let bend = ((b.x - a.x).abs() * 0.5).clamp(30.0, 160.0);
    let shape = egui::epaint::CubicBezierShape::from_points_stroke(
        [a, a + vec2(bend, 0.0), b - vec2(bend, 0.0), b],
        false,
        Color32::TRANSPARENT,
        Stroke::new(width, color),
    );
    painter.add(shape);
}

/// Whether an output of kind `from` may feed an input of kind `to`.
fn fits(from: DataKind, to: DataKind) -> bool {
    from == to || from == DataKind::Any || to == DataKind::Any
}

fn node_size(inputs: usize, outputs: usize) -> Vec2 {
    vec2(NODE_W, HEAD + ROW * inputs.max(outputs).max(1) as f32 + 6.0)
}

/// The box around every node, in editor units.
fn bounds(app: &WeaveApp) -> Option<([f32; 2], [f32; 2])> {
    let mut it = app.session.document().graph.nodes().map(|n| {
        let s = node_size(n.inputs.len(), n.outputs.len());
        (n.pos, [n.pos[0] + s.x, n.pos[1] + s.y])
    });
    let first = it.next()?;
    Some(it.fold(first, |(lo, hi), (a, b)| ([lo[0].min(a[0]), lo[1].min(a[1])], [hi[0].max(b[0]), hi[1].max(b[1])])))
}

pub fn show(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let ctx = ui.ctx().clone();
    let mut cmds: Vec<Command> = Vec::new();
    header(app, ui, &mut cmds);
    let rect = ui.available_rect_before_wrap();
    app.graph.size = rect.size();
    if app.graph.fit {
        app.graph.fit = false;
        if let Some((lo, hi)) = bounds(app) {
            app.graph.fit_box(lo, hi);
        }
    }
    if app.graph.frame_selected {
        app.graph.frame_selected = false;
        let at = app.selected.and_then(|id| app.session.document().graph.node(id)).map(|n| {
            let s = node_size(n.inputs.len(), n.outputs.len());
            [n.pos[0] + s.x * 0.5, n.pos[1] + s.y * 0.5]
        });
        if let Some(at) = at {
            app.graph.centre_on(at);
        }
    }
    if let Some(at) = app.graph.goto.take() {
        app.graph.centre_on(at);
    }
    let id = ui.scope_id().with("weave-graph");
    let bg = ui.interact(rect, id, Sense::click_and_drag());
    bg.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, tl!("Node graph")));
    let over = ui.rect_contains_pointer(rect);
    if bg.dragged_by(PointerButton::Primary) {
        app.graph.pan += bg.drag_delta();
    }
    // the middle button pans wherever it is pressed, over nodes too
    if over && ui.input(|i| i.pointer.middle_down()) {
        app.graph.pan += ui.input(|i| i.pointer.delta());
    }
    if over {
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll != 0.0
            && let Some(pointer) = ctx.pointer_hover_pos()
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
    let mut picked: Vec<Action> = Vec::new();
    if bg.double_clicked()
        && let Some(p) = bg.interact_pointer_pos()
    {
        app.graph.menu_at = Some(app.graph.editor_point(rect.min, p));
        picked.push(Action::AddNode);
    }
    let bg_req = crate::context_menu::requested(ui, &bg);
    if bg_req == Request::Pointer {
        let at = bg.interact_pointer_pos().map(|p| app.graph.editor_point(rect.min, p));
        app.graph.menu_at = at;
    }
    let z = app.graph.zoom;
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, pal.canvas);
    // the output backdrop: the live picture behind the graph, filling the editor
    if app.graph.backdrop
        && let Some((tex, size)) = app.preview_texture(&ctx)
        && size.x > 0.0
        && size.y > 0.0
    {
        let scale = (rect.width() / size.x).max(rect.height() / size.y);
        let r = Rect::from_center_size(rect.center(), size * scale);
        painter.image(tex, r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE.gamma_multiply(BACKDROP));
    }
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
            Drawn {
                id: n.id,
                name: n.name.clone(),
                clock: n.clock,
                rect: Rect::from_min_size(pos2(n.pos[0], n.pos[1]) * z + origin + by, node_size(n.inputs.len(), n.outputs.len()) * z),
                ins: n.inputs.iter().map(|p| (p.name.clone(), p.kind)).collect(),
                outs: n.outputs.iter().map(|p| (p.name.clone(), p.kind)).collect(),
            }
        })
        .collect();
    let edges: Vec<Edge> = doc.graph.edges().to_vec();
    let find = |id: NodeId| drawn.iter().find(|d| d.id == id);

    // wires under the nodes; the selected node's are drawn heavier
    for e in &edges {
        let mine = app.selected.is_some_and(|s| e.from.node == s || e.to.node == s);
        let shown = match app.graph.wires {
            Wires::All => true,
            Wires::Selected => mine,
            Wires::Hidden => false,
        };
        if !shown {
            continue;
        }
        let (Some(a), Some(b)) = (find(e.from.node), find(e.to.node)) else { continue };
        let width = if mine { 3.0 } else { 2.0 };
        wire(&painter, out_port(a.rect, usize::from(e.from.port), z), in_port(b.rect, usize::from(e.to.port), z), pal.clock(a.clock), width);
    }
    let pending_kind = app.graph.pending.and_then(|s| find(s.node).and_then(|d| d.outs.get(usize::from(s.port)).map(|o| o.1)));
    if let (Some(from), Some(pointer)) = (app.graph.pending, ctx.pointer_latest_pos())
        && let Some(a) = find(from.node)
    {
        wire(&painter, out_port(a.rect, usize::from(from.port), z), pointer, pal.accent, 2.0);
    }

    let mut select = None;
    let mut probe_toggles: Vec<(NodeId, usize)> = Vec::new();
    let mut watch_all: Option<(NodeId, usize, bool)> = None;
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
    // a dragged wire is dropped on the input under the pointer when the button is let go
    let released = ui.input(|i| i.pointer.primary_released());
    let drop_at = if app.graph.wire_drag && released { ctx.pointer_latest_pos() } else { None };
    let mut outs_at = Vec::new();
    for d in &drawn {
        if !rect.intersects(d.rect) {
            continue;
        }
        let resp = ui.interact(d.rect, id.with(("node", d.id.0)), Sense::click_and_drag());
        let label = tlf!("{name} node", name = d.name);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label.clone()));
        if resp.drag_started_by(PointerButton::Primary) {
            app.graph.drag = Some((d.id, Vec2::ZERO));
        }
        if resp.dragged_by(PointerButton::Primary)
            && let Some((_, by)) = app.graph.drag.as_mut()
        {
            *by += resp.drag_delta();
        }
        if resp.drag_stopped()
            && let Some((n, _)) = app.graph.drag.take()
        {
            let p = (d.rect.min - origin) / z;
            cmds.push(Command::MoveNode { id: n, pos: app.graph.snapped([p.x, p.y]) });
        }
        if resp.clicked() || resp.drag_started_by(PointerButton::Primary) {
            select = Some(d.id);
        }
        // the node's context menu acts on the selection, so asking for it selects the node
        let req = crate::context_menu::requested(ui, &resp);
        if req != Request::None {
            app.selected = Some(d.id);
            select = Some(d.id);
        }
        {
            let app_ro: &WeaveApp = app;
            crate::context_menu::show(ui, &resp, req, |ui| node_menu(app_ro, ui, d, &mut picked, &mut watch_all));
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
            let x = crate::node_search::header_icon(app, ui, rect, d.id, head, z);
            painter.text(head.left_center() + vec2(x, 0.0), egui::Align2::LEFT_CENTER, &d.name, body.clone(), pal.text);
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
        for (k, (name, kind)) in d.ins.iter().enumerate() {
            let p = in_port(d.rect, k, z);
            if text_on {
                painter.text(p + vec2(10.0 * z, 0.0), egui::Align2::LEFT_CENTER, tl!(name.as_str()), small.clone(), pal.weak);
            }
            let pr = ui.interact(Rect::from_center_size(p, port_hit), id.with(("in", d.id.0, k)), Sense::click_and_drag());
            let label = tlf!("{node} input {port}", node = d.name, port = name);
            pr.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label.clone()));
            let wired = edges.iter().find(|e| e.to.node == d.id && usize::from(e.to.port) == k).copied();
            painter.circle(p, 4.5 * z.max(0.7), if wired.is_some() { clock } else { pal.panel }, Stroke::new(1.5, clock));
            // while a wire is being made, the inputs it fits are ringed
            let fitting = pending_kind.is_some_and(|from| fits(from, *kind)) && app.graph.pending.is_some_and(|s| s.node != d.id);
            if pr.hovered() || fitting {
                painter.circle_stroke(p, 7.0 * z.max(0.7), Stroke::new(1.5, pal.accent));
            }
            let port = u16::try_from(k).unwrap_or(u16::MAX);
            if pr.drag_started_by(PointerButton::Primary) {
                crate::node_search::start_from_input(app, Socket { node: d.id, port }, *kind, p);
            }
            let dropped = drop_at.is_some_and(|at| Rect::from_center_size(p, port_hit * 2.0).contains(at));
            if (pr.clicked() || dropped)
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
        for (k, (name, kind)) in d.outs.iter().enumerate() {
            let p = out_port(d.rect, k, z);
            outs_at.push(crate::node_search::OutPort { socket: Socket { node: d.id, port: u16::try_from(k).unwrap_or(u16::MAX) }, at: p, kind: *kind });
            let label_w = if text_on {
                painter.text(p - vec2(10.0 * z, 0.0), egui::Align2::RIGHT_CENTER, tl!(name.as_str()), small.clone(), pal.weak).width()
            } else {
                0.0
            };
            let pr = ui.interact(Rect::from_center_size(p, port_hit), id.with(("out", d.id.0, k)), Sense::click_and_drag());
            let label = tlf!("{node} output {port}", node = d.name, port = name);
            pr.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label.clone()));
            let socket = Socket { node: d.id, port: u16::try_from(k).unwrap_or(u16::MAX) };
            let picked_out = app.graph.pending == Some(socket);
            painter.circle(p, 4.5 * z.max(0.7), if picked_out { pal.accent } else { clock }, Stroke::new(1.5, clock));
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
            if pr.drag_started_by(PointerButton::Primary) {
                app.graph.pending = Some(socket);
                app.graph.wire_drag = true;
            } else if pr.clicked() {
                app.graph.pending = if picked_out { None } else { Some(socket) };
            }
            if pr.secondary_clicked() {
                probe_toggles.push((d.id, k));
            }
            pr.on_hover_text(tl!("Drag to an input to wire, or click here and then the input; right-click to watch this output"));
        }
    }
    // wires dragged from inputs, and a wire let go on empty canvas opens the node search
    let loose = if app.graph.wire_drag && released { app.graph.pending.zip(pending_kind) } else { None };
    let nodes: Vec<Rect> = drawn.iter().map(|d| d.rect).collect();
    // what the hand cursor can reach (Hands mode)
    if app.hands.on {
        let ports = |d: &Drawn, n: usize, at: fn(Rect, usize, f32) -> Pos2| -> Vec<Pos2> { (0..n).map(|k| at(d.rect, k, z)).collect() };
        let reach = drawn
            .iter()
            .map(|d| crate::hands_reader::SceneNode { id: d.id, rect: d.rect, ins: ports(d, d.ins.len(), in_port), outs: ports(d, d.outs.len(), out_port) })
            .collect();
        let ends =
            |e: &Edge| Some((*e, out_port(find(e.from.node)?.rect, usize::from(e.from.port), z), in_port(find(e.to.node)?.rect, usize::from(e.to.port), z)));
        app.hands.note_graph(rect, reach, edges.iter().filter_map(ends).collect());
    }
    let gesture = crate::node_search::Drawn { canvas: rect, nodes: &nodes, outs: &outs_at, released, loose };
    crate::node_search::wires(app, &ctx, &painter, &gesture, &mut cmds);
    // a dragged wire let go anywhere else is dropped
    if app.graph.wire_drag && released {
        app.graph.wire_drag = false;
        app.graph.pending = None;
    }

    if drawn.is_empty() {
        let hint =
            tl!("Empty graph: double-click here, press Shift+A, or press Tab with the pointer here to add a node, or start from a template in the File menu.");
        painter.text(rect.center(), egui::Align2::CENTER_CENTER, hint, egui::TextStyle::Body.resolve(ui.style()), pal.weak);
    }
    if let Some(s) = select {
        app.selected = Some(s);
    }
    for (id, k) in probe_toggles {
        if app.runner.is_watched(id, k) {
            app.runner.unwatch(id, k);
        } else if !app.runner.watch(id, k) {
            app.status = tl!("Too many outputs are being watched").to_string();
        }
    }
    if let Some((id, outputs, on)) = watch_all {
        for k in 0..outputs {
            if !on {
                app.runner.unwatch(id, k);
            } else if !app.runner.watch(id, k) {
                app.status = tl!("Too many outputs are being watched").to_string();
            }
        }
    }
    if app.graph.minimap && !drawn.is_empty() {
        minimap(app, ui, rect, &drawn, origin);
    }
    // the editor's own context menu
    let mut wires = None;
    let mut bookmark = false;
    let menu_open = {
        let app_ro: &WeaveApp = app;
        crate::context_menu::show(ui, &bg, bg_req, |ui| canvas_menu(app_ro, ui, &mut picked, &mut wires, &mut bookmark))
    };
    if let Some(w) = wires {
        app.graph.wires = w;
    }
    if bookmark {
        let at = app.graph.menu_at.unwrap_or_else(|| app.graph.centre());
        cmds.push(Command::AddBookmark { bookmark: Bookmark { name: next_bookmark_name(app), pan: at } });
    }
    // keys, while no text field has the keyboard
    if !ctx.egui_wants_keyboard_input() {
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            app.graph.pending = None;
            app.graph.wire_drag = false;
        }
        // Where the editor is the workspace's main view every key listens; where it shares the
        // window with another main view, only while the pointer is over it.
        let all = crate::dock::main_view(app.workspace) == crate::dock::Pane::Graph || over;
        if all && over && ui.input(|i| i.modifiers.shift && i.key_pressed(egui::Key::A)) {
            let at = ctx.pointer_hover_pos().map(|p| app.graph.editor_point(rect.min, p));
            app.graph.menu_at = at;
        }
        app.graph_shortcuts(&ctx, all);
    }
    crate::node_search::track_canvas(app, &ctx, rect, over);
    for a in picked {
        app.act(&ctx, a);
    }
    // a place remembered for a menu that has closed is forgotten
    if !menu_open && bg_req == Request::None && app.ui.palette.mode().is_none() {
        app.graph.menu_at = None;
    }
    for c in cmds {
        app.apply(c);
    }
}

/// The context menu of a node: what can be done with the selection (the node is selected when
/// its menu opens).
fn node_menu(app: &WeaveApp, ui: &mut Ui, d: &Drawn, picked: &mut Vec<Action>, watch_all: &mut Option<(NodeId, usize, bool)>) {
    for a in [Action::Duplicate, Action::Delete, Action::DisconnectNode] {
        if crate::toolbar::entry(app, ui, a) {
            picked.push(a);
            ui.close();
        }
    }
    ui.separator();
    if crate::toolbar::entry(app, ui, Action::FrameSelected) {
        picked.push(Action::FrameSelected);
        ui.close();
    }
    if !d.outs.is_empty() {
        let any = (0..d.outs.len()).any(|k| app.runner.is_watched(d.id, k));
        let label = if any { tl!("Stop Watching Outputs") } else { tl!("Watch Outputs") };
        if ui.button(label).on_hover_text(tl!("Shows each output's live value beside its port")).clicked() {
            *watch_all = Some((d.id, d.outs.len(), !any));
            ui.close();
        }
    }
}

/// The context menu of the editor's background.
fn canvas_menu(app: &WeaveApp, ui: &mut Ui, picked: &mut Vec<Action>, wires: &mut Option<Wires>, bookmark: &mut bool) {
    if crate::toolbar::entry(app, ui, Action::AddNode) {
        picked.push(Action::AddNode);
        ui.close();
    }
    ui.separator();
    for a in [Action::FitView, Action::ZoomIn, Action::ZoomOut, Action::ZoomReset] {
        if crate::toolbar::entry(app, ui, a) {
            picked.push(a);
            ui.close();
        }
    }
    ui.separator();
    ui.menu_button(tl!("Wires"), |ui| {
        for w in Wires::ALL {
            if ui.radio(app.graph.wires == w, tl!(w.label())).clicked() {
                *wires = Some(w);
                ui.close();
            }
        }
    });
    for a in [Action::ToggleMinimap, Action::ToggleBackdrop, Action::ToggleSnap] {
        if crate::toolbar::entry(app, ui, a) {
            picked.push(a);
            ui.close();
        }
    }
    ui.separator();
    if ui.button(tl!("Add Bookmark Here")).on_hover_text(tl!("Remember this place in the graph")).clicked() {
        *bookmark = true;
        ui.close();
    }
}

fn next_bookmark_name(app: &WeaveApp) -> String {
    tlf!("Bookmark {number}", number = app.session.document().extras.bookmarks.len() + 1)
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

/// The strip above the editor: add a node, fit and zoom, wires, minimap, backdrop, snapping and
/// bookmarks, with what the graph holds at its end.
fn header(app: &mut WeaveApp, ui: &mut Ui, cmds: &mut Vec<Command>) {
    let pal = app.theme.palette(app.light);
    let ctx = ui.ctx().clone();
    let mut jump = None;
    crate::toolbar::bar(ui, pal.panel, |ui| {
        crate::toolbar::action_button(app, ui, "graph-add", Action::AddNode);
        crate::toolbar::rule(ui);
        crate::toolbar::action_button(app, ui, "graph-fit", Action::FitView);
        crate::toolbar::action_button(app, ui, "graph-frame", Action::FrameSelected);
        crate::toolbar::action_button(app, ui, "graph-zoom-out", Action::ZoomOut);
        let zoom = egui::Button::new(egui::RichText::new(format!("{:.0}%", app.graph.zoom * 100.0)).monospace()).small().frame(false);
        if ui.add(zoom).on_hover_text(Action::ZoomReset.tip(app, &ctx)).clicked() {
            app.act(&ctx, Action::ZoomReset);
        }
        crate::toolbar::action_button(app, ui, "graph-zoom-in", Action::ZoomIn);
        crate::toolbar::rule(ui);
        crate::toolbar::action_button(app, ui, "graph-wires", Action::CycleWires);
        crate::toolbar::action_button(app, ui, "graph-minimap", Action::ToggleMinimap);
        crate::toolbar::action_button(app, ui, "graph-backdrop", Action::ToggleBackdrop);
        crate::toolbar::action_button(app, ui, "graph-snap", Action::ToggleSnap);
        crate::toolbar::rule(ui);
        let out = craft_ui::buttons::IconButton::new(crate::toolbar::icon("bookmark"))
            .label(tl!("Bookmarks").to_string())
            .tooltip(tl!("Places in the graph to come back to").to_string())
            .popup(craft_ui::runtime::access::PopupKind::Menu)
            .popup_mark(craft_ui::buttons::PopupMark::Menu)
            .id_salt("graph-bookmarks")
            .show(ui);
        egui::Popup::menu(&out.response).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            ui.set_min_width(190.0);
            ui.horizontal(|ui| {
                let name_id = ui.label(tl!("Name")).id;
                ui.add(egui::TextEdit::singleline(&mut app.graph.bookmark_name).hint_text(tl!("Bookmark name")).desired_width(110.0)).labelled_by(name_id);
                if ui.button(tl!("Add Bookmark")).on_hover_text(tl!("Remember this place in the graph")).clicked() {
                    let typed = app.graph.bookmark_name.trim().to_string();
                    let name = if typed.is_empty() { next_bookmark_name(app) } else { typed };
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
                ui.label(egui::RichText::new(tl!("No bookmarks yet")).color(pal.weak));
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let g = &app.session.document().graph;
            let text = tlf!("{nodes} nodes · {wires} wires", nodes = g.node_count(), wires = g.edges().len());
            ui.label(egui::RichText::new(text).small().color(pal.weak));
        });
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

    #[test]
    fn zooming_keeps_the_middle_of_the_view_and_stays_in_range() {
        let mut v = GraphView { size: vec2(640.0, 480.0), ..GraphView::default() };
        v.centre_on([200.0, 100.0]);
        for factor in [1.25, 1.25, 100.0, 0.001, f32::NAN, -3.0, 0.0] {
            v.zoom_by(factor);
            assert!(ZOOM.contains(&v.zoom), "{factor}: {}", v.zoom);
            let c = v.centre();
            assert!((c[0] - 200.0).abs() < 0.1 && (c[1] - 100.0).abs() < 0.1, "{factor}: {c:?}");
        }
    }

    #[test]
    fn a_moved_node_lands_on_the_grid_only_while_snapping() {
        let mut v = GraphView::default();
        let on = v.snapped([101.0, -7.0]);
        assert!(on[0] % SNAP == 0.0 && on[1] % SNAP == 0.0, "{on:?}");
        assert!((on[0] - 101.0).abs() <= SNAP * 0.5 && (on[1] + 7.0).abs() <= SNAP * 0.5, "the nearest grid point: {on:?}");
        v.snap = false;
        assert_eq!(v.snapped([101.0, -7.0]), [101.0, -7.0]);
    }

    #[test]
    fn a_wire_fits_the_same_kind_or_any() {
        assert!(fits(DataKind::Audio, DataKind::Audio));
        assert!(fits(DataKind::Any, DataKind::Audio) && fits(DataKind::Audio, DataKind::Any));
        assert!(!fits(DataKind::Audio, DataKind::Track));
    }
}
