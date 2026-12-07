//! The Notes pane's Chords mode: the notes inside chords (polyphonic detection), each one
//! selectable and editable on its own: pitch, level and the level of each of its overtones, with
//! hand corrections (reject, split, join, assign a note as an overtone of another) and undo.
//!
//! Click a note (or Tab to the canvas and use Left and Right) to select it. Up and Down move its
//! pitch a semitone (Shift: ten cents), R rejects or restores it, A assigns it as an overtone of
//! the note below it, Shift+A frees it.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use egui::{Key, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use weavecraft_spectral::notes::Edit;
use weavecraft_spectral::poly::{MAX_OVERTONES, Poly, PolyNote, PolyOp};

use crate::app::WeaveApp;
use crate::notes_view::note_name;

/// How many overtone sliders the inspector shows.
const SHOWN_OVERTONES: usize = 8;

enum Job {
    Detect(Receiver<Poly>),
    Render(Receiver<Vec<f32>>),
}

/// The chords editor's state.
#[derive(Default)]
pub struct PolyEditor {
    /// Edit the notes inside chords rather than one voice.
    pub chords: bool,
    pub poly: Option<Poly>,
    pub selected: Option<u32>,
    undo: Vec<PolyOp>,
    redo: Vec<PolyOp>,
    job: Option<Job>,
}

impl PolyEditor {
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// Applies a correction or edit as one undo step.
    pub fn apply(&mut self, op: &PolyOp) -> Result<(), String> {
        let p = self.poly.as_mut().ok_or_else(|| tl!("Detect the chord notes first").to_string())?;
        let inv = p.apply(op)?;
        self.undo.push(inv);
        if self.undo.len() > weavecraft_core::limits::MAX_UNDO {
            self.undo.remove(0);
        }
        self.redo.clear();
        if self.selected.is_some_and(|id| !p.notes.iter().any(|n| n.id == id)) {
            self.selected = p.notes.first().map(|n| n.id);
        }
        Ok(())
    }

    fn step(&mut self, back: bool) {
        let (from, to) = if back { (&mut self.undo, &mut self.redo) } else { (&mut self.redo, &mut self.undo) };
        let (Some(op), Some(p)) = (from.pop(), &mut self.poly) else { return };
        if let Ok(inv) = p.apply(&op) {
            to.push(inv);
        }
    }

    pub fn undo(&mut self) {
        self.step(true);
    }

    pub fn redo(&mut self) {
        self.step(false);
    }

    fn note(&self, id: u32) -> Option<&PolyNote> {
        self.poly.as_ref()?.notes.iter().find(|n| n.id == id)
    }

    /// The note `id` is most likely an overtone of: an active, unassigned note below it that
    /// sounds at the same time, whose frequency ratio to it is nearest a whole number.
    pub fn fundamental_of(&self, id: u32) -> Option<u32> {
        let p = self.poly.as_ref()?;
        let n = self.note(id)?;
        p.notes
            .iter()
            .filter(|m| m.id != id && m.active && m.owner.is_none() && m.pitch < n.pitch && m.start < n.end && n.start < m.end)
            .min_by(|a, b| {
                let off = |m: &PolyNote| {
                    let r = 2f64.powf((n.pitch - m.pitch) / 12.0);
                    (r - r.round()).abs()
                };
                off(a).total_cmp(&off(b))
            })
            .map(|m| m.id)
    }
}

/// The Chords mode's view, under the clip bar.
pub fn show(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    poll(app, ui);
    let Some(clip) = app.clip.clip.clone() else { return };
    let busy = app.poly.busy();
    ui.horizontal_wrapped(|ui| {
        if ui.add_enabled(!busy, egui::Button::new(tl!("Detect chord notes"))).clicked() {
            let (tx, rx) = channel();
            let c = clip.clone();
            if std::thread::Builder::new().name("chord-notes".into()).spawn(move || drop(tx.send(Poly::detect(&c.samples, c.sample_rate)))).is_ok() {
                app.poly.job = Some(Job::Detect(rx));
                app.clip.message = tl!("Detecting chord notes…").to_string();
            }
        }
        let has = app.poly.poly.is_some();
        if ui.add_enabled(!busy && has, egui::Button::new(tl!("Render chord edits"))).clicked()
            && let Some(p) = app.poly.poly.clone()
        {
            let (tx, rx) = channel();
            let c = clip.clone();
            if std::thread::Builder::new().name("chord-render".into()).spawn(move || drop(tx.send(p.render(&c.samples)))).is_ok() {
                app.poly.job = Some(Job::Render(rx));
                app.clip.message = tl!("Rendering chord edits…").to_string();
            }
        }
        if ui.add_enabled(!app.poly.undo.is_empty(), egui::Button::new(tl!("Undo chord edit"))).clicked() {
            app.poly.undo();
            app.clip.rendered = None;
        }
        if ui.add_enabled(!app.poly.redo.is_empty(), egui::Button::new(tl!("Redo chord edit"))).clicked() {
            app.poly.redo();
            app.clip.rendered = None;
        }
        if busy {
            ui.add(egui::Spinner::new());
        }
    });
    crate::notes_view::listen_row(app, ui);
    let Some(poly) = app.poly.poly.clone() else {
        ui.label(egui::RichText::new(tl!("Detect the chord notes to edit each note inside the chords.")).color(pal.weak));
        return;
    };
    canvas(app, ui, &poly);
    inspector(app, ui);
}

fn poll(app: &mut WeaveApp, ui: &Ui) {
    let done = match &app.poly.job {
        Some(Job::Detect(rx)) => match rx.try_recv() {
            Ok(p) => {
                app.clip.message = tlf!("{count} chord notes found", count = p.notes.iter().filter(|n| n.active).count());
                app.poly.selected = p.notes.first().map(|n| n.id);
                app.poly.poly = Some(p);
                app.poly.undo.clear();
                app.poly.redo.clear();
                true
            }
            Err(TryRecvError::Empty) => false,
            Err(TryRecvError::Disconnected) => true,
        },
        Some(Job::Render(rx)) => match rx.try_recv() {
            Ok(y) => {
                app.clip.rendered = Some(Arc::new(y));
                app.clip.message = tl!("Chord edits rendered: Play Edit plays them").to_string();
                true
            }
            Err(TryRecvError::Empty) => false,
            Err(TryRecvError::Disconnected) => true,
        },
        None => false,
    };
    if done {
        app.poly.job = None;
    } else if app.poly.job.is_some() {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
    }
}

fn edit(app: &mut WeaveApp, op: PolyOp) {
    match app.poly.apply(&op) {
        Ok(()) => app.clip.rendered = None,
        Err(e) => app.clip.message = tl!(e.as_str()).to_string(),
    }
}

fn canvas(app: &mut WeaveApp, ui: &mut Ui, poly: &Poly) {
    let pal = app.theme.palette(app.light);
    let h = (ui.available_height() - 200.0).max(140.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, tl!("Chord note editor")));
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, pal.sunken);
    let fps = poly.fps();
    let secs = poly.frames as f64 / fps.max(1e-9);
    let (lo, hi) = poly.notes.iter().map(|n| n.pitch + n.edit.pitch).fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| (a.min(p), b.max(p)));
    let (lo, hi) = if lo.is_finite() { ((lo - 3.0).floor(), (hi + 3.0).ceil()) } else { (36.0, 84.0) };
    let x_of = |s: f64| rect.left() + (s / secs.max(1e-6)) as f32 * rect.width();
    let y_of = |m: f64| rect.bottom() - ((m - lo) / (hi - lo).max(1.0)) as f32 * rect.height();
    let mut m = lo;
    while m <= hi {
        let y = y_of(m);
        let c = m.rem_euclid(12.0) == 0.0;
        painter.line_segment([pos2(rect.left(), y), pos2(rect.right(), y)], Stroke::new(if c { 1.0 } else { 0.5 }, pal.line));
        if c {
            painter.text(pos2(rect.left() + 3.0, y - 2.0), egui::Align2::LEFT_BOTTOM, note_name(m), egui::FontId::proportional(10.0), pal.weak);
        }
        m += 1.0;
    }
    let row = (rect.height() / (hi - lo).max(1.0) as f32).clamp(4.0, 16.0);
    let mut clicked = None;
    for n in &poly.notes {
        let (s, e) = (n.start as f64 / fps, n.end as f64 / fps);
        let y = y_of(n.pitch + n.edit.pitch);
        let r = Rect::from_min_max(pos2(x_of(s), y - row / 2.0), pos2(x_of(e).max(x_of(s) + 3.0), y + row / 2.0));
        let selected = app.poly.selected == Some(n.id);
        let fill = if !n.active || n.owner.is_some() {
            pal.raised
        } else if selected {
            pal.focus
        } else {
            pal.accent
        };
        painter.rect(
            r,
            row / 2.0,
            fill.gamma_multiply(0.5),
            Stroke::new(if selected { 2.0 } else { 1.0 }, if selected { pal.focus } else { fill }),
            StrokeKind::Inside,
        );
        // an overtone is tied to its fundamental by a line
        if let Some(o) = n.owner.and_then(|o| poly.notes.iter().find(|m| m.id == o)) {
            let a = pos2(r.left() + 4.0, y);
            let b = pos2(r.left() + 4.0, y_of(o.pitch + o.edit.pitch));
            painter.line_segment([a, b], Stroke::new(1.0, pal.weak));
        }
        let nr = ui.interact(r, ui.make_persistent_id(("chord-note", n.id)), Sense::click());
        let mut label = format!("{} {}, {:.2} s", tl!("Chord note"), note_name(n.pitch + n.edit.pitch), s);
        if n.owner.is_some() {
            label.push_str(&format!(", {}", tl!("overtone")));
        }
        if !n.active {
            label.push_str(&format!(", {}", tl!("rejected")));
        }
        nr.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label.clone()));
        if nr.clicked() {
            clicked = Some(n.id);
        }
    }
    if let Some(id) = clicked {
        app.poly.selected = Some(id);
        resp.request_focus();
    }
    if resp.clicked() {
        resp.request_focus();
    }
    if resp.has_focus() {
        let filter = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() };
        ui.memory_mut(|mem| mem.set_focus_lock_filter(resp.id, filter));
        keys(app, ui, poly);
    }
}

fn keys(app: &mut WeaveApp, ui: &mut Ui, poly: &Poly) {
    let Some(sel) = app.poly.selected.and_then(|id| poly.notes.iter().find(|n| n.id == id)).cloned() else {
        app.poly.selected = poly.notes.first().map(|n| n.id);
        return;
    };
    let idx = poly.notes.iter().position(|n| n.id == sel.id).unwrap_or(0);
    let (pressed, shift) = ui.input(|i| {
        let keys = [Key::ArrowLeft, Key::ArrowRight, Key::ArrowUp, Key::ArrowDown, Key::R, Key::A];
        (keys.into_iter().find(|k| i.key_pressed(*k)), i.modifiers.shift)
    });
    let Some(k) = pressed else { return };
    let step = if shift { 0.1 } else { 1.0 };
    match k {
        Key::ArrowLeft => app.poly.selected = poly.notes.get(idx.saturating_sub(1)).map(|n| n.id),
        Key::ArrowRight => app.poly.selected = poly.notes.get((idx + 1).min(poly.notes.len().saturating_sub(1))).map(|n| n.id),
        Key::ArrowUp => edit(app, PolyOp::SetEdit { id: sel.id, edit: Edit { pitch: sel.edit.pitch + step, ..sel.edit } }),
        Key::ArrowDown => edit(app, PolyOp::SetEdit { id: sel.id, edit: Edit { pitch: sel.edit.pitch - step, ..sel.edit } }),
        Key::R => edit(app, PolyOp::SetActive { id: sel.id, active: !sel.active }),
        Key::A if shift => edit(app, PolyOp::Assign { id: sel.id, owner: None }),
        Key::A => match app.poly.fundamental_of(sel.id) {
            Some(o) => edit(app, PolyOp::Assign { id: sel.id, owner: Some(o) }),
            None => app.clip.message = tl!("No note sounds below this one to be its fundamental").to_string(),
        },
        _ => {}
    }
    ui.input_mut(|i| {
        for k in [Key::ArrowLeft, Key::ArrowRight, Key::ArrowUp, Key::ArrowDown] {
            i.consume_key(egui::Modifiers::NONE, k);
            i.consume_key(egui::Modifiers::SHIFT, k);
        }
    });
}

fn inspector(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let Some(n) = app.poly.selected.and_then(|id| app.poly.note(id)).cloned() else {
        ui.label(egui::RichText::new(tl!("Select a chord note to correct or edit it.")).color(pal.weak));
        return;
    };
    let mut op = None;
    ui.horizontal_wrapped(|ui| {
        ui.label(
            egui::RichText::new(format!("{} ({:+.0} {})", note_name(n.pitch + n.edit.pitch), (n.pitch - n.pitch.round()) * 100.0, tl!("cents")))
                .color(pal.text),
        );
        if ui.button(if n.active { tl!("Reject note") } else { tl!("Restore note") }).clicked() {
            op = Some(PolyOp::SetActive { id: n.id, active: !n.active });
        }
        if n.owner.is_none() {
            if ui.button(tl!("Assign as Overtone")).on_hover_text(tl!("This note is an overtone of the note below it: it moves with that note")).clicked() {
                match app.poly.fundamental_of(n.id) {
                    Some(o) => op = Some(PolyOp::Assign { id: n.id, owner: Some(o) }),
                    None => app.clip.message = tl!("No note sounds below this one to be its fundamental").to_string(),
                }
            }
        } else if ui.button(tl!("Free Overtone")).on_hover_text(tl!("Make it a note of its own again")).clicked() {
            op = Some(PolyOp::Assign { id: n.id, owner: None });
        }
        if ui.button(tl!("Split")).clicked() {
            op = Some(PolyOp::Split { id: n.id, at: n.start + (n.end - n.start) / 2 });
        }
        let next =
            app.poly.poly.as_ref().and_then(|p| {
                p.notes.iter().filter(|m| m.id != n.id && m.start >= n.end && (m.pitch - n.pitch).abs() < 0.5).min_by_key(|m| m.start).map(|m| m.id)
            });
        if ui.add_enabled(next.is_some(), egui::Button::new(tl!("Join with next"))).clicked()
            && let Some(w) = next
        {
            op = Some(PolyOp::Join { id: n.id, with: w });
        }
    });
    let mut e = n.edit;
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        let r = ui.add(egui::Slider::new(&mut e.pitch, -12.0..=12.0).clamping(egui::SliderClamping::Always).text(tl!("Pitch (semitones)")));
        changed |= r.drag_stopped() || (r.changed() && !r.dragged());
        let r = ui.add(egui::Slider::new(&mut e.gain, -48.0..=12.0).clamping(egui::SliderClamping::Always).text(tl!("Level (dB)")));
        changed |= r.drag_stopped() || (r.changed() && !r.dragged());
    });
    if changed && e != n.edit {
        op = Some(PolyOp::SetEdit { id: n.id, edit: e });
    }
    // the timbre: each overtone's level
    let mut gains: Vec<f64> = n.overtones.clone();
    gains.resize(SHOWN_OVERTONES.min(MAX_OVERTONES), 0.0);
    let mut moved = false;
    ui.label(egui::RichText::new(tl!("Overtone levels")).color(pal.weak));
    ui.horizontal_wrapped(|ui| {
        for (h, g) in gains.iter_mut().enumerate() {
            let name = if h == 0 { tl!("Fundamental").to_string() } else { tlf!("Overtone {n}", n = h + 1) };
            let r = ui.add(egui::DragValue::new(g).range(-48.0..=12.0).speed(0.5).suffix(" dB").prefix(format!("{name} ")));
            moved |= r.drag_stopped() || (r.changed() && !r.dragged());
        }
    });
    if moved && gains != n.overtones {
        op = Some(PolyOp::SetOvertones { id: n.id, gains });
    }
    if let Some(op) = op {
        edit(app, op);
    }
}
