//! The Curve Editor: a Curve node's keys drawn as a curve against time, to edit by hand or to
//! draw with the pointer. Drawing a gesture replaces the keys with what was drawn, so a drawn line
//! drives whatever the Curve node is wired to (a pitch, a filter, a picture's position). Every
//! change is one `SetText` on the node's `keys`, one undo step, the same edit the CLI and agents
//! make.
//!
//! Keys: click a key to pick it and drag it; double-click empty space to add one. With the canvas
//! focused, Left and Right pick the previous or next key, Up and Down move its value, Insert adds
//! a key after it and Backspace removes it (Delete stays the node editor's).

use egui::{Pos2, Rect, Sense, Stroke, Ui, pos2, vec2};
use weavecraft_engine::Command;
use weavecraft_graph::NodeId;
use weavecraft_nodes::curve::{Keys, MAX_KEYS};

use crate::app::WeaveApp;

/// The most keys a drawn gesture becomes.
pub const MAX_DRAWN: usize = 256;
/// The most pointer samples one gesture keeps.
const MAX_GESTURE: usize = 8192;

/// What the Curve Editor keeps between frames.
#[derive(Default)]
pub struct CurveUi {
    /// Draw with the pointer instead of picking keys.
    pub draw: bool,
    /// The picked key.
    pub picked: Option<usize>,
    /// The keys while a key is being dragged.
    pub dragging: Option<Vec<(f64, f64)>>,
    /// The pointer's path while a gesture is drawn, in curve units.
    pub gesture: Vec<(f64, f64)>,
    /// Draw in a set value range (a pitch in Hz, a cutoff) instead of the keys' own range.
    pub fixed: bool,
    /// The set range, low to high.
    pub range: (f64, f64),
    /// The set length in seconds the canvas spans while the range is set.
    pub length: f64,
}

impl CurveUi {
    /// The view the canvas shows: the set range when there is one, else around the keys.
    pub fn view(&self, keys: &[(f64, f64)]) -> View {
        let around = View::around(keys);
        if !self.fixed {
            return around;
        }
        let fin = |v: f64, d: f64| if v.is_finite() { v.clamp(-1.0e9, 1.0e9) } else { d };
        let (lo, hi) = (fin(self.range.0, 0.0), fin(self.range.1, 1.0));
        let (v0, v1) = if hi - lo > 1.0e-9 { (lo, hi) } else { (lo, lo + 1.0) };
        let length = fin(self.length, 0.0).max(around.t1 - around.t0.min(0.0)).max(0.1);
        View { t0: 0.0_f64.min(around.t0), t1: 0.0_f64.min(around.t0) + length, v0, v1 }
    }
}

/// The visible part of the curve: times `t0..t1` across, values `v0..v1` up.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub t0: f64,
    pub t1: f64,
    pub v0: f64,
    pub v1: f64,
}

impl View {
    /// A view that shows every key with a margin; at least one second and one unit.
    pub fn around(keys: &[(f64, f64)]) -> View {
        let fin = |v: f64| if v.is_finite() { v.clamp(-1.0e9, 1.0e9) } else { 0.0 };
        let (mut t0, mut t1, mut v0, mut v1) = (0.0f64, 1.0f64, 0.0f64, 1.0f64);
        for (i, &(t, v)) in keys.iter().enumerate() {
            let (t, v) = (fin(t), fin(v));
            if i == 0 {
                (t0, t1, v0, v1) = (t.min(0.0), t, v, v);
            }
            t0 = t0.min(t);
            t1 = t1.max(t);
            v0 = v0.min(v);
            v1 = v1.max(v);
        }
        if t1 - t0 < 1.0 {
            t1 = t0 + 1.0;
        }
        if v1 - v0 < 1.0e-6 {
            v0 -= 0.5;
            v1 += 0.5;
        }
        let (mt, mv) = ((t1 - t0) * 0.05, (v1 - v0) * 0.1);
        View { t0: t0 - mt, t1: t1 + mt, v0: v0 - mv, v1: v1 + mv }
    }

    pub fn screen_at(&self, r: Rect, t: f64, v: f64) -> Pos2 {
        let x = (t - self.t0) / (self.t1 - self.t0);
        let y = (v - self.v0) / (self.v1 - self.v0);
        let x = if x.is_finite() { x.clamp(-1.0, 2.0) } else { 0.0 };
        let y = if y.is_finite() { y.clamp(-1.0, 2.0) } else { 0.0 };
        pos2(r.left() + r.width() * x as f32, r.bottom() - r.height() * y as f32)
    }

    pub fn curve_at(&self, r: Rect, p: Pos2) -> (f64, f64) {
        let fx = f64::from(((p.x - r.left()) / r.width().max(1.0)).clamp(0.0, 1.0));
        let fy = f64::from(((r.bottom() - p.y) / r.height().max(1.0)).clamp(0.0, 1.0));
        (self.t0 + (self.t1 - self.t0) * fx, self.v0 + (self.v1 - self.v0) * fy)
    }
}

/// Keys as the Curve node's text: one `time value` line each.
pub fn keys_text(keys: &[(f64, f64)]) -> String {
    let num = |v: f64| {
        let s = format!("{v:.4}");
        let s = s.trim_end_matches('0').trim_end_matches('.');
        if s.is_empty() || s == "-" { "0".to_string() } else { s.to_string() }
    };
    keys.iter().filter(|(t, v)| t.is_finite() && v.is_finite()).take(MAX_KEYS).map(|&(t, v)| format!("{} {}", num(t), num(v))).collect::<Vec<_>>().join("\n")
}

/// A drawn gesture as keys: sorted by time, one key per time, at most [`MAX_DRAWN`] evenly
/// picked (the first and last always kept). Points with hostile numbers are dropped.
pub fn gesture_keys(points: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut p: Vec<(f64, f64)> = points.iter().copied().filter(|(t, v)| t.is_finite() && v.is_finite()).collect();
    p.sort_by(|a, b| a.0.total_cmp(&b.0));
    p.dedup_by(|b, a| (b.0 - a.0).abs() < 1.0e-6);
    if p.len() <= MAX_DRAWN {
        return p;
    }
    let last = p.len() - 1;
    (0..MAX_DRAWN).map(|i| p[i * last / (MAX_DRAWN - 1)]).collect()
}

/// The Curve node the editor works on: the selected one, or else the first in the graph.
fn target(app: &WeaveApp) -> Option<NodeId> {
    let g = &app.session.document().graph;
    let is_curve = |id: NodeId| g.node(id).is_some_and(|n| n.kind == "control.curve");
    app.selected.filter(|id| is_curve(*id)).or_else(|| g.nodes().find(|n| n.kind == "control.curve").map(|n| n.id))
}

pub fn show(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let Some(id) = target(app) else {
        ui.label(egui::RichText::new(tl!("No Curve node yet. A Curve plays drawn or typed keys and drives whatever it is wired to.")).color(pal.weak));
        if ui.button(tl!("Add Curve Node")).clicked() {
            app.add_node("control.curve");
        }
        return;
    };
    let Some(node) = app.session.document().graph.node(id).cloned() else { return };
    let text = node.texts.get("keys").cloned().unwrap_or_else(|| "0 0\n1 1\n2 0".to_string());
    let stored = Keys::parse(&text, 1).keys;
    let interp = node.params.get("interp").copied().unwrap_or(0.0).round().clamp(0.0, 2.0) as usize;
    let mut cmds: Vec<Command> = Vec::new();
    crate::toolbar::bar(ui, pal.panel, |ui| {
        ui.label(egui::RichText::new(&node.name).strong().color(pal.text));
        crate::toolbar::rule(ui);
        let draw = app.ui.curve.draw;
        if crate::toolbar::icon_toggle(
            ui,
            "curve-draw",
            "pencil",
            tl!("Draw Curve"),
            tl!("Drag across the canvas to draw the curve; it replaces the keys"),
            draw,
        ) {
            app.ui.curve.draw = !draw;
        }
        if crate::toolbar::icon_toggle(ui, "curve-pick", "pointer", tl!("Pick Keys"), tl!("Click a key to pick it and drag it; double-click to add one"), !draw)
        {
            app.ui.curve.draw = false;
        }
        crate::toolbar::rule(ui);
        let picked = app.ui.curve.picked.filter(|i| *i < stored.len());
        let why = if picked.is_none() { Some(tl!("Pick a key first")) } else { None };
        if crate::toolbar::icon_button_if(ui, "curve-delete", "trash", tl!("Delete Key"), tl!("Removes the picked key (Backspace)"), why)
            && let Some(i) = picked
            && stored.len() > 1
        {
            let mut k = stored.clone();
            k.remove(i);
            cmds.push(Command::SetText { id, key: "keys".into(), value: Some(keys_text(&k)) });
            app.ui.curve.picked = None;
        }
        ui.label(egui::RichText::new(tlf!("{count} keys", count = stored.len())).color(pal.weak));
        if node.texts.get("file").is_some_and(|f| !f.trim().is_empty()) {
            ui.label(egui::RichText::new(tl!("This Curve plays its file; the keys here are its typed keys.")).color(pal.warn));
        }
    });
    // the drawing range: a set value range (draw a pitch in Hz, a cutoff) or the keys' own
    ui.horizontal(|ui| {
        let c = &mut app.ui.curve;
        if c.range == (0.0, 0.0) {
            c.range = (0.0, 1.0);
        }
        if c.length <= 0.0 {
            c.length = 4.0;
        }
        ui.checkbox(&mut c.fixed, tl!("Value range"))
            .on_hover_text(tl!("Draw in a set range of values, such as a pitch in Hz, instead of the keys' own range"));
        ui.add_enabled_ui(c.fixed, |ui| {
            let l = ui.label(tl!("From")).id;
            ui.add(egui::DragValue::new(&mut c.range.0).speed(1.0).range(-1.0e9..=1.0e9)).labelled_by(l);
            let l = ui.label(tl!("To")).id;
            ui.add(egui::DragValue::new(&mut c.range.1).speed(1.0).range(-1.0e9..=1.0e9)).labelled_by(l);
            let l = ui.label(tl!("Length (s)")).id;
            ui.add(egui::DragValue::new(&mut c.length).speed(0.1).range(0.1..=3600.0)).labelled_by(l);
        });
    });
    let keys = app.ui.curve.dragging.clone().unwrap_or_else(|| stored.clone());
    let view = app.ui.curve.view(&stored);
    let size = vec2(ui.available_width().max(120.0), ui.available_height().clamp(80.0, 600.0));
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let picked = app.ui.curve.picked.filter(|i| *i < keys.len());
    let state = match picked.and_then(|i| keys.get(i).map(|k| (i, k))) {
        Some((i, (t, v))) => tlf!("key {number} at {time} s is {value}", number = i + 1, time = format!("{t:.3}"), value = format!("{v:.3}")),
        None => tl!("no key picked").to_string(),
    };
    let a11y = tlf!("Curve keys, {count} keys, {state}", count = keys.len(), state = state);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, a11y.clone()));
    let pointer = resp.interact_pointer_pos();
    if app.ui.curve.draw {
        if resp.dragged()
            && let Some(p) = pointer
            && app.ui.curve.gesture.len() < MAX_GESTURE
        {
            app.ui.curve.gesture.push(view.curve_at(rect, p));
        }
        if resp.drag_stopped() {
            let drawn = gesture_keys(&std::mem::take(&mut app.ui.curve.gesture));
            if drawn.len() >= 2 {
                cmds.push(Command::SetText { id, key: "keys".into(), value: Some(keys_text(&drawn)) });
                app.ui.curve.picked = None;
            } else {
                app.status = tl!("Draw a longer line: a curve needs two keys or more").to_string();
            }
        }
    } else {
        let near = |p: Pos2| {
            keys.iter()
                .enumerate()
                .map(|(i, &(t, v))| (i, view.screen_at(rect, t, v).distance(p)))
                .filter(|(_, d)| *d < 10.0)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(i, _)| i)
        };
        if resp.double_clicked()
            && let Some(p) = pointer
            && near(p).is_none()
            && keys.len() < MAX_KEYS
        {
            let mut k = stored.clone();
            k.push(view.curve_at(rect, p));
            k.sort_by(|a, b| a.0.total_cmp(&b.0));
            cmds.push(Command::SetText { id, key: "keys".into(), value: Some(keys_text(&k)) });
        } else if (resp.drag_started() || resp.clicked())
            && let Some(p) = pointer
        {
            app.ui.curve.picked = near(p);
            resp.request_focus();
        }
        if resp.dragged()
            && let (Some(i), Some(p)) = (app.ui.curve.picked, pointer)
            && i < keys.len()
        {
            let mut k = keys.clone();
            k[i] = view.curve_at(rect, p);
            app.ui.curve.dragging = Some(k);
        }
        if resp.drag_stopped()
            && let Some(mut k) = app.ui.curve.dragging.take()
        {
            let moved = app.ui.curve.picked.and_then(|i| k.get(i).copied());
            k.sort_by(|a, b| a.0.total_cmp(&b.0));
            app.ui.curve.picked = moved.and_then(|m| k.iter().position(|x| *x == m));
            cmds.push(Command::SetText { id, key: "keys".into(), value: Some(keys_text(&k)) });
        }
    }
    if resp.has_focus() {
        let filter = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() };
        ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, filter));
        let (left, right, up, down, ins, del) = ui.input(|i| {
            use egui::Key;
            (
                i.key_pressed(Key::ArrowLeft),
                i.key_pressed(Key::ArrowRight),
                i.key_pressed(Key::ArrowUp),
                i.key_pressed(Key::ArrowDown),
                i.key_pressed(Key::Insert),
                i.key_pressed(Key::Backspace),
            )
        });
        let n = stored.len();
        let cur = app.ui.curve.picked.filter(|i| *i < n);
        if right && n > 0 {
            app.ui.curve.picked = Some(cur.map_or(0, |i| (i + 1).min(n - 1)));
        }
        if left && n > 0 {
            app.ui.curve.picked = Some(cur.map_or(0, |i| i.saturating_sub(1)));
        }
        if let Some(i) = cur {
            let step = (view.v1 - view.v0) / 50.0;
            let mut k = stored.clone();
            let mut changed = false;
            if up || down {
                k[i].1 += if up { step } else { -step };
                changed = true;
            } else if ins && n < MAX_KEYS {
                let at = match k.get(i + 1) {
                    Some(next) => ((k[i].0 + next.0) / 2.0, (k[i].1 + next.1) / 2.0),
                    None => (k[i].0 + 1.0, k[i].1),
                };
                k.insert(i + 1, at);
                app.ui.curve.picked = Some(i + 1);
                changed = true;
            } else if del && n > 1 {
                k.remove(i);
                app.ui.curve.picked = Some(i.min(n - 2));
                changed = true;
            }
            if changed {
                cmds.push(Command::SetText { id, key: "keys".into(), value: Some(keys_text(&k)) });
            }
        }
    }
    paint(app, ui, rect, &view, &keys, interp, resp.has_focus());
    for c in cmds {
        app.apply(c);
    }
}

fn paint(app: &WeaveApp, ui: &Ui, rect: Rect, view: &View, keys: &[(f64, f64)], interp: usize, focused: bool) {
    let pal = app.theme.palette(app.light);
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 4.0, pal.sunken);
    p.rect_stroke(rect, 4.0, Stroke::new(if focused { 2.0 } else { 1.0 }, if focused { pal.focus } else { pal.line }), egui::StrokeKind::Inside);
    let small = egui::TextStyle::Small.resolve(ui.style());
    // whole seconds and the zero line
    let span = view.t1 - view.t0;
    let every = if span > 60.0 {
        10.0
    } else if span > 12.0 {
        2.0
    } else {
        1.0
    };
    let mut t = (view.t0 / every).ceil() * every;
    let mut lines = 0;
    while t <= view.t1 && lines < 200 {
        let x = view.screen_at(rect, t, 0.0).x;
        p.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], Stroke::new(1.0, pal.line.gamma_multiply(0.5)));
        p.text(pos2(x + 3.0, rect.bottom() - 3.0), egui::Align2::LEFT_BOTTOM, format!("{t:.0} s"), small.clone(), pal.weak);
        t += every;
        lines += 1;
    }
    if view.v0 < 0.0 && view.v1 > 0.0 {
        let y = view.screen_at(rect, 0.0, 0.0).y;
        p.line_segment([pos2(rect.left(), y), pos2(rect.right(), y)], Stroke::new(1.0, pal.line));
    }
    p.text(rect.left_top() + vec2(4.0, 3.0), egui::Align2::LEFT_TOP, format!("{:.2}", view.v1), small.clone(), pal.weak);
    p.text(rect.left_bottom() + vec2(4.0, -16.0), egui::Align2::LEFT_BOTTOM, format!("{:.2}", view.v0), small, pal.weak);
    // the curve as it plays
    let curve = Keys { keys: keys.to_vec() };
    let steps = (rect.width() as usize / 2).clamp(16, 1024);
    let line: Vec<Pos2> = (0..=steps)
        .map(|s| {
            let t = view.t0 + span * s as f64 / steps as f64;
            view.screen_at(rect, t, curve.at(t, interp))
        })
        .collect();
    p.add(egui::Shape::line(line, Stroke::new(2.0, pal.accent)));
    let picked = app.ui.curve.picked;
    for (i, &(t, v)) in keys.iter().enumerate().take(4096) {
        let at = view.screen_at(rect, t, v);
        if picked == Some(i) {
            p.circle_filled(at, 6.0, pal.text);
            p.circle_stroke(at, 8.0, Stroke::new(1.5, pal.accent));
        } else {
            p.circle_filled(at, 4.0, pal.text);
        }
    }
    if !app.ui.curve.gesture.is_empty() {
        let g: Vec<Pos2> = app.ui.curve.gesture.iter().map(|&(t, v)| view.screen_at(rect, t, v)).collect();
        p.add(egui::Shape::line(g, Stroke::new(2.0, pal.warn)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_round_trip_through_the_curve_text() {
        let keys = vec![(0.0, 0.25), (1.5, -2.0), (3.0, 100.0)];
        assert_eq!(Keys::parse(&keys_text(&keys), 1).keys, keys);
        assert_eq!(keys_text(&[(f64::NAN, 1.0), (1.0, 0.0)]), "1 0", "hostile keys are left out");
    }

    #[test]
    fn a_gesture_becomes_sorted_bounded_keys_with_its_ends() {
        let wiggle: Vec<(f64, f64)> = (0..5000).rev().map(|i| (f64::from(i) * 0.001, (f64::from(i) * 0.01).sin())).collect();
        let k = gesture_keys(&wiggle);
        assert!(k.len() <= MAX_DRAWN && k.len() > 100);
        assert!(k.windows(2).all(|w| w[0].0 < w[1].0), "sorted, one key per time");
        assert_eq!(k.first().map(|p| p.0), Some(0.0));
        assert_eq!(k.last().map(|p| p.0), Some(4.999));
        assert!(gesture_keys(&[(f64::NAN, 0.0), (0.0, f64::INFINITY)]).is_empty());
    }

    #[test]
    fn the_view_holds_every_key_and_maps_back() {
        let keys = [(0.0, 0.0), (4.0, 10.0), (2.0, -3.0)];
        let v = View::around(&keys);
        let r = Rect::from_min_size(pos2(10.0, 20.0), vec2(400.0, 200.0));
        for &(t, val) in &keys {
            let p = v.screen_at(r, t, val);
            assert!(r.contains(p), "{t} {val}");
            let (bt, bv) = v.curve_at(r, p);
            assert!((bt - t).abs() < 0.05 && (bv - val).abs() < 0.1);
        }
        let flat = View::around(&[(f64::NAN, f64::INFINITY)]);
        assert!(flat.t1 > flat.t0 && flat.v1 > flat.v0, "hostile keys still give a usable view");
        assert!(View::around(&[]).t1 > View::around(&[]).t0);
    }
}
