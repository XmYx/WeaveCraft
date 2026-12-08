//! The Notes pane: a clip's note objects as blobs on a pitch grid, each with its pitch curve,
//! and the tools that correct detection and edit notes.
//!
//! Click a note (or Tab to the canvas and use Left and Right) to select it. Up and Down move its
//! pitch a semitone (with Shift, ten cents); S splits it in the middle, J joins it with the next
//! note, R rejects or restores it, O says it was heard an octave too high and Shift+O an octave
//! too low. The panel under the canvas holds the same commands as buttons and the note's edit as
//! sliders: pitch, drift, vibrato, formant, level, timing, length and sibilants.

use egui::{Key, Modifiers, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use weavecraft_spectral::notes::{Edit, Note, Op};
use weavecraft_spectral::scales::{SCALES, Scale, correct_pitch, detect_key};

use crate::app::WeaveApp;
use crate::clip::Clip;
use crate::spectral::Sound;

const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];

/// "A4", "C#3"… for a MIDI note.
pub fn note_name(midi: f64) -> String {
    let m = midi.round() as i64;
    format!("{}{}", NAMES.get(m.rem_euclid(12) as usize).unwrap_or(&"C"), m.div_euclid(12) - 1)
}

/// The clip bar every clip pane starts with: open a file or the demo clip, and what is loaded.
pub fn clip_bar(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let busy = app.clip.poll();
    if busy {
        ui.ctx().request_repaint();
    }
    app.clip.playback.graph_device = crate::spectral::graph_output(&app.session.document().extras.devices);
    if let Err(e) = app.clip.tick() {
        app.clip.message = e;
    }
    if app.clip.playback.playing().is_some() {
        ui.ctx().request_repaint();
    }
    ui.horizontal_wrapped(|ui| {
        let l = ui.label(tl!("Clip file")).id;
        let w = (ui.available_width() - 60.0).clamp(80.0, 240.0);
        ui.add(egui::TextEdit::singleline(&mut app.clip.path).hint_text(tl!("Path to an audio file")).desired_width(w)).labelled_by(l);
        crate::browse::button(ui, "notes-clip", crate::browse::Pick::Open, &mut app.clip.path);
        if ui.button(tl!("Open clip")).clicked() && !app.clip.path.trim().is_empty() {
            let p = std::path::PathBuf::from(app.clip.path.trim());
            app.clip.open(&p);
        }
        if ui.button(tl!("Demo clip")).clicked() {
            app.clip.set_clip(Clip::demo());
            app.clip.message = tl!("Loaded the demo clip").to_string();
        }
        if let Some(c) = &app.clip.clip {
            ui.label(egui::RichText::new(format!("{} · {:.1} s · {} Hz", c.name, c.seconds(), c.sample_rate)).color(pal.weak));
        }
    });
    if let Some(what) = app.clip.busy().map(str::to_string) {
        ui.horizontal(|ui| {
            ui.add(egui::Spinner::new());
            ui.label(what);
            if ui.button(tl!("Cancel")).clicked() {
                app.clip.cancel();
            }
        });
    } else if !app.clip.message.is_empty() {
        ui.label(egui::RichText::new(&app.clip.message).color(pal.weak));
    }
}

/// The Notes pane.
pub fn show(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    clip_bar(app, ui);
    if app.clip.clip.is_none() {
        ui.label(egui::RichText::new(tl!("Open a clip or the demo clip, then detect its notes.")).color(pal.weak));
        return;
    }
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(tl!("Edit")).color(pal.weak));
        if ui.selectable_label(!app.poly.chords, tl!("One voice")).on_hover_text(tl!("Notes of one voice: pitch, drift, vibrato, formant, timing")).clicked() {
            app.poly.chords = false;
        }
        if ui.selectable_label(app.poly.chords, tl!("Chords")).on_hover_text(tl!("The notes inside chords, each on its own")).clicked() {
            app.poly.chords = true;
        }
    });
    if app.poly.chords {
        crate::poly_view::show(app, ui);
        return;
    }
    let idle = app.clip.busy().is_none();
    ui.horizontal(|ui| {
        if ui.add_enabled(idle, egui::Button::new(tl!("Detect notes"))).clicked() {
            app.clip.detect();
        }
        let has = app.clip.notes.is_some();
        if ui.add_enabled(idle && has, egui::Button::new(tl!("Render edits"))).clicked() {
            app.clip.render();
        }
        if ui.add_enabled(app.clip.can_undo(), egui::Button::new(tl!("Undo note edit"))).clicked() {
            app.clip.undo();
        }
        if ui.add_enabled(app.clip.can_redo(), egui::Button::new(tl!("Redo note edit"))).clicked() {
            app.clip.redo();
        }
    });
    listen_row(app, ui);
    let Some(notes) = app.clip.notes.clone() else { return };
    ui.horizontal(|ui| {
        if let Some(k) = detect_key(&notes) {
            ui.label(
                egui::RichText::new(tlf!(
                    "Key: {key}",
                    key = format!("{} {}", NAMES.get(usize::from(k.root)).unwrap_or(&"C"), if k.minor { tl!("minor") } else { tl!("major") })
                ))
                .color(pal.weak),
            );
            if ui.button(tl!("Correct pitch to key")).clicked() {
                let id = if k.minor { "minor" } else { "major" };
                if let Some(scale) = Scale::named(id, k.root) {
                    for op in correct_pitch(&notes, &scale, 1.0, 0.5) {
                        app.clip.apply(op);
                    }
                }
            }
        }
        if ui.button(tl!("Correct pitch to semitones")).clicked()
            && let Some(scale) = SCALES.first().and_then(|s| Scale::named(s.0, 0))
        {
            for op in correct_pitch(&notes, &scale, 1.0, 0.0) {
                app.clip.apply(op);
            }
        }
        if ui.button(tl!("Export MIDI")).clicked() {
            let p = std::path::PathBuf::from(format!("{}.mid", app.clip.path.trim().trim_end_matches(".wav")));
            let p = if app.clip.path.trim().is_empty() { std::path::PathBuf::from("notes.mid") } else { p };
            crate::notes_tools::export_midi(app, &p);
        }
    });
    crate::notes_tools::scale_rows(app, ui, &notes);
    crate::tracks_view::section(app, ui);
    canvas(app, ui, &notes);
    crate::notes_tools::lanes(app, ui, &notes);
    inspector(app, ui);
}

/// Starts `what` in the clip panes, or stops it when it is playing; the Spectrogram's playback
/// stops so one sound plays at a time.
pub fn toggle(app: &mut WeaveApp, what: Sound) {
    if app.clip.playback.is(what) {
        app.clip.playback.stop();
        app.clip.message = tl!("Playback stopped").to_string();
        return;
    }
    app.spectral.playback.stop();
    app.clip.playback.graph_device = crate::spectral::graph_output(&app.session.document().extras.devices);
    app.clip.message = match app.clip.play(what) {
        Ok(()) => tl!("Playing").to_string(),
        Err(e) => e,
    };
}

/// Says where an export went, or why it did not.
pub fn exported(app: &mut WeaveApp, r: Result<std::path::PathBuf, String>) {
    app.clip.message = match r {
        Ok(p) => tlf!("Wrote {file}", file = p.display()),
        Err(e) => tlf!("Not exported: {error}", error = e),
    };
}

/// Hear the clip and the rendered edit (A/B against the original), and write the edit.
pub(crate) fn listen_row(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let rendered = app.clip.rendered.is_some();
    let no_render = (!rendered).then(|| tl!("Render the edits first"));
    let (mut play, mut write) = (None, false);
    ui.horizontal_wrapped(|ui| {
        let p = &app.clip.playback;
        if crate::spectral_ui::play_button(ui, tl!("Play Clip"), tl!("Play Clip"), p.is(Sound::Clip), None) {
            play = Some(Sound::Clip);
        }
        if crate::spectral_ui::play_button(ui, tl!("Play Edit"), tl!("Play Edit"), p.is(Sound::Edit), no_render) {
            play = Some(Sound::Edit);
        }
        ui.add_enabled(rendered, egui::Checkbox::new(&mut app.clip.original, tl!("Compare with original")))
            .on_hover_text(tl!("Play Edit plays the clip without its edits, from the same place"));
        if matches!(app.clip.playback.playing(), Some(Sound::Clip | Sound::Edit))
            && let Some(t) = crate::spectral::playing_text(&app.clip.playback)
        {
            let what = if app.clip.playback.is(Sound::Edit) && app.clip.original { tl!("original") } else { "" };
            ui.label(egui::RichText::new(format!("{t} {what}").trim_end().to_string()).color(pal.text));
        }
        crate::toolbar::rule(ui);
        crate::spectral_ui::path_field(ui, tl!("Edit file"), tl!("Path of a WAV file"), &mut app.clip.edit_path, crate::browse::Pick::Save);
        write = ui
            .add_enabled(rendered, egui::Button::new(tl!("Export Edit")))
            .on_hover_text(tl!("Write the clip with its rendered note edits as a WAV file"))
            .clicked();
    });
    if let Some(what) = play {
        toggle(app, what);
    }
    if write {
        let r = app.clip.export(Sound::Edit);
        exported(app, r);
    }
}

fn canvas(app: &mut WeaveApp, ui: &mut Ui, notes: &weavecraft_spectral::notes::Notes) {
    let pal = app.theme.palette(app.light);
    let h = (ui.available_height() - 190.0).max(140.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, tl!("Note editor")));
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, pal.sunken);
    let fps = notes.fps();
    let secs = notes.track.len() as f64 / fps.max(1e-9);
    let (lo, hi) = notes.notes.iter().map(|n| n.pitch + n.edit.pitch).fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| (a.min(p), b.max(p)));
    let (lo, hi) = if lo.is_finite() { ((lo - 3.0).floor(), (hi + 3.0).ceil()) } else { (48.0, 72.0) };
    let x_of = |s: f64| rect.left() + (s / secs.max(1e-6)) as f32 * rect.width();
    let y_of = |m: f64| rect.bottom() - ((m - lo) / (hi - lo).max(1.0)) as f32 * rect.height();
    // semitone grid, C rows stronger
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
    let row = (rect.height() / (hi - lo).max(1.0) as f32).clamp(4.0, 18.0);
    // the other tracks' notes, faint behind the clip's own
    for (_, s0, s1, p) in app.tracks.ghosts() {
        let y = y_of(p);
        let r = Rect::from_min_max(pos2(x_of(s0), y - row / 3.0), pos2(x_of(s1).max(x_of(s0) + 2.0), y + row / 3.0));
        painter.rect_stroke(r, row / 3.0, Stroke::new(1.0, pal.weak), StrokeKind::Inside);
    }
    let mut clicked = None;
    for n in &notes.notes {
        let e = n.edit;
        let start = n.start as f64 / fps + e.shift;
        let end = start + n.frames() as f64 / fps * e.stretch;
        let y = y_of(n.pitch + e.pitch);
        let r = Rect::from_min_max(pos2(x_of(start), y - row / 2.0), pos2(x_of(end).max(x_of(start) + 3.0), y + row / 2.0));
        let selected = app.clip.selected == Some(n.id);
        let fill = if !n.active {
            pal.raised
        } else if selected {
            pal.focus
        } else {
            pal.accent
        };
        painter.rect(
            r,
            row / 2.0,
            fill.gamma_multiply(if n.active { 0.55 } else { 0.35 }),
            Stroke::new(if selected { 2.0 } else { 1.0 }, fill),
            StrokeKind::Inside,
        );
        // the edited pitch curve
        let curve = notes.edited_curve(n);
        let pts: Vec<egui::Pos2> = curve.iter().enumerate().step_by(2).map(|(i, p)| pos2(x_of(start + i as f64 / fps * e.stretch), y_of(*p))).collect();
        if n.active && pts.len() > 1 {
            painter.add(egui::Shape::line(pts, Stroke::new(1.5, pal.text)));
        }
        for (s, t) in &n.sibilants {
            let (a, b) = (x_of(*s as f64 / fps), x_of(*t as f64 / fps));
            painter.rect_filled(Rect::from_min_max(pos2(a, rect.bottom() - 6.0), pos2(b, rect.bottom() - 2.0)), 1.0, pal.weak);
        }
        let id = ui.make_persistent_id(("note", n.id));
        let nr = ui.interact(r, id, Sense::click());
        let label = format!("{} {}, {:.2} s", tl!("Note"), note_name(n.pitch + e.pitch), start);
        nr.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, n.active, label.clone()));
        if nr.clicked() {
            clicked = Some(n.id);
        }
    }
    if matches!(app.clip.playback.playing(), Some(Sound::Clip | Sound::Edit))
        && let Some(t) = app.clip.playback.position()
    {
        let x = x_of(t);
        painter.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], Stroke::new(2.0, pal.text));
    }
    if let Some(id) = clicked {
        app.clip.selected = Some(id);
        resp.request_focus();
    }
    if resp.clicked() {
        resp.request_focus();
    }
    if resp.has_focus() {
        // the arrows edit notes here instead of moving focus to the next control
        let filter = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() };
        ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, filter));
        keys(app, ui, notes);
    }
}

fn keys(app: &mut WeaveApp, ui: &mut Ui, notes: &weavecraft_spectral::notes::Notes) {
    let Some(sel) = app.clip.selected.and_then(|id| notes.get(id)).cloned() else {
        app.clip.selected = notes.notes.first().map(|n| n.id);
        return;
    };
    let idx = notes.notes.iter().position(|n| n.id == sel.id).unwrap_or(0);
    let (pressed, shift) = ui.input(|i| {
        let keys = [Key::ArrowLeft, Key::ArrowRight, Key::ArrowUp, Key::ArrowDown, Key::S, Key::J, Key::R, Key::O];
        (keys.into_iter().find(|k| i.key_pressed(*k)), i.modifiers.shift)
    });
    let Some(k) = pressed else { return };
    let step = if shift { 0.1 } else { 1.0 };
    match k {
        Key::ArrowLeft => app.clip.selected = notes.notes.get(idx.saturating_sub(1)).map(|n| n.id),
        Key::ArrowRight => app.clip.selected = notes.notes.get((idx + 1).min(notes.notes.len().saturating_sub(1))).map(|n| n.id),
        Key::ArrowUp => app.clip.apply(Op::SetEdit { id: sel.id, edit: Edit { pitch: sel.edit.pitch + step, ..sel.edit } }),
        Key::ArrowDown => app.clip.apply(Op::SetEdit { id: sel.id, edit: Edit { pitch: sel.edit.pitch - step, ..sel.edit } }),
        Key::S => app.clip.apply(Op::Split { id: sel.id, at: sel.start + sel.frames() / 2 }),
        Key::J => app.clip.apply(Op::Join { id: sel.id }),
        Key::R => app.clip.apply(Op::SetActive { id: sel.id, active: !sel.active }),
        Key::O => app.clip.apply(Op::SetPartial { id: sel.id, partial: if shift { -2 } else { 2 } }),
        _ => {}
    }
    ui.input_mut(|i| {
        for k in [Key::ArrowLeft, Key::ArrowRight, Key::ArrowUp, Key::ArrowDown] {
            i.consume_key(Modifiers::NONE, k);
            i.consume_key(Modifiers::SHIFT, k);
        }
    });
}

fn inspector(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let Some(n) = app.clip.selected.and_then(|id| app.clip.notes.as_ref().and_then(|ns| ns.get(id))).cloned() else {
        ui.label(egui::RichText::new(tl!("Select a note to correct or edit it.")).color(pal.weak));
        return;
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(egui::RichText::new(describe(&n)).color(pal.text));
        if ui.button(tl!("Split")).clicked() {
            app.clip.apply(Op::Split { id: n.id, at: n.start + n.frames() / 2 });
        }
        if ui.button(tl!("Join with next")).clicked() {
            app.clip.apply(Op::Join { id: n.id });
        }
        if ui.button(if n.active { tl!("Reject note") } else { tl!("Restore note") }).clicked() {
            app.clip.apply(Op::SetActive { id: n.id, active: !n.active });
        }
        if ui.button(tl!("Heard an octave high")).clicked() {
            app.clip.apply(Op::SetPartial { id: n.id, partial: 2 });
        }
        if ui.button(tl!("Heard an octave low")).clicked() {
            app.clip.apply(Op::SetPartial { id: n.id, partial: -2 });
        }
        if n.partial != 1 && ui.button(tl!("Pitch as heard")).clicked() {
            app.clip.apply(Op::SetPartial { id: n.id, partial: 1 });
        }
    });
    let mut e = n.edit;
    let mut changed = false;
    egui::Grid::new("note-edit").num_columns(2).show(ui, |ui| {
        let mut slider = |ui: &mut Ui, v: &mut f64, r: std::ops::RangeInclusive<f64>, label: String| {
            let resp = ui.add(egui::Slider::new(v, r).clamping(egui::SliderClamping::Always).text(label));
            changed |= resp.drag_stopped() || (resp.changed() && !resp.dragged());
        };
        slider(ui, &mut e.pitch, -12.0..=12.0, tl!("Pitch (semitones)").to_string());
        slider(ui, &mut e.drift, 0.0..=2.0, tl!("Drift").to_string());
        ui.end_row();
        slider(ui, &mut e.vibrato, 0.0..=3.0, tl!("Vibrato").to_string());
        slider(ui, &mut e.formant, -12.0..=12.0, tl!("Formant (semitones)").to_string());
        ui.end_row();
        slider(ui, &mut e.gain, -48.0..=12.0, tl!("Level (dB)").to_string());
        slider(ui, &mut e.sibilants, -48.0..=12.0, tl!("Sibilants (dB)").to_string());
        ui.end_row();
        slider(ui, &mut e.shift, -2.0..=2.0, tl!("Time move (s)").to_string());
        slider(ui, &mut e.stretch, 0.25..=4.0, tl!("Length").to_string());
        ui.end_row();
    });
    if changed && e != n.edit {
        app.clip.apply(Op::SetEdit { id: n.id, edit: e });
    }
}

fn describe(n: &Note) -> String {
    let mut s = tlf!("{name} ({cents} cents)", name = note_name(n.pitch), cents = format!("{:+.0}", (n.pitch - n.pitch.round()) * 100.0));
    if n.vibrato_depth > 0.0 {
        s.push_str(&tlf!(", vibrato {rate} Hz", rate = format!("{:.1}", n.vibrato_rate)));
    }
    if !n.active {
        s.push_str(&format!(", {}", tl!("rejected")));
    }
    s
}
