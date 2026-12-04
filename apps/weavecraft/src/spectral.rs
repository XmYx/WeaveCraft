//! The Spectral workspace's recording and its spectrogram: what an audio node (or the mix of
//! every output) played is kept as a clip, analysed as it arrives and drawn as a scrolling
//! spectrogram. The numbers behind the picture (scales, curves, loudness) live in
//! `weavecraft_nodes::analysis`; this holds the state and builds the picture.

use std::path::{Path, PathBuf};

use egui::{Color32, ColorImage, Context, TextureHandle, TextureOptions};
use weavecraft_graph::NodeId;
use weavecraft_nodes::analysis::loudness::{self, Meter, Reading};
use weavecraft_nodes::analysis::module::{self, Edit, Presets, Values};
use weavecraft_nodes::analysis::select::{Book, DEFAULT_SIMILARITY, Selection, find_similar};
use weavecraft_nodes::analysis::stft::{Analyzer, Column, Display, RowMap, analyse, column_at, levels, snap_fft};

use crate::theme::Palette;

/// The longest take the view keeps, in seconds; a longer one stops recording.
pub const MAX_SECS: f64 = 120.0;
/// The widest picture built, in columns (a wider view is thinned).
const MAX_PICTURE_COLUMNS: usize = 2048;

/// What the picture was built from, so an unchanged view is not built again.
#[derive(Clone, Debug, PartialEq)]
struct PictureKey {
    revision: u64,
    columns: usize,
    display: Display,
    start: f64,
    window: f64,
    size: (usize, usize),
    light: bool,
    sample_rate: u32,
}

/// The most edits that can be taken back.
const MAX_HISTORY: usize = 6;

/// The edit modules' state: which module, its values, how it previews and its presets.
pub struct Modules {
    pub query: String,
    pub id: &'static str,
    pub values: Values,
    /// Hear (see) the selection as it was.
    pub bypass: bool,
    /// Hear (see) only what the module removes.
    pub delta: bool,
    /// Loop the preview over the selection.
    pub looping: bool,
    /// Where the looping preview is, in seconds.
    pub pos: f64,
    pub presets: Presets,
    pub preset_name: String,
    /// The name a selection is saved under.
    pub selection_name: String,
    preview: Option<(String, Option<Edit>)>,
}

impl Default for Modules {
    fn default() -> Self {
        let m = &module::MODULES[0];
        Modules {
            query: String::new(),
            id: m.id,
            values: module::defaults(m),
            bypass: false,
            delta: false,
            looping: false,
            pos: 0.0,
            presets: Presets::with_factory(),
            preset_name: String::new(),
            selection_name: String::new(),
            preview: None,
        }
    }
}

impl Modules {
    /// Picks a module and puts its defaults in.
    pub fn choose(&mut self, id: &str) {
        if let Some(m) = module::module(id) {
            self.id = m.id;
            self.values = module::defaults(m);
        }
    }

    /// Loads preset `name` of the current module; false when there is none.
    pub fn load(&mut self, name: &str) -> bool {
        match self.presets.find(self.id, name).cloned() {
            Some(p) => {
                self.values = p.values;
                true
            }
            None => false,
        }
    }
}

pub struct SpectralView {
    pub sample_rate: u32,
    clip: Vec<f32>,
    pub display: Display,
    analyzer: Analyzer,
    cols: Vec<Column>,
    /// Seconds of the clip across the view.
    pub window: f64,
    /// The view follows the end of the clip while it records.
    pub follow: bool,
    /// The left edge in seconds when not following.
    pub start: f64,
    /// The node whose first output is recorded; `None` is the mix of every audio output.
    pub source: Option<NodeId>,
    meter: Meter,
    pub reading: Reading,
    /// The index in [`loudness::TARGETS`] the readout compares with.
    pub target: usize,
    /// Moves whenever the clip changes other than by appending.
    revision: u64,
    full: bool,
    picture: Option<(TextureHandle, PictureKey)>,
    /// A file a host opened is in the view; recording stops until it is cleared.
    pub loaded: bool,
    /// The host that opened the file, for Send Back.
    pub host: Option<crate::bridge::Request>,
    /// A position to mark on the picture, seconds (where the host asked to open).
    pub marker: Option<f64>,
    pub selection: Option<Selection>,
    /// Where a selection drag began: seconds and Hz.
    pub drag_from: Option<(f64, f64)>,
    /// Events that look like the selection, from [`SpectralView::select_similar`].
    pub similar: Vec<Selection>,
    pub book: Book,
    pub mods: Modules,
    history: Vec<Vec<f32>>,
    store: Option<PathBuf>,
    thumb: Option<(TextureHandle, String)>,
    sel_reading: Option<(String, Reading)>,
}

impl Default for SpectralView {
    fn default() -> Self {
        SpectralView::new()
    }
}

impl SpectralView {
    pub fn new() -> SpectralView {
        let display = Display::default();
        SpectralView {
            sample_rate: 48_000,
            clip: Vec::new(),
            display,
            analyzer: Analyzer::new(display.fft),
            cols: Vec::new(),
            window: 8.0,
            follow: true,
            start: 0.0,
            source: None,
            meter: Meter::new(48_000.0),
            reading: Reading::SILENT,
            target: 0,
            revision: 0,
            full: false,
            picture: None,
            loaded: false,
            host: None,
            marker: None,
            selection: None,
            drag_from: None,
            similar: Vec::new(),
            book: Book::default(),
            mods: Modules::default(),
            history: Vec::new(),
            store: None,
            thumb: None,
            sel_reading: None,
        }
    }

    /// Keeps presets and saved selections in `dir` (read now, written when they change).
    pub fn set_store(&mut self, dir: Option<PathBuf>) {
        self.store = dir;
        let Some(dir) = &self.store else { return };
        if let Some(p) = read_json::<Presets>(&dir.join("presets.json")) {
            self.mods.presets = p.sanitised();
        }
        if let Some(b) = read_json::<Book>(&dir.join("selections.json")) {
            self.book = b.sanitised(f64::MAX, 384_000.0);
        }
    }

    /// Writes the presets and the saved selections.
    pub fn save_store(&self) -> Result<(), String> {
        let Some(dir) = &self.store else { return Ok(()) };
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        write_json(&dir.join("presets.json"), &self.mods.presets)?;
        write_json(&dir.join("selections.json"), &self.book)
    }

    /// Keeps `sel`, held inside the clip and the band.
    pub fn select(&mut self, sel: Selection) {
        self.similar.clear();
        self.selection = Some(sel.sanitised(self.duration(), f64::from(self.sample_rate) / 2.0));
    }

    /// The audio of the selection.
    pub fn selected_audio(&self) -> &[f32] {
        let Some(sel) = &self.selection else { return &[] };
        self.clip.get(sel.samples(f64::from(self.sample_rate), self.clip.len())).unwrap_or(&[])
    }

    /// The loudness of the selection alone, measured again only when the selection or the clip
    /// has changed.
    pub fn selection_reading(&mut self) -> Option<Reading> {
        let sel = self.selection.as_ref()?;
        let key = format!("{:?}|{}|{}", (sel.start, sel.end), self.revision, self.clip.len());
        if self.sel_reading.as_ref().is_none_or(|(k, _)| *k != key) {
            let a = self.selected_audio();
            let r = if a.is_empty() { Reading::SILENT } else { loudness::measure(a, f64::from(self.sample_rate)) };
            self.sel_reading = Some((key, r));
        }
        self.sel_reading.as_ref().map(|(_, r)| *r)
    }

    /// Finds the events that look like the selection (the selection stays as it is).
    pub fn select_similar(&mut self) -> usize {
        let Some(sel) = self.selection.clone() else { return 0 };
        self.similar = find_similar(&self.cols, self.display.fft, f64::from(self.sample_rate), &sel, DEFAULT_SIMILARITY, 32);
        self.similar.len()
    }

    /// The current module run on the selection, kept until something it depends on changes.
    pub fn preview_edit(&mut self) -> Option<&Edit> {
        let sel = self.selection.as_ref()?;
        let key = format!("{}|{:?}|{:?}|{}|{}", self.mods.id, self.mods.values, sel, self.revision, self.clip.len());
        if self.mods.preview.as_ref().is_none_or(|(k, _)| *k != key) {
            let e = module::edit(self.mods.id, &self.mods.values, &self.clip, f64::from(self.sample_rate), sel).ok();
            self.mods.preview = Some((key, e));
        }
        self.mods.preview.as_ref().and_then(|(_, e)| e.as_ref())
    }

    /// What a preview plays: the selection as it was (bypass), what the module removes (delta)
    /// or what it makes.
    pub fn preview_audio(&mut self) -> Vec<f32> {
        let (bypass, delta) = (self.mods.bypass, self.mods.delta);
        let dry = self.selected_audio().to_vec();
        match self.preview_edit() {
            None => dry,
            Some(_) if bypass => dry,
            Some(e) if delta => e.removed.clone(),
            Some(e) => e.replacement.clone(),
        }
    }

    /// Puts the current module's result into the clip; the one step can be taken back.
    /// Says how many stretches a shortening found and how many seconds it took out.
    pub fn apply(&mut self) -> Result<(usize, f64), String> {
        let sel = self.selection.clone().ok_or_else(|| "Select some audio first".to_string())?;
        let sr = f64::from(self.sample_rate);
        let e = module::edit(self.mods.id, &self.mods.values, &self.clip, sr, &sel)?;
        self.history.push(self.clip.clone());
        if self.history.len() > MAX_HISTORY {
            self.history.remove(0);
        }
        let range = module::splice(&mut self.clip, &e);
        self.rebuild();
        let mut s = sel;
        s.start = range.start as f64 / sr;
        s.end = range.end as f64 / sr;
        self.selection = Some(s);
        self.similar.clear();
        Ok((e.regions, if e.regions > 0 { e.removed.len() as f64 / sr } else { 0.0 }))
    }

    pub fn can_undo_edit(&self) -> bool {
        !self.history.is_empty()
    }

    /// Takes back the last applied edit.
    pub fn undo_edit(&mut self) -> bool {
        let Some(old) = self.history.pop() else { return false };
        self.clip = old;
        self.rebuild();
        if let Some(s) = self.selection.take() {
            self.selection = Some(s.sanitised(self.duration(), f64::from(self.sample_rate) / 2.0));
        }
        self.similar.clear();
        true
    }

    /// Analyses the clip again from the start (after an edit).
    fn rebuild(&mut self) {
        self.analyzer = Analyzer::new(self.display.fft);
        self.cols.clear();
        self.analyzer.push(&self.clip, &mut self.cols);
        self.meter = Meter::new(f64::from(self.sample_rate));
        self.meter.push(&self.clip);
        self.reading = self.meter.reading();
        self.full = false;
        self.revision += 1;
    }

    /// A small picture of the preview audio in `size` pixels, coloured as the main picture.
    pub fn thumbnail(&mut self, ctx: &Context, pal: &Palette, light: bool, size: (usize, usize)) -> Option<egui::TextureId> {
        let audio = self.preview_audio();
        if audio.is_empty() {
            return None;
        }
        let (w, h) = (size.0.clamp(16, 1024), size.1.clamp(16, 512));
        let key = format!("{}|{}|{:?}|{:?}|{light}|{}", self.mods.id, audio.len(), self.display, (w, h), audio.iter().map(|s| s.abs()).sum::<f32>());
        if let Some((tex, k)) = &self.thumb
            && *k == key
        {
            return Some(tex.id());
        }
        let sr = f64::from(self.sample_rate);
        let capped = &audio[..audio.len().min((20.0 * sr) as usize)];
        let cols = analyse(capped, self.display.fft);
        let stride = cols.len().div_ceil(w).max(1);
        let map = RowMap::new(self.display.scale, self.display.fft / 2 + 1, sr, h, self.display.scale.min_hz(), sr / 2.0);
        let px = levels(&cols, 0..cols.len(), stride, &map, &self.display);
        let width = cols.len().div_ceil(stride);
        if width == 0 || px.len() != width * map.height() {
            return None;
        }
        let image = ColorImage::new([width, map.height()], px.iter().map(|t| ramp(*t, pal)).collect());
        match self.thumb.as_mut() {
            Some((tex, k)) => {
                tex.set(image, TextureOptions::LINEAR);
                *k = key;
            }
            None => self.thumb = Some((ctx.load_texture("weavecraft-preview-spectrogram", image, TextureOptions::LINEAR), key)),
        }
        self.thumb.as_ref().map(|(t, _)| t.id())
    }

    pub fn clip(&self) -> &[f32] {
        &self.clip
    }

    #[cfg(test)]
    pub fn columns(&self) -> &[Column] {
        &self.cols
    }

    pub fn duration(&self) -> f64 {
        self.clip.len() as f64 / f64::from(self.sample_rate.max(1))
    }

    /// The recording stopped at [`MAX_SECS`].
    pub fn is_full(&self) -> bool {
        self.full
    }

    /// Forgets the take: a new one starts.
    pub fn clear(&mut self) {
        self.clip.clear();
        self.cols.clear();
        self.analyzer.reset();
        self.meter.reset();
        self.reading = Reading::SILENT;
        self.full = false;
        self.start = 0.0;
        self.loaded = false;
        self.host = None;
        self.marker = None;
        self.selection = None;
        self.similar.clear();
        self.history.clear();
        self.revision += 1;
    }

    /// Appends audio the engine played at `sample_rate`. A different rate starts a new take.
    pub fn ingest(&mut self, samples: &[f32], sample_rate: u32) {
        if samples.is_empty() || self.loaded {
            return;
        }
        let rate = sample_rate.clamp(8_000, 768_000);
        if rate != self.sample_rate {
            self.sample_rate = rate;
            self.meter = Meter::new(f64::from(rate));
            self.clear();
        }
        let room = ((MAX_SECS * f64::from(rate)) as usize).saturating_sub(self.clip.len());
        let take = &samples[..samples.len().min(room)];
        self.full = take.len() < samples.len() || room == take.len();
        if take.is_empty() {
            return;
        }
        self.clip.extend_from_slice(take);
        self.analyzer.push(take, &mut self.cols);
        self.meter.push(take);
        self.reading = self.meter.reading();
    }

    /// Puts a file's audio in the view in place of the recording, and stops recording.
    pub fn load(&mut self, samples: Vec<f32>, sample_rate: u32) {
        self.clear();
        let rate = sample_rate.clamp(8_000, 768_000);
        self.sample_rate = rate;
        let cap = (MAX_SECS * f64::from(rate)) as usize;
        self.clip = samples;
        self.clip.truncate(cap);
        self.loaded = true;
        self.follow = false;
        self.rebuild();
        self.full = false;
    }

    /// Starts the programme measurement again from now; the recording stays.
    pub fn reset_loudness(&mut self) {
        self.meter.reset();
        self.reading = Reading::SILENT;
    }

    /// Changes how the picture is drawn; a new transform size analyses the clip again.
    pub fn set_display(&mut self, d: Display) {
        let d = d.sanitised();
        if d.fft != self.display.fft {
            self.analyzer = Analyzer::new(d.fft);
            self.cols.clear();
            self.analyzer.push(&self.clip, &mut self.cols);
        }
        self.display = d;
    }

    /// The span shown, in seconds: (left edge, right edge).
    pub fn visible(&self) -> (f64, f64) {
        let window = self.window.clamp(1.0, 60.0);
        let start = if self.follow { (self.duration() - window).max(0.0) } else { self.start.clamp(0.0, (self.duration() - window).max(0.0)) };
        (start, start + window)
    }

    /// The decibels at `seconds` and `hz` in the analysis, for the pointer readout.
    pub fn db_at(&self, seconds: f64, hz: f64) -> Option<f32> {
        let k = column_at(seconds, self.display.fft, f64::from(self.sample_rate));
        let col = self.cols.get(k)?;
        let bin = (hz / (f64::from(self.sample_rate) / self.display.fft as f64)).round() as usize;
        col.get(bin).copied()
    }

    /// The picture of the visible span in `size` pixels, coloured from the theme: quiet is the
    /// panel's sunken colour, loud runs through the accent to the text colour. Built again only
    /// when something it shows has changed.
    pub fn picture(&mut self, ctx: &Context, pal: &Palette, light: bool, size: (usize, usize)) -> Option<egui::TextureId> {
        let (w, h) = (size.0.clamp(16, 4096), size.1.clamp(16, 2048));
        let (start, _) = self.visible();
        let key = PictureKey {
            revision: self.revision,
            columns: self.cols.len(),
            display: self.display,
            start,
            window: self.window,
            size: (w, h),
            light,
            sample_rate: self.sample_rate,
        };
        if let Some((tex, k)) = &self.picture
            && *k == key
        {
            return Some(tex.id());
        }
        let sr = f64::from(self.sample_rate);
        let fft = snap_fft(self.display.fft);
        let hop = fft / 4;
        let first = column_at(start, fft, sr);
        let count = ((self.window.clamp(1.0, 60.0) * sr) / hop as f64).ceil() as usize;
        let stride = count.div_ceil(MAX_PICTURE_COLUMNS).max(1);
        let map = RowMap::new(self.display.scale, fft / 2 + 1, sr, h, self.display.scale.min_hz(), sr / 2.0);
        let px = levels(&self.cols, first..first + count, stride, &map, &self.display);
        let width = count.div_ceil(stride).min(1 << 14);
        if width == 0 || px.len() != width * map.height() {
            return None;
        }
        let image = ColorImage::new([width, map.height()], px.iter().map(|t| ramp(*t, pal)).collect());
        match self.picture.as_mut() {
            Some((tex, k)) => {
                tex.set(image, TextureOptions::LINEAR);
                *k = key;
            }
            None => self.picture = Some((ctx.load_texture("weavecraft-spectrogram", image, TextureOptions::LINEAR), key)),
        }
        self.picture.as_ref().map(|(t, _)| t.id())
    }

    /// The loudness target the readout compares with.
    pub fn target(&self) -> &'static loudness::Target {
        loudness::TARGETS.get(self.target).unwrap_or(&loudness::TARGETS[0])
    }
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = std::fs::read(path).ok()?;
    match serde_json::from_slice(&bytes) {
        Ok(v) => Some(v),
        Err(e) => {
            log::warn!("{}: {e}; starting without it", path.display());
            None
        }
    }
}

fn write_json<T: serde::Serialize>(path: &Path, v: &T) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(v).map_err(|e| e.to_string())?;
    craft_atomic::atomic_write(path, &bytes).map_err(|e| format!("{}: {e}", path.display()))
}

/// The colour of a brightness from 0 to 1: sunken, through the accent, to the text colour.
pub fn ramp(t: f32, pal: &Palette) -> Color32 {
    let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
    if t < 0.55 { mix(pal.sunken, pal.accent, t / 0.55) } else { mix(pal.accent, pal.text, (t - 0.55) / 0.45) }
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let f = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_nodes::analysis::scale::FreqScale;

    fn sine(hz: f32, secs: f64, sr: u32) -> Vec<f32> {
        (0..(secs * f64::from(sr)) as usize).map(|k| 0.5 * (std::f32::consts::TAU * hz * k as f32 / sr as f32).sin()).collect()
    }

    #[test]
    fn audio_arrives_in_pieces_and_the_columns_and_loudness_follow() {
        let mut v = SpectralView::new();
        let x = sine(1000.0, 5.0, 48_000);
        for c in x.chunks(800) {
            v.ingest(c, 48_000);
        }
        assert_eq!(v.clip().len(), x.len());
        assert!(v.columns().len() > 400);
        assert!(v.reading.integrated.is_finite() && v.reading.integrated > -12.0 && v.reading.integrated < -6.0, "{}", v.reading.integrated);
        v.clear();
        assert!(v.clip().is_empty() && v.columns().is_empty() && !v.reading.integrated.is_finite());
    }

    #[test]
    fn a_new_transform_size_analyses_the_whole_clip_again_and_keeps_streaming() {
        let mut v = SpectralView::new();
        v.ingest(&sine(500.0, 3.0, 48_000), 48_000);
        let before = v.columns().len();
        v.set_display(Display { fft: 8192, scale: FreqScale::Mel, ..Display::default() });
        assert_eq!(v.display.fft, 8192);
        assert_eq!(v.columns()[0].len(), 4097);
        assert!(v.columns().len() < before, "bigger transform, fewer columns");
        let n = v.columns().len();
        v.ingest(&sine(500.0, 1.0, 48_000), 48_000);
        assert!(v.columns().len() > n);
        v.set_display(Display { fft: 99, ..v.display });
        assert_eq!(v.display.fft, 512, "an odd size snaps to an offered one");
    }

    #[test]
    fn a_different_sample_rate_starts_a_new_take_and_a_full_clip_stops_recording() {
        let mut v = SpectralView::new();
        v.ingest(&sine(500.0, 1.0, 48_000), 48_000);
        v.ingest(&sine(500.0, 1.0, 44_100), 44_100);
        assert_eq!(v.sample_rate, 44_100);
        assert_eq!(v.clip().len(), 44_100, "the first take went");
        let mut w = SpectralView::new();
        let minute = vec![0.1f32; 48_000 * 60];
        w.ingest(&minute, 48_000);
        assert!(!w.is_full());
        w.ingest(&minute, 48_000);
        assert!(w.is_full(), "exactly full");
        w.ingest(&minute, 48_000);
        assert!(w.is_full());
        assert_eq!(w.clip().len(), 48_000 * 120);
    }

    #[test]
    fn the_view_follows_the_end_or_stays_where_it_was_put() {
        let mut v = SpectralView::new();
        v.ingest(&sine(500.0, 20.0, 48_000), 48_000);
        v.window = 8.0;
        assert_eq!(v.visible(), (12.0, 20.0));
        v.follow = false;
        v.start = 3.0;
        assert_eq!(v.visible(), (3.0, 11.0));
        v.start = 500.0;
        assert_eq!(v.visible().0, 12.0, "held inside the clip");
        v.window = f64::NAN.clamp(1.0, 60.0);
        assert!(v.visible().0.is_finite());
    }

    fn recorded_pauses() -> SpectralView {
        let mut v = SpectralView::new();
        let mut x = sine(440.0, 0.5, 48_000);
        x.extend(std::iter::repeat_n(0.0, 96_000));
        x.extend(sine(440.0, 0.5, 48_000));
        v.ingest(&x, 48_000);
        v
    }

    #[test]
    fn a_module_previews_on_the_selection_then_applies_and_one_undo_takes_it_back() {
        let mut v = recorded_pauses();
        assert!(v.apply().is_err(), "nothing selected");
        v.select(Selection::new(0.0, v.duration(), 0.0, 24_000.0));
        v.mods.choose("shorten");
        let before = v.clip().len();
        let preview = v.preview_audio();
        assert!(preview.len() < before - 90_000, "the preview is the shortened sound");
        v.mods.delta = true;
        let removed = v.preview_audio();
        assert!(removed.len() > 85_000 && removed.iter().all(|s| s.abs() < 1e-6), "the delta is the silence that was cut");
        v.mods.bypass = true;
        assert_eq!(v.preview_audio().len(), before, "bypass is the selection as it was");
        let (regions, secs) = v.apply().unwrap();
        assert_eq!(regions, 1);
        assert!(secs > 1.8);
        assert!(v.clip().len() < before - 90_000);
        assert!(v.reading.integrated.is_finite());
        assert!((v.selection.as_ref().unwrap().end - v.duration()).abs() < 1e-6);
        assert!(v.undo_edit());
        assert_eq!(v.clip().len(), before);
        assert!(!v.undo_edit());
    }

    #[test]
    fn select_similar_marks_the_matching_events_and_clearing_forgets_them() {
        let mut v = SpectralView::new();
        let mut x = vec![0.0f32; 48_000 * 4];
        for at in [0.5, 1.8, 3.0] {
            for (k, s) in sine(1000.0, 0.4, 48_000).iter().enumerate() {
                x[(at * 48_000.0) as usize + k] += s;
            }
        }
        v.ingest(&x, 48_000);
        v.select(Selection::new(0.55, 0.85, 500.0, 2000.0));
        assert_eq!(v.select_similar(), 2);
        v.clear();
        assert!(v.similar.is_empty() && v.selection.is_none());
    }

    #[test]
    fn presets_and_saved_selections_survive_a_restart_and_a_broken_file_is_ignored() {
        let dir = std::env::temp_dir().join(format!("weavecraft-spectral-test-{}", std::process::id()));
        let mut v = SpectralView::new();
        v.set_store(Some(dir.clone()));
        v.mods.choose("shorten");
        v.mods.values.insert("keep".into(), 77.0);
        v.mods.presets.save("mine", "shorten", &v.mods.values.clone()).unwrap();
        v.book.save("take", &Selection::new(1.0, 2.0, 100.0, 900.0)).unwrap();
        v.save_store().unwrap();
        let mut w = SpectralView::new();
        w.set_store(Some(dir.clone()));
        w.mods.choose("shorten");
        assert!(w.mods.load("mine"));
        assert_eq!(w.mods.values["keep"], 77.0);
        assert_eq!(w.book.get("take").unwrap().end, 2.0);
        std::fs::write(dir.join("presets.json"), b"{ not json").unwrap();
        let mut z = SpectralView::new();
        z.set_store(Some(dir.clone()));
        assert!(z.mods.presets.find("normalise", "EBU R128 (-23 LUFS)").is_some(), "the factory presets stay");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_loaded_file_replaces_the_recording_and_stops_it_until_cleared() {
        let mut v = SpectralView::new();
        v.ingest(&sine(300.0, 1.0, 48_000), 48_000);
        v.load(sine(500.0, 2.0, 44_100), 44_100);
        assert_eq!((v.sample_rate, v.clip().len(), v.loaded, v.follow), (44_100, 88_200, true, false));
        assert!(!v.columns().is_empty() && v.reading.integrated.is_finite());
        v.ingest(&sine(300.0, 1.0, 44_100), 44_100);
        assert_eq!(v.clip().len(), 88_200, "a loaded file is not recorded over");
        v.clear();
        assert!(!v.loaded && v.host.is_none());
        v.ingest(&sine(300.0, 1.0, 44_100), 44_100);
        assert_eq!(v.clip().len(), 44_100);
    }

    #[test]
    fn the_ramp_runs_from_sunken_through_the_accent_to_the_text() {
        let pal = crate::theme::Theme::load(true, None).palette(false);
        assert_eq!(ramp(0.0, &pal), pal.sunken);
        assert_eq!(ramp(1.0, &pal), pal.text);
        assert_eq!(ramp(0.55, &pal), pal.accent);
        assert_eq!(ramp(f32::NAN, &pal), pal.sunken);
    }
}
