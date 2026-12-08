//! The Spectrogram's words: a speech transcript on the recording's timeline. A transcript comes
//! from a subtitle or word-timing file, or from AI Transcribe when a speech model is installed.
//! Clicking a word selects the audio it covers; Find selects where a phrase is said.

use egui::Ui;
use weavecraft_nodes::analysis::select::Selection;
use weavecraft_spectral::transcript::Transcript;

use crate::app::WeaveApp;

/// The most word buttons drawn at once (the visible stretch).
const MAX_SHOWN: usize = 400;
/// The largest transcript file read, bytes.
const MAX_FILE: u64 = 64 << 20;

/// The words of the recording and the search over them.
#[derive(Default)]
pub struct Words {
    pub transcript: Option<Transcript>,
    /// The transcript file typed in.
    pub path: String,
    pub query: String,
    pub hits: Vec<(usize, usize)>,
    /// The hit last selected.
    pub at: usize,
}

impl Words {
    /// Reads a `.srt` subtitle file or `start<TAB>end<TAB>text` lines.
    pub fn import(&mut self) -> Result<usize, String> {
        let p = std::path::PathBuf::from(self.path.trim());
        if self.path.trim().is_empty() {
            return Err(tl!("Type the path of a subtitle or word-timing file").to_string());
        }
        let len = std::fs::metadata(&p).map_err(|e| format!("{}: {e}", p.display()))?.len();
        if len > MAX_FILE {
            return Err(tl!("The file is too large for a transcript").to_string());
        }
        let text = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        let t = Transcript::from_timed_text(&text)?;
        let n = t.words.len();
        self.transcript = Some(t);
        self.hits.clear();
        Ok(n)
    }

    /// Finds the phrase; the next call moves to the next place it is said.
    pub fn find(&mut self) -> Option<(f64, f64)> {
        let t = self.transcript.as_ref()?;
        let hits = t.search(&self.query);
        if hits != self.hits {
            self.hits = hits;
            self.at = 0;
        } else if !self.hits.is_empty() {
            self.at = (self.at + 1) % self.hits.len();
        }
        let (a, b) = *self.hits.get(self.at)?;
        t.span(a, b)
    }
}

/// Selects `start..end` seconds over the whole band.
fn select_time(app: &mut WeaveApp, start: f64, end: f64) {
    let nyq = f64::from(app.spectral.sample_rate) / 2.0;
    app.spectral.select(Selection::new(start, end.max(start + 0.01), 0.0, nyq));
}

/// The words strip under the selection tools.
pub fn strip(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let (mut import, mut ai, mut find, mut srt) = (false, false, false, false);
    ui.horizontal_wrapped(|ui| {
        crate::browse::path_row(ui, tl!("Transcript file"), tl!("Path of a .srt or word-timing file"), &mut app.words.path, crate::browse::Pick::Open);
        import = ui.button(tl!("Import Transcript")).on_hover_text(tl!("Read the words and their times from the file")).clicked();
        ai = ui.button(tl!("AI Transcribe")).on_hover_text(tl!("Write down what is said, with word times, when a speech model is installed")).clicked();
        if app.words.transcript.is_some() {
            crate::toolbar::rule(ui);
            let l = ui.label(egui::RichText::new(tl!("Find words")).color(pal.weak));
            let r = ui.add(egui::TextEdit::singleline(&mut app.words.query).desired_width(140.0)).labelled_by(l.id);
            find = ui.button(tl!("Find Next")).on_hover_text(tl!("Select where the words are said next")).clicked()
                || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
            if !app.words.hits.is_empty() {
                ui.label(egui::RichText::new(tlf!("{at} of {count}", at = app.words.at + 1, count = app.words.hits.len())).color(pal.text));
            }
            srt = ui.button(tl!("Export Subtitles")).on_hover_text(tl!("Write the words as a .srt file beside the transcript file")).clicked();
        }
    });
    if import {
        app.status = match app.words.import() {
            Ok(n) => tlf!("{count} words read", count = n),
            Err(e) => tlf!("Transcript not read: {error}", error = e),
        };
    }
    if ai {
        let models = weavecraft_nodes::spectral_models::Models::installed();
        app.status = match models.transcribe(&app.spectral.mix(), app.spectral.sample_rate, &|| false) {
            Ok(t) => {
                let n = t.words.len();
                app.words.transcript = Some(t);
                app.words.hits.clear();
                tlf!("{count} words transcribed", count = n)
            }
            Err(e) => tlf!("AI Transcribe did not run: {error}", error = e),
        };
    }
    if find {
        match app.words.find() {
            Some((a, b)) => {
                select_time(app, a, b);
                app.spectral.follow = false;
                app.spectral.start = (a - 0.5).max(0.0);
                app.status = tlf!("Found at {seconds} s", seconds = format!("{a:.2}"));
            }
            None => app.status = tl!("Not said in the transcript").to_string(),
        }
    }
    if srt && let Some(t) = &app.words.transcript {
        let base = app.words.path.trim();
        let path = if base.is_empty() { std::path::PathBuf::from("transcript.srt") } else { std::path::Path::new(base).with_extension("words.srt") };
        app.status = match craft_atomic::atomic_write(&path, t.to_srt(8).as_bytes()) {
            Ok(()) => tlf!("Wrote {file}", file = path.display()),
            Err(e) => tlf!("Not exported: {error}", error = e),
        };
    }
    // the words in view, as buttons that select what they cover
    let Some(t) = &app.words.transcript else { return };
    let (a, b) = app.spectral.visible();
    let hit = app.words.hits.get(app.words.at).copied();
    let mut pick = None;
    egui::ScrollArea::horizontal().id_salt("spectral-words").max_height(26.0).show(ui, |ui| {
        ui.horizontal(|ui| {
            for (i, w) in t.words.iter().enumerate().filter(|(_, w)| w.end >= a && w.start <= b).take(MAX_SHOWN) {
                let on = hit.is_some_and(|(f, l)| (f..=l).contains(&i));
                if ui
                    .selectable_label(on, &w.text)
                    .on_hover_text(tlf!("{start} s to {end} s", start = format!("{:.2}", w.start), end = format!("{:.2}", w.end)))
                    .clicked()
                {
                    pick = Some((w.start, w.end));
                }
            }
        });
    });
    if let Some((s, e)) = pick {
        select_time(app, s, e);
    }
}
