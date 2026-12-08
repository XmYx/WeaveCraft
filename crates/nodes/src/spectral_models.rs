//! The Spectral clip tools on the shared model runtime: [`Models`] implements
//! `weavecraft_spectral::model::Catalog` over `weavecraft_ai`'s lanes.
//!
//! - A tool asks for a model by the id `weavecraft_spectral` names (`sep-song4`, `speech-denoise`,
//!   …), which is the id of its model card.
//! - **Signal processing when no model runs here.** With no card in this build, no engine for
//!   it, or its files not downloaded or not agreed, the tool uses its signal-processing method;
//!   [`Models::why_not`] gives the reason in words, so the app can say so and offer the download.
//! - **A model that runs and fails is an error**, never a quiet fallback (docs/SPEC.md §8).
//!
//! Conventions with an engine: audio goes in as one `Input::Sound` per channel and comes back as
//! `Output::Many` of `Output::Sound`s, one per stem in the order the tool documents, at the input's
//! rate. Speech comes back as `Output::Many([Text(full text), Text(words JSON)])`, the JSON a list
//! of `{"w", "start", "end"}` with an optional `"p"` confidence, seconds from the clip's start.

use std::sync::Arc;
use std::time::{Duration, Instant};

use weavecraft_ai::{Input, LaneState, ModelCard, ModelStatus, Output, Request, Sound, runtime};
use weavecraft_spectral::model::{AudioModel, Catalog, SpeechModel, WANTED, Word};
use weavecraft_spectral::separate::{Method, Preset, Stems, separate};
use weavecraft_spectral::transcript::Transcript;

/// How often a waiting tool looks at Cancel.
const STEP: Duration = Duration::from_millis(100);
/// The longest one model run may take before it is given up (a ten-minute clip on a processor).
const LIMIT: Duration = Duration::from_secs(3600);
/// The most words one transcript accepts.
const MAX_WORDS: usize = 200_000;

/// Dialogue isolation's result: the two parts sum to the input.
#[derive(Clone, Debug)]
pub struct Isolated {
    pub dialogue: Vec<f32>,
    pub background: Vec<f32>,
    /// The model's card id, `None` when signal processing did it.
    pub model: Option<&'static str>,
}

/// The models the Spectral tools can use, by the ids `weavecraft_spectral` asks for.
#[derive(Clone, Debug)]
pub struct Models {
    cards: Vec<(&'static str, &'static ModelCard)>,
}

impl Models {
    /// The catalogue's cards for every id the Spectral tools ask for.
    pub fn installed() -> Models {
        Models { cards: WANTED.iter().filter_map(|(id, _)| weavecraft_ai::card::card(id).map(|c| (*id, c))).collect() }
    }

    /// The same, with `card` answering for `id` (tests, and engines whose card is not in the
    /// catalogue yet).
    pub fn with(mut self, id: &'static str, card: &'static ModelCard) -> Models {
        self.cards.retain(|(i, _)| *i != id);
        self.cards.push((id, card));
        self
    }

    fn card(&self, id: &str) -> Option<&'static ModelCard> {
        self.cards.iter().find(|(i, _)| *i == id).map(|(_, c)| *c)
    }

    /// The card for `id` when its model can run now.
    fn ready(&self, id: &str) -> Option<&'static ModelCard> {
        self.card(id).filter(|c| runtime().status(c) == ModelStatus::Ready)
    }

    /// The name the app shows for the model behind `id` ("AI Stem Separation"), when there is one.
    pub fn label(&self, id: &str) -> Option<&'static str> {
        self.card(id).map(|c| c.label)
    }

    /// Why the model for `id` will not run here, or `None` when it will.
    pub fn why_not(&self, id: &str) -> Option<String> {
        let Some(card) = self.card(id) else { return Some("no AI model for this tool in this build".into()) };
        runtime().status(card).error(card).map(|e| e.to_string())
    }

    /// Separates `x` with the preset's model when it runs here, otherwise by signal processing.
    pub fn separate(&self, x: &[f32], sample_rate: u32, preset: Preset, cancel: &dyn Fn() -> bool) -> Result<Stems, String> {
        match preset.model().and_then(|id| self.audio(id)) {
            Some(mut m) => separate(x, sample_rate, preset, Method::Model(m.as_mut()), cancel),
            None => separate(x, sample_rate, preset, Method::Dsp, cancel),
        }
    }

    /// Dialogue and background of `x`, and the model id when a model did it.
    pub fn isolate(&self, x: &[f32], sample_rate: u32, strength: f32, cancel: &dyn Fn() -> bool) -> Result<Isolated, String> {
        let mut m = self.audio("speech-denoise");
        let id = m.as_ref().and_then(|_| self.card("speech-denoise")).map(|c| c.id);
        let (d, b) = weavecraft_spectral::dialogue::isolate(x, sample_rate, strength, m.as_mut().map(|b| b.as_mut() as &mut dyn AudioModel), cancel)?;
        Ok(Isolated { dialogue: d, background: b, model: id })
    }

    /// `x` with the samples in `gap` filled, by the model when it runs here.
    pub fn inpaint(&self, x: &[f32], sample_rate: u32, gap: (usize, usize), cancel: &dyn Fn() -> bool) -> Result<Vec<f32>, String> {
        let mut m = self.audio("audio-inpaint");
        weavecraft_spectral::inpaint::inpaint(x, sample_rate, gap, m.as_mut().map(|b| b.as_mut() as &mut dyn AudioModel), cancel)
    }

    /// `x` with the samples in `gap` rebuilt by a learned model: the installed one when it runs
    /// here, otherwise one learned from the audio around the gap
    /// ([`weavecraft_spectral::learned`]).
    pub fn rebuild(&self, x: &[f32], sample_rate: u32, gap: (usize, usize), cancel: &dyn Fn() -> bool) -> Result<Vec<f32>, String> {
        if self.ready("audio-inpaint").is_some() {
            return self.inpaint(x, sample_rate, gap, cancel);
        }
        weavecraft_spectral::learned::rebuild(x, sample_rate, gap, cancel)
    }

    /// The transcript of `x`. There is no signal-processing transcript, so without a model this
    /// says why.
    pub fn transcribe(&self, x: &[f32], sample_rate: u32, cancel: &dyn Fn() -> bool) -> Result<Transcript, String> {
        let Some(mut m) = self.speech("speech-asr") else {
            return Err(self.why_not("speech-asr").unwrap_or_else(|| "no speech model".into()));
        };
        Transcript::transcribe(x, sample_rate, m.as_mut(), cancel)
    }
}

impl Catalog for Models {
    fn audio(&self, id: &str) -> Option<Box<dyn AudioModel>> {
        self.ready(id).map(|card| Box::new(RuntimeAudio { card }) as Box<dyn AudioModel>)
    }

    fn speech(&self, id: &str) -> Option<Box<dyn SpeechModel>> {
        self.ready(id).map(|card| Box::new(RuntimeSpeech { card }) as Box<dyn SpeechModel>)
    }
}

/// Runs `request` on `card`'s model and waits for it, watching `cancel`. The caller is already
/// on a background thread (the clip tools never run on a clock thread).
fn run(card: &'static ModelCard, request: Request, cancel: &dyn Fn() -> bool) -> Result<Output, String> {
    let lane = runtime().lane(card);
    lane.submit(request, 0.0);
    let start = Instant::now();
    loop {
        if cancel() {
            lane.cancel();
            return Err("cancelled".into());
        }
        let frame = lane.wait(STEP);
        match lane.state() {
            LaneState::Ready => return frame.map(|f| f.output.clone()).ok_or_else(|| format!("{} gave no result", card.label)),
            LaneState::Failed(e) => return Err(e.to_string()),
            LaneState::Idle => return Err(format!("{} did not start", card.label)),
            LaneState::Waiting | LaneState::Running { .. } if start.elapsed() > LIMIT => {
                lane.cancel();
                return Err(format!("{} took longer than an hour and was stopped", card.label));
            }
            LaneState::Waiting | LaneState::Running { .. } => {}
        }
    }
}

fn sound(rate: u32, samples: &[f32]) -> Result<Input, String> {
    Ok(Input::Sound(Arc::new(Sound::new(f64::from(rate), samples.to_vec()).map_err(|e| e.to_string())?)))
}

/// An audio model on the runtime.
struct RuntimeAudio {
    card: &'static ModelCard,
}

impl AudioModel for RuntimeAudio {
    fn id(&self) -> &str {
        self.card.id
    }

    fn run(&mut self, input: &[Vec<f32>], sample_rate: u32, cancel: &dyn Fn() -> bool) -> Result<Vec<Vec<f32>>, String> {
        let mut request = Request::new().param("channels", input.len() as f64);
        for ch in input {
            request = request.with(sound(sample_rate, ch)?).map_err(|e| e.to_string())?;
        }
        let parts = match run(self.card, request, cancel)? {
            Output::Many(v) => v,
            one => vec![one],
        };
        let mut out = Vec::with_capacity(parts.len());
        for part in parts {
            let Output::Sound(s) = part else { return Err(format!("{} did not answer with sound", self.card.label)) };
            if (s.rate - f64::from(sample_rate)).abs() > 0.5 {
                return Err(format!("{} answered at {} Hz, not {sample_rate} Hz", self.card.label, s.rate));
            }
            out.push(Arc::unwrap_or_clone(s).samples);
        }
        if out.is_empty() {
            return Err(format!("{} gave no sound", self.card.label));
        }
        Ok(out)
    }
}

/// One word as an engine reports it.
#[derive(serde::Deserialize)]
struct EngineWord {
    w: String,
    start: f64,
    end: f64,
    #[serde(default = "one")]
    p: f32,
}

fn one() -> f32 {
    1.0
}

/// A speech-to-text model on the runtime.
struct RuntimeSpeech {
    card: &'static ModelCard,
}

impl SpeechModel for RuntimeSpeech {
    fn id(&self) -> &str {
        self.card.id
    }

    fn transcribe(&mut self, input: &[f32], sample_rate: u32, cancel: &dyn Fn() -> bool) -> Result<Vec<Word>, String> {
        let request = Request::new().with(sound(sample_rate, input)?).map_err(|e| e.to_string())?;
        let texts: Vec<Arc<str>> = match run(self.card, request, cancel)? {
            Output::Many(v) => v.into_iter().filter_map(|o| if let Output::Text(t) = o { Some(t) } else { None }).collect(),
            Output::Text(t) => vec![t],
            _ => Vec::new(),
        };
        // The word list is the text that parses as one; the full text alone carries no timings.
        let words = texts
            .iter()
            .rev()
            .find_map(|t| serde_json::from_str::<Vec<EngineWord>>(t).ok())
            .ok_or_else(|| format!("{} gave no word timings", self.card.label))?;
        Ok(words.into_iter().take(MAX_WORDS).map(|w| Word { text: w.w, start: w.start, end: w.end, confidence: w.p }).collect())
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use weavecraft_ai::fake::{Behaviour, Echo, FAKE};
    use weavecraft_ai::{AiError, Loaded, RunCx, Runner};

    use super::*;

    /// A stand-in separation engine: one sound per gain, each the first input times the gain.
    struct Gains {
        card: &'static ModelCard,
        gains: Vec<f32>,
        rate: Option<f64>,
    }

    impl Runner for Gains {
        fn card(&self) -> &'static ModelCard {
            self.card
        }

        fn load(&self, _: &[PathBuf]) -> Result<Box<dyn Loaded>, AiError> {
            Ok(Box::new(GainsModel { gains: self.gains.clone(), rate: self.rate }))
        }

        fn needs_files(&self) -> bool {
            false
        }
    }

    struct GainsModel {
        gains: Vec<f32>,
        rate: Option<f64>,
    }

    impl Loaded for GainsModel {
        fn run(&mut self, request: &Request, cx: &RunCx) -> Result<Output, AiError> {
            cx.check()?;
            let s = request.sound().ok_or_else(|| AiError::input("no sound"))?;
            let rate = self.rate.unwrap_or(s.rate);
            let out = self.gains.iter().map(|g| Sound::new(rate, s.samples.iter().map(|v| v * g).collect()).map(|x| Output::Sound(Arc::new(x))));
            Ok(Output::Many(out.collect::<Result<_, _>>()?))
        }
    }

    /// A stand-in speech engine that hears two fixed words.
    struct Words(&'static ModelCard);

    impl Runner for Words {
        fn card(&self) -> &'static ModelCard {
            self.0
        }

        fn load(&self, _: &[PathBuf]) -> Result<Box<dyn Loaded>, AiError> {
            Ok(Box::new(WordsModel))
        }

        fn needs_files(&self) -> bool {
            false
        }
    }

    struct WordsModel;

    impl Loaded for WordsModel {
        fn run(&mut self, _: &Request, _: &RunCx) -> Result<Output, AiError> {
            let json = r#"[{"w":"take","start":0.5,"end":0.8},{"w":"two","start":1.0,"end":1.25,"p":0.5}]"#;
            Ok(Output::Many(vec![Output::Text("take two".into()), Output::Text(json.into())]))
        }
    }

    fn noise(n: usize) -> Vec<f32> {
        let mut s = 0x2545_f491u32;
        (0..n)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                (s as f32 / u32::MAX as f32 - 0.5) * 0.5
            })
            .collect()
    }

    #[test]
    fn without_a_model_every_tool_uses_signal_processing_and_says_why() {
        let m = Models::installed();
        let x = noise(4800);
        let s = m.separate(&x, 48_000, Preset::Song, &|| false).unwrap();
        assert_eq!(s.method, "dsp");
        assert!(m.why_not("sep-song4").is_some());
        let i = m.isolate(&x, 48_000, 1.0, &|| false).unwrap();
        assert_eq!((i.dialogue.len(), i.background.len(), i.model), (x.len(), x.len(), None));
        assert_eq!(m.inpaint(&x, 48_000, (100, 200), &|| false).unwrap().len(), x.len());
        assert!(m.transcribe(&x, 48_000, &|| false).is_err(), "no transcript without a model");
        assert!(m.audio("sep-song4").is_none() && m.speech("speech-asr").is_none());
    }

    #[test]
    fn a_registered_engine_separates_and_the_stems_still_sum() {
        static CARD: ModelCard = ModelCard { id: "t-spectral-song", label: "AI Stem Separation", ..FAKE };
        runtime().register(Arc::new(Gains { card: &CARD, gains: vec![0.4, 0.3, 0.2, 0.1], rate: None })).unwrap();
        let m = Models::installed().with("sep-song4", &CARD);
        assert_eq!(m.why_not("sep-song4"), None);
        assert_eq!(m.label("sep-song4"), Some("AI Stem Separation"));
        let x = noise(4800);
        let s = m.separate(&x, 48_000, Preset::Song, &|| false).unwrap();
        assert_eq!(s.method, "t-spectral-song");
        assert_eq!(s.stems.len(), 4);
        assert!((s.stems[0].samples[10] - x[10] * 0.4).abs() < 1e-4);
        assert!(s.residual(&x) < 1e-5);
        // The harmonic/percussive split has no model and stays signal processing.
        assert_eq!(m.separate(&x, 48_000, Preset::HarmonicPercussive, &|| false).unwrap().method, "dsp");
    }

    #[test]
    fn a_registered_engine_isolates_dialogue_and_fills_gaps() {
        static DENOISE: ModelCard = ModelCard { id: "t-spectral-denoise", ..FAKE };
        static INPAINT: ModelCard = ModelCard { id: "t-spectral-inpaint", ..FAKE };
        runtime().register(Arc::new(Gains { card: &DENOISE, gains: vec![0.5], rate: None })).unwrap();
        runtime().register(Arc::new(Gains { card: &INPAINT, gains: vec![1.0], rate: None })).unwrap();
        let m = Models::installed().with("speech-denoise", &DENOISE).with("audio-inpaint", &INPAINT);
        let x = noise(4800);
        let i = m.isolate(&x, 48_000, 1.0, &|| false).unwrap();
        assert_eq!(i.model, Some("t-spectral-denoise"));
        assert!((i.dialogue[7] - x[7] * 0.5).abs() < 1e-5 && (i.background[7] - x[7] * 0.5).abs() < 1e-5);
        assert_eq!(m.inpaint(&x, 48_000, (1000, 1400), &|| false).unwrap().len(), x.len());
    }

    #[test]
    fn a_speech_engine_gives_a_timed_transcript() {
        static CARD: ModelCard = ModelCard { id: "t-spectral-asr", ..FAKE };
        runtime().register(Arc::new(Words(&CARD))).unwrap();
        let m = Models::installed().with("speech-asr", &CARD);
        let t = m.transcribe(&noise(48_000), 48_000, &|| false).unwrap();
        assert_eq!(t.words.len(), 2);
        assert_eq!(t.words[1].text, "two");
        assert!((t.words[1].confidence - 0.5).abs() < 1e-6 && (t.words[0].confidence - 1.0).abs() < 1e-6);
        assert_eq!(t.search("take two"), vec![(0, 1)]);
    }

    #[test]
    fn a_model_that_answers_wrongly_or_fails_is_an_error_not_a_fallback() {
        // The stand-in engine answers a sound with a number, not with stems.
        static ECHO: ModelCard = ModelCard { id: "t-spectral-echo", ..FAKE };
        static FAILS: ModelCard = ModelCard { id: "t-spectral-fail", ..FAKE };
        static RATE: ModelCard = ModelCard { id: "t-spectral-rate", ..FAKE };
        runtime().register(Echo::new(&ECHO)).unwrap();
        runtime().register(Echo::with(&FAILS, Duration::ZERO, Behaviour::Fail)).unwrap();
        runtime().register(Arc::new(Gains { card: &RATE, gains: vec![1.0; 4], rate: Some(44_100.0) })).unwrap();
        let x = noise(4800);
        let e = Models::installed().with("sep-song4", &ECHO).separate(&x, 48_000, Preset::Song, &|| false).unwrap_err();
        assert!(e.contains("did not answer with sound"), "{e}");
        let e = Models::installed().with("sep-song4", &FAILS).separate(&x, 48_000, Preset::Song, &|| false).unwrap_err();
        assert!(e.contains("asked to fail"), "{e}");
        let e = Models::installed().with("sep-song4", &RATE).separate(&x, 48_000, Preset::Song, &|| false).unwrap_err();
        assert!(e.contains("44100"), "{e}");
        let e = Models::installed().with("speech-asr", &ECHO).transcribe(&x, 48_000, &|| false).unwrap_err();
        assert!(e.contains("no word timings"), "{e}");
    }

    #[test]
    fn cancel_stops_a_running_model() {
        static SLOW: ModelCard = ModelCard { id: "t-spectral-slow", ..FAKE };
        runtime().register(Echo::with(&SLOW, Duration::from_secs(5), Behaviour::Echo)).unwrap();
        let m = Models::installed().with("sep-song4", &SLOW);
        let start = Instant::now();
        let e = m.separate(&noise(4800), 48_000, Preset::Song, &|| start.elapsed() > Duration::from_millis(200)).unwrap_err();
        assert_eq!(e, "cancelled");
        assert!(start.elapsed() < Duration::from_secs(3), "cancel waited for the model");
    }
}
