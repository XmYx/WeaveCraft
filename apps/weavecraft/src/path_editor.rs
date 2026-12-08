//! The path editor in the Inspector for a Path Curve node: the path drawn over a square of the
//! -1..1 frame with its corners and curve handles. Click on empty space to add a line to there,
//! drag a point to move it, right-click a corner to take it out; **Curve** bends the last line
//! into a cubic Bézier, **Close** closes or opens the path. Each finished change is one
//! `set_text` command; the path text field above edits the same path from the keyboard.

use egui::{Pos2, Sense, Stroke, Ui, vec2};
use weavecraft_graph::NodeId;
use weavecraft_nodes::paths::{Seg, flatten, parse_path, path_text};

use crate::theme::Palette;

/// The node type the editor shows for.
pub const KIND: &str = "geometry.path_curve";
const SIDE: f32 = 240.0;
const GRAB: f32 = 8.0;

/// Every point that can be dragged: (segment, which point of it).
fn handles(segs: &[Seg]) -> Vec<(usize, usize, [f32; 2], bool)> {
    let mut v = Vec::new();
    for (k, s) in segs.iter().enumerate() {
        match *s {
            Seg::Move(p) | Seg::Line(p) => v.push((k, 0, p, true)),
            Seg::Quad(c, p) => {
                v.push((k, 0, c, false));
                v.push((k, 1, p, true));
            }
            Seg::Cubic(a, b, p) => {
                v.push((k, 0, a, false));
                v.push((k, 1, b, false));
                v.push((k, 2, p, true));
            }
            Seg::Close => {}
        }
    }
    v
}

fn set_point(segs: &mut [Seg], seg: usize, which: usize, to: [f32; 2]) {
    if let Some(s) = segs.get_mut(seg) {
        match (s, which) {
            (Seg::Move(p) | Seg::Line(p), 0) | (Seg::Quad(_, p), 1) | (Seg::Cubic(_, _, p), 2) => *p = to,
            (Seg::Quad(c, _), 0) | (Seg::Cubic(c, _, _), 0) | (Seg::Cubic(_, c, _), 1) => *c = to,
            _ => {}
        }
    }
}

/// The end point of the segment before `k`.
fn before(segs: &[Seg], k: usize) -> [f32; 2] {
    segs.get(..k)
        .unwrap_or(&[])
        .iter()
        .rev()
        .find_map(|s| match *s {
            Seg::Move(p) | Seg::Line(p) | Seg::Quad(_, p) | Seg::Cubic(_, _, p) => Some(p),
            Seg::Close => None,
        })
        .unwrap_or([0.0, 0.0])
}

/// Draws the editor; returns the new path text when a change is finished.
pub fn show(ui: &mut Ui, id: NodeId, current: &str, pal: &Palette) -> Option<String> {
    let mem = ui.make_persistent_id(("weavecraft-path-edit", id.0));
    // while a point is dragged, the path being edited lives in memory
    let dragging: Option<(String, usize)> = ui.data(|d| d.get_temp(mem));
    let text = dragging.as_ref().map_or(current, |(t, _)| t.as_str());
    let Ok(mut segs) = parse_path(text) else {
        ui.label(egui::RichText::new(tl!("Fix the path text to edit it here.")).color(pal.weak));
        return None;
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(SIDE, SIDE), Sense::click_and_drag());
    let name = tl!("Path editor: click to add a line, drag a point, right-click a corner to remove it").to_string();
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, name.clone()));
    let to_screen = |p: [f32; 2]| Pos2::new(rect.center().x + p[0] * SIDE / 2.0, rect.center().y - p[1] * SIDE / 2.0);
    let to_path = |q: Pos2| [((q.x - rect.center().x) / (SIDE / 2.0)).clamp(-1.0, 1.0), ((rect.center().y - q.y) / (SIDE / 2.0)).clamp(-1.0, 1.0)];
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 2.0, pal.sunken);
    painter.line_segment([Pos2::new(rect.center().x, rect.top()), Pos2::new(rect.center().x, rect.bottom())], Stroke::new(1.0, pal.line));
    painter.line_segment([Pos2::new(rect.left(), rect.center().y), Pos2::new(rect.right(), rect.center().y)], Stroke::new(1.0, pal.line));
    for (ring, closed) in flatten(&segs, 24) {
        let mut pts: Vec<Pos2> = ring.iter().map(|p| to_screen(*p)).collect();
        if closed && let Some(f) = pts.first().copied() {
            pts.push(f);
        }
        painter.add(egui::Shape::line(pts, Stroke::new(2.0, pal.accent)));
    }
    let hs = handles(&segs);
    for &(k, which, p, anchor) in &hs {
        let at = to_screen(p);
        if anchor {
            painter.circle_filled(at, 4.0, pal.text);
        } else {
            painter.line_segment([at, to_screen(if which == 0 { before(&segs, k) } else { handle_end(&segs, k) })], Stroke::new(1.0, pal.weak));
            painter.circle_stroke(at, 4.0, Stroke::new(1.5, pal.text));
        }
    }
    let nearest = |q: Pos2| {
        hs.iter()
            .enumerate()
            .filter(|(_, h)| to_screen(h.2).distance(q) <= GRAB)
            .min_by(|a, b| to_screen(a.1.2).distance(q).total_cmp(&to_screen(b.1.2).distance(q)))
            .map(|(i, _)| i)
    };
    let mut done = None;
    if resp.drag_started()
        && let Some(q) = resp.interact_pointer_pos()
        && let Some(h) = nearest(q)
    {
        ui.data_mut(|d| d.insert_temp(mem, (text.to_string(), h)));
    }
    if let Some((_, h)) = &dragging {
        if let (Some(q), Some(&(k, which, _, _))) = (resp.interact_pointer_pos(), hs.get(*h)) {
            set_point(&mut segs, k, which, to_path(q));
            let t = path_text(&segs);
            ui.data_mut(|d| d.insert_temp(mem, (t, *h)));
        }
        if resp.drag_stopped() {
            ui.data_mut(|d| d.remove::<(String, usize)>(mem));
            done = Some(path_text(&segs));
        }
    } else if resp.clicked()
        && let Some(q) = resp.interact_pointer_pos()
        && nearest(q).is_none()
    {
        let p = to_path(q);
        let closed = matches!(segs.last(), Some(Seg::Close));
        if closed {
            segs.pop();
        }
        segs.push(if segs.is_empty() { Seg::Move(p) } else { Seg::Line(p) });
        if closed {
            segs.push(Seg::Close);
        }
        done = Some(path_text(&segs));
    } else if resp.secondary_clicked()
        && let Some(q) = resp.interact_pointer_pos()
        && let Some(&(k, _, _, true)) = nearest(q).and_then(|h| hs.get(h))
    {
        segs.remove(k);
        // a path keeps starting with a move
        if let Some(first) = segs.first_mut() {
            match *first {
                Seg::Line(p) | Seg::Quad(_, p) | Seg::Cubic(_, _, p) => *first = Seg::Move(p),
                _ => {}
            }
        }
        done = Some(path_text(&segs));
    }
    ui.horizontal(|ui| {
        let closed = matches!(segs.last(), Some(Seg::Close));
        if ui.button(if closed { tl!("Open") } else { tl!("Close") }).on_hover_text(tl!("Close the path back to its start, or open it")).clicked() {
            if closed {
                segs.pop();
            } else {
                segs.push(Seg::Close);
            }
            done = Some(path_text(&segs));
        }
        let last_line = segs.iter().rposition(|s| matches!(s, Seg::Line(_)));
        if ui.add_enabled(last_line.is_some(), egui::Button::new(tl!("Curve"))).on_hover_text(tl!("Bend the last line into a curve with two handles")).clicked()
            && let Some(k) = last_line
            && let Some(Seg::Line(p)) = segs.get(k).copied()
        {
            let a = before(&segs, k);
            let third = |t: f32| [a[0] + (p[0] - a[0]) * t + (p[1] - a[1]) * 0.3, a[1] + (p[1] - a[1]) * t - (p[0] - a[0]) * 0.3];
            if let Some(s) = segs.get_mut(k) {
                *s = Seg::Cubic(third(1.0 / 3.0), third(2.0 / 3.0), p);
            }
            done = Some(path_text(&segs));
        }
        if ui.button(tl!("Clear")).clicked() {
            done = Some(String::new());
        }
    });
    if dragging.is_some() {
        ui.ctx().request_repaint();
    }
    done
}

/// The anchor a cubic's second handle (or a quadratic's handle) leads to.
fn handle_end(segs: &[Seg], k: usize) -> [f32; 2] {
    match segs.get(k) {
        Some(Seg::Quad(_, p) | Seg::Cubic(_, _, p)) => *p,
        _ => [0.0, 0.0],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points_move_where_they_are_dragged() {
        let mut segs = parse_path("M 0 0 L 1 0 C 1 1 0 1 0 0.5").unwrap();
        let hs = handles(&segs);
        assert_eq!(hs.len(), 5);
        set_point(&mut segs, 2, 1, [0.25, 0.75]);
        assert_eq!(segs[2], Seg::Cubic([1.0, 1.0], [0.25, 0.75], [0.0, 0.5]));
        assert_eq!(before(&segs, 2), [1.0, 0.0]);
    }
}
