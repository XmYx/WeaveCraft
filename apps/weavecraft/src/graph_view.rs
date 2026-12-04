//! The node editor: nodes with their ports, wires coloured by the clock that drives them, and
//! the gestures that edit the graph. Every edit is an engine command (one undo step); dragging a
//! node becomes one Move Node step when it is dropped.
//!
//! Mouse: drag the background to pan, drag a node to move it, click an output then an input to
//! wire them, right-click an input to unwire it. Keys: Delete removes the selected node, Escape
//! drops a half-made wire. Every node and port is a labelled button for assistive technology.

use egui::{Color32, Pos2, Rect, Sense, Stroke, Ui, Vec2, pos2, vec2};
use weavecraft_core::Clock;
use weavecraft_engine::Command;
use weavecraft_graph::{Edge, NodeId, Socket};

use crate::app::WeaveApp;

const NODE_W: f32 = 172.0;
const HEAD: f32 = 24.0;
const ROW: f32 = 18.0;
const PORT: f32 = 12.0;

/// What the editor remembers between frames.
#[derive(Debug, Default)]
pub struct GraphView {
    pub pan: Vec2,
    /// The node being dragged and how far it has moved.
    drag: Option<(NodeId, Vec2)>,
    /// An output picked as the start of a new wire.
    pub pending: Option<Socket>,
}

impl GraphView {
    /// Where the `count`-th new node lands: on a grid from the top left of what is shown, so new
    /// nodes never cover each other's ports.
    pub fn next_pos(&self, count: usize) -> [f32; 2] {
        [-self.pan.x + 40.0 + (count % 4) as f32 * 210.0, -self.pan.y + 40.0 + (count / 4 % 5) as f32 * 160.0]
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

fn in_port(r: Rect, k: usize) -> Pos2 {
    pos2(r.left(), r.top() + HEAD + ROW * k as f32 + ROW * 0.5)
}

fn out_port(r: Rect, k: usize) -> Pos2 {
    pos2(r.right(), r.top() + HEAD + ROW * k as f32 + ROW * 0.5)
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

pub fn show(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let rect = ui.available_rect_before_wrap();
    let id = ui.scope_id().with("weave-graph");
    let bg = ui.interact(rect, id, Sense::click_and_drag());
    bg.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, tl!("Node graph")));
    if bg.dragged() {
        app.graph.pan += bg.drag_delta();
    }
    if bg.clicked() {
        app.selected = None;
        app.graph.pending = None;
    }
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, pal.canvas);
    // the dot grid moves with the view
    let dot = pal.weak.gamma_multiply(0.35);
    let step = 24.0;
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
                rect: Rect::from_min_size(pos2(n.pos[0], n.pos[1]) + origin + by, vec2(NODE_W, HEAD + ROW * rows + 6.0)),
                ins: n.inputs.iter().map(|p| p.name.clone()).collect(),
                outs: n.outputs.iter().map(|p| p.name.clone()).collect(),
            }
        })
        .collect();
    let edges: Vec<Edge> = doc.graph.edges().to_vec();
    let find = |id: NodeId| drawn.iter().find(|d| d.id == id);

    // wires under the nodes
    for e in &edges {
        let (Some(a), Some(b)) = (find(e.from.node), find(e.to.node)) else { continue };
        wire(&painter, out_port(a.rect, usize::from(e.from.port)), in_port(b.rect, usize::from(e.to.port)), pal.clock(a.clock));
    }
    if let (Some(from), Some(pointer)) = (app.graph.pending, ui.ctx().pointer_latest_pos())
        && let Some(a) = find(from.node)
    {
        wire(&painter, out_port(a.rect, usize::from(from.port)), pointer, pal.accent);
    }

    let mut cmds: Vec<Command> = Vec::new();
    let mut select = None;
    let small = egui::TextStyle::Small.resolve(ui.style());
    let body = egui::TextStyle::Body.resolve(ui.style());
    // the clock legend, under the nodes, when the panel has room for it
    if rect.height() > 260.0 {
        let mut x = rect.left() + 10.0;
        let ly = rect.bottom() - 14.0;
        for c in Clock::ALL {
            painter.circle_filled(pos2(x + 4.0, ly), 4.0, pal.clock(c));
            let g = painter.layout_no_wrap(tl!(c.label()).to_string(), small.clone(), pal.weak);
            let w = g.size().x;
            painter.galley(pos2(x + 12.0, ly - g.size().y * 0.5), g, pal.weak);
            x += w + 26.0;
        }
    }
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
            let p = d.rect.min - origin;
            cmds.push(Command::MoveNode { id: n, pos: [p.x, p.y] });
        }
        if resp.clicked() || resp.drag_started() {
            select = Some(d.id);
        }
        let clock = pal.clock(d.clock);
        painter.rect_filled(d.rect, 6.0, pal.raised);
        let head = Rect::from_min_size(d.rect.min, vec2(d.rect.width(), HEAD));
        painter.rect_filled(head, egui::CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 }, clock.gamma_multiply(0.28));
        painter.rect_filled(Rect::from_min_size(d.rect.min + vec2(0.0, HEAD - 2.0), vec2(d.rect.width(), 2.0)), 0.0, clock);
        let edge = if app.selected == Some(d.id) { Stroke::new(2.0, pal.accent) } else { Stroke::new(1.0, pal.line) };
        painter.rect_stroke(d.rect, 6.0, edge, egui::StrokeKind::Inside);
        if resp.has_focus() {
            painter.rect_stroke(d.rect.expand(2.0), 7.0, Stroke::new(2.0, pal.focus), egui::StrokeKind::Outside);
        }
        painter.text(head.left_center() + vec2(8.0, 0.0), egui::Align2::LEFT_CENTER, &d.name, body.clone(), pal.text);
        for (k, name) in d.ins.iter().enumerate() {
            let p = in_port(d.rect, k);
            painter.text(p + vec2(10.0, 0.0), egui::Align2::LEFT_CENTER, tl!(name.as_str()), small.clone(), pal.weak);
            let pr = ui.interact(Rect::from_center_size(p, vec2(PORT, PORT)), id.with(("in", d.id.0, k)), Sense::click());
            let label = tlf!("{node} input {port}", node = d.name, port = name);
            pr.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label.clone()));
            let wired = edges.iter().find(|e| e.to.node == d.id && usize::from(e.to.port) == k).copied();
            painter.circle(p, 4.5, if wired.is_some() { clock } else { pal.panel }, Stroke::new(1.5, clock));
            if pr.hovered() {
                painter.circle_stroke(p, 7.0, Stroke::new(1.5, pal.accent));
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
            let p = out_port(d.rect, k);
            painter.text(p - vec2(10.0, 0.0), egui::Align2::RIGHT_CENTER, tl!(name.as_str()), small.clone(), pal.weak);
            let pr = ui.interact(Rect::from_center_size(p, vec2(PORT, PORT)), id.with(("out", d.id.0, k)), Sense::click());
            let label = tlf!("{node} output {port}", node = d.name, port = name);
            pr.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label.clone()));
            let socket = Socket { node: d.id, port: u16::try_from(k).unwrap_or(u16::MAX) };
            let picked = app.graph.pending == Some(socket);
            painter.circle(p, 4.5, if picked { pal.accent } else { clock }, Stroke::new(1.5, clock));
            if pr.hovered() {
                painter.circle_stroke(p, 7.0, Stroke::new(1.5, pal.accent));
            }
            if pr.clicked() {
                app.graph.pending = if picked { None } else { Some(socket) };
            }
        }
    }

    if drawn.is_empty() {
        let hint = tl!("Empty graph: add nodes from the Browser, or start from a template in the File menu.");
        painter.text(rect.center(), egui::Align2::CENTER_CENTER, hint, body.clone(), pal.weak);
    }
    if let Some(s) = select {
        app.selected = Some(s);
    }
    let keys_free = !ui.ctx().egui_wants_keyboard_input();
    if keys_free && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.graph.pending = None;
    }
    if keys_free
        && ui.input(|i| i.key_pressed(egui::Key::Delete))
        && let Some(n) = app.selected.take()
    {
        cmds.push(Command::RemoveNode { id: n });
    }
    for c in cmds {
        app.apply(c);
    }
}
