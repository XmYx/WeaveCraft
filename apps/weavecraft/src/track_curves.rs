//! The Tracks panel's **Track Curves**: the picked track's x and y over the frames, as they come
//! out of a Track Corrections node, and the corrections keyed on them. Drag a curve at a frame to
//! put the track there (a key at that frame); with the curves focused, the left and right arrows
//! move the frame cursor, up and down nudge x (Shift: y), Delete removes the key at the cursor.
//! Each change is one Change Text step on the node's Keys.

use std::collections::BTreeMap;

use egui::{Sense, Stroke, Ui, pos2, vec2};
use weavecraft_engine::{Command, NewWire};
use weavecraft_graph::{NodeId, Socket};
use weavecraft_nodes::track_fix::{KIND, Key, keys_text, offset, parse_keys};

use crate::app::WeaveApp;

/// The most frames of history kept for the picked track.
const MAX_HISTORY: usize = 20_000;
/// How far one nudge moves the track (of the picture).
const NUDGE: f64 = 0.002;

/// What the curves remember between frames.
#[derive(Debug, Default)]
pub struct CurvesUi {
    /// The picked track's corrected place by frame, and whose it is.
    history: BTreeMap<u64, (f32, f32)>,
    owner: Option<(NodeId, u32)>,
    /// The frame the keys act on.
    pub cursor: u64,
    /// A drag on a curve: true for y, and where the pointer has it now.
    drag: Option<(bool, u64, f32)>,
}

fn keys_of(app: &WeaveApp, node: NodeId) -> Vec<Key> {
    parse_keys(&app.session.document().graph.node(node).and_then(|n| n.texts.get("keys").cloned()).unwrap_or_default())
}

fn write_keys(app: &mut WeaveApp, node: NodeId, keys: &[Key]) {
    app.apply(Command::SetText { id: node, key: "keys".into(), value: Some(keys_text(keys)) });
}

/// Sets track `track`'s correction at `frame`, keeping its other keys.
fn set_key(app: &mut WeaveApp, node: NodeId, track: u32, frame: u64, dx: f64, dy: f64) {
    let mut keys = keys_of(app, node);
    keys.retain(|k| (k.track, k.frame) != (track, frame));
    keys.push(Key { track, frame, dx: dx.clamp(-2.0, 2.0), dy: dy.clamp(-2.0, 2.0) });
    write_keys(app, node, &keys);
    app.status = tlf!("Track {id} corrected at frame {frame}", id = track, frame = frame);
}

/// The Track Curves section.
pub fn show(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    crate::track_errors::heading(ui, tl!("Track Curves"), &pal);
    let graph = &app.session.document().graph;
    let node = app.selected.filter(|id| graph.node(*id).is_some_and(|n| n.kind == KIND)).or_else(|| graph.nodes().find(|n| n.kind == KIND).map(|n| n.id));
    let pick = app.ui.track.pick;
    let Some(node) = node else {
        ui.label(egui::RichText::new(tl!("Add Track Corrections after a tracker to correct its tracks by hand on curves.")).color(pal.weak));
        let layer = pick.and_then(|p| crate::footage::layers(app).into_iter().find(|l| l.points.iter().any(|q| q.0 == p)));
        let tip = tl!("Adds a Track Corrections node fed by the picked track's tracker; wire its output on to what used the tracker");
        if ui.add_enabled(layer.is_some(), egui::Button::new(tl!("Add Track Corrections"))).on_hover_text(tip).clicked()
            && let Some(l) = layer
        {
            let port = u16::try_from(l.port).unwrap_or(0);
            let pos = app.graph.next_pos(app.session.document().graph.node_count());
            if let Some(spec) = weavecraft_nodes::spec(KIND, pos)
                && let Some(weavecraft_engine::Applied::Node(id)) = app.apply(Command::AddWired {
                    node: spec,
                    wire: NewWire::FromOutput { from: Socket { node: l.node, port }, port: 0 },
                    parent: app.session.document().graph.parent_of(l.node).flatten(),
                })
            {
                app.selected = Some(id);
                app.status = tl!("Track Corrections added; wire its output on to what used the tracker").to_string();
            }
        }
        return;
    };
    let Some(track) = pick else {
        ui.label(egui::RichText::new(tl!("Pick a track in the footage to see its curves.")).color(pal.weak));
        return;
    };
    // record the corrected place of the picked track as the graph plays
    let frame = app.runner.output(node, 1).and_then(|v| v.control()).filter(|f| f.is_finite() && *f >= 0.0).map(|f| f as u64);
    let place = match app.runner.output(node, 0) {
        Some(weavecraft_nodes::Value::Track(t)) => t.points.iter().find(|q| q.id == track).map(|q| (q.x, q.y)),
        _ => None,
    };
    let c = &mut app.ui.track.curves;
    if c.owner != Some((node, track)) {
        c.owner = Some((node, track));
        c.history.clear();
        c.drag = None;
    }
    if let (Some(f), Some(p)) = (frame, place) {
        c.history.insert(f, p);
        while c.history.len() > MAX_HISTORY {
            c.history.pop_first();
        }
        if app.playing {
            c.cursor = f;
        }
    }
    let all = keys_of(app, node);
    let mine: Vec<Key> = all.iter().copied().filter(|k| k.track == track).collect();
    let c = &mut app.ui.track.curves;
    if c.history.is_empty() && mine.is_empty() {
        ui.label(egui::RichText::new(tl!("No frames of this track yet. Press Play to run the graph.")).color(pal.weak));
        return;
    }
    let first = c.history.keys().next().copied().into_iter().chain(mine.first().map(|k| k.frame)).min().unwrap_or(0);
    let last = c.history.keys().next_back().copied().into_iter().chain(mine.last().map(|k| k.frame)).max().unwrap_or(first).max(first + 1);
    c.cursor = c.cursor.clamp(first, last);
    // the plot
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 140.0), Sense::click_and_drag());
    let label = tlf!("Curves of track {id}, frame {frame}", id = track, frame = c.cursor);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, label.clone()));
    let (lo, hi) = c.history.values().fold((f32::MAX, f32::MIN), |(lo, hi), (x, y)| (lo.min(*x).min(*y), hi.max(*x).max(*y)));
    let (lo, hi) = if lo <= hi { (lo - 0.02, hi + 0.02) } else { (0.0, 1.0) };
    let x_of = |f: u64| rect.left() + 4.0 + (f - first) as f32 / (last - first) as f32 * (rect.width() - 8.0);
    let f_of = |x: f32| first + (((x - rect.left() - 4.0) / (rect.width() - 8.0).max(1.0)).clamp(0.0, 1.0) * (last - first) as f32).round() as u64;
    let y_of = |v: f32| rect.bottom() - 4.0 - ((v - lo) / (hi - lo).max(1e-6)).clamp(0.0, 1.0) * (rect.height() - 8.0);
    let v_of = |y: f32| lo + (rect.bottom() - 4.0 - y) / (rect.height() - 8.0).max(1.0) * (hi - lo);
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, pal.sunken);
    for (which, colour) in [(false, pal.accent), (true, pal.warn)] {
        let pts: Vec<egui::Pos2> = c.history.iter().map(|(f, p)| pos2(x_of(*f), y_of(if which { p.1 } else { p.0 }))).collect();
        if pts.len() > 1 {
            painter.add(egui::Shape::line(pts, Stroke::new(1.5, colour)));
        }
    }
    let small = egui::TextStyle::Small.resolve(ui.style());
    painter.text(rect.left_top() + vec2(6.0, 4.0), egui::Align2::LEFT_TOP, tl!("X"), small.clone(), pal.accent);
    painter.text(rect.left_top() + vec2(20.0, 4.0), egui::Align2::LEFT_TOP, tl!("Y"), small.clone(), pal.warn);
    for k in &mine {
        if let Some(p) = c.history.get(&k.frame) {
            for v in [p.0, p.1] {
                let at = pos2(x_of(k.frame), y_of(v));
                painter.add(egui::Shape::convex_polygon(
                    vec![at + vec2(0.0, -4.0), at + vec2(4.0, 0.0), at + vec2(0.0, 4.0), at + vec2(-4.0, 0.0)],
                    pal.text,
                    Stroke::NONE,
                ));
            }
        }
    }
    painter.line_segment([pos2(x_of(c.cursor), rect.top()), pos2(x_of(c.cursor), rect.bottom())], Stroke::new(1.0, pal.line));
    // the pointer: a click moves the cursor, a drag on a curve sets a key
    let mut commit: Option<(u64, bool, f32)> = None;
    if let Some(p) = resp.interact_pointer_pos() {
        let f = f_of(p.x);
        c.cursor = f;
        if resp.drag_started() {
            let near_y = c.history.get(&f).is_some_and(|q| (y_of(q.1) - p.y).abs() < (y_of(q.0) - p.y).abs());
            c.drag = Some((near_y, f, v_of(p.y)));
        }
        if let Some((y, _, _)) = c.drag {
            c.drag = Some((y, f, v_of(p.y)));
        }
    }
    if let Some((y, f, v)) = c.drag {
        painter.circle_stroke(pos2(x_of(f), y_of(v)), 5.0, Stroke::new(2.0, pal.text));
        if resp.drag_stopped() || !resp.dragged() {
            commit = Some((f, y, v));
            c.drag = None;
        }
    }
    // the keys, while the curves have the focus
    let (mut nudge, mut delete) = ((0.0f64, 0.0f64), false);
    if resp.has_focus() {
        let id = resp.id;
        let filter = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() };
        ui.memory_mut(|m| m.set_focus_lock_filter(id, filter));
        ui.input_mut(|i| {
            if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight) {
                c.cursor = (c.cursor + 1).min(last);
            }
            if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft) {
                c.cursor = c.cursor.saturating_sub(1).max(first);
            }
            for (m, k, d) in [
                (egui::Modifiers::NONE, egui::Key::ArrowUp, (-NUDGE, 0.0)),
                (egui::Modifiers::NONE, egui::Key::ArrowDown, (NUDGE, 0.0)),
                (egui::Modifiers::SHIFT, egui::Key::ArrowUp, (0.0, -NUDGE)),
                (egui::Modifiers::SHIFT, egui::Key::ArrowDown, (0.0, NUDGE)),
            ] {
                if i.consume_key(m, k) {
                    nudge = d;
                }
            }
            delete = i.consume_key(egui::Modifiers::NONE, egui::Key::Delete);
        });
    }
    let cursor = c.cursor;
    let here = c.history.get(&cursor).copied();
    let now = offset(&mine, cursor);
    let text = match here {
        Some(p) => tlf!(
            "Frame {frame}: x {x}, y {y}; correction {dx}, {dy}",
            frame = cursor,
            x = format!("{:.4}", p.0),
            y = format!("{:.4}", p.1),
            dx = format!("{:+.4}", now.0),
            dy = format!("{:+.4}", now.1)
        ),
        None => tlf!("Frame {frame}: correction {dx}, {dy}", frame = cursor, dx = format!("{:+.4}", now.0), dy = format!("{:+.4}", now.1)),
    };
    ui.label(egui::RichText::new(text).color(pal.text));
    if let Some((f, y, v)) = commit {
        // the key moves the track so the curve passes where it was let go
        let shown = c_place(app, f);
        let at = offset(&mine, f);
        if let Some(p) = shown {
            let (dx, dy) = if y { (at.0, at.1 + f64::from(v - p.1)) } else { (at.0 + f64::from(v - p.0), at.1) };
            set_key(app, node, track, f, dx, dy);
        }
    }
    if nudge != (0.0, 0.0) {
        set_key(app, node, track, cursor, now.0 + nudge.0, now.1 + nudge.1);
    }
    if delete && mine.iter().any(|k| k.frame == cursor) {
        let rest: Vec<Key> = all.into_iter().filter(|k| (k.track, k.frame) != (track, cursor)).collect();
        write_keys(app, node, &rest);
        app.status = tlf!("Key at frame {frame} removed", frame = cursor);
    }
}

/// The recorded place of the curves' track at `frame`.
fn c_place(app: &WeaveApp, frame: u64) -> Option<(f32, f32)> {
    app.ui.track.curves.history.get(&frame).copied()
}

#[cfg(test)]
pub(crate) fn record(app: &mut WeaveApp, node: NodeId, track: u32, frames: &[(u64, (f32, f32))]) {
    let c = &mut app.ui.track.curves;
    c.owner = Some((node, track));
    c.history.extend(frames.iter().copied());
}
