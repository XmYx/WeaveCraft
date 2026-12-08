//! The Notes pane's scale, tempo and chord tools: a scale and tuning to correct pitch to (equal
//! divisions, just intonation or a Scala `.scl` file), the levelling and quantising macros, a
//! tempo lane with the recording's own beats to edit, a chord lane, and MIDI export with the
//! chords as a second track.

use egui::{Key, Rect, Sense, Stroke, Ui, pos2, vec2};
use weavecraft_spectral::notes::Notes;
use weavecraft_spectral::scales::{self, SCALES, Scale, Tuning};
use weavecraft_spectral::tempo::{self, TempoMap, TempoOp};

use crate::app::WeaveApp;

const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
/// The most tempo maps kept for undo.
const MAX_UNDO: usize = 64;
/// How far Earlier and Later move a beat, seconds.
const NUDGE: f64 = 0.01;

/// Which tuning the scale is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TuningKind {
    Equal,
    Just,
    Scala,
}

/// The tools' settings and the tempo map.
pub struct NotesTools {
    pub scale: &'static str,
    pub root: u8,
    pub tuning: TuningKind,
    /// Steps per octave for an equal tuning.
    pub divisions: usize,
    pub scala_path: String,
    pub scala: Option<Tuning>,
    /// How far the macros move things, 0..1.
    pub amount: f64,
    /// Grid steps per beat for Quantise.
    pub per_beat: u32,
    pub tempo: Option<TempoMap>,
    undo: Vec<TempoMap>,
    /// The beat the lane's keys and buttons act on.
    pub beat: Option<usize>,
    /// The beat being dragged and where to.
    drag: Option<(usize, f64)>,
}

impl Default for NotesTools {
    fn default() -> Self {
        NotesTools {
            scale: "major",
            root: 0,
            tuning: TuningKind::Equal,
            divisions: 12,
            scala_path: String::new(),
            scala: None,
            amount: 1.0,
            per_beat: 2,
            tempo: None,
            undo: Vec::new(),
            beat: None,
            drag: None,
        }
    }
}

impl NotesTools {
    /// The scale the corrections snap to.
    pub fn scale(&self) -> Option<Scale> {
        let degrees: Vec<usize> = SCALES.iter().find(|s| s.0 == self.scale).map(|s| s.2.to_vec())?;
        match self.tuning {
            TuningKind::Equal if self.divisions == 12 => Scale::named(self.scale, self.root),
            TuningKind::Equal => Some(Scale::all(Tuning::equal(self.divisions.clamp(1, scales::MAX_DEGREES)), self.root)),
            TuningKind::Just => Some(Scale { tuning: Tuning::just(), root: self.root, degrees }),
            TuningKind::Scala => self.scala.clone().map(|t| Scale::all(t, self.root)),
        }
    }

    /// Applies a tempo correction as one undo step.
    pub fn edit_tempo(&mut self, op: &TempoOp) -> Result<(), String> {
        let Some(map) = &mut self.tempo else { return Err(tl!("Detect the tempo first").to_string()) };
        let before = map.clone();
        map.apply(op)?;
        self.undo.push(before);
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
        let n = map.beats.len();
        self.beat = self.beat.map(|b| b.min(n.saturating_sub(1))).filter(|_| n > 0);
        Ok(())
    }

    pub fn undo_tempo(&mut self) -> bool {
        match self.undo.pop() {
            Some(m) => {
                self.tempo = Some(m);
                true
            }
            None => false,
        }
    }

    pub fn can_undo_tempo(&self) -> bool {
        !self.undo.is_empty()
    }
}

/// (start, end, pitch) of the active notes as edited, for the chord finder.
fn spans(notes: &Notes) -> Vec<(f64, f64, f64)> {
    let fps = notes.fps();
    notes
        .notes
        .iter()
        .filter(|n| n.active)
        .map(|n| {
            let s = n.start as f64 / fps + n.edit.shift;
            (s, s + n.frames() as f64 / fps * n.edit.stretch, n.pitch + n.edit.pitch)
        })
        .collect()
}

/// The chords of the notes, a bar of the tempo (or two seconds) at a time.
pub fn chords(app: &WeaveApp, notes: &Notes) -> Vec<scales::Chord> {
    let span = app.notes_tools.tempo.as_ref().filter(|m| m.bpm > 0.0).map_or(2.0, |m| 4.0 * 60.0 / m.bpm);
    scales::chords(&spans(notes), span)
}

/// Writes the notes, and the chords as a second track, as a Standard MIDI File at the tempo.
pub fn export_midi(app: &mut WeaveApp, path: &std::path::Path) {
    let Some(n) = app.clip.notes.clone() else { return };
    let bpm = app.notes_tools.tempo.as_ref().map_or(120.0, |m| m.bpm);
    let tracks = [("Notes", weavecraft_spectral::midi::from_notes(&n)), ("Chords", weavecraft_spectral::midi::from_chords(&chords(app, &n)))];
    let bytes = weavecraft_spectral::midi::write_smf(&tracks, bpm);
    app.clip.message = match craft_atomic::atomic_write(path, &bytes) {
        Ok(()) => tlf!("Wrote {file}", file = path.display()),
        Err(e) => tlf!("Could not write {file}: {error}", file = path.display(), error = e),
    };
}

/// The scale, tuning and macro rows.
pub fn scale_rows(app: &mut WeaveApp, ui: &mut Ui, notes: &Notes) {
    let pal = app.theme.palette(app.light);
    let t = &mut app.notes_tools;
    let mut load_scala = false;
    ui.horizontal_wrapped(|ui| {
        let label = SCALES.iter().find(|s| s.0 == t.scale).map_or("", |s| s.1);
        egui::ComboBox::from_label(tl!("Scale")).selected_text(tl!(label)).show_ui(ui, |ui| {
            for (id, name, _) in SCALES {
                ui.selectable_value(&mut t.scale, *id, tl!(*name));
            }
        });
        egui::ComboBox::from_label(tl!("Root")).selected_text(NAMES.get(usize::from(t.root)).copied().unwrap_or("C")).show_ui(ui, |ui| {
            for (k, name) in NAMES.iter().enumerate() {
                ui.selectable_value(&mut t.root, k as u8, *name);
            }
        });
        let tuning = match t.tuning {
            TuningKind::Equal => tl!("Equal").to_string(),
            TuningKind::Just => tl!("Just intonation").to_string(),
            TuningKind::Scala => tl!("Scala file").to_string(),
        };
        egui::ComboBox::from_label(tl!("Tuning")).selected_text(tuning).show_ui(ui, |ui| {
            ui.selectable_value(&mut t.tuning, TuningKind::Equal, tl!("Equal"));
            ui.selectable_value(&mut t.tuning, TuningKind::Just, tl!("Just intonation"));
            ui.selectable_value(&mut t.tuning, TuningKind::Scala, tl!("Scala file"));
        });
        match t.tuning {
            TuningKind::Equal => {
                let l = ui.label(egui::RichText::new(tl!("Steps per octave")).color(pal.weak));
                ui.add(egui::DragValue::new(&mut t.divisions).range(1..=scales::MAX_DEGREES)).labelled_by(l.id);
            }
            TuningKind::Scala => {
                crate::browse::path_row(ui, tl!("Scala file path"), tl!("Path of a .scl file"), &mut t.scala_path, crate::browse::Pick::Open);
                load_scala = ui.button(tl!("Load Tuning")).clicked();
                if let Some(s) = &t.scala {
                    ui.label(egui::RichText::new(tlf!("{name}: {count} steps", name = s.name, count = s.cents.len())).color(pal.text));
                }
            }
            TuningKind::Just => {}
        }
    });
    if load_scala {
        let path = std::path::PathBuf::from(app.notes_tools.scala_path.trim());
        app.clip.message = match std::fs::metadata(&path).map_err(|e| e.to_string()).and_then(|m| {
            if m.len() > 1 << 20 {
                Err(tl!("The file is too large for a tuning").to_string())
            } else {
                std::fs::read_to_string(&path).map_err(|e| e.to_string())
            }
        }) {
            Ok(text) => match Tuning::from_scala(&text) {
                Ok(tuning) => {
                    let m = tlf!("Tuning {name} loaded", name = tuning.name);
                    app.notes_tools.scala = Some(tuning);
                    m
                }
                Err(e) => tlf!("Not a Scala tuning: {error}", error = e),
            },
            Err(e) => tlf!("Could not read {file}: {error}", file = path.display(), error = e),
        };
    }
    let (mut correct, mut levels, mut quantise) = (false, false, false);
    ui.horizontal_wrapped(|ui| {
        let t = &mut app.notes_tools;
        ui.add(egui::Slider::new(&mut t.amount, 0.0..=1.0).text(tl!("Amount")));
        correct = ui.button(tl!("Correct Pitch to Scale")).on_hover_text(tl!("Move each note's pitch centre onto the scale, by the amount")).clicked();
        levels = ui.button(tl!("Level Notes")).on_hover_text(tl!("Move each note's level toward the average, by the amount")).clicked();
        egui::ComboBox::from_label(tl!("Grid")).selected_text(tlf!("1/{n} beat", n = t.per_beat)).show_ui(ui, |ui| {
            for n in [1u32, 2, 3, 4] {
                ui.selectable_value(&mut t.per_beat, n, tlf!("1/{n} beat", n = n));
            }
        });
        quantise = ui
            .add_enabled(t.tempo.is_some(), egui::Button::new(tl!("Quantise to Beats")))
            .on_hover_text(tl!("Move each note's start toward the nearest grid step of the recording's own beats"))
            .clicked();
    });
    let amount = app.notes_tools.amount;
    let ops = if correct {
        match app.notes_tools.scale() {
            Some(s) => scales::correct_pitch(notes, &s, amount, 0.5),
            None => {
                app.clip.message = tl!("Load a Scala tuning first").to_string();
                Vec::new()
            }
        }
    } else if levels {
        scales::level(notes, amount)
    } else if quantise {
        let beats = app.notes_tools.tempo.as_ref().map(|m| m.beats.clone()).unwrap_or_default();
        scales::quantise_to_beats(notes, &beats, app.notes_tools.per_beat, amount)
    } else {
        Vec::new()
    };
    if !ops.is_empty() {
        let n = ops.len();
        for op in ops {
            app.clip.apply(op);
        }
        app.clip.message = tlf!("{count} notes edited", count = n);
    }
}

/// The tempo lane and the chord lane under the note editor, on its time axis (`secs` across the
/// width).
pub fn lanes(app: &mut WeaveApp, ui: &mut Ui, notes: &Notes) {
    let pal = app.theme.palette(app.light);
    let secs = notes.track.len() as f64 / notes.fps().max(1e-9);
    let samples = app.clip.clip.as_ref().map(|c| (c.samples.clone(), c.sample_rate));
    let mut detect = false;
    let mut op = None;
    ui.horizontal_wrapped(|ui| {
        detect = ui
            .add_enabled(samples.is_some(), egui::Button::new(tl!("Detect Tempo")))
            .on_hover_text(tl!("Find the beats of the recording, following its drift"))
            .clicked();
        let t = &app.notes_tools;
        if let Some(m) = &t.tempo {
            let at = t.beat.and_then(|b| m.beats.get(b)).copied();
            let local = at.map_or(m.bpm, |a| m.bpm_at(a));
            ui.label(egui::RichText::new(tlf!("{bpm} BPM, {count} beats", bpm = format!("{local:.1}"), count = m.beats.len())).color(pal.text));
            let has = t.beat.is_some();
            if ui.add_enabled(has, egui::Button::new(tl!("Earlier"))).clicked()
                && let (Some(i), Some(a)) = (t.beat, at)
            {
                op = Some(TempoOp::MoveBeat { index: i, to: a - NUDGE });
            }
            if ui.add_enabled(has, egui::Button::new(tl!("Later"))).clicked()
                && let (Some(i), Some(a)) = (t.beat, at)
            {
                op = Some(TempoOp::MoveBeat { index: i, to: a + NUDGE });
            }
            if ui.add_enabled(has, egui::Button::new(tl!("Add Beat After"))).clicked()
                && let (Some(i), Some(a)) = (t.beat, at)
            {
                let next = m.beats.get(i + 1).copied().unwrap_or(a + 60.0 / m.bpm.max(1.0));
                op = Some(TempoOp::AddBeat { at: (a + next) / 2.0 });
            }
            if ui.add_enabled(has, egui::Button::new(tl!("Remove Beat"))).clicked()
                && let Some(i) = t.beat
            {
                op = Some(TempoOp::RemoveBeat { index: i });
            }
            if ui.button(tl!("Double Tempo")).clicked() {
                op = Some(TempoOp::Double);
            }
            if ui.button(tl!("Halve Tempo")).clicked() {
                op = Some(TempoOp::Halve);
            }
            if ui.add_enabled(t.can_undo_tempo(), egui::Button::new(tl!("Undo Tempo Edit"))).clicked() {
                app.notes_tools.undo_tempo();
            }
        }
    });
    if detect && let Some((x, sr)) = &samples {
        let m = tempo::detect(x, *sr);
        app.clip.message = tlf!("{count} beats at about {bpm} BPM", count = m.beats.len(), bpm = format!("{:.1}", m.bpm));
        app.notes_tools.tempo = Some(m);
        app.notes_tools.beat = None;
    }
    // the tempo lane: a tick per beat; click or drag a beat, Left and Right pick, Delete removes
    if let Some(m) = app.notes_tools.tempo.clone() {
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, tl!("Tempo lane")));
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 3.0, pal.sunken);
        let x_of = |s: f64| rect.left() + (s / secs.max(1e-6)) as f32 * rect.width();
        let t_of = |x: f32| f64::from((x - rect.left()) / rect.width().max(1.0)) * secs;
        for (i, b) in m.beats.iter().enumerate().take(tempo::MAX_BEATS) {
            let shown = match app.notes_tools.drag {
                Some((d, to)) if d == i => to,
                _ => *b,
            };
            let x = x_of(shown);
            if x < rect.left() - 4.0 || x > rect.right() + 4.0 {
                continue;
            }
            let selected = app.notes_tools.beat == Some(i);
            painter.line_segment(
                [pos2(x, rect.top() + 3.0), pos2(x, rect.bottom() - 3.0)],
                Stroke::new(if selected { 3.0 } else { 1.5 }, if selected { pal.focus } else { pal.accent }),
            );
            let r = Rect::from_center_size(pos2(x, rect.center().y), vec2(8.0, rect.height()));
            let br = ui.interact(r, ui.make_persistent_id(("beat", i)), Sense::click_and_drag());
            let label = tlf!("Beat {n}, {seconds} s", n = i + 1, seconds = format!("{b:.2}"));
            br.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label.clone()));
            if br.clicked() || br.drag_started() {
                app.notes_tools.beat = Some(i);
                resp.request_focus();
            }
            if br.dragged()
                && let Some(p) = br.interact_pointer_pos()
            {
                app.notes_tools.drag = Some((i, t_of(p.x)));
            }
            if br.drag_stopped()
                && let Some((d, to)) = app.notes_tools.drag.take()
            {
                op = Some(TempoOp::MoveBeat { index: d, to });
            }
        }
        if resp.clicked() {
            resp.request_focus();
        }
        if resp.has_focus() {
            let filter = egui::EventFilter { horizontal_arrows: true, ..Default::default() };
            ui.memory_mut(|mem| mem.set_focus_lock_filter(resp.id, filter));
            let (left, right, del) =
                ui.input(|i| (i.key_pressed(Key::ArrowLeft), i.key_pressed(Key::ArrowRight), i.key_pressed(Key::Delete) || i.key_pressed(Key::Backspace)));
            let n = m.beats.len();
            if n > 0 {
                let b = app.notes_tools.beat;
                if left {
                    app.notes_tools.beat = Some(b.map_or(0, |b| b.saturating_sub(1)));
                }
                if right {
                    app.notes_tools.beat = Some(b.map_or(0, |b| (b + 1).min(n - 1)));
                }
                if del && let Some(i) = b {
                    op = Some(TempoOp::RemoveBeat { index: i });
                }
            }
        }
    }
    if let Some(op) = op
        && let Err(e) = app.notes_tools.edit_tempo(&op)
    {
        app.clip.message = e;
    }
    // the chord lane
    let found = chords(app, notes);
    if !found.is_empty() {
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 18.0), Sense::hover());
        let names: Vec<String> = found.iter().map(scales::Chord::name).collect();
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, tlf!("Chords: {list}", list = names.join(" "))));
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 3.0, pal.sunken);
        for (c, name) in found.iter().zip(&names) {
            let x0 = rect.left() + (c.start / secs.max(1e-6)) as f32 * rect.width();
            let x1 = rect.left() + (c.end / secs.max(1e-6)) as f32 * rect.width();
            painter.line_segment([pos2(x0, rect.top()), pos2(x0, rect.bottom())], Stroke::new(1.0, pal.line));
            if x1 - x0 > 14.0 {
                painter.text(pos2(x0 + 3.0, rect.center().y), egui::Align2::LEFT_CENTER, name, egui::FontId::proportional(11.0), pal.text);
            }
        }
    }
}
