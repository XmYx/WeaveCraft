//! The Spectral workspace's recording and its spectrogram: what an audio node (or the mix of
//! every output) played is kept as a clip, analysed as it arrives and drawn as a scrolling
//! spectrogram. The numbers behind the picture (scales, curves, loudness) live in
//! `weavecraft_nodes::analysis`; this holds the state and builds the picture.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::{Color32, ColorImage, Context, TextureHandle, TextureOptions};
use weavecraft_graph::NodeId;
use weavecraft_nodes::analysis::loudness::{self, Meter, Reading};
use weavecraft_nodes::analysis::module::{self, Edit, Presets, Values};
use weavecraft_nodes::analysis::region::{self, Shape};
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

/// What a Spectral pane plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    /// The whole recording (Spectrogram).
    Recording,
    /// The recording's selection as it is (Spectrogram).
    Selection,
    /// The module preview: the result, the selection as it was (Bypass) or what the module
    /// removes (Listen to removed), as the Modules pane is set.
    Preview,
    /// The clip as opened (Notes).
    Clip,
    /// The clip with its rendered note edits, or the original when comparing (Notes).
    Edit,
    /// The stems' mix with mute and solo (Layers).
    Mix,
    /// One stem alone (Layers).
    Stem(usize),
    /// One layer cut or copied out of the recording, alone (Spectrogram).
    Layer(usize),
}

/// A pane's playback: at most one sound at a time, on its own output stream (see
/// `weavecraft_rt_io::Player`). The position is on the pane's timeline: the played buffer starts
/// at `origin` seconds.
#[derive(Default)]
pub struct Playback {
    player: Option<weavecraft_rt_io::Player>,
    what: Option<Sound>,
    origin: f64,
    /// What the sound was made from, so a change to it plays the new sound from the same place.
    key: String,
    /// An output device by id or name that overrides the graph's (tests and scripts); `None`
    /// plays on [`Playback::graph_device`].
    pub device: Option<String>,
    /// The output device the document chose for the graph (the Devices pane), set by the panes
    /// before they play; `None` is the system default.
    pub graph_device: Option<String>,
}

/// The output device a document's graph plays on, as [`Playback::graph_device`] takes it: an
/// empty setting is the system default.
pub fn graph_output(d: &weavecraft_graph::DeviceSettings) -> Option<String> {
    let id = d.audio_output.trim();
    (!id.is_empty()).then(|| id.to_string())
}

impl Playback {
    /// Plays mono `samples` at `sample_rate` from `from` seconds into them, once or looped, in
    /// place of whatever this playback played. The error says why nothing plays.
    pub fn play(&mut self, what: Sound, samples: Vec<f32>, sample_rate: u32, looping: bool, origin: f64, from: f64) -> Result<(), String> {
        self.stop();
        if samples.is_empty() {
            return Err(tl!("Nothing to play").to_string());
        }
        let rate = sample_rate.clamp(8_000, 768_000);
        let len = samples.len();
        let start = if from.is_finite() { ((from.max(0.0) * f64::from(rate)) as usize).min(len) } else { 0 };
        let start = if start >= len { 0 } else { start };
        let opts = weavecraft_rt_io::PlayOptions { looping, start };
        let device = self.device.as_deref().or(self.graph_device.as_deref());
        let on_graph_device = self.device.is_none() && device.is_some();
        let player = weavecraft_rt_io::Player::open(device, Arc::from(samples), 1, rate, opts).map_err(|e| {
            if on_graph_device {
                tlf!(
                    "Could not play on the graph's output device {device} (the graph's own stream may hold it): {error}",
                    device = device.unwrap_or_default(),
                    error = e.to_string()
                )
            } else {
                tlf!("Could not play: {error}", error = e.to_string())
            }
        })?;
        self.player = Some(player);
        self.what = Some(what);
        self.origin = if origin.is_finite() { origin } else { 0.0 };
        Ok(())
    }

    /// Stops what plays (nothing when nothing does).
    pub fn stop(&mut self) {
        self.player = None;
        self.what = None;
        self.key.clear();
    }

    /// What plays now.
    pub fn playing(&self) -> Option<Sound> {
        self.what
    }

    pub fn is(&self, s: Sound) -> bool {
        self.what == Some(s)
    }

    /// Forgets a sound that played to its end; says when the device went away.
    pub fn poll(&mut self) -> Result<(), String> {
        let Some(p) = &self.player else { return Ok(()) };
        if p.lost() {
            self.stop();
            return Err(tl!("Playback stopped: the audio device went away").to_string());
        }
        if p.finished() {
            self.stop();
        }
        Ok(())
    }

    /// Where the listener is on the pane's timeline, in seconds.
    pub fn position(&self) -> Option<f64> {
        self.player.as_ref().map(|p| self.origin + p.position())
    }

    /// Where the listener is in the played buffer, in seconds.
    pub fn offset(&self) -> Option<f64> {
        self.player.as_ref().map(weavecraft_rt_io::Player::position)
    }

    /// Notes what the sound was made from; true when it was made from something else before
    /// (so the caller plays the new sound).
    pub fn changed(&mut self, key: String) -> bool {
        if self.key.is_empty() {
            self.key = key;
            return false;
        }
        if self.key != key {
            self.key = key;
            return true;
        }
        false
    }
}

/// The words for a playing sound, shown next to the buttons so the state is not colour alone.
pub fn playing_text(p: &Playback) -> Option<String> {
    let at = p.offset()?;
    Some(tlf!("Playing, {seconds} s", seconds = format!("{at:.1}")))
}

/// Writes mono `samples` at `sample_rate` to the typed `path` as a 32-bit float WAV, atomically
/// (a failed write leaves an older file whole). A path without an extension gets `.wav`.
pub fn export_wav(path: &str, samples: &[f32], sample_rate: u32) -> Result<PathBuf, String> {
    let typed = path.trim();
    if typed.is_empty() {
        return Err(tl!("Type a file path to export to").to_string());
    }
    if samples.is_empty() {
        return Err(tl!("Nothing to export").to_string());
    }
    let mut p = PathBuf::from(typed);
    if p.extension().is_none() {
        p.set_extension("wav");
    }
    crate::bridge::save(&p, samples, sample_rate)?;
    Ok(p)
}

/// A file name made from a stem's id: letters, digits, `-` and `_` only.
pub fn file_stem(id: &str, n: usize) -> String {
    let s: String = id.chars().take(64).map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    if s.trim_matches('_').is_empty() { format!("stem-{}", n + 1) } else { s }
}

/// Writes each named sound into the typed folder (made when missing) as `<name>.wav`.
pub fn export_folder(dir: &str, sounds: &[(String, &[f32])], sample_rate: u32) -> Result<Vec<PathBuf>, String> {
    let typed = dir.trim();
    if typed.is_empty() {
        return Err(tl!("Type a folder to export to").to_string());
    }
    if sounds.is_empty() {
        return Err(tl!("Nothing to export").to_string());
    }
    let d = PathBuf::from(typed);
    std::fs::create_dir_all(&d).map_err(|e| format!("{}: {e}", d.display()))?;
    let mut out = Vec::new();
    for (n, (name, x)) in sounds.iter().enumerate() {
        let p = d.join(format!("{}.wav", file_stem(name, n)));
        crate::bridge::save(&p, x, sample_rate)?;
        out.push(p);
    }
    Ok(out)
}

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
    /// The saved selection a matching module matches.
    pub reference: String,
    /// Change only the selected frequencies.
    pub band: bool,
    preview: Option<(String, Option<Edit>)>,
}

impl Default for Modules {
    fn default() -> Self {
        let first = module::all().first();
        Modules {
            query: String::new(),
            id: first.map_or("gain", |m| m.id.as_str()),
            values: first.map(module::defaults).unwrap_or_default(),
            bypass: false,
            delta: false,
            looping: false,
            pos: 0.0,
            presets: Presets::with_factory(),
            preset_name: String::new(),
            selection_name: String::new(),
            reference: String::new(),
            band: false,
            preview: None,
        }
    }
}

impl Modules {
    /// Picks a module and puts its defaults in.
    pub fn choose(&mut self, id: &str) {
        if let Some(m) = module::module(id) {
            self.id = m.id.as_str();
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

/// How dragging on the spectrogram selects.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tool {
    /// A time and frequency box.
    #[default]
    Box,
    /// A free outline.
    Lasso,
    /// Painted strokes (Shift adds to the last ones).
    Brush,
    /// The strongest pitch in a dragged band, followed with its overtones.
    Harmonic,
    /// The onsets inside a dragged box.
    Transient,
}

impl Tool {
    pub const ALL: [Tool; 5] = [Tool::Box, Tool::Lasso, Tool::Brush, Tool::Harmonic, Tool::Transient];

    /// The English name (the app translates it).
    pub fn label(self) -> &'static str {
        match self {
            Tool::Box => "Box",
            Tool::Lasso => "Lasso",
            Tool::Brush => "Brush",
            Tool::Harmonic => "Harmonics",
            Tool::Transient => "Transients",
        }
    }

    /// What the tool says it does.
    pub fn about(self) -> &'static str {
        match self {
            Tool::Box => "Drag a box of time and frequency",
            Tool::Lasso => "Draw around what to select",
            Tool::Brush => "Paint over what to select; hold Shift to add strokes",
            Tool::Harmonic => "Drag over a note's lowest harmonic: it is followed with its overtones",
            Tool::Transient => "Drag over a stretch: its hits and onsets are selected",
        }
    }
}

/// The most layers a recording keeps.
pub const MAX_LAYERS: usize = 32;

/// A part of the recording lifted out by a shaped selection. The recording and its layers sum to
/// what was recorded.
#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub name: String,
    pub samples: Vec<f32>,
    pub mute: bool,
    pub solo: bool,
}

/// The repair assistant's last look at the recording: what it found and which fixes are on.
#[derive(Default)]
pub struct Assistant {
    pub findings: Vec<weavecraft_spectral::assist::Finding>,
    pub on: Vec<bool>,
    /// The stretch it looked at, seconds (the selection's, or the whole recording).
    pub span: (f64, f64),
    /// The recording's revision it looked at; an edit makes the findings stale.
    revision: u64,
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
    /// How dragging selects.
    pub tool: Tool,
    /// What inside the selection's box is selected.
    pub shape: Shape,
    /// Parts lifted out of the recording.
    pub layers: Vec<Layer>,
    history: Vec<(Vec<f32>, Vec<Layer>)>,
    store: Option<PathBuf>,
    thumb: Option<(TextureHandle, String)>,
    sel_reading: Option<(String, Reading)>,
    /// What the Spectrogram and Modules panes play.
    pub playback: Playback,
    /// The file the Spectrogram's exports write.
    pub export_path: String,
    /// The file the Modules pane's result is written to.
    pub result_path: String,
    pub assistant: Assistant,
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
            tool: Tool::Box,
            shape: Shape::Box,
            layers: Vec::new(),
            history: Vec::new(),
            store: None,
            thumb: None,
            sel_reading: None,
            playback: Playback::default(),
            export_path: String::new(),
            result_path: String::new(),
            assistant: Assistant::default(),
        }
    }

    /// What `what` is made from now: a change means the sound is different.
    fn sound_key(&self, what: Sound) -> String {
        let sel = self.selection.as_ref().map(|s| (s.start, s.end, s.low, s.high, s.fade_in, s.fade_out));
        match what {
            Sound::Selection => format!("{sel:?}|{}|{}|{}", self.revision, self.clip.len(), self.mods.looping),
            Sound::Recording => {
                self.layers.iter().map(|l| format!("{}{}", u8::from(l.mute), u8::from(l.solo))).collect::<Vec<_>>().join(",") + &format!("|{}", self.revision)
            }
            Sound::Preview => format!(
                "{sel:?}|{}|{}|{}|{:?}|{}|{}|{}|{}|{}",
                self.revision,
                self.clip.len(),
                self.mods.id,
                self.mods.values,
                self.mods.reference,
                self.mods.band,
                self.mods.bypass,
                self.mods.delta,
                self.mods.looping
            ),
            _ => String::new(),
        }
    }

    /// The audio `what` plays here, where it starts on the recording's timeline and whether it
    /// loops; an error when there is nothing to play.
    fn sound(&mut self, what: Sound) -> Result<(Vec<f32>, f64, bool), String> {
        match what {
            Sound::Recording => Ok((self.mix(), 0.0, false)),
            Sound::Layer(i) => self.layers.get(i).map(|l| (l.samples.clone(), 0.0, false)).ok_or_else(|| tl!("Nothing to play").to_string()),
            Sound::Selection | Sound::Preview => {
                let start = self.selection.as_ref().map(|s| s.start).ok_or_else(|| tl!("Select some audio first").to_string())?;
                let audio = if what == Sound::Selection { self.selected_audio().to_vec() } else { self.preview_audio() };
                Ok((audio, start, self.mods.looping))
            }
            _ => Err(tl!("Nothing to play").to_string()),
        }
    }

    /// Plays the recording, the selection or the module preview from its start.
    pub fn play(&mut self, what: Sound) -> Result<(), String> {
        self.play_from(what, 0.0)
    }

    fn play_from(&mut self, what: Sound, from: f64) -> Result<(), String> {
        let (audio, origin, looping) = self.sound(what)?;
        let key = self.sound_key(what);
        self.playback.play(what, audio, self.sample_rate, looping, origin, from)?;
        self.playback.changed(key);
        Ok(())
    }

    /// Keeps the playback current, once a frame: forgets a sound that ended, and when what a
    /// playing selection or preview is made from has changed (Bypass, Listen to removed, Loop, a
    /// module setting, the selection), plays the new sound from the same place. The playhead
    /// follows the heard position.
    pub fn tick(&mut self) -> Result<(), String> {
        self.playback.poll()?;
        if let Some(what) = self.playback.playing() {
            let key = self.sound_key(what);
            if self.playback.changed(key) {
                let at = self.playback.offset().unwrap_or(0.0);
                return self.play_from(what, at);
            }
        }
        if let Some(t) = self.playback.position() {
            self.mods.pos = t;
        }
        Ok(())
    }

    /// Writes the recording, the selection or the module's result on the selection (what Apply
    /// would put in) to the typed path as WAV at the recording's sample rate.
    pub fn export(&mut self, what: Sound, path: &str) -> Result<PathBuf, String> {
        let audio = match what {
            Sound::Recording => self.mix(),
            Sound::Layer(i) => self.layers.get(i).map(|l| l.samples.clone()).ok_or_else(|| tl!("Nothing to export").to_string())?,
            Sound::Selection => self.selected_audio().to_vec(),
            Sound::Preview => {
                if self.selection.is_none() {
                    return Err(tl!("Select some audio first").to_string());
                }
                self.preview_edit().map(|e| e.replacement.clone()).ok_or_else(|| tl!("The module could not run on the selection").to_string())?
            }
            _ => return Err(tl!("Nothing to export").to_string()),
        };
        export_wav(path, &audio, self.sample_rate)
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
        self.shape = Shape::Box;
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
        let key = format!("{}|{:?}|{:?}|{}|{}|{}|{}", self.mods.id, self.mods.values, sel, self.revision, self.clip.len(), self.mods.reference, self.mods.band);
        if self.mods.preview.as_ref().is_none_or(|(k, _)| *k != key) {
            let sel = sel.clone();
            let e = self.run_module(&sel).ok();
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
        let e = self.run_module(&sel)?;
        self.remember();
        let range = module::splice(&mut self.clip, &e);
        self.rebuild();
        let mut s = sel;
        s.start = range.start as f64 / sr;
        s.end = range.end as f64 / sr;
        self.selection = Some(s);
        self.similar.clear();
        Ok((e.regions, if e.regions > 0 { e.removed.len() as f64 / sr } else { 0.0 }))
    }

    /// The audio of the saved selection the matching modules use as their reference.
    pub fn reference_audio(&self) -> Option<&[f32]> {
        let s = self.book.get(&self.mods.reference)?;
        let r = s.samples(f64::from(self.sample_rate), self.clip.len());
        self.clip.get(r).filter(|a| !a.is_empty())
    }

    /// The current module on `sel`, with its reference and band.
    fn run_module(&self, sel: &Selection) -> Result<Edit, String> {
        module::edit_with(self.mods.id, &self.mods.values, &self.clip, f64::from(self.sample_rate), sel, self.reference_audio(), self.mods.band)
    }

    /// The samples the assistant works on: the selection's time range, or the whole recording.
    fn scope(&self) -> std::ops::Range<usize> {
        match &self.selection {
            Some(sel) => sel.samples(f64::from(self.sample_rate), self.clip.len()),
            None => 0..self.clip.len(),
        }
    }

    /// Looks for problems in the selection (or the whole recording) and proposes a fix for each,
    /// every one switched on. Returns how many it found.
    pub fn diagnose(&mut self) -> usize {
        let r = self.scope();
        let sr = f64::from(self.sample_rate);
        let audio = self.clip.get(r.clone()).unwrap_or_default();
        let mut found = weavecraft_spectral::assist::diagnose(audio, self.sample_rate);
        let at = r.start as f64 / sr;
        for f in &mut found {
            f.regions.iter_mut().for_each(|g| *g = (g.0 + at, g.1 + at));
        }
        self.assistant = Assistant { on: vec![true; found.len()], findings: found, span: (at, r.end as f64 / sr), revision: self.revision };
        self.assistant.findings.len()
    }

    /// True when the findings describe the recording as it is now.
    pub fn findings_current(&self) -> bool {
        self.assistant.revision == self.revision
    }

    /// Runs the switched-on fixes, in order, over the stretch the assistant looked at: one edit
    /// that Undo Edit takes back. Returns how many steps ran.
    pub fn apply_assistant(&mut self) -> Result<usize, String> {
        if !self.findings_current() {
            return Err(tl!("The recording changed: diagnose it again").to_string());
        }
        let steps: Vec<_> = self.assistant.findings.iter().zip(&self.assistant.on).filter(|(_, on)| **on).map(|(f, _)| f.fix.clone()).collect();
        if steps.is_empty() {
            return Err(tl!("No fixes are switched on").to_string());
        }
        let sr = f64::from(self.sample_rate);
        let (a, b) = self.assistant.span;
        let end = ((b * sr).round().max(0.0) as usize).min(self.clip.len());
        let range = ((a * sr).round().max(0.0) as usize).min(end)..end;
        let mut work = self.clip.clone();
        for s in &steps {
            let fixed = weavecraft_nodes::chain::run_in(&work, range.clone(), self.sample_rate, s)?;
            let _replaced: Vec<f32> = work.splice(range.clone(), fixed).collect();
        }
        self.remember();
        self.clip = work;
        self.rebuild();
        self.similar.clear();
        self.assistant.findings.clear();
        self.assistant.on.clear();
        Ok(steps.len())
    }

    /// Keeps the recording and its layers as they are now, for Undo Edit.
    fn remember(&mut self) {
        self.history.push((self.clip.clone(), self.layers.clone()));
        if self.history.len() > MAX_HISTORY {
            self.history.remove(0);
        }
    }

    /// Selects `sel` with `shape` inside it.
    pub fn select_shaped(&mut self, sel: Selection, shape: Shape) {
        self.select(sel);
        self.shape = shape.sanitised();
    }

    /// The recording with its layers mixed back in, as mute and solo say.
    pub fn mix(&self) -> Vec<f32> {
        let any_solo = self.layers.iter().any(|l| l.solo);
        let mut out = self.clip.clone();
        for l in self.layers.iter().filter(|l| if any_solo { l.solo } else { !l.mute }) {
            for (o, v) in out.iter_mut().zip(&l.samples) {
                *o += v;
            }
        }
        out
    }

    /// Lifts what the selection's shape selects into a new layer: cut out of the recording, or
    /// copied (the recording keeps it). One edit Undo Edit takes back. Returns the layer's index.
    pub fn lift_to_layer(&mut self, copy: bool) -> Result<usize, String> {
        let sel = self.selection.clone().ok_or_else(|| tl!("Select some audio first").to_string())?;
        if self.layers.len() >= MAX_LAYERS {
            return Err(tl!("Too many layers: merge or delete one first").to_string());
        }
        let (range, part) = region::split(&self.clip, self.sample_rate, &sel, &self.shape).ok_or_else(|| tl!("Select some audio first").to_string())?;
        if part.iter().all(|v| v.abs() < 1e-7) {
            return Err(tl!("The selection holds no sound").to_string());
        }
        self.remember();
        let mut samples = vec![0.0f32; self.clip.len()];
        for (k, v) in range.clone().zip(&part) {
            if let Some(d) = samples.get_mut(k) {
                *d = *v;
            }
            if !copy && let Some(c) = self.clip.get_mut(k) {
                *c -= v;
            }
        }
        let name = tlf!("{shape} {n}", shape = tl!(self.shape.label()), n = self.layers.len() + 1);
        self.layers.push(Layer { name, samples, mute: false, solo: false });
        if !copy {
            self.rebuild();
        }
        Ok(self.layers.len() - 1)
    }

    /// Puts layer `i` back into the recording.
    pub fn merge_layer(&mut self, i: usize) -> bool {
        if i >= self.layers.len() {
            return false;
        }
        self.remember();
        let l = self.layers.remove(i);
        for (c, v) in self.clip.iter_mut().zip(&l.samples) {
            *c += v;
        }
        self.rebuild();
        true
    }

    /// Throws layer `i` away (what it held leaves the mix).
    pub fn delete_layer(&mut self, i: usize) -> bool {
        if i >= self.layers.len() {
            return false;
        }
        self.remember();
        self.layers.remove(i);
        true
    }

    pub fn can_undo_edit(&self) -> bool {
        !self.history.is_empty()
    }

    /// Takes back the last applied edit.
    pub fn undo_edit(&mut self) -> bool {
        let Some((old, layers)) = self.history.pop() else { return false };
        self.clip = old;
        self.layers = layers;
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
        self.layers.clear();
        self.shape = Shape::Box;
        self.playback.stop();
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

/// The version of the recording kept beside a document; a newer one is refused.
const KEPT_VERSION: u32 = 1;
/// The kept recording's description file (written last, so it names only audio already written).
const KEPT_RECORDING: &str = "spectral-recording.json";
/// The kept recording's audio, a 32-bit float WAV.
const KEPT_AUDIO: &str = "spectral-recording.wav";
/// The largest kept description read, in bytes.
const MAX_KEPT_JSON: u64 = 1 << 20;

/// The file layer `i` is kept in.
fn kept_layer_file(i: usize) -> String {
    format!("spectral-layer-{i:02}.wav")
}

/// One layer as kept beside a document: its lane state; its audio is in [`kept_layer_file`].
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct KeptLayer {
    name: String,
    #[serde(default)]
    mute: bool,
    #[serde(default)]
    solo: bool,
}

/// The recording as kept beside a document.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct KeptRecording {
    version: u32,
    sample_rate: u32,
    #[serde(default)]
    layers: Vec<KeptLayer>,
}

/// Reads a small JSON file kept beside a document: `None` when it is not there, an error when
/// it is too large or not what it should be.
pub(crate) fn read_kept_json<T: serde::de::DeserializeOwned>(path: &Path, max: u64) -> Result<Option<T>, String> {
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    if !meta.is_file() || meta.len() > max {
        return Err(tlf!("{file} is not a file WeaveCraft kept", file = path.display()));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_slice(&bytes).map(Some).map_err(|e| format!("{}: {e}", path.display()))
}

/// Removes a file kept beside a document when it is there.
pub(crate) fn remove_kept(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

impl SpectralView {
    /// Keeps the recording and its layers (lane state and audio, losslessly) in `dir` beside the
    /// document. With no recording, removes what an earlier save kept and makes no folder.
    pub fn save_kept(&self, dir: &Path) -> Result<(), String> {
        let keep = self.layers.len().min(MAX_LAYERS);
        if self.clip.is_empty() {
            if dir.is_dir() {
                remove_kept(&dir.join(KEPT_RECORDING))?;
                remove_kept(&dir.join(KEPT_AUDIO))?;
                for i in 0..MAX_LAYERS {
                    remove_kept(&dir.join(kept_layer_file(i)))?;
                }
            }
            return Ok(());
        }
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        crate::bridge::save(&dir.join(KEPT_AUDIO), &self.clip, self.sample_rate)?;
        let mut layers = Vec::with_capacity(keep);
        for (i, l) in self.layers.iter().take(keep).enumerate() {
            crate::bridge::save(&dir.join(kept_layer_file(i)), &l.samples, self.sample_rate)?;
            layers.push(KeptLayer { name: l.name.clone(), mute: l.mute, solo: l.solo });
        }
        write_json(&dir.join(KEPT_RECORDING), &KeptRecording { version: KEPT_VERSION, sample_rate: self.sample_rate, layers })?;
        for i in keep..MAX_LAYERS {
            remove_kept(&dir.join(kept_layer_file(i)))?;
        }
        Ok(())
    }

    /// Puts back the recording and its layers kept in `dir`: false when nothing is kept there.
    /// The recording is held to [`MAX_SECS`] and recording stays stopped until it is cleared,
    /// as for an opened file. An unreadable kept file is an error and leaves the view as it was.
    pub fn load_kept(&mut self, dir: &Path) -> Result<bool, String> {
        let Some(kept) = read_kept_json::<KeptRecording>(&dir.join(KEPT_RECORDING), MAX_KEPT_JSON)? else { return Ok(false) };
        if kept.version == 0 || kept.version > KEPT_VERSION {
            return Err(tlf!("{file} was kept by a newer WeaveCraft", file = dir.join(KEPT_RECORDING).display()));
        }
        let audio = crate::bridge::load(&dir.join(KEPT_AUDIO), MAX_SECS)?;
        let rate = audio.sample_rate.clamp(8_000, 768_000);
        let len = audio.samples.len().min((MAX_SECS * f64::from(rate)) as usize);
        let mut layers = Vec::new();
        for (i, l) in kept.layers.iter().take(MAX_LAYERS).enumerate() {
            let mut samples = crate::bridge::load(&dir.join(kept_layer_file(i)), MAX_SECS)?.samples;
            samples.resize(len, 0.0);
            let name = weavecraft_core::clean_name(&l.name);
            let name = if name.trim().is_empty() { tlf!("Layer {number}", number = i + 1) } else { name };
            layers.push(Layer { name, samples, mute: l.mute, solo: l.solo });
        }
        self.load(audio.samples, rate);
        self.layers = layers;
        Ok(true)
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

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("weavecraft-spectral-export-{}-{name}", std::process::id()));
        let _ = std::fs::create_dir_all(&d);
        d
    }

    #[test]
    fn export_writes_the_edited_recording_at_its_rate_and_refuses_an_empty_path() {
        let dir = temp("rec");
        let original = sine(440.0, 2.0, 44_100);
        let mut v = SpectralView::new();
        v.load(original.clone(), 44_100);
        v.select(Selection::new(0.5, 1.5, 0.0, 22_050.0));
        v.mods.choose("gain");
        v.mods.values.insert("gain".into(), -12.0);
        v.apply().unwrap();
        let path = v.export(Sound::Recording, &dir.join("take").display().to_string()).unwrap();
        assert_eq!(path.extension().and_then(|e| e.to_str()), Some("wav"), "a path without an extension gets .wav");
        let back = crate::bridge::load(&path, 600.0).unwrap();
        assert_eq!(back.sample_rate, 44_100, "the sample rate is kept");
        assert_eq!(back.samples.len(), original.len(), "the length is kept");
        let moved = back.samples.iter().zip(&original).filter(|(a, b)| (*a - *b).abs() > 1e-3).count();
        assert!(moved > 10_000, "the applied gain is in the file: {moved} samples changed");
        let sel_len = v.selected_audio().len();
        let result = v.export(Sound::Preview, &dir.join("result.wav").display().to_string()).unwrap();
        assert_eq!(crate::bridge::load(&result, 600.0).unwrap().samples.len(), sel_len, "the result covers the selection");
        assert!(v.export(Sound::Recording, "   ").is_err(), "an empty path is refused");
        let mut empty = SpectralView::new();
        assert!(empty.export(Sound::Recording, &dir.join("e.wav").display().to_string()).is_err(), "nothing to write");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_result_and_what_it_removes_add_back_to_the_selection_as_it_was() {
        let mut v = SpectralView::new();
        v.ingest(&sine(300.0, 2.0, 48_000), 48_000);
        let mut sel = Selection::new(0.25, 1.75, 0.0, 24_000.0);
        sel.fade_in = 0.1;
        sel.fade_out = 0.1;
        v.select(sel);
        v.mods.choose("gain");
        v.mods.values.insert("gain".into(), -9.0);
        let result = v.preview_audio();
        v.mods.delta = true;
        let removed = v.preview_audio();
        v.mods.bypass = true;
        let dry = v.preview_audio();
        assert_eq!((result.len(), removed.len()), (dry.len(), dry.len()));
        assert!(removed.iter().any(|s| s.abs() > 0.05), "the delta is not silence");
        assert!(result.iter().zip(&removed).zip(&dry).all(|((r, d), x)| (r + d - x).abs() < 1e-5), "result + delta = original");
    }

    #[test]
    fn with_no_audio_device_play_says_why_and_nothing_plays() {
        let mut v = SpectralView::new();
        v.playback.device = Some("weavecraft-no-such-device-for-tests".into());
        assert!(v.play(Sound::Recording).unwrap_err().contains("Nothing"), "an empty recording");
        v.ingest(&sine(300.0, 1.0, 48_000), 48_000);
        assert!(v.play(Sound::Preview).is_err(), "no selection");
        v.select(Selection::new(0.1, 0.9, 0.0, 24_000.0));
        let e = v.play(Sound::Selection).unwrap_err();
        assert!(e.starts_with("Could not play"), "{e}");
        assert!(v.playback.playing().is_none() && v.playback.position().is_none());
        assert!(v.tick().is_ok(), "nothing to keep current");
    }

    #[test]
    fn stems_go_into_a_folder_under_clean_names_that_stay_inside_it() {
        let dir = temp("stems");
        let x = vec![0.1f32; 480];
        let sounds = vec![("vocals".to_string(), x.as_slice()), ("../../escape".to_string(), x.as_slice()), (String::new(), x.as_slice())];
        let out = export_folder(&dir.join("sub").display().to_string(), &sounds, 48_000).unwrap();
        assert_eq!(out.len(), 3);
        assert!(out.iter().all(|p| p.parent() == Some(dir.join("sub").as_path()) && p.exists()), "{out:?}");
        assert!(out[0].ends_with("vocals.wav") && out[2].ends_with("stem-3.wav"));
        assert!(export_folder("", &sounds, 48_000).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_ramp_runs_from_sunken_through_the_accent_to_the_text() {
        let pal = crate::theme::Theme::load(true, None).palette(false);
        assert_eq!(ramp(0.0, &pal), pal.sunken);
        assert_eq!(ramp(1.0, &pal), pal.text);
        assert_eq!(ramp(0.55, &pal), pal.accent);
        assert_eq!(ramp(f32::NAN, &pal), pal.sunken);
    }

    fn kept_dir(tag: &str) -> PathBuf {
        let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        std::env::temp_dir().join(format!("weavecraft-kept-{tag}-{}-{n}", std::process::id()))
    }

    #[test]
    fn a_kept_recording_comes_back_with_its_layers_and_nothing_kept_reads_as_nothing() {
        let dir = kept_dir("spectral");
        let mut v = SpectralView::new();
        assert!(!v.load_kept(&dir).unwrap(), "a missing folder holds nothing");
        v.save_kept(&dir).unwrap();
        assert!(!dir.exists(), "nothing to keep makes no folder");
        v.ingest(&sine(440.0, 1.5, 48_000), 48_000);
        let len = v.clip().len();
        v.layers.push(Layer { name: "Lifted".into(), samples: sine(880.0, 1.5, 48_000), mute: true, solo: false });
        v.save_kept(&dir).unwrap();
        let mut w = SpectralView::new();
        assert!(w.load_kept(&dir).unwrap());
        assert_eq!(w.clip().len(), len);
        assert_eq!(w.sample_rate, v.sample_rate);
        assert_eq!(w.layers.len(), v.layers.len());
        assert!(w.layers[0].mute && w.layers[0].name == v.layers[0].name);
        assert_eq!(w.layers[0].samples.len(), len);
        assert!(w.clip().iter().zip(v.clip()).all(|(a, b)| (a - b).abs() < 1e-6), "kept losslessly");
        v.clear();
        v.save_kept(&dir).unwrap();
        assert!(!SpectralView::new().load_kept(&dir).unwrap(), "an emptied recording removes what was kept");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_corrupt_kept_recording_is_an_error_and_leaves_the_view_alone() {
        let dir = kept_dir("spectral-bad");
        std::fs::create_dir_all(&dir).unwrap();
        let mut v = SpectralView::new();
        v.ingest(&sine(440.0, 0.5, 48_000), 48_000);
        let len = v.clip().len();
        std::fs::write(dir.join(KEPT_RECORDING), b"{\"version\": 1, \"sample_rate\": -3").unwrap();
        assert!(v.load_kept(&dir).is_err());
        std::fs::write(dir.join(KEPT_RECORDING), br#"{"version":1,"sample_rate":48000,"layers":[]}"#).unwrap();
        std::fs::write(dir.join(KEPT_AUDIO), b"RIFF not really a wave").unwrap();
        assert!(v.load_kept(&dir).is_err());
        assert_eq!(v.clip().len(), len);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
