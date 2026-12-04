//! The seam to learned models. Separation, speech denoise, transcription and inpainting run on
//! the suite's shared model runtime when a model is installed (downloaded on demand with the
//! user's consent, docs/SPEC.md §8); this crate only states what it needs from one, so the DSP
//! methods work today and a model drops in without touching the callers.

/// A learned audio model: audio in, audio out.
pub trait AudioModel: Send {
    /// The model's id, as [`Catalog`] lists it.
    fn id(&self) -> &str;

    /// Runs on `input` (one buffer per channel) at `sample_rate`; returns one buffer per output
    /// (stems in the caller's documented order, or the processed channels). `cancel` is polled.
    fn run(&mut self, input: &[Vec<f32>], sample_rate: u32, cancel: &dyn Fn() -> bool) -> Result<Vec<Vec<f32>>, String>;
}

/// One word a speech model heard.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Word {
    pub text: String,
    /// Start, seconds.
    pub start: f64,
    /// End, seconds.
    pub end: f64,
    /// 0..1.
    pub confidence: f32,
}

/// A speech-to-text model.
pub trait SpeechModel: Send {
    fn id(&self) -> &str;

    /// The words of mono `input` with their times.
    fn transcribe(&mut self, input: &[f32], sample_rate: u32, cancel: &dyn Fn() -> bool) -> Result<Vec<Word>, String>;
}

/// The model ids this crate asks for, and what each is for (the app shows these when it asks to
/// download one).
pub const WANTED: &[(&str, &str)] = &[
    ("sep-song4", "AI stem separation: vocals, drums, bass and other"),
    ("sep-drums7", "AI drum separation into seven stems"),
    ("sep-dme3", "AI dialogue, music and effects separation"),
    ("speech-denoise", "AI dialogue isolation and denoise"),
    ("speech-asr", "AI speech transcript with word timings"),
    ("audio-inpaint", "AI reconstruction of long missing regions"),
];

/// Where installed models come from. `weavecraft_nodes::spectral_models::Models` implements it
/// over the shared model runtime; [`Catalog::none`] answers that nothing is installed, so every
/// tool uses its DSP method.
pub trait Catalog {
    fn audio(&self, id: &str) -> Option<Box<dyn AudioModel>>;
    fn speech(&self, id: &str) -> Option<Box<dyn SpeechModel>>;
}

/// The catalogue with nothing installed.
pub struct NoModels;

impl Catalog for NoModels {
    fn audio(&self, _: &str) -> Option<Box<dyn AudioModel>> {
        None
    }

    fn speech(&self, _: &str) -> Option<Box<dyn SpeechModel>> {
        None
    }
}

impl dyn Catalog {
    pub fn none() -> &'static dyn Catalog {
        &NoModels
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A stand-in model that returns fixed gains of its input, one output per gain.
    pub struct Gains(pub Vec<f32>);

    impl AudioModel for Gains {
        fn id(&self) -> &str {
            "test.gains"
        }

        fn run(&mut self, input: &[Vec<f32>], _: u32, cancel: &dyn Fn() -> bool) -> Result<Vec<Vec<f32>>, String> {
            if cancel() {
                return Err("cancelled".into());
            }
            let x = input.first().cloned().unwrap_or_default();
            Ok(self.0.iter().map(|g| x.iter().map(|s| s * g).collect()).collect())
        }
    }

    #[test]
    fn a_model_replaces_the_dsp_method_and_stems_still_sum() {
        let x = crate::test_util::noise(4800, 0.5, 1);
        let mut m = Gains(vec![0.5, 0.25, 0.25]);
        let s = crate::separate::separate(&x, 48_000, crate::separate::Preset::Song, crate::separate::Method::Model(&mut m), &|| false).unwrap();
        assert_eq!(s.method, "test.gains");
        assert_eq!(s.stems.len(), 4);
        assert!(s.residual(&x) < 1e-5);
        let mut short = Gains(vec![]);
        assert!(crate::separate::separate(&x, 48_000, crate::separate::Preset::Song, crate::separate::Method::Model(&mut short), &|| false).is_err());
        assert!(<dyn Catalog>::none().audio("sep-song4").is_none());
    }

    #[test]
    fn a_model_isolates_dialogue() {
        let x = crate::test_util::noise(4800, 0.5, 2);
        let mut m = Gains(vec![0.5]);
        let (d, b) = crate::dialogue::isolate(&x, 48_000, 1.0, Some(&mut m), &|| false).unwrap();
        assert!((d[10] - x[10] * 0.5).abs() < 1e-6 && (b[10] - x[10] * 0.5).abs() < 1e-6);
    }
}
