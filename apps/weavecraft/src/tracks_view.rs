//! The Notes pane's other tracks: more takes beside the clip being edited, one of them the
//! guide. Their notes are drawn faintly behind the clip's own; the clip's timing and pitch can be
//! matched to the guide (unisons follow it, harmonies keep their pitch), its audio aligned to the
//! guide, and a double made. Quantise and Match work on every track at once with All tracks.

use std::sync::mpsc::{Receiver, TryRecvError, channel};

use egui::Ui;
use weavecraft_spectral::matching::{PitchMatch, match_pitch};
use weavecraft_spectral::notes::{Notes, Op};
use weavecraft_spectral::{align, scales};

use crate::app::WeaveApp;
use crate::clip::Clip;

/// The most extra tracks.
pub const MAX_TRACKS: usize = 16;

/// One more take.
pub struct Take {
    pub clip: Clip,
    pub notes: Option<Notes>,
    job: Option<Receiver<Notes>>,
}

/// The extra tracks and the guide settings.
pub struct Tracks {
    pub items: Vec<Take>,
    /// The file typed in for Add Track.
    pub path: String,
    /// Which take is the guide.
    pub guide: Option<usize>,
    /// How far matching and quantising go, 0..1.
    pub amount: f64,
    /// How tightly Align to Guide follows, 0..1.
    pub tightness: f64,
    /// Leave this stretch (seconds) as recorded.
    pub protect: bool,
    pub protect_from: f64,
    pub protect_to: f64,
    /// Match and quantise every track, not only the clip being edited.
    pub all: bool,
    pub double_amount: f64,
    /// Note edits made to the other tracks, for Undo Track Edit.
    undo: Vec<(usize, Op)>,
}

impl Default for Tracks {
    fn default() -> Self {
        Tracks {
            items: Vec::new(),
            path: String::new(),
            guide: None,
            amount: 1.0,
            tightness: 0.8,
            protect: false,
            protect_from: 0.0,
            protect_to: 0.0,
            all: false,
            double_amount: 1.0,
            undo: Vec::new(),
        }
    }
}

impl Tracks {
    /// Adds a take; refuses past [`MAX_TRACKS`].
    pub fn add(&mut self, clip: Clip) -> Result<usize, String> {
        if self.items.len() >= MAX_TRACKS {
            return Err(tl!("Too many tracks: remove one first").to_string());
        }
        self.items.push(Take { clip, notes: None, job: None });
        if self.guide.is_none() {
            self.guide = Some(self.items.len() - 1);
        }
        Ok(self.items.len() - 1)
    }

    /// Starts note detection of take `i` in the background.
    pub fn detect(&mut self, i: usize) {
        let Some(t) = self.items.get_mut(i) else { return };
        let (tx, rx) = channel();
        let c = t.clip.clone();
        if std::thread::Builder::new().name("track-notes".into()).spawn(move || drop(tx.send(Notes::detect(&c.samples, c.sample_rate)))).is_ok() {
            t.job = Some(rx);
        }
    }

    pub fn busy(&self) -> bool {
        self.items.iter().any(|t| t.job.is_some())
    }

    fn poll(&mut self) {
        for t in &mut self.items {
            if let Some(rx) = &t.job {
                match rx.try_recv() {
                    Ok(n) => {
                        t.notes = Some(n);
                        t.job = None;
                    }
                    Err(TryRecvError::Disconnected) => t.job = None,
                    Err(TryRecvError::Empty) => {}
                }
            }
        }
    }

    fn protected(&self) -> Vec<(f64, f64)> {
        if self.protect && self.protect_to > self.protect_from { vec![(self.protect_from, self.protect_to)] } else { Vec::new() }
    }

    /// The guide's notes, or why there are none.
    fn guide_notes(&self) -> Result<Notes, String> {
        let g = self.guide.and_then(|g| self.items.get(g)).ok_or_else(|| tl!("Add a track and make it the guide").to_string())?;
        g.notes.clone().ok_or_else(|| tl!("Detect the guide's notes first").to_string())
    }

    /// Applies `ops` to take `i`'s notes, kept for Undo Track Edit.
    fn apply(&mut self, i: usize, ops: Vec<Op>) -> usize {
        let mut n = 0;
        if let Some(notes) = self.items.get_mut(i).and_then(|t| t.notes.as_mut()) {
            for op in ops {
                if let Ok(inv) = notes.apply(&op) {
                    self.undo.push((i, inv));
                    n += 1;
                }
            }
        }
        if self.undo.len() > weavecraft_core::limits::MAX_UNDO {
            let extra = self.undo.len() - weavecraft_core::limits::MAX_UNDO;
            self.undo.drain(..extra);
        }
        n
    }

    pub fn undo(&mut self) -> bool {
        let Some((i, op)) = self.undo.pop() else { return false };
        if let Some(notes) = self.items.get_mut(i).and_then(|t| t.notes.as_mut()) {
            let _ = notes.apply(&op);
        }
        true
    }

    /// (start, end, pitch) of every other track's active notes, for the editor's background.
    pub fn ghosts(&self) -> Vec<(usize, f64, f64, f64)> {
        let mut out = Vec::new();
        for (i, t) in self.items.iter().enumerate() {
            let Some(n) = &t.notes else { continue };
            let fps = n.fps();
            for m in n.notes.iter().filter(|m| m.active) {
                let s = m.start as f64 / fps + m.edit.shift;
                out.push((i, s, s + m.frames() as f64 / fps * m.edit.stretch, m.pitch + m.edit.pitch));
            }
        }
        out
    }
}

/// Where each note starts, for quantising to another track.
fn starts(n: &Notes) -> Vec<f64> {
    let fps = n.fps();
    let mut v: Vec<f64> = n.notes.iter().filter(|m| m.active).map(|m| m.start as f64 / fps + m.edit.shift).collect();
    v.sort_by(f64::total_cmp);
    v
}

/// The other tracks section of the Notes pane.
pub fn section(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    app.tracks.poll();
    if app.tracks.busy() {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
    }
    egui::CollapsingHeader::new(tl!("Tracks and guide")).id_salt("notes-tracks").default_open(false).show(ui, |ui| {
        let mut add = false;
        let (mut swap, mut remove, mut detect) = (None, None, None);
        ui.horizontal_wrapped(|ui| {
            crate::spectral_ui::path_field(ui, tl!("Track file"), tl!("Path to an audio file"), &mut app.tracks.path, crate::browse::Pick::Open);
            add = ui.button(tl!("Add Track")).clicked();
        });
        for (i, t) in app.tracks.items.iter().enumerate() {
            ui.horizontal_wrapped(|ui| {
                if ui.radio(app.tracks.guide == Some(i), tlf!("Guide: {name}", name = t.clip.name)).clicked() {
                    app.tracks.guide = Some(i);
                }
                let notes = t.notes.as_ref().map_or(0, |n| n.notes.iter().filter(|m| m.active).count());
                ui.label(egui::RichText::new(tlf!("{seconds} s, {count} notes", seconds = format!("{:.1}", t.clip.seconds()), count = notes)).color(pal.weak));
                if t.job.is_some() {
                    ui.add(egui::Spinner::new());
                } else if ui.button(tlf!("Detect notes of {name}", name = t.clip.name)).clicked() {
                    detect = Some(i);
                }
                if ui.button(tlf!("Edit {name}", name = t.clip.name)).on_hover_text(tl!("Swap it with the clip being edited")).clicked() {
                    swap = Some(i);
                }
                if ui.button(tlf!("Remove {name}", name = t.clip.name)).clicked() {
                    remove = Some(i);
                }
            });
        }
        if add {
            let p = std::path::PathBuf::from(app.tracks.path.trim());
            app.clip.message = match Clip::open(&p).and_then(|c| app.tracks.add(c)) {
                Ok(i) => {
                    app.tracks.detect(i);
                    tl!("Track added").to_string()
                }
                Err(e) => tlf!("Could not open {file}: {error}", file = p.display(), error = e),
            };
        }
        if let Some(i) = detect {
            app.tracks.detect(i);
        }
        if let Some(i) = remove
            && i < app.tracks.items.len()
        {
            app.tracks.items.remove(i);
            app.tracks.undo.clear();
            app.tracks.guide = app.tracks.guide.and_then(|g| {
                if g == i {
                    None
                } else if g > i {
                    Some(g - 1)
                } else {
                    Some(g)
                }
            });
        }
        if let Some(i) = swap
            && let (Some(t), Some(c)) = (app.tracks.items.get_mut(i), app.clip.clip.clone())
        {
            let take = std::mem::replace(t, Take { clip: c, notes: app.clip.notes.clone(), job: None });
            app.tracks.undo.clear();
            app.clip.set_clip(take.clip);
            app.clip.notes = take.notes;
            app.clip.selected = app.clip.notes.as_ref().and_then(|n| n.notes.first().map(|m| m.id));
        }
        if app.tracks.items.is_empty() {
            return;
        }
        // matching the clip (or every track) to the guide
        let t = &mut app.tracks;
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::Slider::new(&mut t.amount, 0.0..=1.0).text(tl!("Amount")));
            ui.checkbox(&mut t.all, tl!("All tracks")).on_hover_text(tl!("Match and quantise every track, not only the clip being edited"));
            ui.checkbox(&mut t.protect, tl!("Protect"));
            ui.add_enabled(t.protect, egui::DragValue::new(&mut t.protect_from).range(0.0..=600.0).speed(0.05).prefix(tl!("from ")).suffix(" s"));
            ui.add_enabled(t.protect, egui::DragValue::new(&mut t.protect_to).range(0.0..=600.0).speed(0.05).prefix(tl!("to ")).suffix(" s"));
        });
        let (mut pitch, mut timing, mut align_it, mut double, mut undo) = (false, false, false, false, false);
        ui.horizontal_wrapped(|ui| {
            pitch = ui
                .button(tl!("Match Pitch to Guide"))
                .on_hover_text(tl!("Unisons and octaves take the guide's pitch and vibrato; harmonies keep their pitch"))
                .clicked();
            timing = ui.button(tl!("Quantise to Guide")).on_hover_text(tl!("Move note starts toward the guide's note starts")).clicked();
            ui.add(egui::Slider::new(&mut app.tracks.tightness, 0.0..=1.0).text(tl!("Tightness")));
            align_it =
                ui.button(tl!("Align to Guide")).on_hover_text(tl!("Play the clip in time with the guide: Play Edit and Export Edit use the result")).clicked();
            ui.add(egui::Slider::new(&mut app.tracks.double_amount, 0.0..=2.0).text(tl!("Double width")));
            double = ui
                .button(tl!("Make Double"))
                .on_hover_text(tl!("Add a double of the clip as a new track: the same performance with a slow wander in timing and pitch"))
                .clicked();
            undo = ui.add_enabled(!app.tracks.undo.is_empty(), egui::Button::new(tl!("Undo Track Edit"))).clicked();
        });
        if undo {
            app.tracks.undo();
        }
        if pitch || timing {
            app.clip.message = match app.tracks.guide_notes() {
                Err(e) => e,
                Ok(guide) => {
                    let m = PitchMatch { amount: app.tracks.amount, unison: 1.0, protect: app.tracks.protected() };
                    let make =
                        |dub: &Notes| if pitch { match_pitch(&guide, dub, &m) } else { scales::quantise_to_beats(dub, &starts(&guide), 1, app.tracks.amount) };
                    let mut count = 0;
                    if let Some(n) = app.clip.notes.clone() {
                        let ops = make(&n);
                        count += ops.len();
                        for op in ops {
                            app.clip.apply(op);
                        }
                    }
                    if app.tracks.all {
                        let others: Vec<(usize, Vec<Op>)> = app
                            .tracks
                            .items
                            .iter()
                            .enumerate()
                            .filter(|(i, _)| Some(*i) != app.tracks.guide)
                            .filter_map(|(i, t)| t.notes.as_ref().map(|n| (i, make(n))))
                            .collect();
                        for (i, ops) in others {
                            count += app.tracks.apply(i, ops);
                        }
                    }
                    tlf!("{count} notes edited", count = count)
                }
            };
        }
        if align_it {
            let guide = app.tracks.guide.and_then(|g| app.tracks.items.get(g)).map(|t| t.clip.clone());
            app.clip.message = match (guide, app.clip.clip.clone()) {
                (Some(g), Some(c)) if g.sample_rate == c.sample_rate => {
                    let opts = align::Options { tightness: app.tracks.tightness, sync: Vec::new(), protect: app.tracks.protected() };
                    app.clip.rendered = Some(std::sync::Arc::new(align::align(&g.samples, &c.samples, c.sample_rate, &opts)));
                    tl!("Aligned to the guide: Play Edit plays it").to_string()
                }
                (Some(_), Some(_)) => tl!("The guide and the clip have different sample rates").to_string(),
                _ => tl!("Open a clip and add a guide track first").to_string(),
            };
        }
        if double && let Some(c) = app.clip.clip.clone() {
            let d = Clip {
                name: tlf!("Double of {name}", name = c.name),
                sample_rate: c.sample_rate,
                samples: std::sync::Arc::new(align::double(&c.samples, c.sample_rate, app.tracks.double_amount, app.tracks.items.len() as u64 + 1)),
            };
            app.clip.message = match app.tracks.add(d) {
                Ok(i) => {
                    app.tracks.detect(i);
                    tl!("Double added as a track").to_string()
                }
                Err(e) => e,
            };
        }
    });
}
