//! The clip the Spectral workspace edits: one mono recording, its note objects, its stems, and
//! the background jobs that analyse it (detection and separation take a moment on long clips,
//! so they run off the UI thread and can be cancelled).
//!
//! Note corrections and edits keep their own undo list here until clips join the document and
//! its command history (docs/ROADMAP.md); each [`Op`] returns its inverse, so undo is exact.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use weavecraft_nodes::spectral_models::Models;
use weavecraft_spectral::notes::{Notes, Op};
use weavecraft_spectral::separate::{Preset, Stem, Stems};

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
            }
            Err(e) => self.message = tlf!("Could not open {file}: {error}", file = path.display(), error = e),
        }
    }

    pub fn set_clip(&mut self, c: Clip) {
        self.cancel();
        self.clip = Some(c);
        self.notes = None;
        self.selected = None;
        self.undo.clear();
        self.redo.clear();
        self.stems = None;
        self.rendered = None;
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

    /// Writes the active notes as a Standard MIDI File.
    pub fn export_midi(&mut self, path: &Path) {
        let Some(n) = &self.notes else { return };
        let notes = weavecraft_spectral::midi::from_notes(n);
        let bytes = weavecraft_spectral::midi::write_smf(&[("Notes", notes)], 120.0);
        self.message = match craft_atomic::atomic_write(path, &bytes) {
            Ok(()) => tlf!("Wrote {file}", file = path.display()),
            Err(e) => tlf!("Could not write {file}: {error}", file = path.display(), error = e),
        };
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
    fn a_missing_file_is_an_error_not_a_crash() {
        let s = ClipState::new(Some(Path::new("/nonexistent/clip.wav")));
        assert!(s.clip.is_none());
        assert!(!s.message.is_empty());
    }
}
