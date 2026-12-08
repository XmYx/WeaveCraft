//! The clip the Spectral workspace edits: one mono recording, its note objects, its stems, and
//! the background jobs that analyse it (detection and separation take a moment on long clips,
//! so they run off the UI thread and can be cancelled).
//!
//! Note corrections and edits keep their own undo list here until clips join the document and
//! its command history (docs/ROADMAP.md); each [`Op`] returns its inverse, so undo is exact.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use weavecraft_nodes::spectral_models::Models;
use weavecraft_spectral::notes::{Notes, Op};
use weavecraft_spectral::separate::{Preset, Stem, Stems};

use crate::spectral::Sound;

/// The largest clip file read, in bytes.
const MAX_FILE: u64 = 1 << 30;

/// A loaded recording, mono.
#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    pub name: String,
    pub sample_rate: u32,
    pub samples: Arc<Vec<f32>>,
}

impl Clip {
    pub fn seconds(&self) -> f64 {
        self.samples.len() as f64 / f64::from(self.sample_rate.max(1))
    }

    /// Reads an audio file (WAV, AIFF, FLAC, MP3, Ogg, Opus, AAC…), mixed down to mono and held
    /// to the clip tools' length limit.
    pub fn open(path: &Path) -> Result<Clip, String> {
        let len = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
        if len > MAX_FILE {
            return Err(tl!("The file is too large to open as a clip.").to_string());
        }
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        let ext = path.extension().and_then(|e| e.to_str()).map(str::to_lowercase);
        let opts = craft_audio::DecodeOptions::default().with_max_samples(384_000 * 600 * 10);
        let (_, buf) = craft_audio::decode_with(&bytes, ext.as_deref(), &opts).map_err(|e| e.to_string())?;
        let ch = buf.channels.len().max(1) as f32;
        let frames = buf.channels.iter().map(Vec::len).max().unwrap_or(0);
        let mono: Vec<f32> = (0..frames).map(|i| buf.channels.iter().map(|c| c.get(i).copied().unwrap_or(0.0)).sum::<f32>() / ch).collect();
        let sr = weavecraft_spectral::rate(buf.sample_rate);
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        Ok(Clip { name: weavecraft_core::clean_name(&name), sample_rate: sr, samples: Arc::new(weavecraft_spectral::clip(&mono, sr)) })
    }

    /// A short made-up recording to try the tools on: a sung-like phrase with vibrato over a
    /// soft bass and a few drum hits.
    pub fn demo() -> Clip {
        let sr = 48_000u32;
        let secs = 4.0;
        let n = (secs * f64::from(sr)) as usize;
        let mut x = vec![0.0f32; n];
        let melody = [(0.0, 0.55, 57.0), (0.6, 0.55, 60.0), (1.2, 0.5, 64.0), (1.8, 1.0, 62.6), (3.0, 0.9, 60.0)];
        for (start, len, midi) in melody {
            let f = 440.0 * 2f64.powf((midi - 69.0) / 12.0);
            let (s, e) = ((start * f64::from(sr)) as usize, ((start + len) * f64::from(sr)) as usize);
            let mut ph = 0.0f64;
            for (k, v) in x.iter_mut().enumerate().take(e.min(n)).skip(s) {
                let t = (k - s) as f64 / f64::from(sr);
                let vib = 2f64.powf(0.35 / 12.0 * (std::f64::consts::TAU * 5.5 * t).sin() * (t * 3.0).min(1.0));
                ph += std::f64::consts::TAU * f * vib / f64::from(sr);
                let env = (t * 40.0).min(1.0) * ((len - t) * 20.0).clamp(0.0, 1.0);
                let s: f64 = (1..=6).map(|h| (ph * h as f64).sin() / h as f64).sum();
                *v += (0.25 * s * env) as f32;
            }
        }
        for (k, v) in x.iter_mut().enumerate() {
            let t = k as f64 / f64::from(sr);
            *v += (0.12 * (std::f64::consts::TAU * 55.0 * t).sin()) as f32;
            let beat = t % 0.5;
            if beat < 0.08 {
                *v += (0.5 * (std::f64::consts::TAU * 60.0 * beat).sin() * (-beat * 40.0).exp()) as f32;
            }
        }
        Clip { name: tl!("Demo clip").to_string(), sample_rate: sr, samples: Arc::new(x) }
    }
}

enum Done {
    Notes(Box<Notes>),
    Stems(Result<Stems, String>),
    Render(Vec<f32>),
}

struct Job {
    what: String,
    rx: Receiver<Done>,
    cancel: Arc<AtomicBool>,
}

/// Everything the Spectral workspace holds about its clip.
pub struct ClipState {
    pub clip: Option<Clip>,
    pub notes: Option<Notes>,
    pub selected: Option<u32>,
    undo: Vec<Op>,
    redo: Vec<Op>,
    pub stems: Option<Stems>,
    pub mute: Vec<bool>,
    pub solo: Vec<bool>,
    pub preset: Preset,
    /// Dialogue isolation strength, 0..1.
    pub strength: f32,
    /// The clip with its note edits, once rendered.
    pub rendered: Option<Arc<Vec<f32>>>,
    /// The path typed into the open field.
    pub path: String,
    job: Option<Job>,
    /// The last thing the clip tools have to say.
    pub message: String,
    /// What the Notes and Layers panes play.
    pub playback: crate::spectral::Playback,
    /// Play the original clip in place of the rendered edit (A/B comparison).
    pub original: bool,
    /// The file the rendered edit is written to.
    pub edit_path: String,
    /// The file the stems' mix is written to.
    pub mix_path: String,
    /// The folder the stems are written into.
    pub stems_dir: String,
    /// The file the clip was opened from; `None` for the demo clip or a recorded take.
    source: Option<PathBuf>,
}

impl ClipState {
    pub fn new(path: Option<&Path>) -> ClipState {
        let mut s = ClipState {
            clip: None,
            notes: None,
            selected: None,
            undo: Vec::new(),
            redo: Vec::new(),
            stems: None,
            mute: Vec::new(),
            solo: Vec::new(),
            preset: Preset::Song,
            strength: 1.0,
            rendered: None,
            path: path.map(|p| p.display().to_string()).unwrap_or_default(),
            job: None,
            message: String::new(),
            playback: crate::spectral::Playback::default(),
            original: false,
            edit_path: String::new(),
            mix_path: String::new(),
            stems_dir: String::new(),
            source: None,
        };
        if let Some(p) = path {
            s.open(p);
        }
        s
    }

    /// Opens a file as the clip.
    pub fn open(&mut self, path: &Path) {
        match Clip::open(path) {
            Ok(c) => {
                self.message = tlf!("Opened {file}", file = c.name);
                self.set_clip(c);
                self.source = Some(path.to_path_buf());
            }
            Err(e) => self.message = tlf!("Could not open {file}: {error}", file = path.display(), error = e),
        }
    }

    pub fn set_clip(&mut self, c: Clip) {
        self.cancel();
        self.playback.stop();
        self.clip = Some(c);
        self.notes = None;
        self.selected = None;
        self.undo.clear();
        self.redo.clear();
        self.stems = None;
        self.rendered = None;
        self.source = None;
    }

    pub fn busy(&self) -> Option<&str> {
        self.job.as_ref().map(|j| j.what.as_str())
    }

    pub fn cancel(&mut self) {
        if let Some(j) = self.job.take() {
            j.cancel.store(true, Ordering::Relaxed);
            self.message = tl!("Cancelled").to_string();
        }
    }

    fn start(&mut self, what: String, work: impl FnOnce(&AtomicBool) -> Option<Done> + Send + 'static) {
        self.cancel();
        let (tx, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let spawned = std::thread::Builder::new().name("weavecraft-clip".into()).spawn(move || {
            if let Some(d) = work(&flag) {
                let _ = tx.send(d);
            }
        });
        match spawned {
            Ok(_) => {
                self.message.clone_from(&what);
                self.job = Some(Job { what, rx, cancel });
            }
            Err(e) => self.message = e.to_string(),
        }
    }

    /// Takes in a finished job's result; true while one is still running.
    pub fn poll(&mut self) -> bool {
        let Some(j) = &self.job else { return false };
        match j.rx.try_recv() {
            Ok(done) => {
                self.job = None;
                match done {
                    Done::Notes(n) => {
                        self.message = tlf!("{count} notes found", count = n.notes.len());
                        self.selected = n.notes.first().map(|n| n.id);
                        self.notes = Some(*n);
                        self.undo.clear();
                        self.redo.clear();
                        self.rendered = None;
                    }
                    Done::Stems(Ok(s)) => {
                        self.message = tlf!("{count} stems by {method}", count = s.stems.len(), method = method_name(&s.method));
                        self.mute = vec![false; s.stems.len()];
                        self.solo = vec![false; s.stems.len()];
                        self.stems = Some(s);
                    }
                    Done::Stems(Err(e)) => self.message = e,
                    Done::Render(r) => {
                        self.message = tl!("Rendered the note edits").to_string();
                        self.rendered = Some(Arc::new(r));
                    }
                }
                false
            }
            Err(TryRecvError::Empty) => true,
            Err(TryRecvError::Disconnected) => {
                self.job = None;
                self.message = tl!("The job stopped without a result").to_string();
                false
            }
        }
    }

    /// Detects the clip's notes in the background.
    pub fn detect(&mut self) {
        let Some(c) = self.clip.clone() else { return };
        self.start(tl!("Detecting notes…").to_string(), move |_| Some(Done::Notes(Box::new(Notes::detect(&c.samples, c.sample_rate)))));
    }

    /// Separates the clip with the chosen preset in the background: by its AI model when one is
    /// installed and agreed, otherwise by signal processing (the status line says which).
    pub fn separate(&mut self) {
        let Some(c) = self.clip.clone() else { return };
        let preset = self.preset;
        self.start(tl!("Separating…").to_string(), move |flag| {
            Some(Done::Stems(Models::installed().separate(&c.samples, c.sample_rate, preset, &|| flag.load(Ordering::Relaxed))))
        });
    }

    /// Splits the clip into dialogue and background in the background.
    pub fn isolate(&mut self) {
        let Some(c) = self.clip.clone() else { return };
        let k = self.strength;
        self.start(tl!("Isolating dialogue…").to_string(), move |flag| {
            let r = Models::installed().isolate(&c.samples, c.sample_rate, k, &|| flag.load(Ordering::Relaxed)).map(|i| Stems {
                sample_rate: c.sample_rate,
                stems: vec![Stem { id: "dialogue".into(), samples: i.dialogue }, Stem { id: "background".into(), samples: i.background }],
                method: i.model.unwrap_or("dsp").into(),
            });
            Some(Done::Stems(r))
        });
    }

    /// Renders the note edits in the background.
    pub fn render(&mut self) {
        let (Some(c), Some(n)) = (self.clip.clone(), self.notes.clone()) else { return };
        self.start(tl!("Rendering…").to_string(), move |_| Some(Done::Render(weavecraft_spectral::render::render_notes(&c.samples, &n))));
    }

    /// Applies a note op as one undo step.
    pub fn apply(&mut self, op: Op) {
        let Some(n) = &mut self.notes else { return };
        match n.apply(&op) {
            Ok(inv) => {
                self.undo.push(inv);
                if self.undo.len() > weavecraft_core::limits::MAX_UNDO {
                    self.undo.remove(0);
                }
                self.redo.clear();
                self.rendered = None;
                if self.selected.is_some_and(|id| n.get(id).is_none()) {
                    self.selected = n.notes.first().map(|n| n.id);
                }
            }
            Err(e) => self.message = e,
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) {
        self.step(true);
    }

    pub fn redo(&mut self) {
        self.step(false);
    }

    fn step(&mut self, back: bool) {
        let (from, to) = if back { (&mut self.undo, &mut self.redo) } else { (&mut self.redo, &mut self.undo) };
        let (Some(op), Some(n)) = (from.pop(), &mut self.notes) else { return };
        match n.apply(&op) {
            Ok(inv) => to.push(inv),
            Err(e) => self.message = e,
        }
        self.rendered = None;
        if self.selected.is_some_and(|id| n.get(id).is_none()) {
            self.selected = n.notes.first().map(|n| n.id);
        }
    }

    /// The stems' mix with the current mute and solo.
    pub fn mix(&self) -> Vec<f32> {
        self.stems.as_ref().map(|s| s.mix(&self.mute, &self.solo)).unwrap_or_default()
    }

    /// What `what` is made from now: a change means the sound is different.
    fn sound_key(&self, what: Sound) -> String {
        let stems = self.stems.as_ref().map(|s| (s.stems.len(), s.stems.first().map(|x| x.samples.as_ptr() as usize)));
        let rendered = self.rendered.as_ref().map(|r| Arc::as_ptr(r) as usize);
        match what {
            Sound::Edit => format!("{rendered:?}|{}", self.original),
            Sound::Mix => format!("{stems:?}|{:?}|{:?}", self.mute, self.solo),
            Sound::Stem(_) => format!("{stems:?}"),
            _ => String::new(),
        }
    }

    /// The audio `what` plays, or why there is none.
    fn sound(&self, what: Sound) -> Result<Vec<f32>, String> {
        let clip = self.clip.as_ref().ok_or_else(|| tl!("Open a clip first").to_string())?;
        match what {
            Sound::Clip => Ok(clip.samples.to_vec()),
            Sound::Edit if self.original => Ok(clip.samples.to_vec()),
            Sound::Edit => self.rendered.as_ref().map(|r| r.to_vec()).ok_or_else(|| tl!("Render the edits first").to_string()),
            Sound::Mix if self.stems.is_some() => Ok(self.mix()),
            Sound::Stem(i) => {
                self.stems.as_ref().and_then(|s| s.stems.get(i)).map(|s| s.samples.clone()).ok_or_else(|| tl!("Separate the clip into stems first").to_string())
            }
            Sound::Mix => Err(tl!("Separate the clip into stems first").to_string()),
            _ => Err(tl!("Nothing to play").to_string()),
        }
    }

    fn sample_rate(&self) -> u32 {
        match (&self.stems, &self.clip) {
            (Some(s), _) => s.sample_rate,
            (None, Some(c)) => c.sample_rate,
            (None, None) => 48_000,
        }
    }

    /// Plays the clip, the rendered edit (or the original when comparing), the mix or one stem
    /// from the start, once.
    pub fn play(&mut self, what: Sound) -> Result<(), String> {
        self.play_from(what, 0.0)
    }

    fn play_from(&mut self, what: Sound, from: f64) -> Result<(), String> {
        let audio = self.sound(what)?;
        let rate = if matches!(what, Sound::Mix | Sound::Stem(_)) { self.sample_rate() } else { self.clip.as_ref().map_or(48_000, |c| c.sample_rate) };
        let key = self.sound_key(what);
        self.playback.play(what, audio, rate, false, 0.0, from)?;
        self.playback.changed(key);
        Ok(())
    }

    /// Keeps the playback current, once a frame: forgets a sound that ended, and when what the
    /// playing sound is made from has changed (the A/B switch, mute or solo, a new render), plays
    /// the new sound from the same place.
    pub fn tick(&mut self) -> Result<(), String> {
        self.playback.poll()?;
        if let Some(what) = self.playback.playing() {
            let key = self.sound_key(what);
            if self.playback.changed(key) {
                let at = self.playback.offset().unwrap_or(0.0);
                return self.play_from(what, at);
            }
        }
        Ok(())
    }

    /// Writes the rendered edit (to the edit file) or the mix (to the mix file) as WAV at the
    /// clip's sample rate; says where.
    pub fn export(&mut self, what: Sound) -> Result<std::path::PathBuf, String> {
        let (audio, path) = match what {
            Sound::Edit => (self.rendered.as_ref().map(|r| r.to_vec()).ok_or_else(|| tl!("Render the edits first").to_string())?, self.edit_path.clone()),
            Sound::Mix if self.stems.is_some() => (self.mix(), self.mix_path.clone()),
            _ => return Err(tl!("Separate the clip into stems first").to_string()),
        };
        let rate = if what == Sound::Mix { self.sample_rate() } else { self.clip.as_ref().map_or(48_000, |c| c.sample_rate) };
        crate::spectral::export_wav(&path, &audio, rate)
    }

    /// Writes every stem into the stems folder as `<stem>.wav`.
    pub fn export_stems(&self) -> Result<Vec<std::path::PathBuf>, String> {
        let s = self.stems.as_ref().ok_or_else(|| tl!("Separate the clip into stems first").to_string())?;
        let sounds: Vec<(String, &[f32])> = s.stems.iter().map(|x| (x.id.clone(), x.samples.as_slice())).collect();
        crate::spectral::export_folder(&self.stems_dir, &sounds, s.sample_rate)
    }
}

/// The version of the clip kept beside a document; a newer one is refused.
const KEPT_VERSION: u32 = 1;
/// The kept clip's description and note edits (written last).
const KEPT_CLIP: &str = "clip.json";
/// The clip's audio, kept only when it was not opened from a file (the demo clip, a take).
const KEPT_AUDIO: &str = "clip.wav";
/// The largest kept description read, in bytes (a ten-minute clip's pitch track fits).
const MAX_KEPT_JSON: u64 = 256 << 20;
/// The most sibilant stretches one kept note keeps.
const MAX_SIBILANTS: usize = 4096;

/// The clip and its edits as kept beside a document.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct KeptClip {
    version: u32,
    /// The file the clip was opened from; the audio is in [`KEPT_AUDIO`] when there is none.
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    name: String,
    /// The clip's length in samples, to tell a changed source file.
    #[serde(default)]
    samples: usize,
    #[serde(default)]
    notes: Option<Notes>,
    #[serde(default)]
    selected: Option<u32>,
    #[serde(default)]
    preset: Option<Preset>,
    #[serde(default)]
    strength: Option<f32>,
    #[serde(default)]
    original: bool,
    #[serde(default)]
    edit_path: String,
    #[serde(default)]
    mix_path: String,
    #[serde(default)]
    stems_dir: String,
}

/// Kept notes held to what the clip can hold: a pitch track that fits the clip, notes inside it
/// in order without overlaps or repeated ids, and every number in its range. `None` when the
/// track does not belong to the clip.
fn kept_notes(mut n: Notes, clip: &Clip) -> Option<Notes> {
    let rate = clip.sample_rate;
    let hop = weavecraft_spectral::pyin::hop_for(rate).max(1);
    let t = &mut n.track;
    let frames = t.f0.len();
    if frames > clip.samples.len() / hop + 2 || t.voicing.len() != frames || t.rms.len() != frames || t.zcr.len() != frames {
        return None;
    }
    t.sample_rate = rate;
    t.hop = hop;
    for v in t.f0.iter_mut().chain(t.voicing.iter_mut()).chain(t.rms.iter_mut()).chain(t.zcr.iter_mut()) {
        if !v.is_finite() || *v < 0.0 {
            *v = 0.0;
        }
    }
    let fin = |v: f64, lo: f64, hi: f64| if v.is_finite() { v.clamp(lo, hi) } else { 0.0 };
    n.notes.truncate(weavecraft_spectral::notes::MAX_NOTES);
    n.notes.sort_by_key(|x| x.start);
    let mut ids = std::collections::HashSet::new();
    let mut end = 0usize;
    n.notes.retain(|x| {
        let ok = x.start < x.end && x.end <= frames && x.start >= end && ids.insert(x.id);
        if ok {
            end = x.end;
        }
        ok
    });
    for x in &mut n.notes {
        x.pitch = fin(x.pitch, -24.0, 160.0);
        x.drift = fin(x.drift, 0.0, 48.0);
        x.vibrato_rate = fin(x.vibrato_rate, 0.0, 50.0);
        x.vibrato_depth = fin(x.vibrato_depth, 0.0, 24.0);
        x.level = if x.level.is_finite() { x.level.clamp(-200.0, 24.0) } else { -200.0 };
        x.partial = x.partial.clamp(-16, 16);
        x.edit = x.edit.sanitized();
        x.sibilants.truncate(MAX_SIBILANTS);
        x.sibilants.retain(|(s, e)| s < e && *e <= frames);
    }
    let top = n.notes.iter().map(|x| x.id).max().unwrap_or(0);
    n.next_id = n.next_id.max(top.saturating_add(1)).max(1);
    Some(n)
}

impl ClipState {
    /// Keeps the clip and its note edits in `dir` beside the document: the file it was opened
    /// from (or its audio, losslessly, when it came from no file) and the notes with every edit
    /// and correction, the stem settings and the export paths. Stems and the rendered edit are
    /// made again from these. With no clip, removes what an earlier save kept and makes no folder.
    pub fn save_kept(&self, dir: &Path) -> Result<(), String> {
        let Some(clip) = &self.clip else {
            if dir.is_dir() {
                crate::spectral::remove_kept(&dir.join(KEPT_CLIP))?;
                crate::spectral::remove_kept(&dir.join(KEPT_AUDIO))?;
            }
            return Ok(());
        };
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let source = self.source.as_ref().filter(|p| p.is_file());
        if source.is_none() {
            crate::bridge::save(&dir.join(KEPT_AUDIO), &clip.samples, clip.sample_rate)?;
        }
        let kept = KeptClip {
            version: KEPT_VERSION,
            source: source.map(|p| p.display().to_string()),
            name: clip.name.clone(),
            samples: clip.samples.len(),
            notes: self.notes.clone(),
            selected: self.selected,
            preset: Some(self.preset),
            strength: Some(self.strength),
            original: self.original,
            edit_path: self.edit_path.clone(),
            mix_path: self.mix_path.clone(),
            stems_dir: self.stems_dir.clone(),
        };
        let bytes = serde_json::to_vec(&kept).map_err(|e| e.to_string())?;
        let path = dir.join(KEPT_CLIP);
        craft_atomic::atomic_write(&path, &bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        if source.is_some() {
            crate::spectral::remove_kept(&dir.join(KEPT_AUDIO))?;
        }
        Ok(())
    }

    /// Puts back the clip and its edits kept in `dir`: false when nothing is kept there. The clip
    /// is read again from its file when that file is unchanged in length, otherwise from the kept
    /// audio; an unreadable kept file is an error and leaves the clip as it was.
    pub fn load_kept(&mut self, dir: &Path) -> Result<bool, String> {
        let Some(kept) = crate::spectral::read_kept_json::<KeptClip>(&dir.join(KEPT_CLIP), MAX_KEPT_JSON)? else { return Ok(false) };
        if kept.version == 0 || kept.version > KEPT_VERSION {
            return Err(tlf!("{file} was kept by a newer WeaveCraft", file = dir.join(KEPT_CLIP).display()));
        }
        let source = kept.source.as_deref().map(str::trim).filter(|s| !s.is_empty() && s.len() <= 4096).map(PathBuf::from);
        let from_file = source.as_ref().and_then(|p| Clip::open(p).ok()).filter(|c| c.samples.len() == kept.samples);
        let (clip, from) = match from_file {
            Some(c) => (c, source),
            None => {
                let audio = dir.join(KEPT_AUDIO);
                if !audio.is_file() {
                    let file = source.map_or_else(|| audio.display().to_string(), |p| p.display().to_string());
                    return Err(tlf!("The kept clip's audio could not be read again from {file}", file = file));
                }
                let loaded = crate::bridge::load(&audio, weavecraft_spectral::MAX_SECONDS)?;
                let sr = weavecraft_spectral::rate(loaded.sample_rate);
                let name = weavecraft_core::clean_name(&kept.name);
                let name = if name.trim().is_empty() { tl!("Clip").to_string() } else { name };
                (Clip { name, sample_rate: sr, samples: Arc::new(weavecraft_spectral::clip(&loaded.samples, sr)) }, None)
            }
        };
        let notes = kept.notes.and_then(|n| kept_notes(n, &clip));
        self.set_clip(clip);
        self.source = from;
        if let Some(p) = &self.source {
            self.path = p.display().to_string();
        }
        self.selected = kept
            .selected
            .filter(|id| notes.as_ref().is_some_and(|n| n.get(*id).is_some()))
            .or_else(|| notes.as_ref().and_then(|n| n.notes.first().map(|x| x.id)));
        self.notes = notes;
        if let Some(p) = kept.preset {
            self.preset = p;
        }
        if let Some(k) = kept.strength.filter(|k| k.is_finite()) {
            self.strength = k.clamp(0.0, 1.0);
        }
        self.original = kept.original;
        let path = |s: String| if s.len() <= 4096 && !s.chars().any(char::is_control) { s } else { String::new() };
        self.edit_path = path(kept.edit_path);
        self.mix_path = path(kept.mix_path);
        self.stems_dir = path(kept.stems_dir);
        Ok(true)
    }
}

/// The words for how stems were made: the model's "AI …" name, or signal processing.
fn method_name(method: &str) -> String {
    weavecraft_ai::card::card(method).map_or_else(|| tl!("signal processing").to_string(), |c| tl!(c.label).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(s: &mut ClipState) {
        for _ in 0..6000 {
            if !s.poll() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the job did not finish");
    }

    #[test]
    fn the_demo_clip_detects_edits_undoes_and_separates() {
        let mut s = ClipState::new(None);
        s.set_clip(Clip::demo());
        s.detect();
        wait(&mut s);
        let n = s.notes.as_ref().unwrap();
        assert!(n.notes.len() >= 4, "{}", n.notes.len());
        let id = s.selected.unwrap();
        s.apply(Op::SetActive { id, active: false });
        assert!(!s.notes.as_ref().unwrap().get(id).unwrap().active);
        s.undo();
        assert!(s.notes.as_ref().unwrap().get(id).unwrap().active);
        s.redo();
        assert!(!s.notes.as_ref().unwrap().get(id).unwrap().active);
        s.separate();
        wait(&mut s);
        let st = s.stems.as_ref().unwrap();
        assert_eq!(st.stems.len(), 4);
        assert!(st.residual(&s.clip.as_ref().unwrap().samples) < 1e-3);
        s.isolate();
        wait(&mut s);
        assert_eq!(s.stems.as_ref().unwrap().stems.len(), 2);
    }

    #[test]
    fn the_rendered_edit_the_mix_and_the_stems_are_written_and_an_empty_path_is_refused() {
        let dir = std::env::temp_dir().join(format!("weavecraft-clip-export-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = ClipState::new(None);
        s.playback.device = Some("weavecraft-no-such-device-for-tests".into());
        s.set_clip(Clip::demo());
        let clip = s.clip.as_ref().unwrap().samples.clone();
        assert!(s.export(Sound::Edit).is_err() && s.play(Sound::Edit).is_err(), "nothing rendered yet");
        s.detect();
        wait(&mut s);
        let n = s.notes.as_ref().unwrap().notes[0].clone();
        s.apply(Op::SetEdit { id: n.id, edit: weavecraft_spectral::notes::Edit { gain: -24.0, ..n.edit } });
        s.render();
        wait(&mut s);
        assert!(s.export(Sound::Edit).is_err(), "an empty path is refused");
        s.edit_path = dir.join("edit.wav").display().to_string();
        let p = s.export(Sound::Edit).unwrap();
        let back = crate::bridge::load(&p, 600.0).unwrap();
        assert_eq!(back.sample_rate, 48_000);
        assert_eq!(back.samples.len(), s.rendered.as_ref().unwrap().len());
        assert!(back.samples.iter().zip(clip.iter()).any(|(a, b)| (a - b).abs() > 1e-3), "the edit is in the file");
        s.original = true;
        let e = s.play(Sound::Edit).unwrap_err();
        assert!(e.starts_with("Could not play"), "with no device, play says why: {e}");
        s.separate();
        wait(&mut s);
        s.mute[0] = true;
        s.mix_path = dir.join("mix").display().to_string();
        let mix = s.export(Sound::Mix).unwrap();
        assert_eq!(crate::bridge::load(&mix, 600.0).unwrap().samples.len(), s.mix().len());
        s.stems_dir = dir.join("stems").display().to_string();
        let files = s.export_stems().unwrap();
        assert_eq!(files.len(), 4);
        assert!(files.iter().all(|f| f.exists() && f.starts_with(dir.join("stems"))));
        assert!(s.tick().is_ok());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_missing_file_is_an_error_not_a_crash() {
        let s = ClipState::new(Some(Path::new("/nonexistent/clip.wav")));
        assert!(s.clip.is_none());
        assert!(!s.message.is_empty());
    }

    fn kept_dir(tag: &str) -> std::path::PathBuf {
        let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        std::env::temp_dir().join(format!("weavecraft-kept-{tag}-{}-{n}", std::process::id()))
    }

    #[test]
    fn a_kept_clip_comes_back_with_its_note_edits() {
        let dir = kept_dir("clip");
        let mut s = ClipState::new(None);
        assert!(!s.load_kept(&dir).unwrap(), "a missing folder holds nothing");
        s.save_kept(&dir).unwrap();
        assert!(!dir.exists(), "no clip makes no folder");
        s.set_clip(Clip::demo());
        s.detect();
        wait(&mut s);
        let id = s.notes.as_ref().unwrap().notes[0].id;
        s.apply(Op::SetActive { id, active: false });
        s.apply(Op::SetEdit { id, edit: weavecraft_spectral::notes::Edit { gain: -12.0, ..Default::default() } });
        s.save_kept(&dir).unwrap();
        let mut t = ClipState::new(None);
        assert!(t.load_kept(&dir).unwrap());
        assert_eq!(t.clip.as_ref().unwrap().samples.len(), s.clip.as_ref().unwrap().samples.len());
        assert_eq!(t.notes.as_ref().unwrap().notes.len(), s.notes.as_ref().unwrap().notes.len());
        let back = t.notes.as_ref().unwrap().get(id).unwrap();
        assert!(!back.active && back.edit.gain < 0.0, "the edits are kept");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_corrupt_kept_clip_is_an_error_not_a_crash() {
        let dir = kept_dir("clip-bad");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(KEPT_CLIP), b"{\"version\": 1, \"notes\": [").unwrap();
        let mut s = ClipState::new(None);
        assert!(s.load_kept(&dir).is_err());
        std::fs::write(dir.join(KEPT_CLIP), br#"{"version":1,"source":"/nonexistent/clip.wav","samples":5}"#).unwrap();
        assert!(s.load_kept(&dir).is_err(), "no audio to read the clip from");
        assert!(s.clip.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
