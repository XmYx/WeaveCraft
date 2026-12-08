//! The Perform panel's control styles beside the fader: a knob, a momentary button, a latching
//! toggle and a two-way pad. Each one moves its target live while it is played and leaves one undo
//! step when it is let go (or per key press), as the fader does.

use egui::{Rect, Sense, Stroke, Ui, pos2, vec2};
use weavecraft_engine::Command;
use weavecraft_graph::{PerformControl, PerformSource};

use super::{Shown, commit, control_menu, from_unit, key_step, live, lock_arrows, missing, number, shown, shown_source, to_unit};
use crate::app::WeaveApp;

/// The frame, name and value every style draws first.
fn frame(app: &WeaveApp, ui: &Ui, rect: Rect, focused: bool, name: &str, value: &str) {
    let pal = app.theme.palette(app.light);
    let p = ui.painter();
    p.rect_filled(rect, 6.0, pal.raised);
    let ring = if focused { Stroke::new(2.0, pal.focus) } else { Stroke::new(1.0, pal.line) };
    p.rect_stroke(rect, 6.0, ring, egui::StrokeKind::Inside);
    let body = egui::TextStyle::Body.resolve(ui.style());
    let big = egui::FontId::proportional(20.0);
    p.text(rect.left_top() + vec2(10.0, 8.0), egui::Align2::LEFT_TOP, name, body, pal.text);
    p.text(rect.right_top() + vec2(-10.0, 6.0), egui::Align2::RIGHT_TOP, value, big, pal.text);
}

/// A rotary knob: drag up or down, or focus it and use the arrow keys, Page Up and Down, Home
/// and End.
pub(super) fn knob(app: &mut WeaveApp, ui: &mut Ui, i: usize, count: usize, c: &PerformControl, w: f32, cmds: &mut Vec<Command>) {
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 120.0), Sense::click_and_drag());
    app.hands.note_play(rect);
    let Some(s) = shown(app, c) else {
        missing(app, ui, i, rect, &resp, cmds);
        return;
    };
    let mut u = app.ui.perform.drag.filter(|(k, _)| *k == i).map_or_else(|| to_unit(s.value, s.min, s.max, s.log), |(_, u)| u);
    if resp.dragged() {
        // up turns it up; a full turn is 150 points of travel
        u = (u - f64::from(resp.drag_delta().y) / 150.0).clamp(0.0, 1.0);
        resp.request_focus();
        live(app, &c.source, from_unit(u, s.min, s.max, s.log));
        app.ui.perform.drag = Some((i, u));
    }
    if resp.drag_stopped() {
        app.ui.perform.drag = None;
        cmds.push(commit(&c.source, from_unit(u, s.min, s.max, s.log)));
    }
    if resp.has_focus() {
        lock_arrows(ui, &resp);
        if let Some(to) = key_step(ui, u) {
            u = to;
            cmds.push(commit(&c.source, from_unit(u, s.min, s.max, s.log)));
        }
    }
    let value = from_unit(u, s.min, s.max, s.log);
    let a11y = tlf!("{name}, perform control", name = s.name);
    resp.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Slider, true, a11y.clone());
        info.value = Some(value);
        info
    });
    frame(app, ui, rect, resp.has_focus(), &s.name, &number(value));
    let pal = app.theme.palette(app.light);
    let r = ((rect.height() - 44.0) / 2.0).min(rect.width() / 2.0 - 12.0).max(8.0);
    let centre = pos2(rect.center().x, rect.bottom() - 10.0 - r);
    // the sweep runs clockwise from the lower left to the lower right, three quarters of a turn
    let start = std::f32::consts::PI * 0.75;
    let sweep = std::f32::consts::PI * 1.5;
    let at = |t: f32| {
        let a = start + sweep * t;
        centre + vec2(a.cos(), a.sin()) * r
    };
    let arc = |to: f32| (0..=32).map(|k| at(to * k as f32 / 32.0)).collect::<Vec<_>>();
    let p = ui.painter();
    p.add(egui::Shape::line(arc(1.0), Stroke::new(5.0, pal.sunken)));
    p.add(egui::Shape::line(arc(u as f32), Stroke::new(5.0, pal.accent)));
    p.line_segment([centre, at(u as f32)], Stroke::new(3.0, pal.text));
    let resp = resp.on_hover_text(tl!("Drag up or down, or focus and use the arrow keys, Page Up and Down, Home and End"));
    control_menu(app, ui, &resp, i, count, c, cmds);
}

/// A momentary button: held down (by the pointer, Space or Enter) its target is at the top of its
/// range; let go, at the bottom. Letting go is the undo step.
pub(super) fn button(app: &mut WeaveApp, ui: &mut Ui, i: usize, count: usize, c: &PerformControl, w: f32, cmds: &mut Vec<Command>) {
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 72.0), Sense::click());
    app.hands.note_play(rect);
    let Some(s) = shown(app, c) else {
        missing(app, ui, i, rect, &resp, cmds);
        return;
    };
    let keys = resp.has_focus() && ui.input(|k| k.key_down(egui::Key::Space) || k.key_down(egui::Key::Enter));
    let down = resp.is_pointer_button_down_on() || keys;
    let was = app.ui.perform.held == Some(i);
    if down && !was {
        resp.request_focus();
        app.ui.perform.held = Some(i);
        live(app, &c.source, s.max);
    } else if !down && was {
        app.ui.perform.held = None;
        if s.value == s.min {
            // the document already rests at the bottom: only the sound comes back
            live(app, &c.source, s.min);
        } else {
            cmds.push(commit(&c.source, s.min));
        }
    }
    let value = if down { s.max } else { s.value };
    let a11y = tlf!("{name}, perform control", name = s.name);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, a11y.clone()));
    frame(app, ui, rect, resp.has_focus(), &s.name, &number(value));
    let pal = app.theme.palette(app.light);
    let pad = Rect::from_min_max(pos2(rect.left() + 10.0, rect.bottom() - 30.0), pos2(rect.right() - 10.0, rect.bottom() - 10.0));
    ui.painter().rect_filled(pad, 4.0, if down { pal.accent } else { pal.sunken });
    let small = egui::TextStyle::Small.resolve(ui.style());
    let state = if down { tl!("Held").to_string() } else { tl!("Hold").to_string() };
    ui.painter().text(pad.center(), egui::Align2::CENTER_CENTER, state, small, pal.text);
    let resp = resp.on_hover_text(tl!("Hold it down, or focus it and hold Space or Enter"));
    control_menu(app, ui, &resp, i, count, c, cmds);
}

/// A latching toggle: a click, Space or Enter flips its target between the bottom and the top
/// of its range, one undo step each.
pub(super) fn toggle(app: &mut WeaveApp, ui: &mut Ui, i: usize, count: usize, c: &PerformControl, w: f32, cmds: &mut Vec<Command>) {
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 72.0), Sense::click());
    app.hands.note_play(rect);
    let Some(s) = shown(app, c) else {
        missing(app, ui, i, rect, &resp, cmds);
        return;
    };
    let mut on = to_unit(s.value, s.min, s.max, s.log) >= 0.5;
    if resp.clicked() {
        resp.request_focus();
        on = !on;
        let to = if on { s.max } else { s.min };
        live(app, &c.source, to);
        cmds.push(commit(&c.source, to));
    }
    let value = if on { s.max } else { s.min };
    let a11y = tlf!("{name}, perform control", name = s.name);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, a11y.clone()));
    frame(app, ui, rect, resp.has_focus(), &s.name, &number(value));
    let pal = app.theme.palette(app.light);
    let pad = Rect::from_min_max(pos2(rect.left() + 10.0, rect.bottom() - 30.0), pos2(rect.right() - 10.0, rect.bottom() - 10.0));
    ui.painter().rect_filled(pad, 4.0, if on { pal.accent } else { pal.sunken });
    let small = egui::TextStyle::Small.resolve(ui.style());
    // the state is written out, not shown by colour alone
    let state = if on { tl!("On").to_string() } else { tl!("Off").to_string() };
    ui.painter().text(pad.center(), egui::Align2::CENTER_CENTER, state, small, pal.text);
    let resp = resp.on_hover_text(tl!("Click, or focus it and press Space or Enter, to switch it"));
    control_menu(app, ui, &resp, i, count, c, cmds);
}

/// The commands that set a pad's two targets: one step when both are parameters of one node,
/// otherwise one command each.
fn commit_pair(x: &PerformSource, vx: f64, y: Option<(&PerformSource, f64)>, cmds: &mut Vec<Command>) {
    match (x, y) {
        (PerformSource::Param { node, key }, Some((PerformSource::Param { node: other, key: ykey }, vy))) if node == other => {
            cmds.push(Command::SetParams { id: *node, values: vec![(key.clone(), Some(vx)), (ykey.clone(), Some(vy))] });
        }
        _ => {
            cmds.push(commit(x, vx));
            if let Some((source, v)) = y {
                cmds.push(commit(source, v));
            }
        }
    }
}

/// A two-way pad: left and right move the control's target, up and down its Y target. Drag in
/// it, or focus it and use the arrow keys.
pub(super) fn pad(app: &mut WeaveApp, ui: &mut Ui, i: usize, count: usize, c: &PerformControl, w: f32, cmds: &mut Vec<Command>) {
    let side = (w - 20.0).clamp(80.0, 220.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, side + 40.0), Sense::click_and_drag());
    app.hands.note_play(rect);
    let Some(sx) = shown(app, c) else {
        missing(app, ui, i, rect, &resp, cmds);
        return;
    };
    let sy: Option<(&PerformSource, Shown)> = {
        let view: &WeaveApp = app;
        c.y.as_ref().and_then(|y| shown_source(view, y, "").map(|s| (y, s)))
    };
    let square = Rect::from_min_size(pos2(rect.center().x - side / 2.0, rect.top() + 32.0), vec2(side, side));
    let (mut ux, mut uy) = app.ui.perform.pad.filter(|(k, _, _)| *k == i).map_or_else(
        || (to_unit(sx.value, sx.min, sx.max, sx.log), sy.as_ref().map_or(0.0, |(_, s)| to_unit(s.value, s.min, s.max, s.log))),
        |(_, x, y)| (x, y),
    );
    let mut dragged = false;
    if (resp.dragged() || resp.clicked())
        && let Some(p) = resp.interact_pointer_pos()
    {
        ux = f64::from(((p.x - square.left()) / square.width().max(1.0)).clamp(0.0, 1.0));
        uy = f64::from(((square.bottom() - p.y) / square.height().max(1.0)).clamp(0.0, 1.0));
        dragged = true;
        resp.request_focus();
    }
    let values = |ux: f64, uy: f64| {
        let vx = from_unit(ux, sx.min, sx.max, sx.log);
        let vy = sy.as_ref().map(|(source, s)| (*source, from_unit(uy, s.min, s.max, s.log)));
        (vx, vy)
    };
    if dragged {
        let (vx, vy) = values(ux, uy);
        live(app, &c.source, vx);
        if let Some((source, v)) = vy {
            live(app, source, v);
        }
        app.ui.perform.pad = Some((i, ux, uy));
    }
    if resp.drag_stopped() || (resp.clicked() && dragged) {
        app.ui.perform.pad = None;
        let (vx, vy) = values(ux, uy);
        commit_pair(&c.source, vx, vy, cmds);
    }
    if resp.has_focus() {
        lock_arrows(ui, &resp);
        let step = 0.01;
        let moved = ui.input(|k| {
            let across = if k.key_pressed(egui::Key::ArrowRight) {
                step
            } else if k.key_pressed(egui::Key::ArrowLeft) {
                -step
            } else {
                0.0
            };
            let up = if k.key_pressed(egui::Key::ArrowUp) {
                step
            } else if k.key_pressed(egui::Key::ArrowDown) {
                -step
            } else {
                0.0
            };
            (across, up)
        });
        if moved != (0.0, 0.0) {
            ux = (ux + moved.0).clamp(0.0, 1.0);
            uy = (uy + moved.1).clamp(0.0, 1.0);
            let (vx, vy) = values(ux, uy);
            commit_pair(&c.source, vx, vy, cmds);
        }
    }
    let (vx, vy) = values(ux, uy);
    let name = match &sy {
        Some((_, s)) => format!("{} · {}", sx.name, s.name),
        None => tlf!("{name} · no up and down yet", name = sx.name),
    };
    let shown_value = match vy {
        Some((_, v)) => format!("{} · {}", number(vx), number(v)),
        None => number(vx),
    };
    let a11y = tlf!("{name}, perform control", name = name);
    resp.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Slider, true, a11y.clone());
        info.value = Some(vx);
        info
    });
    frame(app, ui, rect, resp.has_focus(), &name, &shown_value);
    let pal = app.theme.palette(app.light);
    let p = ui.painter();
    p.rect_filled(square, 4.0, pal.sunken);
    p.line_segment([pos2(square.center().x, square.top()), pos2(square.center().x, square.bottom())], Stroke::new(1.0, pal.line));
    p.line_segment([pos2(square.left(), square.center().y), pos2(square.right(), square.center().y)], Stroke::new(1.0, pal.line));
    let dot = pos2(square.left() + square.width() * ux as f32, square.bottom() - square.height() * uy as f32);
    p.circle_filled(dot, 8.0, pal.accent);
    p.circle_stroke(dot, 8.0, Stroke::new(2.0, pal.text));
    let resp = resp.on_hover_text(tl!("Drag in the pad, or focus it and use the arrow keys; right-click to choose what moves up and down"));
    control_menu(app, ui, &resp, i, count, c, cmds);
}
