//! Handles on the footage for the selected node's places: the Plane Tracker's four start corners,
//! the Face and Mesh Warp Trackers' box, the Prompted Cut-out's points and box, and the points of
//! Matte to Shapes' shapes. Drag a handle, or with the footage focused pick one with `[` and `]`
//! and move it with the arrows (Shift: further); each move is one undo step
//! ([`Command::SetParams`], or [`Command::SetText`] of a shape node's Point edits). A drag is shown
//! as it goes and applied when let go.

use egui::{Color32, Pos2, Rect, Response, Stroke, Ui, pos2, vec2};
use weavecraft_engine::Command;
use weavecraft_graph::NodeId;

use crate::app::WeaveApp;

/// How a node's handles are joined when drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outline {
    /// The handles in order are a closed polygon.
    Quad,
    /// Handles 0 and 1 are opposite corners of a box.
    Box,
    /// Handles 2 and 3 are a box's corners; 0 and 1 are single points.
    PointsAndBox,
    /// Single points (a shape's points; the shape itself is drawn with the tracks).
    Points,
}

/// The x and y parameter keys of each handle of a node type, and how they are drawn.
pub fn handles(kind: &str) -> Option<(&'static [(&'static str, &'static str)], Outline)> {
    match kind {
        "track.plane" => Some((&[("x0", "y0"), ("x1", "y1"), ("x2", "y2"), ("x3", "y3")], Outline::Quad)),
        "track.face" | "track.mesh" => Some((&[("x0", "y0"), ("x1", "y1")], Outline::Box)),
        "track.cutout" => Some((&[("x", "y"), ("bx", "by"), ("x0", "y0"), ("x1", "y1")], Outline::PointsAndBox)),
        _ => None,
    }
}

/// The handle being moved: the node, the handle and where it is now (0..1 of the picture).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grab {
    pub node: NodeId,
    pub handle: usize,
    pub at: [f32; 2],
}

/// The node type whose shape points are handles.
const SHAPES: &str = "track.roto";
/// The most shape points offered as handles.
const MAX_SHAPE_HANDLES: usize = 2000;

/// The node whose handles are shown: the selected one, if its type has handles.
fn target(app: &WeaveApp) -> Option<(NodeId, String)> {
    let id = app.selected?;
    let n = app.session.document().graph.node(id)?;
    if handles(&n.kind).is_none() && n.kind != SHAPES {
        return None;
    }
    Some((id, n.kind.clone()))
}

/// A track output's points (0..1) with their ids.
fn track_points(app: &WeaveApp, id: NodeId, port: usize) -> Vec<(u32, f64, f64)> {
    match app.runner.output(id, port) {
        Some(weavecraft_nodes::Value::Track(t)) => t.points.iter().map(|q| (q.id, f64::from(q.x), f64::from(q.y))).collect(),
        _ => Vec::new(),
    }
}

/// The shape points of a Matte to Shapes node as handles, with their ids.
fn shape_places(app: &WeaveApp, id: NodeId) -> (Vec<[f32; 2]>, Vec<u32>) {
    track_points(app, id, 1).into_iter().take(MAX_SHAPE_HANDLES).map(|(i, x, y)| ([x as f32, y as f32], i)).unzip()
}

/// Moves shape point `point` (its id) of `id` to `at` on the footage, as one Point edits step.
fn move_shape_point(app: &mut WeaveApp, id: NodeId, point: u32, at: [f32; 2]) {
    use weavecraft_nodes::track_roto::{PointEdit, edits_text, parse_edits, to_anchor};
    let pts = |port| -> Vec<(f64, f64)> { track_points(app, id, port).into_iter().map(|(_, x, y)| (x, y)).collect() };
    let (anchor, plane) = (pts(3), pts(4));
    let Some((x, y)) = to_anchor(&anchor, &plane, (f64::from(at[0]), f64::from(at[1]))) else {
        app.status = tl!("The plane is too bent to move this point; move it on another frame").to_string();
        return;
    };
    let text = app.session.document().graph.node(id).and_then(|n| n.texts.get("edits").cloned()).unwrap_or_default();
    let mut edits = parse_edits(&text);
    let (shape, k) = (point as usize / 10_000, point as usize % 10_000);
    edits.retain(|e| (e.shape, e.point) != (shape, k));
    edits.push(PointEdit { shape, point: k, x: x.clamp(-1.0, 2.0), y: y.clamp(-1.0, 2.0) });
    app.apply(Command::SetText { id, key: "edits".into(), value: Some(edits_text(&edits)) });
    app.status = tlf!("Shape {shape} point {point} moved", shape = shape + 1, point = k + 1);
}

/// The handles' places (0..1 of the picture), from the node's parameters or their defaults.
pub fn places(app: &WeaveApp, id: NodeId, kind: &str) -> Vec<[f32; 2]> {
    let Some((keys, _)) = handles(kind) else { return Vec::new() };
    let def = weavecraft_nodes::def(kind);
    let node = app.session.document().graph.node(id);
    let value = |k: &str| -> f32 {
        let set = node.and_then(|n| n.params.get(k).copied());
        let d = def.and_then(|d| d.params.iter().find(|p| p.key == k));
        let v = match d {
            Some(d) => d.clamp(set),
            None => set.unwrap_or(0.5),
        };
        v.clamp(0.0, 1.0) as f32
    };
    keys.iter().map(|(x, y)| [value(x), value(y)]).collect()
}

/// Moves handle `handle` of `id` to `at`, as one undo step.
fn apply(app: &mut WeaveApp, id: NodeId, kind: &str, handle: usize, at: [f32; 2]) {
    let Some((keys, _)) = handles(kind) else { return };
    let Some((kx, ky)) = keys.get(handle) else { return };
    let (x, y) = (f64::from(at[0].clamp(0.0, 1.0)), f64::from(at[1].clamp(0.0, 1.0)));
    let values = vec![((*kx).to_string(), Some((x * 1000.0).round() / 1000.0)), ((*ky).to_string(), Some((y * 1000.0).round() / 1000.0))];
    app.apply(Command::SetParams { id, values });
    app.status = tlf!("Handle {n} at {x}, {y}", n = handle + 1, x = format!("{x:.3}"), y = format!("{y:.3}"));
}

/// Takes the pointer and keys for the selected node's handles and draws them over the picture
/// `r`. Returns whether a handle has the drag, so the picture is not moved by it.
pub fn show(app: &mut WeaveApp, ui: &mut Ui, resp: &Response, r: Rect) -> bool {
    let Some((id, kind)) = target(app) else {
        app.ui.track.grab = None;
        return false;
    };
    let outline = handles(&kind).map(|(_, o)| o);
    let (mut at, ids) = if kind == SHAPES { shape_places(app, id) } else { (places(app, id, &kind), Vec::new()) };
    if at.is_empty() {
        return false;
    }
    let commit = |app: &mut WeaveApp, handle: usize, to: [f32; 2]| match ids.get(handle) {
        Some(point) => move_shape_point(app, id, *point, to),
        None => apply(app, id, &kind, handle, to),
    };
    let to_screen = |p: [f32; 2]| pos2(r.left() + p[0] * r.width(), r.top() + p[1] * r.height());
    let to_pic = |p: Pos2| [((p.x - r.left()) / r.width().max(1.0)).clamp(0.0, 1.0), ((p.y - r.top()) / r.height().max(1.0)).clamp(0.0, 1.0)];
    let active = app.ui.track.handle.min(at.len() - 1);
    app.ui.track.handle = active;
    // the pointer: a drag that starts on a handle moves it
    if resp.drag_started()
        && let Some(p) = resp.interact_pointer_pos()
    {
        let near = at.iter().enumerate().map(|(k, q)| (k, to_screen(*q).distance(p))).filter(|(_, d)| *d <= 10.0).min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((k, _)) = near {
            app.ui.track.grab = Some(Grab { node: id, handle: k, at: at[k] });
            app.ui.track.handle = k;
        }
    }
    let mut owned = false;
    if let Some(g) = app.ui.track.grab.filter(|g| g.node == id) {
        owned = true;
        if let Some(p) = resp.interact_pointer_pos() {
            let moved = Grab { at: to_pic(p), ..g };
            app.ui.track.grab = Some(moved);
            if let Some(slot) = at.get_mut(g.handle) {
                *slot = moved.at;
            }
        }
        if resp.drag_stopped() || !resp.dragged() {
            app.ui.track.grab = None;
            let g = Grab { at: at.get(g.handle).copied().unwrap_or(g.at), ..g };
            commit(app, g.handle, g.at);
        }
    }
    // the keys, while the footage has the focus
    if resp.has_focus() {
        // the arrows move the chosen handle instead of the keyboard focus; Tab still leaves
        let filter = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() };
        ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, filter));
        let (mut next, mut step) = (None, [0.0f32, 0.0]);
        ui.input_mut(|i| {
            if i.consume_key(egui::Modifiers::NONE, egui::Key::CloseBracket) {
                next = Some((active + 1) % at.len());
            }
            if i.consume_key(egui::Modifiers::NONE, egui::Key::OpenBracket) {
                next = Some((active + at.len() - 1) % at.len());
            }
            for (m, d) in [(egui::Modifiers::NONE, 0.005f32), (egui::Modifiers::SHIFT, 0.02)] {
                for (k, v) in
                    [(egui::Key::ArrowLeft, [-d, 0.0]), (egui::Key::ArrowRight, [d, 0.0]), (egui::Key::ArrowUp, [0.0, -d]), (egui::Key::ArrowDown, [0.0, d])]
                {
                    if i.consume_key(m, k) {
                        step = v;
                    }
                }
            }
        });
        if let Some(n) = next {
            app.ui.track.handle = n;
            app.status = tlf!("Handle {n} of {count} chosen", n = n + 1, count = at.len());
        }
        if step != [0.0, 0.0] {
            let k = app.ui.track.handle;
            if let Some(q) = at.get(k).copied() {
                commit(app, k, [q[0] + step[0], q[1] + step[1]]);
            }
        }
    }
    // drawing: the outline, then the handles, the chosen one ringed
    let pal = app.theme.palette(app.light);
    let painter = ui.painter_at(r);
    let line = Stroke::new(1.5, pal.accent);
    let pts: Vec<Pos2> = at.iter().map(|p| to_screen(*p)).collect();
    let rect_of = |a: Pos2, b: Pos2| Rect::from_two_pos(a, b);
    match outline.unwrap_or(Outline::Points) {
        Outline::Points => {}
        Outline::Quad => {
            painter.add(egui::Shape::closed_line(pts.clone(), line));
        }
        Outline::Box => {
            if let [a, b, ..] = pts.as_slice() {
                painter.rect_stroke(rect_of(*a, *b), 0.0, line, egui::StrokeKind::Middle);
            }
        }
        Outline::PointsAndBox => {
            if let [_, _, a, b, ..] = pts.as_slice() {
                painter.rect_stroke(rect_of(*a, *b), 0.0, line, egui::StrokeKind::Middle);
            }
        }
    }
    for (k, p) in pts.iter().enumerate() {
        painter.rect_filled(Rect::from_center_size(*p, vec2(8.0, 8.0)), 1.0, Color32::BLACK.gamma_multiply(0.6));
        painter.rect_stroke(Rect::from_center_size(*p, vec2(8.0, 8.0)), 1.0, Stroke::new(1.5, pal.accent), egui::StrokeKind::Middle);
        if k == app.ui.track.handle {
            painter.circle_stroke(*p, 9.0, Stroke::new(2.0, pal.text));
        }
        let small = egui::TextStyle::Small.resolve(ui.style());
        if ids.is_empty() {
            painter.text(*p + vec2(7.0, 7.0), egui::Align2::LEFT_TOP, (k + 1).to_string(), small, pal.accent);
        }
    }
    owned
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_handle_names_parameters_its_node_type_has() {
        for kind in ["track.plane", "track.face", "track.mesh", "track.cutout"] {
            let (keys, _) = handles(kind).unwrap();
            let def = weavecraft_nodes::def(kind).unwrap();
            for (x, y) in keys {
                assert!(def.params.iter().any(|p| p.key == *x) && def.params.iter().any(|p| p.key == *y), "{kind}: {x} {y}");
            }
        }
    }
}
