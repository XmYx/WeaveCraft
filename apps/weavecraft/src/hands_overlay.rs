//! What Hands mode draws over the window: the strip that says what a gesture would do now, the
//! hands as light skeletons with their cursors, the rings of holds, the ghosts of things about to
//! exist, the zones drawn in the air and the camera inset.
//!
//! Everything a hand is about to change shows first: a grey copy where a moved node was, a dashed
//! outline for a zone or a copy, a ring that fills before a guarded gesture acts. A shape and a
//! ring carry each state, so colour is never the only cue. Colours come from the theme: the hands
//! wear its focus colour, holds its warning colour, cancel and the bin its error colour.

use egui::{Align2, Context, FontId, Id, LayerId, Order, Painter, Pos2, Rect, Shape as Draw, Stroke, pos2, vec2};
use weavecraft_graph::HandsSetting;
use weavecraft_vision::hands::BONES;

use crate::actions::Action;
use crate::app::WeaveApp;
use crate::gestures::Id as Gesture;
use crate::hands::{Shown, stage};
use crate::hands_reader::{Chip, CursorState, ZoneShape};
use crate::theme::Palette;

/// The camera inset's size.
const INSET: egui::Vec2 = vec2(190.0, 118.0);
/// Seconds a drawn trail takes to fade.
const TRAIL_FADE: f64 = 1.5;
/// Text sizes that read on a projector.
const BIG: f32 = 20.0;
const MID: f32 = 16.0;

fn arc(centre: Pos2, radius: f32, from: f32, to: f32) -> Vec<Pos2> {
    let steps = (((to - from).abs() * 10.0).ceil() as usize).clamp(2, 96);
    (0..=steps)
        .map(|i| {
            let a = from + (to - from) * i as f32 / steps as f32;
            // angles run clockwise from twelve o'clock
            centre + vec2(a.sin(), -a.cos()) * radius
        })
        .collect()
}

/// A hold's ring: a faint whole circle and the part that has filled.
fn ring(p: &Painter, pal: &Palette, at: Pos2, radius: f32, progress: f32) {
    p.circle_stroke(at, radius, Stroke::new(4.0, pal.warn.gamma_multiply(0.25)));
    if progress > 0.0 {
        p.add(Draw::line(arc(at, radius, 0.0, progress.clamp(0.0, 1.0) * std::f32::consts::TAU), Stroke::new(4.0, pal.warn)));
    }
}

fn dashed(p: &Painter, points: &[Pos2], stroke: Stroke) {
    p.extend(Draw::dashed_line(points, stroke, 7.0, 5.0));
}

fn dashed_rect(p: &Painter, r: Rect, stroke: Stroke) {
    dashed(p, &[r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()], stroke);
}

fn ellipse(centre: Pos2, rx: f32, ry: f32) -> Vec<Pos2> {
    (0..=64).map(|i| i as f32 / 64.0 * std::f32::consts::TAU).map(|a| centre + vec2(a.cos() * rx, a.sin() * ry)).collect()
}

/// A hand's skeleton; `place` puts a point of the camera view on the screen.
fn skeleton(p: &Painter, pal: &Palette, s: &Shown, place: impl Fn([f32; 2]) -> Pos2, alpha: f32, weight: f32) {
    let bone = Stroke::new(weight, pal.focus.gamma_multiply(alpha));
    for (a, b) in BONES {
        if let (Some(a), Some(b)) = (s.points.get(a), s.points.get(b)) {
            p.line_segment([place(*a), place(*b)], bone);
        }
    }
    for (i, q) in s.points.iter().enumerate() {
        let tip = weavecraft_vision::hands::joint::TIPS.contains(&i);
        let (r, c) = if tip { (weight * 1.7, pal.text) } else { (weight * 1.1, pal.focus) };
        p.circle_filled(place(*q), r, c.gamma_multiply(alpha));
    }
}

/// The cursor of a hand, by what the hand is doing.
fn cursor(p: &Painter, pal: &Palette, at: Pos2, state: CursorState, alpha: f32) {
    let hand = pal.text.gamma_multiply(alpha);
    let glow = pal.focus.gamma_multiply(alpha);
    match state {
        CursorState::Hover => {
            p.circle_stroke(at, 13.0, Stroke::new(2.0, hand));
            p.circle_filled(at, 2.5, hand);
        }
        CursorState::Pinch | CursorState::Hold | CursorState::Drag => {
            p.circle_stroke(at, 10.0, Stroke::new(2.5, glow));
            p.circle_filled(at, 5.5, hand);
        }
        CursorState::Clutch => {
            dashed(p, &arc(at, 13.0, 0.0, std::f32::consts::TAU), Stroke::new(2.0, glow));
            // a small padlock: colour is not the only cue
            p.rect_filled(Rect::from_center_size(at + vec2(0.0, 2.0), vec2(10.0, 8.0)), 1.5, glow);
            p.add(Draw::line(arc(at + vec2(0.0, -2.0), 3.0, -std::f32::consts::FRAC_PI_2, std::f32::consts::FRAC_PI_2), Stroke::new(1.6, glow)));
        }
        CursorState::Lost => {
            p.extend(Draw::dashed_line(&arc(at, 13.0, 0.0, std::f32::consts::TAU), Stroke::new(2.0, pal.weak.gamma_multiply(alpha)), 2.0, 5.0));
            p.circle_filled(at, 2.5, pal.weak.gamma_multiply(alpha));
        }
        CursorState::Cancel => {
            let bad = pal.bad.gamma_multiply(alpha);
            p.circle_stroke(at, 13.0, Stroke::new(2.2, bad));
            p.line_segment([at + vec2(-5.0, -5.0), at + vec2(5.0, 5.0)], Stroke::new(2.2, bad));
            p.line_segment([at + vec2(5.0, -5.0), at + vec2(-5.0, 5.0)], Stroke::new(2.2, bad));
        }
    }
}

/// The Hand Zone a node stands for, from its parameters.
fn zone_of(node: &weavecraft_graph::Node) -> Option<ZoneShape> {
    if node.kind != weavecraft_nodes::hands::HAND_ZONE {
        return None;
    }
    let def = weavecraft_nodes::def(&node.kind)?;
    let v = |key: &str| node.params.get(key).copied().or_else(|| def.params.iter().find(|p| p.key == key).map(|p| p.default)).unwrap_or(0.0) as f32;
    Some(if v("kind") >= 0.5 {
        ZoneShape::String { a: [v("x"), v("y")], b: [v("x2"), v("y2")] }
    } else {
        ZoneShape::Region { centre: [v("x"), v("y")], radius: [v("rx"), v("ry")] }
    })
}

/// The name of a MIDI note number ("C4").
fn note_name(note: f64) -> String {
    const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    let n = note.round().clamp(0.0, 127.0) as usize;
    format!("{}{}", NAMES.get(n % 12).copied().unwrap_or("C"), n as i32 / 12 - 1)
}

fn zone(p: &Painter, pal: &Palette, screen: Rect, z: ZoneShape, name: &str, ghost: Option<f32>) {
    let color = if ghost.is_some() { pal.focus } else { pal.focus.gamma_multiply(0.45) };
    let font = FontId::proportional(MID);
    match z {
        ZoneShape::Region { centre, radius } => {
            let c = stage(screen, centre);
            let pts = ellipse(c, radius[0] * screen.width(), radius[1] * screen.height());
            if ghost.is_some() {
                p.add(Draw::convex_polygon(pts.clone(), pal.focus.gamma_multiply(0.12), Stroke::NONE));
                dashed(p, &pts, Stroke::new(3.0, color));
            } else {
                p.add(Draw::line(pts, Stroke::new(2.0, color)));
            }
            p.text(c, Align2::CENTER_CENTER, name, font, color);
            if let Some(progress) = ghost {
                ring(p, pal, c + vec2(0.0, 34.0), 16.0, progress);
            }
        }
        ZoneShape::String { a, b } => {
            let (pa, pb) = (stage(screen, a), stage(screen, b));
            if ghost.is_some() {
                dashed(p, &[pa, pb], Stroke::new(3.0, color));
            } else {
                p.line_segment([pa, pb], Stroke::new(2.0, color));
            }
            p.circle_filled(pa, 5.0, color);
            p.circle_filled(pb, 5.0, color);
            let middle = pos2((pa.x + pb.x) * 0.5, (pa.y + pb.y) * 0.5);
            let note = note_name(weavecraft_nodes::hands::note_of(f64::from((b[0] - a[0]).hypot(b[1] - a[1]))));
            p.text(middle + vec2(0.0, -16.0), Align2::CENTER_BOTTOM, format!("{name} {note}"), font, color);
            if let Some(progress) = ghost {
                ring(p, pal, middle + vec2(0.0, 26.0), 16.0, progress);
            }
        }
    }
}

/// The strip under the bars: what a gesture would do now, the lock, and the transport chips a
/// pinch holds. They are ordinary buttons too, for the mouse and the keyboard.
fn strip(app: &mut WeaveApp, ctx: &Context, screen: Rect) {
    let pal = app.theme.palette(app.light);
    let state = if app.hands.reader.awake {
        tl!("awake")
    } else if app.hands.problem.is_some() {
        tl!("no tracker")
    } else {
        tl!("asleep")
    };
    let locked = app.hands.reader.show_lock;
    let mode = if locked { tl!("Show lock") } else { tl!("Edit") };
    let text = tlf!("Hands · {state} · {mode}", state = state, mode = mode);
    let top = screen.top() + crate::app::TOP_BAR_H + crate::app::TOOLBAR_H + 8.0;
    let mut picked = None;
    let mut chips = Vec::new();
    egui::Area::new(Id::unique("weavecraft-hands-strip")).order(Order::Foreground).pivot(Align2::CENTER_TOP).fixed_pos(pos2(screen.center().x, top)).show(
        ctx,
        |ui| {
            let edge = if locked { Stroke::new(2.0, pal.focus) } else { Stroke::new(1.0, pal.line) };
            egui::Frame::new().fill(pal.chrome).stroke(edge).corner_radius(8.0).inner_margin(egui::Margin::symmetric(12, 6)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let colour = if locked { pal.focus } else { pal.text };
                    ui.label(egui::RichText::new(text).size(MID).strong().color(colour));
                    let lock = ui.selectable_label(locked, egui::RichText::new(tl!("Lock")).size(MID)).on_hover_text(Action::ShowLock.tip(app, ui.ctx()));
                    if lock.clicked() {
                        picked = Some(Action::ShowLock);
                    }
                    let play = if app.playing { tl!("Hold to stop") } else { tl!("Hold to play") };
                    for (chip, label, action) in [(Chip::Play, play, Action::PlayStop), (Chip::Rewind, tl!("Hold to rewind"), Action::Rewind)] {
                        let b = ui
                            .add(egui::Button::new(egui::RichText::new(label).size(MID)).min_size(vec2(120.0, 34.0)))
                            .on_hover_text(tl!("By hand: pinch and hold for a second. A click or Enter acts at once."));
                        chips.push((chip, b.rect));
                        if b.clicked() {
                            picked = Some(action);
                        }
                    }
                });
            });
        },
    );
    for (chip, rect) in chips {
        app.hands.note_chip(chip, rect);
    }
    if let Some(a) = picked {
        app.act(ctx, a);
    }
}

fn inset(p: &Painter, pal: &Palette, app: &WeaveApp, setting: &HandsSetting, screen: Rect) {
    let r = Rect::from_min_size(pos2(screen.left() + 12.0, screen.bottom() - INSET.y - 40.0), INSET);
    p.rect_filled(r, 8.0, pal.sunken.gamma_multiply(0.94));
    p.rect_stroke(r, 8.0, Stroke::new(1.0, pal.line), egui::StrokeKind::Inside);
    let b = setting.work_box;
    let at = |v: [f32; 2]| r.min + vec2(v[0] * r.width(), v[1] * r.height());
    dashed_rect(p, Rect::from_min_max(at([b[0], b[1]]), at([b[2], b[3]])), Stroke::new(1.2, pal.focus.gamma_multiply(0.6)));
    for s in &app.hands.shown {
        let alpha = if s.unseen > 0.0 { 0.35 } else { s.score.clamp(0.3, 1.0) };
        skeleton(p, pal, s, at, alpha, 1.4);
    }
    let line = match &app.hands.problem {
        Some(_) => tl!("no tracker").to_string(),
        None => tlf!("{rate} a second · {ms} ms", rate = format!("{:.0}", app.hands.rate), ms = format!("{:.0}", app.hands.took_ms)),
    };
    p.text(r.left_bottom() + vec2(6.0, -5.0), Align2::LEFT_BOTTOM, line, FontId::monospace(11.0), pal.weak);
}

/// Hands mode's drawing, once a frame after everything else.
pub fn show(app: &mut WeaveApp, ctx: &Context, screen: Rect) {
    if !app.hands.on {
        return;
    }
    let pal = app.theme.palette(app.light);
    let setting = app.hands_setting();
    strip(app, ctx, screen);
    let p = ctx.layer_painter(LayerId::new(Order::Foreground, Id::unique("weavecraft-hands-overlay")));
    let awake = app.hands.awake();
    let fade = if app.hands.mouse_has_it() { 0.25 } else { 1.0 };
    let now = app.hands.now();

    // the performer is seen: a soft light at the bottom edge under each hand
    for s in &app.hands.shown {
        let x = screen.left() + s.points.first().map_or(0.5, |w| w[0]).clamp(0.0, 1.0) * screen.width();
        for (radius, alpha) in [(54.0, 0.06), (36.0, 0.1), (20.0, 0.16)] {
            p.circle_filled(pos2(x, screen.bottom() - 4.0), radius, pal.focus.gamma_multiply(alpha));
        }
    }
    if setting.skeleton {
        inset(&p, &pal, app, &setting, screen);
    }

    // zones already in the document, faint, with their names
    if awake {
        for n in app.session.document().graph.nodes() {
            if let Some(z) = zone_of(n) {
                zone(&p, &pal, screen, z, &n.name, None);
            }
        }
    }
    let seen = app.hands.seen();
    if awake {
        // a held node: the grey copy where it was, and the bin it can be thrown in
        if let (Some(id), Some(canvas)) = (seen.dragging, seen.graph) {
            let drawn = seen.nodes.iter().find(|n| n.id == id).map(|n| n.rect);
            let was = app.session.document().graph.node(id).map(|n| canvas.min + app.graph.pan + vec2(n.pos[0], n.pos[1]) * app.graph.zoom);
            if let (Some(drawn), Some(was)) = (drawn, was) {
                dashed_rect(&p, Rect::from_min_size(was, drawn.size()), Stroke::new(1.5, pal.weak));
            }
            let bin = Rect::from_center_size(pos2(canvas.center().x, canvas.bottom() - 52.0), vec2(240.0, 72.0));
            p.rect_filled(bin, 10.0, pal.bad.gamma_multiply(0.14));
            dashed_rect(&p, bin, Stroke::new(2.0, pal.bad));
            p.text(bin.center(), Align2::CENTER_CENTER, tl!("Bin: hold here to delete"), FontId::proportional(MID), pal.bad);
        }
        if let Some((id, at)) = app.hands.reader.copying
            && let Some(n) = seen.nodes.iter().find(|n| n.id == id)
        {
            let r = Rect::from_center_size(at, n.rect.size());
            p.rect_filled(r, 6.0, pal.focus.gamma_multiply(0.12));
            dashed_rect(&p, r, Stroke::new(2.0, pal.focus));
            p.text(r.center(), Align2::CENTER_CENTER, tl!("Copy"), FontId::proportional(MID), pal.focus);
        }
        // the stroke in the air, fresh where the pen is and fading behind it
        let trail = &app.hands.reader.trail;
        if let Some((first, _)) = trail.first() {
            if !setting.reduce_motion {
                for (a, b) in trail.iter().zip(trail.iter().skip(1)) {
                    let age = ((now - b.1) / TRAIL_FADE).clamp(0.0, 1.0) as f32;
                    p.line_segment([stage(screen, a.0), stage(screen, b.0)], Stroke::new(5.0, pal.focus.gamma_multiply(1.0 - 0.75 * age)));
                }
            }
            // the start, to come back to: reaching it closes the loop
            p.circle_stroke(stage(screen, *first), 16.0, Stroke::new(2.0, pal.warn));
            if let Some((last, _)) = trail.last() {
                p.circle_filled(stage(screen, *last), 5.0, pal.text);
            }
        }
        if let Some((z, progress)) = app.hands.reader.ghost {
            zone(&p, &pal, screen, z, tl!("Hand Zone"), Some(progress));
        }
        // the dial of a parameter being turned
        if let (Some((at, precision)), Some(turn)) = (app.hands.reader.dial, &app.hands.turning) {
            let (value, start) = turn.places();
            let sweep = 0.75 * std::f32::consts::PI;
            for (radius, alpha) in [(120.0, 0.25), (240.0, 0.15)] {
                dashed(&p, &arc(at, radius, 0.0, std::f32::consts::TAU), Stroke::new(1.0, pal.weak.gamma_multiply(alpha)));
            }
            p.circle_filled(at, 58.0, pal.chrome.gamma_multiply(0.92));
            p.add(Draw::line(arc(at, 50.0, -sweep, sweep), Stroke::new(6.0, pal.line)));
            p.add(Draw::line(arc(at, 50.0, -sweep, -sweep + 2.0 * sweep * value), Stroke::new(6.0, pal.focus)));
            let tick = -sweep + 2.0 * sweep * start;
            p.line_segment([at + vec2(tick.sin(), -tick.cos()) * 40.0, at + vec2(tick.sin(), -tick.cos()) * 60.0], Stroke::new(3.0, pal.weak));
            p.text(at + vec2(0.0, -6.0), Align2::CENTER_CENTER, format!("{:.3}", turn.value), FontId::proportional(BIG), pal.text);
            p.text(at + vec2(0.0, 18.0), Align2::CENTER_CENTER, format!("×{precision:.2}"), FontId::monospace(12.0), pal.warn);
            p.text(at + vec2(0.0, 78.0), Align2::CENTER_CENTER, &turn.label, FontId::proportional(MID), pal.text);
        }
        // the hands themselves: a light skeleton with the cursor on its pinch point or fingertip
        let height = screen.height() * 0.55;
        let width = height * app.hands.aspect();
        for s in app.hands.shown.iter().filter(|s| s.in_box) {
            let state = app.hands.reader.cursor_state(s.id);
            let alpha = fade * if s.unseen > 0.0 { 0.35 } else { s.score.clamp(0.3, 1.0) };
            let place = |q: [f32; 2]| s.cursor + vec2((q[0] - s.anchor[0]) * width, (q[1] - s.anchor[1]) * height);
            skeleton(&p, &pal, s, place, alpha * 0.9, 2.6);
            cursor(&p, &pal, s.cursor, state, alpha);
        }
    }
    for g in &app.hands.reader.rings {
        let radius = match g.what {
            Gesture::Wake | Gesture::ShowLock => 44.0,
            _ => 20.0,
        };
        ring(&p, &pal, g.at, radius, g.progress);
    }
    if let Some((text, _)) = &app.hands.toast {
        let font = FontId::proportional(BIG);
        let galley = p.layout_no_wrap(text.clone(), font, pal.text);
        let r = Rect::from_center_size(pos2(screen.center().x, screen.bottom() - 70.0), galley.size() + vec2(28.0, 14.0));
        p.rect_filled(r, r.height() * 0.5, pal.chrome.gamma_multiply(0.95));
        p.rect_stroke(r, r.height() * 0.5, Stroke::new(1.0, pal.line), egui::StrokeKind::Inside);
        p.galley(r.center() - galley.size() * 0.5, galley, pal.text);
    }
    // the bin is a target only while a node is held
    let bin = seen
        .graph
        .filter(|_| awake && seen.dragging.is_some())
        .map(|canvas| Rect::from_center_size(pos2(canvas.center().x, canvas.bottom() - 52.0), vec2(240.0, 72.0)));
    if let Some(bin) = bin {
        app.hands.note_bin(bin);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_are_named_and_an_arc_starts_at_twelve_and_runs_clockwise() {
        assert_eq!(note_name(60.0), "C4");
        assert_eq!(note_name(69.0), "A4");
        assert_eq!(note_name(f64::NAN), "C-1");
        let a = arc(pos2(100.0, 100.0), 10.0, 0.0, std::f32::consts::FRAC_PI_2);
        let (first, last) = (a[0], a[a.len() - 1]);
        assert!((first.x - 100.0).abs() < 0.01 && (first.y - 90.0).abs() < 0.01, "{first:?}");
        assert!((last.x - 110.0).abs() < 0.01 && (last.y - 100.0).abs() < 0.01, "{last:?}");
    }
}
