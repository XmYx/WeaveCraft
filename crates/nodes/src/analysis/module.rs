//! Edit modules for the Spectral workspace and the conventions they share: a module has named
//! parameters, runs on a selection, can be previewed on a loop with a bypass and with a listen
//! to exactly what it removes (the delta), applies as one edit, and keeps presets.
//!
//! Every module returns what it took away along with what is left, so the delta is exact for
//! gain changes (the difference) and for shortening (the cut audio itself).
//!
//! The modules are the clip tools written here (gain, loudness, shortening, de-clip, spectral
//! repair, dialogue isolation, EQ and ambience match) and every sound-in, sound-out node of the
//! Spectral workspace (the shared restoration effects, the voice tools, the spectral gate), run
//! offline over the selection with their delay taken out ([`crate::chain::run_in`]).

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::OnceLock;

use weavecraft_core::{Clock, DataKind, Workspace};
use weavecraft_spectral::assist::Step;
use weavecraft_spectral::stft::Stft;

use super::loudness::{Target, gain_to, measure};
use super::select::{Selection, blend};
use super::{db, gain};

mod restore;

/// One parameter of a module.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Param {
    pub key: String,
    /// The English name (the app translates it).
    pub label: String,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    /// Shown after the value: `dB`, `ms`, or empty. A two-valued switch has `max == 1`.
    pub unit: &'static str,
    /// Named steps (index 0 at `min`); empty for a number.
    pub choices: Vec<&'static str>,
}

/// Where a module is listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum Group {
    /// Level and timing.
    Edit,
    /// Restoration: noise, hum, clicks, clipping, reverb, breaths, holes.
    Repair,
    /// Make the selection sound like a reference.
    Match,
    /// Pitch and voice character.
    Voice,
    /// Equalisers, filters and dynamics.
    Tone,
}

impl Group {
    pub const ALL: [Group; 5] = [Group::Edit, Group::Repair, Group::Tone, Group::Match, Group::Voice];

    /// The English name (the app translates it).
    pub fn label(self) -> &'static str {
        match self {
            Group::Edit => "Edit",
            Group::Repair => "Repair",
            Group::Match => "Match",
            Group::Voice => "Voice and pitch",
            Group::Tone => "Tone and dynamics",
        }
    }
}

/// A kind of edit.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct ModuleDef {
    /// A clip tool's own id (`gain`, `declip`…) or a node type (`fx.dehum`).
    pub id: String,
    pub label: String,
    pub about: String,
    pub group: Group,
    pub params: Vec<Param>,
    /// Needs a reference: a stretch of audio whose sound it matches.
    pub reference: bool,
    /// Works on the selection's band only, always.
    pub band: bool,
}

fn p(key: &str, label: &str, min: f64, max: f64, default: f64, unit: &'static str) -> Param {
    Param { key: key.into(), label: label.into(), min, max, default, unit, choices: Vec::new() }
}

fn tool(id: &str, label: &str, about: &str, group: Group, params: Vec<Param>) -> ModuleDef {
    ModuleDef { id: id.into(), label: label.into(), about: about.into(), group, params, reference: false, band: false }
}

/// The clip tools written here.
fn tools() -> Vec<ModuleDef> {
    let mut mode = p("mode", "Repair by", 0.0, 2.0, 0.0, "");
    mode.choices = vec!["Fill from around", "Turn down", "Rebuild (learned)"];
    vec![
        tool("gain", "Gain", "Turns the selection up or down.", Group::Edit, vec![p("gain", "Gain", -48.0, 48.0, 0.0, "dB")]),
        tool(
            "normalise",
            "Loudness Normalise",
            "Sets the selection's integrated loudness, held back so the true peak stays under the ceiling.",
            Group::Edit,
            vec![p("target", "Target", -40.0, -5.0, -23.0, "LUFS"), p("ceiling", "True-peak ceiling", -9.0, 0.0, -1.0, "dBTP")],
        ),
        tool(
            "optimise",
            "Loudness Optimise",
            "Brings the selection to the target loudness and limits the peaks that would pass the ceiling.",
            Group::Edit,
            vec![p("target", "Target", -40.0, -5.0, -16.0, "LUFS"), p("ceiling", "True-peak ceiling", -9.0, 0.0, -1.0, "dBTP")],
        ),
        tool(
            "shorten",
            "Shorten Silence and Breaths",
            "Cuts long silences, and optionally breaths, down to a short pause with a crossfade.",
            Group::Edit,
            vec![
                p("threshold", "Silence below", -90.0, -10.0, -50.0, "dB"),
                p("min", "Only if longer than", 50.0, 3000.0, 400.0, "ms"),
                p("keep", "Keep", 0.0, 1500.0, 120.0, "ms"),
                p("crossfade", "Crossfade", 1.0, 100.0, 15.0, "ms"),
                p("breaths", "Also shorten breaths", 0.0, 1.0, 0.0, ""),
                p("breath", "Breaths below", -60.0, -10.0, -35.0, "dB"),
            ],
        ),
        tool("declip", "De-clip", "Rebuilds the tops of clipped waves from the audio on either side.", Group::Repair, Vec::new()),
        ModuleDef {
            band: true,
            ..tool(
                "spectral_repair",
                "Spectral Repair",
                "Repairs the selected time and frequency box: fills it from the sound around it, rebuilds it with a model learned from that sound, or turns it down.",
                Group::Repair,
                vec![mode, p("reduction", "Turn down by", 0.0, 80.0, 30.0, "dB")],
            )
        },
        tool(
            "dialogue",
            "Dialogue Isolate",
            "Keeps the voice and turns the background around it down (AI Dialogue Isolation when installed).",
            Group::Repair,
            vec![p("strength", "Strength", 0.0, 100.0, 80.0, "%")],
        ),
        ModuleDef {
            reference: true,
            ..tool(
                "eq_match",
                "EQ Match",
                "Gives the selection the reference's tonal balance.",
                Group::Match,
                vec![p("amount", "Amount", 0.0, 100.0, 100.0, "%")],
            )
        },
        ModuleDef {
            reference: true,
            ..tool("ambience_match", "Ambience Match", "Adds the reference's room tone where the selection's background is quieter.", Group::Match, Vec::new())
        },
    ]
}

/// Names and lines for the shared effects listed as modules (their own names are terse).
const NODE_TEXT: &[(&str, &str, &str)] = &[
    ("fx.click_remover", "De-click", "Finds clicks and crackle and rebuilds the audio under them."),
    ("fx.dehum", "De-hum", "Removes mains hum at 50 or 60 Hz and its harmonics."),
    ("fx.denoise", "Denoise", "Turns steady background noise down under the sound."),
    ("fx.noise_suppression", "Noise Suppression", "Suppresses noise between and under speech."),
    ("fx.deesser", "De-ess", "Softens harsh s and sh sounds."),
    ("fx.dereverb", "De-reverb", "Reduces the room's reverberation."),
    ("fx.pitch_shifter", "Pitch Shift", "Moves the pitch up or down."),
    ("fx.voice_pitch", "Voice Pitch", "Moves a voice's pitch and keeps its character."),
    ("fx.voice_formant", "Voice Formant", "Moves a voice's formants: a bigger or smaller voice at the same pitch."),
];

const VOICE: &[&str] = &["fx.pitch_shifter", "fx.voice_pitch", "fx.voice_formant", "voice.creature"];

/// The shared tone and dynamics effects that also work as clip modules, with their names and
/// lines (they live in the Live node library, so the Spectral filter alone does not find them).
const TONE: &[(&str, &str, &str)] = &[
    ("fx.parametric_eq", "Parametric EQ", "Shapes the tone with a few bell and shelf bands."),
    ("fx.parametric_eq_full", "Parametric EQ (many bands)", "Shapes the tone with many bell, shelf and cut bands."),
    ("fx.simple_eq", "Three-band EQ", "Turns the lows, mids and highs up or down."),
    ("fx.graphic_eq_10", "Graphic EQ (10 bands)", "Sets the level of ten octave bands."),
    ("fx.graphic_eq_20", "Graphic EQ (20 bands)", "Sets the level of twenty half-octave bands."),
    ("fx.graphic_eq_30", "Graphic EQ (30 bands)", "Sets the level of thirty third-octave bands."),
    ("fx.notch_filter", "Notch Filter", "Cuts one narrow band, such as a single whine."),
    ("fx.scientific_filter", "Filter", "A precise low-pass, high-pass, band-pass or band-stop filter."),
    ("fx.fft_filter", "Spectral Filter", "Draws a gain curve over the spectrum."),
    ("fx.speech_enhance", "Speech Enhance", "Brings speech forward: clarity and presence."),
    ("fx.vocal_enhancer", "Vocal Enhancer", "Warms and brightens a voice."),
    ("fx.compressor", "Compressor", "Evens out the level by turning loud parts down."),
    ("fx.gate", "Expander and Gate", "Turns quiet parts further down, or shuts them."),
    ("fx.limiter", "Limiter", "Holds the peaks under a ceiling."),
    ("fx.maximizer", "Maximiser", "Raises the loudness while holding the peaks."),
    ("fx.dynamics_rack", "Dynamics", "Gate, compressor and limiter in one."),
    ("fx.multiband_compressor", "Multiband Compressor", "Compresses lows, mids and highs each on their own."),
    ("fx.mastering", "Mastering", "Final tone, width and loudness in one pass."),
    ("fx.dither", "Dither", "Adds shaped dither before a lower bit depth."),
    ("fx.invert", "Polarity Invert", "Turns the waveform upside down."),
];

/// The node types that work as modules: one sound in, sound out, on the audio clock, listed in
/// the Spectral workspace, and not one of the live versions of tools that are modules already.
fn from_nodes() -> Vec<ModuleDef> {
    crate::registry()
        .iter()
        .filter(|d| {
            (d.workspace == Workspace::Spectral || TONE.iter().any(|t| t.0 == d.kind))
                && d.clock == Clock::Audio
                && d.inputs.len() == 1
                && d.inputs.first().is_some_and(|i| i.1 == DataKind::Audio)
                && d.outputs.first().is_some_and(|o| o.1 == DataKind::Audio)
                && d.texts.is_empty()
                && !d.kind.starts_with("spectral.live_")
        })
        .map(|d| {
            let (label, about) = NODE_TEXT.iter().chain(TONE).find(|t| t.0 == d.kind).map_or((d.label.as_str(), d.about), |t| (t.1, t.2));
            let params = d
                .params
                .iter()
                .map(|q| Param { key: q.key.clone(), label: q.label.clone(), min: q.min, max: q.max, default: q.default, unit: "", choices: q.choices.clone() })
                .collect();
            let group = if VOICE.contains(&d.kind.as_str()) {
                Group::Voice
            } else if TONE.iter().any(|t| t.0 == d.kind) {
                Group::Tone
            } else {
                Group::Repair
            };
            ModuleDef { id: d.kind.clone(), label: label.into(), about: about.into(), group, params, reference: false, band: false }
        })
        .collect()
}

/// Every module, the clip tools first.
pub fn all() -> &'static [ModuleDef] {
    static ALL: OnceLock<Vec<ModuleDef>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut v = tools();
        v.extend(restore::defs());
        v.extend(from_nodes());
        v
    })
}

/// The module with `id`.
pub fn module(id: &str) -> Option<&'static ModuleDef> {
    all().iter().find(|m| m.id == id)
}

/// The modules whose name, text or id contain every word of `query` (all of them for an empty
/// query), in the order of [`all`].
pub fn search(query: &str) -> Vec<&'static ModuleDef> {
    let words: Vec<String> = query.split_whitespace().take(8).map(str::to_lowercase).collect();
    all()
        .iter()
        .filter(|m| {
            let hay = format!("{} {} {} {}", m.label, m.about, m.id, m.group.label()).to_lowercase();
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .collect()
}

/// Parameter values by key.
pub type Values = BTreeMap<String, f64>;

/// `m`'s defaults.
pub fn defaults(m: &ModuleDef) -> Values {
    m.params.iter().map(|p| (p.key.clone(), p.default)).collect()
}

/// `values` held to `m`'s ranges, defaults for what is missing or not a number, and nothing else.
pub fn clamped(m: &ModuleDef, values: &Values) -> Values {
    m.params
        .iter()
        .map(|p| {
            let v = values.get(&p.key).copied().filter(|v| v.is_finite()).map_or(p.default, |v| v.clamp(p.min, p.max));
            (p.key.clone(), v)
        })
        .collect()
}

fn val(values: &Values, key: &str) -> f64 {
    values.get(key).copied().unwrap_or(0.0)
}

/// What a module made of a stretch of audio.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Processed {
    /// The audio that is left, as long as the input unless the module shortens.
    pub samples: Vec<f32>,
    /// Exactly what the module took away: input minus output for a module that keeps the length,
    /// the cut audio itself (end to end) for one that shortens. Listen to it as the delta.
    pub removed: Vec<f32>,
    /// What was found: stretches shortened for a shortening module.
    pub regions: usize,
    /// The gain applied, dB, for the modules that apply one.
    pub gain_db: f64,
}

/// What a module may use beyond the selection itself.
#[derive(Clone, Copy, Debug, Default)]
pub struct Context<'a> {
    /// The audio a matching module matches.
    pub reference: Option<&'a [f32]>,
    /// Change only the selection's band (`low`..`high` Hz) and leave the rest as it was.
    pub band: Option<(f64, f64)>,
}

/// Runs module `id` on `samples` with `values` (clamped), or says why it cannot.
pub fn process(id: &str, values: &Values, samples: &[f32], sample_rate: f64) -> Result<Processed, String> {
    process_in(id, values, samples, 0..samples.len(), sample_rate, &Context::default())
}

/// Runs module `id` on `clip[range]`, with the audio around it as context where a module needs
/// it (spectral repair, the shared effects' pre-roll).
pub fn process_in(id: &str, values: &Values, clip: &[f32], range: Range<usize>, sample_rate: f64, cx: &Context<'_>) -> Result<Processed, String> {
    let m = module(id).ok_or_else(|| format!("No module {id}"))?;
    if !(sample_rate.is_finite() && (8_000.0..=768_000.0).contains(&sample_rate)) {
        return Err("The sample rate is not usable".into());
    }
    let v = clamped(m, values);
    let end = range.end.min(clip.len());
    let start = range.start.min(end);
    let clean: Vec<f32> = clip.get(start..end).unwrap_or_default().iter().map(|s| super::clean(*s)).collect();
    let sr = sample_rate.round() as u32;
    let kept = |samples: Vec<f32>| {
        let removed = clean.iter().zip(&samples).map(|(a, b)| a - b).collect();
        Processed { samples, removed, regions: 0, gain_db: 0.0 }
    };
    let reference = || cx.reference.filter(|r| !r.is_empty()).ok_or_else(|| "Choose a reference: a saved selection to match".to_string());
    if let Some(r) = restore::run(id, &v, clip, start..end, sr) {
        return r.map(kept);
    }
    Ok(match id {
        "gain" => by_gain(&clean, val(&v, "gain")),
        "normalise" => {
            let r = measure(&clean, sample_rate);
            let t = Target { id: "custom", label: "", lufs: val(&v, "target"), tolerance: 0.0, max_true_peak: val(&v, "ceiling") };
            by_gain(&clean, gain_to(&r, &t))
        }
        "optimise" => {
            let mut ch = vec![clean.clone()];
            let r = weavecraft_spectral::matching::optimise(&mut ch, sr, weavecraft_spectral::matching::Layout::Mono, val(&v, "target"), val(&v, "ceiling"))?;
            let mut out = kept(ch.into_iter().next().unwrap_or_default());
            out.gain_db = r.gain;
            out
        }
        "shorten" => shorten(&clean, sample_rate, &Shorten::from(&v)),
        "declip" => {
            let all: Vec<f32> = clip.iter().map(|s| super::clean(*s)).collect();
            kept(crate::chain::run_in(&all, start..end, sr, &Step { node: "tool.declip".into(), params: Vec::new() })?)
        }
        "spectral_repair" => kept(spectral_repair(clip, start..end, sr, &v, cx.band)?),
        "dialogue" => {
            let models = crate::spectral_models::Models::installed();
            let iso = models.isolate(&clean, sr, (val(&v, "strength") / 100.0) as f32, &|| false)?;
            let mut d = iso.dialogue;
            d.resize(clean.len(), 0.0);
            kept(d)
        }
        "eq_match" => {
            let mut y = weavecraft_spectral::matching::eq_match(reference()?, &clean, sr, val(&v, "amount") / 100.0);
            y.resize(clean.len(), 0.0);
            kept(y)
        }
        "ambience_match" => {
            let (mut y, _) = weavecraft_spectral::matching::ambience_match(reference()?, &clean, sr, 7);
            y.resize(clean.len(), 0.0);
            kept(y)
        }
        node => {
            let step = Step { node: node.into(), params: v.iter().map(|(k, x)| (k.clone(), *x)).collect() };
            let all: Vec<f32> = clip.iter().map(|s| super::clean(*s)).collect();
            kept(crate::chain::run_in(&all, start..end, sr, &step)?)
        }
    })
}

/// How far around a repaired box the fill looks for matching sound, in seconds.
const REPAIR_CONTEXT: f64 = 20.0;

/// `clip[range]` repaired inside the band `band` (the whole spectrum when `None`): filled from
/// the sound around it (inpainting by example), rebuilt by a learned model, or turned down by
/// the reduction.
fn spectral_repair(clip: &[f32], range: Range<usize>, sr: u32, v: &Values, band: Option<(f64, f64)>) -> Result<Vec<f32>, String> {
    let dry: Vec<f32> = clip.get(range.clone()).unwrap_or_default().iter().map(|s| super::clean(*s)).collect();
    let (lo, hi) = band.unwrap_or((0.0, f64::from(sr) / 2.0));
    let mode = val(v, "mode").round() as i64;
    if mode == 1 {
        let g = gain(-val(v, "reduction"));
        return Ok(band_apply(&dry, sr, lo, hi, |_| g));
    }
    let ctx = (REPAIR_CONTEXT * f64::from(sr)) as usize;
    let a = range.start.saturating_sub(ctx);
    let b = (range.end + ctx).min(clip.len());
    let around = clip.get(a..b).unwrap_or_default();
    let models = crate::spectral_models::Models::installed();
    let gap = (range.start - a, range.end - a);
    let filled = if mode == 2 { models.rebuild(around, sr, gap, &|| false)? } else { models.inpaint(around, sr, gap, &|| false)? };
    let wet: Vec<f32> = filled.get(range.start - a..range.end - a).unwrap_or_default().to_vec();
    Ok(in_band(&dry, &wet, sr, lo, hi))
}

/// `wet` inside the band `lo`..`hi` Hz and `dry` outside it: the difference is band-limited on
/// the short-time spectrum and added to `dry`. Masks that sum to one keep the rest exact.
pub fn in_band(dry: &[f32], wet: &[f32], sr: u32, lo: f64, hi: f64) -> Vec<f32> {
    let diff: Vec<f32> = dry.iter().zip(wet).map(|(d, w)| w - d).collect();
    let moved = band_apply(&diff, sr, lo, hi, |_| 1.0);
    let outside = band_apply(&diff, sr, lo, hi, |_| 0.0);
    // band_apply keeps the out-of-band part of its input as it is, so `moved - outside` is the
    // in-band part of the difference alone
    dry.iter().zip(moved.iter().zip(&outside)).map(|(d, (m, o))| d + (m - o)).collect()
}

/// `x` with every bin inside `lo`..`hi` Hz scaled by `g(bin)` and the rest left alone. The band
/// edges are eased over one bin so the change does not ring.
fn band_apply(x: &[f32], sr: u32, lo: f64, hi: f64, g: impl Fn(usize) -> f32) -> Vec<f32> {
    if x.is_empty() {
        return Vec::new();
    }
    let stft = Stft::for_rate(sr);
    let spec = stft.analyse(x);
    let inside: Vec<f32> = (0..spec.bins)
        .map(|k| {
            let f = spec.freq(k, sr);
            let step = f64::from(sr) / spec.n.max(1) as f64;
            let edge = |d: f64| (0.5 + d / step).clamp(0.0, 1.0) as f32;
            edge(f - lo).min(edge(hi - f))
        })
        .collect();
    let mask: Vec<f32> = (0..spec.frames * spec.bins)
        .map(|i| {
            let k = i % spec.bins.max(1);
            let w = inside.get(k).copied().unwrap_or(0.0);
            1.0 - w + w * g(k)
        })
        .collect();
    let mut y = stft.synthesise(&spec.masked(&mask));
    y.resize(x.len(), 0.0);
    y
}

fn by_gain(x: &[f32], db: f64) -> Processed {
    let g = gain(db);
    let samples: Vec<f32> = x.iter().map(|s| s * g).collect();
    let removed = x.iter().zip(&samples).map(|(a, b)| a - b).collect();
    Processed { samples, removed, regions: 0, gain_db: db }
}

/// The settings of the shortening module.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shorten {
    pub threshold_db: f64,
    pub min_ms: f64,
    pub keep_ms: f64,
    pub crossfade_ms: f64,
    pub breaths: bool,
    pub breath_db: f64,
}

impl Shorten {
    fn from(v: &Values) -> Shorten {
        Shorten {
            threshold_db: val(v, "threshold"),
            min_ms: val(v, "min"),
            keep_ms: val(v, "keep"),
            crossfade_ms: val(v, "crossfade"),
            breaths: val(v, "breaths") >= 0.5,
            breath_db: val(v, "breath"),
        }
    }
}

/// Shortens the long stretches of silence in `x` (and, if asked, breaths: quiet, noisy,
/// high-pitched stretches) to `keep_ms`, keeping the start and end of each and joining them with
/// an `crossfade_ms` crossfade. Stretches shorter than `min_ms`, or already no longer than
/// `keep_ms`, stay as they are.
pub fn shorten(x: &[f32], sample_rate: f64, s: &Shorten) -> Processed {
    let ms = |t: f64| ((t * sample_rate / 1000.0).round().max(0.0)) as usize;
    let frame = ms(5.0).max(8);
    let n_frames = x.len() / frame;
    let quiet: Vec<bool> = (0..n_frames)
        .map(|f| {
            let seg = &x[f * frame..(f + 1) * frame];
            let rms = (seg.iter().map(|v| f64::from(v * v)).sum::<f64>() / frame as f64).sqrt();
            let level = db(rms);
            if level < s.threshold_db {
                return true;
            }
            if !s.breaths || level >= s.breath_db {
                return false;
            }
            let crossings = seg.windows(2).filter(|w| (w[0] >= 0.0) != (w[1] >= 0.0)).count();
            crossings as f64 / frame as f64 > 0.15
        })
        .collect();
    let min_frames = (ms(s.min_ms) / frame).max(1);
    let keep = ms(s.keep_ms);
    let xf = ms(s.crossfade_ms).min(keep / 2).max(if keep >= 2 { 1 } else { 0 });
    let mut out = Vec::with_capacity(x.len());
    let mut removed = Vec::new();
    let (mut at, mut regions) = (0usize, 0usize);
    let mut f = 0;
    while f < n_frames {
        if !quiet.get(f).copied().unwrap_or(false) {
            f += 1;
            continue;
        }
        let run_start = f;
        while quiet.get(f).copied().unwrap_or(false) {
            f += 1;
        }
        let (a, b) = (run_start * frame, f * frame);
        if f - run_start < min_frames || b - a <= keep {
            continue;
        }
        let head = keep / 2;
        let tail = keep - head;
        out.extend_from_slice(&x[at..a]);
        out.extend_from_slice(&x[a..a + head.saturating_sub(xf)]);
        for k in 0..xf {
            let w = (k as f32 + 1.0) / (xf as f32 + 1.0);
            let w = w * w * (3.0 - 2.0 * w);
            let from = x[a + head.saturating_sub(xf) + k];
            let to = x[b - tail + k];
            out.push(from * (1.0 - w) + to * w);
        }
        out.extend_from_slice(&x[b - tail + xf..b]);
        removed.extend_from_slice(&x[a + head..b - tail]);
        at = b;
        regions += 1;
    }
    out.extend_from_slice(&x[at..]);
    Processed { samples: out, removed, regions, gain_db: 0.0 }
}

/// The audio for a preview: the input when `bypass`, else what the module `removed` when
/// `delta`, else what it made.
pub fn preview<'a>(p: &'a Processed, input: &'a [f32], bypass: bool, delta: bool) -> &'a [f32] {
    if bypass {
        input
    } else if delta {
        &p.removed
    } else {
        &p.samples
    }
}

/// Where a looped preview plays next: `pos` seconds on, wrapped back to `start` on reaching
/// `end`. A selection of no length stays put; a position outside it jumps in.
pub fn loop_advance(pos: f64, dt: f64, start: f64, end: f64) -> f64 {
    let len = end - start;
    if !(len.is_finite() && len > 0.0 && pos.is_finite() && dt.is_finite()) {
        return if start.is_finite() { start } else { 0.0 };
    }
    let p = if pos < start || pos >= end { start } else { pos };
    start + (p - start + dt.max(0.0)) % len
}

/// An edit ready to put into a clip: the replacement for `range`, and what it removed.
#[derive(Clone, Debug, PartialEq)]
pub struct Edit {
    pub range: Range<usize>,
    pub replacement: Vec<f32>,
    pub removed: Vec<f32>,
    pub regions: usize,
    pub gain_db: f64,
}

/// Runs `id` on the selection's part of `clip`. The selection's fades blend the result into the
/// audio around it when the length is kept; a module that shortens cuts at the selection's
/// edges instead.
pub fn edit(id: &str, values: &Values, clip: &[f32], sample_rate: f64, sel: &Selection) -> Result<Edit, String> {
    edit_with(id, values, clip, sample_rate, sel, None, false)
}

/// [`edit`] with a reference for the matching modules, and limited to the selection's band when
/// `band` is set (always for a module that works on the band).
pub fn edit_with(id: &str, values: &Values, clip: &[f32], sample_rate: f64, sel: &Selection, reference: Option<&[f32]>, band: bool) -> Result<Edit, String> {
    let range = sel.samples(sample_rate, clip.len());
    if range.is_empty() {
        return Err("Select some audio first".into());
    }
    let m = module(id).ok_or_else(|| format!("No module {id}"))?;
    let nyquist = sample_rate / 2.0;
    let limited = (band || m.band) && (sel.low > 1.0 || sel.high < nyquist * 0.999) && sel.high > sel.low;
    let cx = Context { reference, band: limited.then_some((sel.low, sel.high)) };
    let dry = clip.get(range.clone()).unwrap_or(&[]);
    let mut p = process_in(id, values, clip, range.clone(), sample_rate, &cx)?;
    if p.samples.len() == dry.len() {
        if limited && !m.band {
            p.samples = in_band(dry, &p.samples, sample_rate.round() as u32, sel.low, sel.high);
        }
        let env = sel.envelope(dry.len(), sample_rate);
        let replacement = blend(dry, &p.samples, &env);
        let removed = dry.iter().zip(&replacement).map(|(a, b)| a - b).collect();
        Ok(Edit { range, replacement, removed, regions: p.regions, gain_db: p.gain_db })
    } else {
        Ok(Edit { range, replacement: p.samples, removed: p.removed, regions: p.regions, gain_db: p.gain_db })
    }
}

/// Puts an edit into `clip`; the range it now covers.
pub fn splice(clip: &mut Vec<f32>, e: &Edit) -> Range<usize> {
    let end = e.range.end.min(clip.len());
    let start = e.range.start.min(end);
    let _replaced: Vec<f32> = clip.splice(start..end, e.replacement.iter().copied()).collect();
    start..start + e.replacement.len()
}

/// A named set of values for a module.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Preset {
    pub name: String,
    pub module: String,
    pub values: Values,
}

/// The most presets a book keeps.
pub const MAX_PRESETS: usize = 500;

/// A book of presets: the factory ones, then the user's.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Presets {
    pub items: Vec<Preset>,
}

fn preset(name: &str, module: &str, values: &[(&str, f64)]) -> Preset {
    Preset { name: name.into(), module: module.into(), values: values.iter().map(|(k, v)| ((*k).to_string(), *v)).collect() }
}

/// The presets that ship with the modules.
pub fn factory() -> Vec<Preset> {
    vec![
        preset("Quieter by 6 dB", "gain", &[("gain", -6.0)]),
        preset("Louder by 3 dB", "gain", &[("gain", 3.0)]),
        preset("EBU R128 (-23 LUFS)", "normalise", &[("target", -23.0), ("ceiling", -1.0)]),
        preset("Streaming (-14 LUFS)", "normalise", &[("target", -14.0), ("ceiling", -1.0)]),
        preset("Podcast (-16 LUFS)", "normalise", &[("target", -16.0), ("ceiling", -1.0)]),
        preset("Tighten pauses", "shorten", &[("threshold", -50.0), ("min", 400.0), ("keep", 150.0), ("crossfade", 15.0), ("breaths", 0.0)]),
        preset("Mains hum, 50 Hz", "fx.dehum", &[("frequency", 0.0), ("harmonics", 6.0)]),
        preset("Mains hum, 60 Hz", "fx.dehum", &[("frequency", 1.0), ("harmonics", 6.0)]),
        preset("Podcast (-16 LUFS, limited)", "optimise", &[("target", -16.0), ("ceiling", -1.0)]),
        preset(
            "Tighten pauses and breaths",
            "shorten",
            &[("threshold", -50.0), ("min", 250.0), ("keep", 100.0), ("crossfade", 12.0), ("breaths", 1.0), ("breath", -35.0)],
        ),
    ]
}

impl Presets {
    /// A book holding the factory presets.
    pub fn with_factory() -> Presets {
        Presets { items: factory() }
    }

    /// Saves `values` as `name` for `module` (clamped); a preset of that name and module is
    /// replaced. A full book refuses.
    pub fn save(&mut self, name: &str, module_id: &str, values: &Values) -> Result<(), String> {
        let m = module(module_id).ok_or_else(|| format!("No module {module_id}"))?;
        let name: String = name.trim().chars().take(64).collect();
        if name.is_empty() {
            return Err("A preset needs a name".into());
        }
        let p = Preset { name: name.clone(), module: module_id.into(), values: clamped(m, values) };
        match self.items.iter().position(|i| i.name == name && i.module == module_id) {
            Some(at) => self.items[at] = p,
            None if self.items.len() >= MAX_PRESETS => return Err("Too many presets".into()),
            None => self.items.push(p),
        }
        Ok(())
    }

    /// The presets of one module, by name.
    pub fn of(&self, module_id: &str) -> Vec<&Preset> {
        let mut v: Vec<&Preset> = self.items.iter().filter(|p| p.module == module_id).collect();
        v.sort_by_key(|a| a.name.to_lowercase());
        v
    }

    pub fn find(&self, module_id: &str, name: &str) -> Option<&Preset> {
        self.items.iter().find(|p| p.module == module_id && p.name == name)
    }

    pub fn remove(&mut self, module_id: &str, name: &str) -> bool {
        let before = self.items.len();
        self.items.retain(|p| !(p.module == module_id && p.name == name));
        self.items.len() != before
    }

    /// The book as a loaded file may have left it: only known modules, values in range, names of
    /// sane length, at most [`MAX_PRESETS`]; the factory presets are added back when missing.
    pub fn sanitised(self) -> Presets {
        let mut items: Vec<Preset> = Vec::new();
        for p in factory().into_iter().chain(self.items) {
            let Some(m) = module(&p.module) else { continue };
            let name: String = p.name.chars().take(64).collect();
            if name.trim().is_empty() || items.len() >= MAX_PRESETS {
                continue;
            }
            let np = Preset { name: name.clone(), module: p.module, values: clamped(m, &p.values) };
            match items.iter_mut().find(|i| i.name == name && i.module == np.module) {
                Some(slot) => *slot = np,
                None => items.push(np),
            }
        }
        Presets { items }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f64 = 48_000.0;

    fn tone(secs: f64, amp: f32) -> Vec<f32> {
        (0..(secs * SR) as usize).map(|k| amp * (std::f32::consts::TAU * 440.0 * k as f32 / SR as f32).sin()).collect()
    }

    fn noise(secs: f64, amp: f32, seed: u32) -> Vec<f32> {
        let mut s = seed;
        (0..(secs * SR) as usize)
            .map(|_| {
                s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((s >> 8) as f32 / 8_388_608.0 - 1.0) * amp
            })
            .collect()
    }

    fn values(id: &str, kv: &[(&str, f64)]) -> Values {
        let mut v = defaults(module(id).unwrap());
        for (k, x) in kv {
            v.insert((*k).to_string(), *x);
        }
        v
    }

    fn rms(x: &[f32]) -> f64 {
        (x.iter().map(|v| f64::from(v * v)).sum::<f64>() / x.len().max(1) as f64).sqrt()
    }

    #[test]
    fn search_finds_modules_by_any_words() {
        assert_eq!(search("").len(), all().len());
        assert_eq!(search("loud")[0].id, "normalise");
        assert_eq!(search("BREATH short")[0].id, "shorten");
        assert!(search("nothing like this").is_empty());
    }

    #[test]
    fn values_are_held_to_their_ranges() {
        let m = module("gain").unwrap();
        let mut v = Values::new();
        v.insert("gain".into(), 1e9);
        v.insert("stray".into(), 1.0);
        let c = clamped(m, &v);
        assert_eq!(c.len(), 1);
        assert_eq!(c["gain"], 48.0);
        v.insert("gain".into(), f64::NAN);
        assert_eq!(clamped(m, &v)["gain"], 0.0);
        assert!(process("nope", &v, &[0.0], SR).is_err());
        assert!(process("gain", &v, &[0.0], 0.0).is_err());
    }

    #[test]
    fn gain_scales_and_its_delta_is_exactly_the_difference() {
        let x = tone(0.2, 0.5);
        let p = process("gain", &values("gain", &[("gain", -6.0)]), &x, SR).unwrap();
        assert!((rms(&p.samples) / rms(&x) - 0.501).abs() < 0.01);
        for ((a, b), d) in x.iter().zip(&p.samples).zip(&p.removed) {
            assert!((a - b - d).abs() < 1e-6);
        }
    }

    #[test]
    fn normalise_reaches_the_target_loudness_unless_the_peak_stops_it() {
        let x = tone(6.0, 0.05);
        let p = process("normalise", &values("normalise", &[("target", -23.0), ("ceiling", -1.0)]), &x, SR).unwrap();
        let after = measure(&p.samples, SR);
        assert!((after.integrated + 23.0).abs() < 0.3, "{}", after.integrated);
        let hot = process("normalise", &values("normalise", &[("target", -10.0), ("ceiling", -9.0)]), &x, SR).unwrap();
        assert!(measure(&hot.samples, SR).true_peak <= -8.8, "{}", measure(&hot.samples, SR).true_peak);
        assert!(measure(&hot.samples, SR).integrated < -12.0, "the peak held the loudness back");
    }

    #[test]
    fn shortening_cuts_a_long_silence_to_what_is_kept_and_leaves_the_sound_alone() {
        let mut x = tone(0.5, 0.5);
        x.extend(std::iter::repeat_n(0.0, 96_000)); // 2 s of silence
        x.extend(tone(0.5, 0.5));
        let v = values("shorten", &[("min", 400.0), ("keep", 100.0), ("crossfade", 10.0)]);
        let p = process("shorten", &v, &x, SR).unwrap();
        assert_eq!(p.regions, 1);
        let kept = p.samples.len() as f64 / SR;
        assert!((kept - 1.1).abs() < 0.03, "{kept}");
        assert_eq!(p.samples.len() + p.removed.len(), x.len() - 480, "what is left plus what was cut is the input less the crossfade overlap");
        assert!(rms(&p.removed) < 1e-6, "only silence was cut");
        assert_eq!(&p.samples[..24_000 - 100], &x[..24_000 - 100], "the sound before is untouched");
        assert!(p.samples.iter().all(|s| s.is_finite() && s.abs() <= 0.5 + 1e-4));
    }

    #[test]
    fn short_pauses_and_sound_are_left_alone() {
        let mut x = tone(0.5, 0.5);
        x.extend(std::iter::repeat_n(0.0, 4_800)); // 100 ms: under the minimum
        x.extend(tone(0.5, 0.5));
        let p = process("shorten", &values("shorten", &[("min", 400.0)]), &x, SR).unwrap();
        assert_eq!((p.regions, p.samples.len(), p.removed.len()), (0, x.len(), 0));
        assert_eq!(p.samples, x);
        let q = process("shorten", &defaults(module("shorten").unwrap()), &[], SR).unwrap();
        assert!(q.samples.is_empty());
    }

    #[test]
    fn breaths_go_only_when_asked_and_a_quiet_tone_is_not_a_breath() {
        let mut x = tone(0.4, 0.5);
        x.extend(noise(0.8, 0.017, 3)); // about -40 dB, noisy: a breath
        x.extend(tone(0.4, 0.5));
        let off = process("shorten", &values("shorten", &[("breaths", 0.0)]), &x, SR).unwrap();
        assert_eq!(off.regions, 0, "above the silence threshold, so kept");
        let on = process("shorten", &values("shorten", &[("breaths", 1.0), ("keep", 100.0)]), &x, SR).unwrap();
        assert_eq!(on.regions, 1);
        assert!(on.samples.len() < x.len() - 30_000);
        let mut y = tone(0.4, 0.5);
        y.extend(tone(0.8, 0.012)); // equally quiet but a low pure tone
        y.extend(tone(0.4, 0.5));
        let kept = process("shorten", &values("shorten", &[("breaths", 1.0)]), &y, SR).unwrap();
        assert_eq!(kept.regions, 0);
    }

    #[test]
    fn hostile_input_and_settings_never_panic() {
        let x = vec![f32::NAN, f32::INFINITY, 0.0, -1e30, 0.5];
        for m in all() {
            // every module either works or says why (a matching module without a reference)
            if let Ok(p) = process(&m.id, &Values::new(), &x, SR) {
                assert!(p.samples.iter().all(|s| s.is_finite()), "{}", m.id);
            }
        }
        assert!(process("eq_match", &Values::new(), &x, SR).is_err(), "no reference");
        let silence = vec![0.0f32; 7];
        for keep in [0.0, 1.0, 2.0] {
            let _ = process("shorten", &values("shorten", &[("keep", keep), ("min", 50.0), ("crossfade", 100.0)]), &silence, 8_000.0).unwrap();
        }
        let long_silence = vec![0.0f32; 48_000];
        for keep in [0.0, 1.0, 2.0, 7.0] {
            let p = process("shorten", &values("shorten", &[("keep", keep), ("min", 50.0)]), &long_silence, SR).unwrap();
            assert!(p.samples.len() <= long_silence.len(), "keep {keep}");
        }
    }

    fn sine(secs: f64, hz: f32, amp: f32) -> Vec<f32> {
        (0..(secs * SR) as usize).map(|k| amp * (std::f32::consts::TAU * hz * k as f32 / SR as f32).sin()).collect()
    }

    /// The level of `hz` in `x`, by correlation with a sine and a cosine.
    fn level_at(x: &[f32], hz: f32) -> f64 {
        let (mut c, mut s) = (0.0f64, 0.0f64);
        for (k, v) in x.iter().enumerate() {
            let ph = f64::from(std::f32::consts::TAU * hz) * k as f64 / SR;
            c += f64::from(*v) * ph.cos();
            s += f64::from(*v) * ph.sin();
        }
        2.0 * (c * c + s * s).sqrt() / x.len().max(1) as f64
    }

    #[test]
    fn the_six_repair_tools_are_modules() {
        for id in ["fx.click_remover", "fx.dehum", "declip", "fx.denoise", "fx.dereverb", "spectral_repair"] {
            assert_eq!(module(id).map(|m| m.group), Some(Group::Repair), "{id}");
        }
        assert!(all().iter().all(|m| !m.id.starts_with("spectral.live_")), "live versions stay nodes");
        assert!(search("hum").iter().any(|m| m.id == "fx.dehum"));
        assert!(module("fx.dehum").is_some_and(|m| m.params.iter().any(|p| p.choices.len() == 2)), "50 or 60 Hz is a choice");
    }

    #[test]
    fn de_hum_on_a_selection_takes_the_hum_out_and_the_delta_is_the_hum() {
        let voice = sine(2.0, 700.0, 0.3);
        let hum = sine(2.0, 50.0, 0.2);
        let x: Vec<f32> = voice.iter().zip(&hum).map(|(a, b)| a + b).collect();
        let sel = Selection::new(0.5, 1.5, 0.0, 24_000.0);
        let e = edit("fx.dehum", &values("fx.dehum", &[("frequency", 0.0)]), &x, SR, &sel).unwrap();
        assert_eq!(e.replacement.len(), 48_000);
        let r = &e.replacement[2_400..45_600];
        assert!(level_at(r, 50.0) < 0.2 * 0.2, "hum turned down: {}", level_at(r, 50.0));
        assert!((level_at(r, 700.0) - 0.3).abs() < 0.06, "the voice stays where it was: {}", level_at(r, 700.0));
        assert!(level_at(&e.removed[2_400..45_600], 50.0) > 0.12, "the delta is the hum");
    }

    #[test]
    fn spectral_repair_turns_down_only_the_selected_box() {
        let x: Vec<f32> = sine(1.0, 440.0, 0.3).iter().zip(sine(1.0, 3_000.0, 0.3)).map(|(a, b)| a + b).collect();
        let sel = Selection::new(0.2, 0.8, 2_000.0, 4_000.0);
        let e = edit("spectral_repair", &values("spectral_repair", &[("mode", 1.0), ("reduction", 40.0)]), &x, SR, &sel).unwrap();
        let r = &e.replacement[4_800..24_000];
        assert!(level_at(r, 3_000.0) < 0.03, "the box is turned down: {}", level_at(r, 3_000.0));
        assert!((level_at(r, 440.0) - 0.3).abs() < 0.03, "below the box nothing changed: {}", level_at(r, 440.0));
    }

    #[test]
    fn spectral_repair_fills_a_dropout_from_the_sound_around_it() {
        let mut x = sine(3.0, 330.0, 0.4);
        x[72_000..76_800].fill(0.0); // a 100 ms dropout in the middle
        let sel = Selection::new(1.5, 1.6, 0.0, 24_000.0);
        let e = edit("spectral_repair", &values("spectral_repair", &[("mode", 0.0)]), &x, SR, &sel).unwrap();
        assert!(rms(&e.replacement) > 0.2, "the hole is filled: {}", rms(&e.replacement));
    }

    #[test]
    fn only_the_band_changes_when_asked() {
        let x: Vec<f32> = sine(1.0, 440.0, 0.3).iter().zip(sine(1.0, 3_000.0, 0.3)).map(|(a, b)| a + b).collect();
        let sel = Selection::new(0.2, 0.8, 2_000.0, 4_000.0);
        let v = values("gain", &[("gain", -40.0)]);
        let whole = edit("gain", &v, &x, SR, &sel).unwrap();
        assert!(level_at(&whole.replacement[4_800..24_000], 440.0) < 0.01, "without the band the whole selection is quieter");
        let banded = edit_with("gain", &v, &x, SR, &sel, None, true).unwrap();
        let r = &banded.replacement[4_800..24_000];
        assert!((level_at(r, 440.0) - 0.3).abs() < 0.03 && level_at(r, 3_000.0) < 0.03);
    }

    #[test]
    fn eq_match_moves_the_selection_toward_the_reference() {
        let bright: Vec<f32> = sine(1.0, 200.0, 0.1).iter().zip(sine(1.0, 5_000.0, 0.3)).map(|(a, b)| a + b).collect();
        let dull: Vec<f32> = sine(1.0, 200.0, 0.3).iter().zip(sine(1.0, 5_000.0, 0.1)).map(|(a, b)| a + b).collect();
        let sel = Selection::new(0.0, 1.0, 0.0, 24_000.0);
        assert!(edit("eq_match", &Values::new(), &dull, SR, &sel).is_err(), "a reference is needed");
        let e = edit_with("eq_match", &values("eq_match", &[]), &dull, SR, &sel, Some(&bright), false).unwrap();
        let r = &e.replacement[4_800..43_200];
        assert!(level_at(r, 5_000.0) / level_at(r, 200.0) > level_at(&dull, 5_000.0) / level_at(&dull, 200.0) * 2.0, "brighter");
    }

    #[test]
    fn preview_picks_the_bypass_the_delta_or_the_result() {
        let x = tone(0.1, 0.5);
        let p = process("gain", &values("gain", &[("gain", -6.0)]), &x, SR).unwrap();
        assert_eq!(preview(&p, &x, true, true), &x[..]);
        assert_eq!(preview(&p, &x, false, true), &p.removed[..]);
        assert_eq!(preview(&p, &x, false, false), &p.samples[..]);
    }

    #[test]
    fn a_looped_preview_wraps_inside_the_selection() {
        assert!((loop_advance(1.0, 0.25, 1.0, 2.0) - 1.25).abs() < 1e-12);
        assert!((loop_advance(1.9, 0.25, 1.0, 2.0) - 1.15).abs() < 1e-9);
        assert!((loop_advance(5.0, 0.1, 1.0, 2.0) - 1.1).abs() < 1e-9, "a position outside jumps in");
        assert_eq!(loop_advance(0.5, 0.1, 2.0, 2.0), 2.0, "no length: stays at the start");
        assert_eq!(loop_advance(f64::NAN, 0.1, 1.0, 2.0), 1.0);
        assert!(loop_advance(1.0, 1e12, 1.0, 2.0) < 2.0);
    }

    #[test]
    fn an_edit_replaces_the_selection_and_its_fades_blend_the_edges() {
        let clip = vec![0.5f32; 48_000];
        let mut sel = Selection::new(0.25, 0.75, 0.0, 24_000.0);
        sel.fade_in = 0.05;
        sel.fade_out = 0.05;
        let e = edit("gain", &values("gain", &[("gain", -48.0)]), &clip, SR, &sel).unwrap();
        assert_eq!(e.range, 12_000..36_000);
        assert!((e.replacement[0] - 0.5).abs() < 0.01, "starts at the original level");
        assert!(e.replacement[12_000] < 0.01, "full effect in the middle");
        assert!((e.replacement[23_999] - 0.5).abs() < 0.01);
        let mut c = clip.clone();
        let r = splice(&mut c, &e);
        assert_eq!((r, c.len()), (12_000..36_000, 48_000));
        assert_eq!(c[0], 0.5);
        assert!(c[24_000] < 0.01);
        assert!(edit("gain", &Values::new(), &clip, SR, &Selection::new(1.0, 1.0, 0.0, 1.0)).is_err());
    }

    #[test]
    fn a_shortening_edit_changes_the_clip_length_and_splices() {
        let mut clip = tone(0.5, 0.5);
        clip.extend(std::iter::repeat_n(0.0, 96_000));
        clip.extend(tone(0.5, 0.5));
        let before = clip.len();
        let sel = Selection::new(0.0, before as f64 / SR, 0.0, 24_000.0);
        let e = edit("shorten", &values("shorten", &[("keep", 100.0)]), &clip, SR, &sel).unwrap();
        let r = splice(&mut clip, &e);
        assert!(clip.len() < before - 90_000);
        assert_eq!(r.end, clip.len());
    }

    #[test]
    fn presets_save_load_replace_and_survive_a_hostile_file() {
        let mut book = Presets::with_factory();
        let n = book.items.len();
        let v = values("shorten", &[("keep", 77.0)]);
        book.save("  mine ", "shorten", &v).unwrap();
        book.save("mine", "shorten", &values("shorten", &[("keep", 88.0)])).unwrap();
        assert_eq!(book.items.len(), n + 1);
        assert_eq!(book.find("shorten", "mine").unwrap().values["keep"], 88.0);
        assert!(book.save("", "shorten", &v).is_err() && book.save("x", "nope", &v).is_err());
        assert!(book.of("shorten").iter().any(|p| p.name == "mine"));
        assert!(book.of("gain").iter().all(|p| p.module == "gain"));
        assert!(book.remove("shorten", "mine") && !book.remove("shorten", "mine"));
        let hostile = Presets {
            items: vec![
                Preset { name: "x".repeat(500), module: "gain".into(), values: Values::from([("gain".to_string(), 1e99)]) },
                Preset { name: "ghost".into(), module: "no-such".into(), values: Values::new() },
                Preset { name: "  ".into(), module: "gain".into(), values: Values::new() },
            ],
        };
        let s = hostile.sanitised();
        assert!(s.items.iter().all(|p| module(&p.module).is_some() && p.name.chars().count() <= 64));
        assert!(s.items.iter().any(|p| p.values.get("gain") == Some(&48.0)));
        assert!(s.find("normalise", "EBU R128 (-23 LUFS)").is_some(), "factory presets come back");
        for p in factory() {
            let m = module(&p.module).unwrap();
            let c = clamped(m, &p.values);
            assert!(p.values.iter().all(|(k, v)| c.get(k) == Some(v)), "{} is inside its ranges", p.name);
        }
    }
}
