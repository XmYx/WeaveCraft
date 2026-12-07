//! The node editor: nodes with their ports, wires coloured by the clock that drives them, and
//! the gestures that edit the graph. Every edit is an engine command (one undo step); dragging
//! nodes becomes one Move step when they are dropped, resizing one Resize Node step.
//!
//! Mouse: drag the background to draw a selection box (Shift adds to the selection, Ctrl
//! toggles), Alt-drag or middle-drag to pan, scroll to zoom. Click a node to select it (Shift
//! adds, Ctrl toggles); drag a selected node to move every selected node. Drag a node's edge or
//! corner to resize it. Drag from an output to an input to wire them (or click the output, then
//! the input), right-click an input to unwire it, right-click an output to watch its value.
//! A group is a titled, coloured frame: drag its title to move it with the nodes inside, drag
//! its edges (once it is selected) to resize it, right-click its title to rename, recolour or
//! ungroup it. A double click on the background, Shift+A or the context menu opens the node
//! search and puts the new node where the pointer is. A right click (or the Menu key on a
//! focused node) opens the context menu of a node or of the editor. A double click on a
//! subgraph opens it: the editor then shows its inside (see [`crate::subgraph_ui`]).
//!
//! The strip above the editor adds a node, fits and zooms the view, chooses which wires show,
//! shows the minimap, puts the live output behind the graph (the output backdrop), snaps moved
//! nodes to the grid and keeps bookmarks. A node the engine has trouble with wears a mark you can
//! hover to read what is wrong. Every node, port, resize handle and group title is a labelled
//! control for assistive technology.

use std::collections::{BTreeMap, BTreeSet};

use craft_ui::contract::{Props as _, Show as _};
use egui::{Color32, PointerButton, Pos2, Rect, Sense, Stroke, Ui, Vec2, pos2, vec2};
use weavecraft_core::{Clock, DataKind};
use weavecraft_engine::Command;
use weavecraft_graph::{Bookmark, Edge, Group, GroupId, Node, NodeId, NodeMove, Socket};
use weavecraft_nodes::Value;

use crate::actions::Action;
use crate::app::WeaveApp;
use crate::context_menu::Request;
use crate::graph_edit::GROUP_TITLE;

pub(crate) const NODE_W: f32 = 172.0;
const HEAD: f32 = 24.0;
const ROW: f32 = 18.0;
const PORT: f32 = 12.0;
/// The narrowest a node with inputs and outputs may be, and one with ports on one side only.
const MIN_W_BOTH: f32 = 112.0;
const MIN_W_ONE: f32 = 80.0;
/// The widest Fit to Content makes a node.
const MAX_FIT_W: f32 = 640.0;
/// The smallest group, in editor units.
const MIN_GROUP: [f32; 2] = [120.0, 80.0];
/// The width of a resize handle along a node's or a group's edge, in window points.
const HANDLE: f32 = 8.0;
/// The resize handles: which edges each moves (-1 the left or top, 1 the right or bottom).
const HANDLES: [(i8, i8); 8] = [(-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (1, -1), (-1, 1), (1, 1)];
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
    /// Only the wires of the selected nodes.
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

/// How a selection box changes the selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pick {
    Replace,
    Add,
    Toggle,
}

/// A selection box being drawn, in editor units.
#[derive(Clone, Copy, Debug)]
struct Marquee {
    from: [f32; 2],
    to: [f32; 2],
    pick: Pick,
}

impl Marquee {
    fn rect(&self) -> Rect {
        Rect::from_two_pos(pos2(self.from[0], self.from[1]), pos2(self.to[0], self.to[1]))
    }
}

/// What a resize handle resizes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Node(NodeId),
    Group(GroupId),
}

/// A resize in progress: which edges move and how far the pointer has gone (window points).
#[derive(Clone, Copy, Debug)]
struct Resize {
    target: Target,
    sx: i8,
    sy: i8,
    by: Vec2,
}

/// Nodes being dragged: all of them move by `by` (window points); `grabbed` is the one under
/// the pointer, which lands on the grid.
#[derive(Clone, Debug)]
struct Drag {
    nodes: Vec<NodeId>,
    grabbed: NodeId,
    by: Vec2,
}

/// A group being dragged by its title, with the nodes that were inside it.
#[derive(Clone, Debug)]
struct GroupDrag {
    id: GroupId,
    nodes: Vec<NodeId>,
    by: Vec2,
}

/// What the editor remembers between frames.
#[derive(Debug)]
pub struct GraphView {
    pub pan: Vec2,
    pub zoom: f32,
    /// The nodes being dragged and how far they have moved.
    drag: Option<Drag>,
    /// An output picked as the start of a new wire.
    pub pending: Option<Socket>,
    /// The half-made wire is being dragged: letting go off an input drops it.
    wire_drag: bool,
    pub wires: Wires,
    pub minimap: bool,
    /// A live viewer under every node shows its first output.
    pub viewers: bool,
    /// What the node viewers remember.
    pub viewer: crate::node_viewer::State,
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
    /// Bring the selected nodes to the middle of the view on the next frame.
    pub frame_selected: bool,
    /// Centre the view on this editor point on the next frame (a bookmark).
    pub goto: Option<[f32; 2]>,
    /// The editor point a context menu or the node search was opened at: a node added from
    /// there lands on it.
    pub menu_at: Option<[f32; 2]>,
    /// Every selected node (see [`crate::graph_edit`]: `WeaveApp::selection` is the one to read).
    pub selection: BTreeSet<NodeId>,
    /// The selected group: its title was clicked; Ungroup and its resize handles act on it.
    pub group: Option<GroupId>,
    /// What Copy kept.
    pub clipboard: Option<crate::graph_edit::Clip>,
    /// The editor point under the pointer last frame, where Paste puts the nodes.
    pub pointer_at: Option<[f32; 2]>,
    /// The name field of a group's menu.
    pub group_name: String,
    marquee: Option<Marquee>,
    resize: Option<Resize>,
    group_drag: Option<GroupDrag>,
    /// The subgraph whose inside is shown; the main graph for `None`.
    pub scope: Option<NodeId>,
    /// Where the view was on each graph last seen, so going back out lands where it was.
    views: BTreeMap<Option<NodeId>, (Vec2, f32)>,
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
            viewers: false,
            viewer: crate::node_viewer::State::default(),
            backdrop: false,
            snap: true,
            bookmark_name: String::new(),
            size: vec2(800.0, 500.0),
            fit: false,
            frame_selected: false,
            goto: None,
            menu_at: None,
            selection: BTreeSet::new(),
            group: None,
            clipboard: None,
            pointer_at: None,
            group_name: String::new(),
            marquee: None,
            resize: None,
            group_drag: None,
            scope: None,
            views: BTreeMap::new(),
        }
    }
}

impl GraphView {
    /// Shows graph `scope` (the main graph for `None`) with the view it was last seen with, or
    /// fitted the first time; gestures in progress are dropped.
    pub fn set_scope(&mut self, scope: Option<NodeId>) {
        if scope == self.scope {
            return;
        }
        self.views.insert(self.scope, (self.pan, self.zoom));
        self.scope = scope;
        match self.views.get(&scope) {
            Some(&(pan, zoom)) => {
                self.pan = pan;
                self.zoom = zoom;
            }
            None => self.fit = true,
        }
        self.drag = None;
        self.pending = None;
        self.wire_drag = false;
        self.marquee = None;
        self.resize = None;
        self.group_drag = None;
        self.group = None;
    }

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
        self.drag.as_ref().map(|d| d.grabbed)
    }

    /// Drops an unfinished node drag or wire, as Escape does: nothing is moved or connected.
    pub fn cancel_drag(&mut self) {
        self.drag = None;
        self.pending = None;
        self.wire_drag = false;
        self.marquee = None;
        self.resize = None;
        self.group_drag = None;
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
    /// Where it is drawn this frame, in window points (moved by a drag, sized by a resize).
    rect: Rect,
    /// Its place, size and smallest size in the document, in editor units.
    pos: [f32; 2],
    dims: Vec2,
    min: Vec2,
    ins: Vec<(String, DataKind)>,
    outs: Vec<(String, DataKind)>,
    /// A subgraph node: drawn as a stack and opened by a double click.
    sub: bool,
}

impl Drawn {
    fn centre(&self) -> [f32; 2] {
        [self.pos[0] + self.dims.x * 0.5, self.pos[1] + self.dims.y * 0.5]
    }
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

/// The point `t` (0..1) along a wire drawn by [`wire`].
fn along(a: Pos2, b: Pos2, t: f32) -> Pos2 {
    let bend = ((b.x - a.x).abs() * 0.5).clamp(30.0, 160.0);
    let (p1, p2) = (a + vec2(bend, 0.0), b - vec2(bend, 0.0));
    let u = 1.0 - t;
    let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
    pos2(w[0] * a.x + w[1] * p1.x + w[2] * p2.x + w[3] * b.x, w[0] * a.y + w[1] * p1.y + w[2] * p2.y + w[3] * b.y)
}

/// What flows along a wire while the engine runs: dots that travel from the output to the input
/// (faster for a louder sound or a busier stream), the value a control wire carries written at its
/// middle, and a flash for each event or note that passed in the last tick.
fn flow(painter: &egui::Painter, app: &WeaveApp, a: Pos2, b: Pos2, from: Socket, pal: &crate::theme::Palette, z: f32) {
    let Some(v) = app.runner.output(from.node, usize::from(from.port)) else { return };
    let time = app.runner.time() as f32;
    let (speed, events) = match v {
        Value::None => return,
        Value::Audio(s) => (0.3 + s.iter().fold(0.0f32, |m, x| m.max(x.abs())).min(1.0) * 1.5, 0),
        Value::Events(e) => (0.6, e.len()),
        Value::Midi(n) => (0.6, n.len()),
        _ => (0.6, 0),
    };
    let r = (2.5 * z).clamp(1.5, 4.0);
    for k in 0..3 {
        let t = (time * speed + k as f32 / 3.0).fract();
        painter.circle_filled(along(a, b, t), r, pal.text);
    }
    if events > 0 {
        painter.circle_stroke(along(a, b, 0.5), r * 3.0, Stroke::new(2.0, pal.accent));
    }
    if let Value::Control(c) = v {
        let at = along(a, b, 0.5);
        let font = egui::FontId::proportional((11.0 * z).clamp(8.0, 14.0));
        let text = painter.layout_no_wrap(format!("{c:.3}"), font, pal.text);
        let rect = Rect::from_center_size(at - vec2(0.0, 10.0 * z), text.size() + vec2(6.0, 2.0));
        painter.rect_filled(rect, 3.0, pal.raised);
        painter.galley(rect.min + vec2(3.0, 1.0), text, pal.text);
    }
}

/// Whether an output of kind `from` may feed an input of kind `to`.
fn fits(from: DataKind, to: DataKind) -> bool {
    from == to || from == DataKind::Any || to == DataKind::Any
}

/// The size a node with these ports is drawn at when nobody sized it.
fn auto_size(inputs: usize, outputs: usize) -> Vec2 {
    vec2(NODE_W, HEAD + ROW * inputs.max(outputs).max(1) as f32 + 6.0)
}

/// The smallest a node may be: tall enough for its ports, wide enough for their dots and a
/// little of their names.
pub fn min_dims(n: &Node) -> Vec2 {
    let w = if !n.inputs.is_empty() && !n.outputs.is_empty() { MIN_W_BOTH } else { MIN_W_ONE };
    vec2(w, auto_size(n.inputs.len(), n.outputs.len()).y)
}

/// The size a node is drawn at, in editor units: the size it was given, never below its
/// minimum, or the automatic size.
pub fn node_dims(n: &Node) -> Vec2 {
    let s = n.size.map_or_else(|| auto_size(n.inputs.len(), n.outputs.len()), |s| vec2(s[0], s[1]));
    s.max(min_dims(n))
}

/// The size that fits a node's name and its port names (an estimate from the text's length,
/// so it needs no fonts and is the same for every user).
pub fn content_dims(n: &Node) -> Vec2 {
    let chars = |s: &str| s.chars().count() as f32;
    let widest = |ports: &[weavecraft_graph::Port]| ports.iter().map(|p| chars(&p.name)).fold(0.0, f32::max);
    let name = chars(&n.name) * 7.5 + 44.0;
    let ports = (widest(&n.inputs) + widest(&n.outputs)) * 6.5 + 48.0;
    let m = min_dims(n);
    vec2(name.max(ports).max(m.x).min(MAX_FIT_W).ceil(), m.y)
}

/// A box (editor units) after dragging its edges: `sx` and `sy` say which edges move (-1 the
/// left or top, 1 the right or bottom, 0 neither) and `by` how far. Moving edges land on the
/// grid when `snap` is on; the box never gets smaller than `min`, and the edges that do not
/// move stay put.
pub fn resized(pos: [f32; 2], size: [f32; 2], sx: i8, sy: i8, by: [f32; 2], min: [f32; 2], snap: bool) -> ([f32; 2], [f32; 2]) {
    let grid = |v: f32| if snap { (v / SNAP).round() * SNAP } else { v };
    let mut lo = pos;
    let mut hi = [pos[0] + size[0], pos[1] + size[1]];
    for (k, s) in [sx, sy].into_iter().enumerate() {
        let d = if by[k].is_finite() { by[k] } else { 0.0 };
        if s < 0 {
            lo[k] = grid(lo[k] + d).min(hi[k] - min[k]);
        } else if s > 0 {
            hi[k] = grid(hi[k] + d).max(lo[k] + min[k]);
        }
    }
    (lo, [hi[0] - lo[0], hi[1] - lo[1]])
}

/// The strip along an edge or the square on a corner of `r` that resizes it.
fn handle_rect(r: Rect, sx: i8, sy: i8) -> Rect {
    let t = HANDLE * 0.5;
    let span = |s: i8, lo: f32, hi: f32| match s {
        -1 => (lo - t)..=(lo + t),
        1 => (hi - t)..=(hi + t),
        _ => (lo + t)..=(hi - t),
    };
    Rect::from_x_y_ranges(span(sx, r.left(), r.right()), span(sy, r.top(), r.bottom()))
}

fn handle_name(sx: i8, sy: i8) -> &'static str {
    match (sx, sy) {
        (-1, 0) => "left edge",
        (1, 0) => "right edge",
        (0, -1) => "top edge",
        (0, 1) => "bottom edge",
        (-1, -1) => "top left corner",
        (1, -1) => "top right corner",
        (-1, 1) => "bottom left corner",
        _ => "bottom right corner",
    }
}

fn handle_cursor(sx: i8, sy: i8) -> egui::CursorIcon {
    match (sx, sy) {
        (_, 0) => egui::CursorIcon::ResizeHorizontal,
        (0, _) => egui::CursorIcon::ResizeVertical,
        (a, b) if a == b => egui::CursorIcon::ResizeNwSe,
        _ => egui::CursorIcon::ResizeNeSw,
    }
}

/// A group's colour: one of the theme's swatches, so it reads in every theme.
pub fn swatch(pal: &crate::theme::Palette, colour: u8) -> Color32 {
    match colour {
        0..=5 => pal.clocks.get(usize::from(colour)).copied().unwrap_or(pal.accent),
        6 => pal.accent,
        _ => pal.warn,
    }
}

/// The box around every node, in editor units.
fn bounds(app: &WeaveApp) -> Option<([f32; 2], [f32; 2])> {
    box_of(app.shown_graph().nodes())
}

fn box_of<'a>(nodes: impl Iterator<Item = &'a Node>) -> Option<([f32; 2], [f32; 2])> {
    let mut it = nodes.map(|n| {
        let s = node_dims(n);
        (n.pos, [n.pos[0] + s.x, n.pos[1] + s.y])
    });
    let first = it.next()?;
    Some(it.fold(first, |(lo, hi), (a, b)| ([lo[0].min(a[0]), lo[1].min(a[1])], [hi[0].max(b[0]), hi[1].max(b[1])])))
}

/// Something done in a group's menu.
enum GroupEdit {
    Rename(String),
    Colour(u8),
    SelectNodes,
}

pub fn show(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let ctx = ui.ctx().clone();
    let mut cmds: Vec<Command> = Vec::new();
    header(app, ui, &mut cmds);
    crate::subgraph_ui::breadcrumbs(app, ui);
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
        let sel = app.selection();
        let g = &app.session.document().graph;
        if let Some((lo, hi)) = box_of(sel.iter().filter_map(|id| g.node(*id))) {
            app.graph.centre_on([(lo[0] + hi[0]) * 0.5, (lo[1] + hi[1]) * 0.5]);
        }
    }
    if let Some(at) = app.graph.goto.take() {
        app.graph.centre_on(at);
    }
    if app.graph.viewers {
        let g = &app.session.document().graph;
        app.graph.viewer.prune(|n| g.node(n).is_some());
    }
    let id = ui.scope_id().with("weave-graph");
    let bg = ui.interact(rect, id, Sense::click_and_drag());
    bg.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, tl!("Node graph")));
    let over = ui.rect_contains_pointer(rect);
    let mods = ui.input(|i| i.modifiers);
    app.graph.pointer_at = ctx.pointer_hover_pos().filter(|p| rect.contains(*p)).map(|p| app.graph.editor_point(rect.min, p));
    // the background: a selection box, or with Alt a pan
    if bg.drag_started_by(PointerButton::Primary)
        && !mods.alt
        && let Some(p) = ui.input(|i| i.pointer.press_origin())
    {
        let at = app.graph.editor_point(rect.min, p);
        let pick = if mods.command {
            Pick::Toggle
        } else if mods.shift {
            Pick::Add
        } else {
            Pick::Replace
        };
        app.graph.marquee = Some(Marquee { from: at, to: at, pick });
    }
    if bg.dragged_by(PointerButton::Primary) {
        let at = bg.interact_pointer_pos().map(|p| app.graph.editor_point(rect.min, p));
        match app.graph.marquee.as_mut() {
            Some(m) => {
                if let Some(at) = at {
                    m.to = at;
                }
            }
            None => app.graph.pan += bg.drag_delta(),
        }
    }
    let marquee_done = if bg.drag_stopped() { app.graph.marquee.take() } else { None };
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
        if !mods.shift && !mods.command {
            app.clear_selection();
            app.graph.group = None;
        }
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
    let to_screen = |p: [f32; 2]| pos2(p[0], p[1]) * z + origin;
    let dragging = app.graph.drag.clone();
    let group_dragging = app.graph.group_drag.clone();
    let resizing = app.graph.resize;
    let snap = app.graph.snap;
    let moved_by = |n: NodeId| -> Vec2 {
        let a = dragging.as_ref().filter(|d| d.nodes.contains(&n)).map_or(Vec2::ZERO, |d| d.by);
        let b = group_dragging.as_ref().filter(|d| d.nodes.contains(&n)).map_or(Vec2::ZERO, |d| d.by);
        a + b
    };
    let doc = app.session.document();
    let shown = doc.graph.scope(app.graph.scope).unwrap_or(&doc.graph);
    let drawn: Vec<Drawn> = shown
        .nodes()
        .map(|n| {
            let dims = node_dims(n);
            let min = min_dims(n);
            let rect = match resizing {
                Some(r) if r.target == Target::Node(n.id) => {
                    let (p, s) = resized(n.pos, [dims.x, dims.y], r.sx, r.sy, [r.by.x / z, r.by.y / z], [min.x, min.y], snap);
                    Rect::from_min_size(to_screen(p), vec2(s[0], s[1]) * z)
                }
                _ => Rect::from_min_size(to_screen(n.pos) + moved_by(n.id), dims * z),
            };
            Drawn {
                id: n.id,
                name: n.name.clone(),
                clock: n.clock,
                rect,
                pos: n.pos,
                dims,
                min,
                ins: n.inputs.iter().map(|p| (p.name.clone(), p.kind)).collect(),
                outs: n.outputs.iter().map(|p| (p.name.clone(), p.kind)).collect(),
                sub: n.subgraph.is_some(),
            }
        })
        .collect();
    // groups belong to the main graph
    let groups: Vec<Group> = if app.graph.scope.is_none() { doc.extras.groups.clone() } else { Vec::new() };
    let edges: Vec<Edge> = shown.edges().to_vec();
    let find = |id: NodeId| drawn.iter().find(|d| d.id == id);
    let mut small = egui::TextStyle::Small.resolve(ui.style());
    let mut body = egui::TextStyle::Body.resolve(ui.style());
    small.size *= z;
    body.size *= z;
    let text_on = z >= TEXT_ZOOM;

    // groups, under the wires and nodes
    let mut group_edit: Option<(Group, GroupEdit)> = None;
    let mut group_name = std::mem::take(&mut app.graph.group_name);
    for gr in &groups {
        let (gpos, gsize) = match resizing {
            Some(r) if r.target == Target::Group(gr.id) => resized(gr.pos, gr.size, r.sx, r.sy, [r.by.x / z, r.by.y / z], MIN_GROUP, snap),
            _ => (gr.pos, gr.size),
        };
        let by = group_dragging.as_ref().filter(|d| d.id == gr.id).map_or(Vec2::ZERO, |d| d.by);
        let r = Rect::from_min_size(to_screen(gpos) + by, vec2(gsize[0], gsize[1]) * z);
        if !rect.intersects(r) {
            continue;
        }
        let colour = swatch(&pal, gr.colour);
        let chosen = app.graph.group == Some(gr.id);
        let radius = 6.0 * z;
        painter.rect_filled(r, radius, colour.gamma_multiply(0.10));
        let title = Rect::from_min_size(r.min, vec2(r.width(), (GROUP_TITLE * z).min(r.height())));
        painter.rect_filled(title, egui::CornerRadius { nw: radius as u8, ne: radius as u8, sw: 0, se: 0 }, colour.gamma_multiply(0.32));
        painter.rect_stroke(r, radius, Stroke::new(if chosen { 2.0 } else { 1.0 }, if chosen { pal.accent } else { colour }), egui::StrokeKind::Inside);
        if text_on {
            painter.text(title.left_center() + vec2(10.0 * z, 0.0), egui::Align2::LEFT_CENTER, &gr.name, body.clone(), pal.text);
        }
        let t = ui.interact(title, id.with(("group", gr.id.0)), Sense::click_and_drag());
        let label = tlf!("{name} group", name = gr.name);
        t.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, chosen, label.clone()));
        if t.has_focus() {
            painter.rect_stroke(title.expand(2.0), radius + 1.0, Stroke::new(2.0, pal.focus), egui::StrokeKind::Outside);
        }
        if t.clicked() {
            app.graph.group = Some(gr.id);
        }
        if t.drag_started_by(PointerButton::Primary) {
            app.graph.group = Some(gr.id);
            let nodes = drawn.iter().filter(|d| gr.contains(d.centre())).map(|d| d.id).collect();
            app.graph.group_drag = Some(GroupDrag { id: gr.id, nodes, by: Vec2::ZERO });
        }
        if t.dragged_by(PointerButton::Primary)
            && let Some(d) = app.graph.group_drag.as_mut()
        {
            d.by += t.drag_delta();
        }
        if t.drag_stopped()
            && let Some(d) = app.graph.group_drag.take()
        {
            let to = app.graph.snapped([gr.pos[0] + d.by.x / z, gr.pos[1] + d.by.y / z]);
            let delta = [to[0] - gr.pos[0], to[1] - gr.pos[1]];
            if delta != [0.0, 0.0] {
                let nodes = d.nodes.iter().filter_map(|n| find(*n)).map(|n| NodeMove { id: n.id, pos: [n.pos[0] + delta[0], n.pos[1] + delta[1]] }).collect();
                cmds.push(Command::MoveGroup { id: gr.id, pos: to, nodes });
            }
        }
        let req = crate::context_menu::requested(ui, &t);
        if req != Request::None {
            app.graph.group = Some(gr.id);
            group_name = gr.name.clone();
        }
        {
            let app_ro: &WeaveApp = app;
            crate::context_menu::show(ui, &t, req, |ui| {
                if let Some(e) = group_menu(app_ro, ui, gr, &mut group_name, &mut picked) {
                    group_edit = Some((gr.clone(), e));
                }
            });
        }
        // the chosen group's edges and corners resize it
        if chosen {
            for (sx, sy) in HANDLES {
                if let Some(c) = handle(app, ui, id, r, Target::Group(gr.id), (sx, sy), &gr.name) {
                    let (pos, size) = resized(gr.pos, gr.size, sx, sy, [c.x / z, c.y / z], MIN_GROUP, snap);
                    cmds.push(Command::SetGroup { group: Group { pos, size, ..gr.clone() } });
                }
            }
        }
    }
    app.graph.group_name = group_name;

    // wires under the nodes; the selected nodes' are drawn heavier
    for e in &edges {
        let mine = app.is_selected(e.from.node) || app.is_selected(e.to.node);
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
        let (pa, pb) = (out_port(a.rect, usize::from(e.from.port), z), in_port(b.rect, usize::from(e.to.port), z));
        wire(&painter, pa, pb, pal.clock(a.clock), width);
        if app.ui.debug.flow {
            flow(&painter, app, pa, pb, e.from, &pal, z);
        }
    }
    let pending_kind = app.graph.pending.and_then(|s| find(s.node).and_then(|d| d.outs.get(usize::from(s.port)).map(|o| o.1)));
    if let (Some(from), Some(pointer)) = (app.graph.pending, ctx.pointer_latest_pos())
        && let Some(a) = find(from.node)
    {
        wire(&painter, out_port(a.rect, usize::from(from.port), z), pointer, pal.accent, 2.0);
    }

    let mut clicks: Vec<(NodeId, egui::Modifiers)> = Vec::new();
    let mut open_sub: Option<NodeId> = None;
    let mut probe_toggles: Vec<(NodeId, usize)> = Vec::new();
    let mut watch_all: Option<(NodeId, usize, bool)> = None;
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
    let marquee_screen = app.graph.marquee.map(|m| Rect::from_min_max(to_screen(m.from), to_screen(m.to)));
    let marquee_screen = marquee_screen.map(|r| Rect::from_two_pos(r.min, r.max));
    let port_hit = vec2(PORT, PORT) * z.max(0.7);
    // a dragged wire is dropped on the input under the pointer when the button is let go
    let released = ui.input(|i| i.pointer.primary_released());
    let drop_at = if app.graph.wire_drag && released { ctx.pointer_latest_pos() } else { None };
    let hover = ctx.pointer_hover_pos();
    let mut outs_at = Vec::new();
    for d in &drawn {
        if !rect.intersects(d.rect) {
            continue;
        }
        let resp = ui.interact(d.rect, id.with(("node", d.id.0)), Sense::click_and_drag());
        let label = if d.sub { tlf!("{name} subgraph", name = d.name) } else { tlf!("{name} node", name = d.name) };
        let selected = app.is_selected(d.id);
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, label.clone()));
        if resp.drag_started_by(PointerButton::Primary) {
            if !selected {
                if mods.shift || mods.command {
                    app.add_selected(d.id);
                } else {
                    app.select_only(d.id);
                }
            }
            app.graph.group = None;
            app.graph.drag = Some(Drag { nodes: app.selection(), grabbed: d.id, by: Vec2::ZERO });
        }
        if resp.dragged_by(PointerButton::Primary)
            && let Some(drag) = app.graph.drag.as_mut()
        {
            drag.by += resp.drag_delta();
        }
        if resp.drag_stopped()
            && let Some(drag) = app.graph.drag.take()
            && let Some(c) = moved(app, &drawn, &drag, z)
        {
            cmds.push(c);
        }
        if resp.clicked() {
            clicks.push((d.id, mods));
        }
        if d.sub && resp.double_clicked() {
            open_sub = Some(d.id);
        }
        // the node's context menu acts on the selection, so asking for it selects the node
        let req = crate::context_menu::requested(ui, &resp);
        if req != Request::None && !app.is_selected(d.id) {
            app.select_only(d.id);
        }
        {
            let app_ro: &WeaveApp = app;
            crate::context_menu::show(ui, &resp, req, |ui| node_menu(app_ro, ui, d, &mut picked, &mut watch_all));
        }
        let clock = pal.clock(d.clock);
        let problem = app.runner.problems().get(&d.id).cloned();
        let radius = 6.0 * z;
        if d.sub {
            // a subgraph is drawn as a stack: the node with another behind it
            let behind = d.rect.translate(vec2(5.0, 5.0) * z.max(0.5));
            painter.rect_filled(behind, radius, pal.raised);
            painter.rect_stroke(behind, radius, Stroke::new(1.0, clock), egui::StrokeKind::Inside);
        }
        painter.rect_filled(d.rect, radius, pal.raised);
        let head = Rect::from_min_size(d.rect.min, vec2(d.rect.width(), HEAD * z));
        painter.rect_filled(head, egui::CornerRadius { nw: radius as u8, ne: radius as u8, sw: 0, se: 0 }, clock.gamma_multiply(0.28));
        painter.rect_filled(Rect::from_min_size(d.rect.min + vec2(0.0, (HEAD - 2.0) * z), vec2(d.rect.width(), 2.0 * z)), 0.0, clock);
        let boxed = marquee_screen.is_some_and(|m| m.intersects(d.rect));
        let edge = match (&problem, selected || boxed) {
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
            let name_clip = painter.with_clip_rect(head.intersect(rect));
            name_clip.text(head.left_center() + vec2(x, 0.0), egui::Align2::LEFT_CENTER, &d.name, body.clone(), pal.text);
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
        if app.graph.viewers {
            let spot = crate::node_viewer::Spot { node: d.id, name: &d.name, at: d.rect, zoom: z };
            crate::node_viewer::draw(app, ui, &painter, &pal, &spot);
        }
        // the edges and corners resize the node under the pointer (or the one being resized);
        // the ports, added after, win where they overlap
        let resizing_me = app.graph.resize.is_some_and(|r| r.target == Target::Node(d.id));
        let near = hover.is_some_and(|p| d.rect.expand(HANDLE).contains(p));
        if resizing_me || (near && app.graph.drag.is_none() && app.graph.marquee.is_none()) {
            for (sx, sy) in HANDLES {
                if let Some(c) = handle(app, ui, id, d.rect, Target::Node(d.id), (sx, sy), &d.name) {
                    let (pos, size) = resized(d.pos, [d.dims.x, d.dims.y], sx, sy, [c.x / z, c.y / z], [d.min.x, d.min.y], snap);
                    if pos != d.pos || size != [d.dims.x, d.dims.y] {
                        cmds.push(Command::ResizeNode { id: d.id, pos, size: Some(size) });
                    }
                }
            }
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
    // a drag whose node left the view still ends when the button is let go
    if released
        && let Some(drag) = app.graph.drag.take()
        && let Some(c) = moved(app, &drawn, &drag, z)
    {
        cmds.push(c);
    }
    if released {
        app.graph.resize = None;
        app.graph.group_drag = None;
    }
    // the selection box
    if let Some(m) = marquee_screen {
        painter.rect_filled(m, 0.0, pal.accent.gamma_multiply(0.12));
        painter.rect_stroke(m, 0.0, Stroke::new(1.0, pal.accent), egui::StrokeKind::Inside);
    }
    if let Some(m) = marquee_done {
        let r = m.rect();
        let hits: BTreeSet<NodeId> = drawn.iter().filter(|d| r.intersects(Rect::from_min_size(pos2(d.pos[0], d.pos[1]), d.dims))).map(|d| d.id).collect();
        let now: BTreeSet<NodeId> = app.selection().into_iter().collect();
        let next: BTreeSet<NodeId> = match m.pick {
            Pick::Replace => hits,
            Pick::Add => now.union(&hits).copied().collect(),
            Pick::Toggle => now.symmetric_difference(&hits).copied().collect(),
        };
        app.graph.group = None;
        if next.is_empty() {
            app.clear_selection();
        } else {
            let count = next.len();
            app.set_selection(next);
            app.status = tlf!("Selected {count} nodes", count = count);
        }
    }

    if drawn.is_empty() {
        let hint =
            tl!("Empty graph: double-click here, press Shift+A, or press Tab with the pointer here to add a node, or start from a template in the File menu.");
        painter.text(rect.center(), egui::Align2::CENTER_CENTER, hint, egui::TextStyle::Body.resolve(ui.style()), pal.weak);
    }
    for (id, m) in clicks {
        app.graph.group = None;
        if m.command {
            app.toggle_selected(id);
        } else if m.shift {
            app.add_selected(id);
        } else {
            app.select_only(id);
        }
    }
    if let Some(sg) = open_sub {
        app.select_only(sg);
        app.act(&ctx, Action::EnterSubgraph);
    }
    if let Some((gr, e)) = group_edit {
        match e {
            GroupEdit::Rename(name) => {
                if !name.trim().is_empty() && name != gr.name {
                    cmds.push(Command::SetGroup { group: Group { name, ..gr } });
                }
            }
            GroupEdit::Colour(colour) => cmds.push(Command::SetGroup { group: Group { colour, ..gr } }),
            GroupEdit::SelectNodes => {
                let inside: Vec<NodeId> = drawn.iter().filter(|d| gr.contains(d.centre())).map(|d| d.id).collect();
                app.set_selection(inside);
            }
        }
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
    escape(app, &ctx, over);
    // keys, while no text field has the keyboard
    if !ctx.egui_wants_keyboard_input() {
        // Where the editor is the workspace's main view every key listens; where it shares the
        // window with another main view, only while the pointer is over it.
        let all = crate::dock::main_view(app.workspace) == crate::dock::Pane::Graph || over;
        if all && over && ui.input(|i| i.modifiers.shift && i.key_pressed(egui::Key::A)) {
            let at = ctx.pointer_hover_pos().map(|p| app.graph.editor_point(rect.min, p));
            app.graph.menu_at = at;
        }
        if all {
            clipboard_events(app, &ctx);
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

/// Escape drops a half-made wire, or else clears the selection, or else leaves the open subgraph. The suite's runtime routes
/// Escape as a Cancel intent; the editor takes the one no dialog, menu or field took first.
fn escape(app: &mut WeaveApp, ctx: &egui::Context, over: bool) {
    let listening = crate::dock::main_view(app.workspace) == crate::dock::Pane::Graph || over;
    // with nothing to drop or clear, Escape goes back out of an open subgraph
    let a = if Action::SelectNone.enabled(app) { Action::SelectNone } else { Action::LeaveSubgraph };
    if !listening || app.ui.palette.mode().is_some() || app.ui.node_search.is_open() || !a.enabled(app) {
        return;
    }
    let cancel = craft_ui::runtime::keys::with_canvas_window_intents(ctx, false, |i| i.take(craft_behavior::Intent::Cancel));
    if cancel {
        app.act(ctx, a);
    }
}

/// The window's own cut, copy and paste (the platform turns Ctrl+C and friends into these
/// rather than key presses): they act on the selected nodes. A paste of nodes copied as text,
/// from this window or another, takes them first.
fn clipboard_events(app: &mut WeaveApp, ctx: &egui::Context) {
    let events: Vec<egui::Event> =
        ctx.input(|i| i.events.iter().filter(|e| matches!(e, egui::Event::Copy | egui::Event::Cut | egui::Event::Paste(_))).cloned().collect());
    for e in events {
        let a = match e {
            egui::Event::Copy => Action::Copy,
            egui::Event::Cut => Action::Cut,
            egui::Event::Paste(text) => {
                app.take_clip_text(&text);
                Action::Paste
            }
            _ => continue,
        };
        if a.enabled(app) {
            app.act(ctx, a);
        }
    }
}

/// The command a finished drag of nodes makes: the grabbed node lands on the grid and the
/// others keep their places relative to it.
fn moved(app: &WeaveApp, drawn: &[Drawn], drag: &Drag, z: f32) -> Option<Command> {
    let grab = drawn.iter().find(|d| d.id == drag.grabbed)?;
    let z = z.max(0.01);
    let to = app.graph.snapped([grab.pos[0] + drag.by.x / z, grab.pos[1] + drag.by.y / z]);
    let delta = [to[0] - grab.pos[0], to[1] - grab.pos[1]];
    if delta == [0.0, 0.0] {
        return None;
    }
    let nodes: Vec<NodeMove> = drag
        .nodes
        .iter()
        .filter_map(|id| drawn.iter().find(|d| d.id == *id))
        .map(|d| NodeMove { id: d.id, pos: [d.pos[0] + delta[0], d.pos[1] + delta[1]] })
        .collect();
    Some(match nodes.as_slice() {
        [one] => Command::MoveNode { id: one.id, pos: one.pos },
        _ => Command::MoveNodes { nodes },
    })
}

/// One resize handle of a node or group drawn at `r`. Returns how far it was dragged (window
/// points) on the frame the drag ends.
fn handle(app: &mut WeaveApp, ui: &Ui, id: egui::Id, r: Rect, target: Target, (sx, sy): (i8, i8), name: &str) -> Option<Vec2> {
    let salt = match target {
        Target::Node(n) => ("node-size", n.0, sx, sy),
        Target::Group(g) => ("group-size", u64::from(g.0), sx, sy),
    };
    let h = ui.interact(handle_rect(r, sx, sy), id.with(salt), Sense::drag());
    let label = tlf!("Resize {name}: {edge}", name = name, edge = tl!(handle_name(sx, sy)));
    h.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Splitter, true, label.clone()));
    if h.hovered() || h.dragged() {
        ui.ctx().set_cursor_icon(handle_cursor(sx, sy));
    }
    if h.drag_started_by(PointerButton::Primary) {
        if let Target::Node(n) = target
            && !app.is_selected(n)
        {
            app.select_only(n);
        }
        app.graph.resize = Some(Resize { target, sx, sy, by: Vec2::ZERO });
    }
    if h.dragged_by(PointerButton::Primary)
        && let Some(rs) = app.graph.resize.as_mut()
        && rs.target == target
        && (rs.sx, rs.sy) == (sx, sy)
    {
        rs.by += h.drag_delta();
    }
    if h.drag_stopped()
        && let Some(rs) = app.graph.resize
        && rs.target == target
        && (rs.sx, rs.sy) == (sx, sy)
    {
        app.graph.resize = None;
        return Some(rs.by);
    }
    None
}

/// The context menu of a group's title: its name, its colour, its nodes, ungroup.
fn group_menu(app: &WeaveApp, ui: &mut Ui, gr: &Group, name: &mut String, picked: &mut Vec<Action>) -> Option<GroupEdit> {
    let pal = app.theme.palette(app.light);
    let mut out = None;
    ui.set_min_width(200.0);
    ui.horizontal(|ui| {
        let name_id = ui.label(tl!("Name")).id;
        let field = ui.add(egui::TextEdit::singleline(name).hint_text(tl!("Group name")).desired_width(120.0)).labelled_by(name_id);
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if ui.button(tl!("Rename")).on_hover_text(tl!("Gives the group this name")).clicked() || enter {
            out = Some(GroupEdit::Rename(name.trim().to_string()));
            ui.close();
        }
    });
    ui.horizontal_wrapped(|ui| {
        ui.label(tl!("Colour"));
        for c in 0..weavecraft_graph::layout::GROUP_COLOURS {
            let fill = swatch(&pal, c);
            let label = tlf!("Colour {number}", number = c + 1);
            let b = ui.add(egui::Button::new("").fill(fill).min_size(vec2(18.0, 18.0)).selected(gr.colour == c));
            b.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, gr.colour == c, label.clone()));
            if b.on_hover_text(label).clicked() {
                out = Some(GroupEdit::Colour(c));
                ui.close();
            }
        }
    });
    ui.separator();
    if ui.button(tl!("Select Nodes in Group")).clicked() {
        out = Some(GroupEdit::SelectNodes);
        ui.close();
    }
    if crate::toolbar::entry(app, ui, Action::Ungroup) {
        picked.push(Action::Ungroup);
        ui.close();
    }
    out
}

/// The context menu of a node: what can be done with the selection (the node is selected when
/// its menu opens).
fn node_menu(app: &WeaveApp, ui: &mut Ui, d: &Drawn, picked: &mut Vec<Action>, watch_all: &mut Option<(NodeId, usize, bool)>) {
    for a in [Action::Cut, Action::Copy, Action::Duplicate, Action::Delete, Action::DisconnectNode] {
        if crate::toolbar::entry(app, ui, a) {
            picked.push(a);
            ui.close();
        }
    }
    ui.separator();
    crate::graph_edit::arrange_menu(app, ui, picked);
    if crate::toolbar::entry(app, ui, Action::GroupSelection) {
        picked.push(Action::GroupSelection);
        ui.close();
    }
    crate::subgraph_ui::menu_entries(app, ui, picked);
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
    for a in [Action::AddNode, Action::Paste, Action::SelectAll] {
        if crate::toolbar::entry(app, ui, a) {
            picked.push(a);
            ui.close();
        }
    }
    if app.graph.scope.is_some() && crate::toolbar::entry(app, ui, Action::LeaveSubgraph) {
        picked.push(Action::LeaveSubgraph);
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
    for a in [Action::ToggleMinimap, Action::ToggleBackdrop, Action::ToggleSnap, Action::ToggleViewers] {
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
        let c = if app.is_selected(d.id) { pal.accent } else { pal.clock(d.clock) };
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
        crate::toolbar::action_button(app, ui, "graph-viewers", Action::ToggleViewers);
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
