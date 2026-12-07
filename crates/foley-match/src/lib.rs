//! Foley by example (layer after the scheduler): search the patch library with a recording, and
//! find a Foley model's parameters from one.
//!
//! - [`describe`] turns a sound into a [`Descriptor`]: the shape of its spectrum on a mel scale
//!   (mean and spread over its active frames), its brightness, noisiness and spectral change, and
//!   its envelope (attack, decay, how much of it sounds, how often it starts again). The level is
//!   measured apart, so a quiet recording matches a loud patch of the same sound.
//! - [`library`] is every Foley node type with each of its named choices (materials, surfaces),
//!   at default settings; [`rank`] renders each one the way the recording plays (one trigger per
//!   onset found in it) and sorts them by distance to the recording.
//! - [`fit`] starts from the best match and adjusts the patch's numeric parameters by coordinate
//!   search, rendering and comparing each candidate (analysis by synthesis), then sets its gain to
//!   the recording's level.
//!
//! Everything is signal processing on the processor: no model weights, no download, repeatable.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

pub mod catalog;
pub mod describe;
mod drive;

use std::collections::BTreeMap;

use weavecraft_core::DataKind;
use weavecraft_nodes::{Family, NodeDef, registry};

pub use describe::{Descriptor, describe, distance};
pub use drive::{onsets, render, render_through};

/// The longest recording analysed, in seconds; longer ones are cut.
pub const MAX_SECONDS: f64 = 30.0;

/// The largest recording file read.
pub const MAX_RECORDING_BYTES: u64 = 512 << 20;

/// A recording file (WAV, AIFF, MP3, AAC, …) as mono samples, channels averaged.
pub fn read_recording(path: &std::path::Path) -> Result<Recording, String> {
    let len = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?.len();
    if len > MAX_RECORDING_BYTES {
        return Err(format!("{} is larger than {} MB", path.display(), MAX_RECORDING_BYTES >> 20));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let ext = path.extension().and_then(|e| e.to_str());
    let (_, buffer) = craft_audio::decode(&bytes, ext).map_err(|e| format!("{}: {e}", path.display()))?;
    let channels = buffer.channels.len().max(1) as f32;
    let frames = buffer.frames();
    let mono: Vec<f32> = (0..frames).map(|i| buffer.channels.iter().map(|c| c.get(i).copied().unwrap_or(0.0)).sum::<f32>() / channels).collect();
    Recording::new(f64::from(buffer.sample_rate), mono)
}

/// One patch: a node type and its parameters.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Patch {
    pub kind: String,
    /// "Impact · Metal".
    pub name: String,
    pub params: BTreeMap<String, f64>,
}

/// One search result.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Match {
    pub patch: Patch,
    /// Lower is closer; 0 is identical.
    pub distance: f64,
}

/// A recording to match: mono samples and their rate.
#[derive(Clone, Debug, PartialEq)]
pub struct Recording {
    pub rate: f64,
    pub samples: Vec<f32>,
}

impl Recording {
    /// Checks the rate, cuts to [`MAX_SECONDS`] and silences non-finite samples.
    pub fn new(rate: f64, mut samples: Vec<f32>) -> Result<Recording, String> {
        if !rate.is_finite() || !(8000.0..=384_000.0).contains(&rate) {
            return Err(format!("a sample rate of {rate} Hz is outside 8–384 kHz"));
        }
        samples.truncate((MAX_SECONDS * rate) as usize);
        for s in &mut samples {
            if !s.is_finite() {
                *s = 0.0;
            }
        }
        if samples.iter().all(|s| s.abs() < 1e-6) {
            return Err("the recording is silent".into());
        }
        Ok(Recording { rate, samples })
    }

    pub fn seconds(&self) -> f64 {
        self.samples.len() as f64 / self.rate
    }
}

fn foley_defs() -> impl Iterator<Item = &'static NodeDef> {
    registry().iter().filter(|d| d.family == Family::Foley && d.outputs.iter().any(|(_, k)| *k == DataKind::Audio))
}

/// The library: every Foley node type with each combination of its named choices, other
/// parameters at their defaults.
pub fn library() -> Vec<Patch> {
    let mut out = Vec::new();
    for d in foley_defs() {
        let base: BTreeMap<String, f64> = d.params.iter().map(|p| (p.key.clone(), p.default)).collect();
        let choices: Vec<_> = d.params.iter().filter(|p| !p.choices.is_empty()).collect();
        let mut combos: Vec<(BTreeMap<String, f64>, Vec<&'static str>)> = vec![(base, Vec::new())];
        for c in &choices {
            let mut next = Vec::with_capacity(combos.len() * c.choices.len());
            for (params, names) in &combos {
                for (i, label) in c.choices.iter().enumerate() {
                    let mut p = params.clone();
                    p.insert(c.key.clone(), i as f64);
                    let mut n = names.clone();
                    n.push(label);
                    next.push((p, n));
                }
            }
            combos = next;
            if combos.len() > 256 {
                break;
            }
        }
        for (params, names) in combos {
            let name = if names.is_empty() { d.label.clone() } else { format!("{} · {}", d.label, names.join(" · ")) };
            out.push(Patch { kind: d.kind.clone(), name, params });
        }
    }
    out
}

/// The library sorted by distance to `rec`, closest first.
pub fn rank(rec: &Recording, patches: &[Patch]) -> Vec<Match> {
    let target = describe(&rec.samples, rec.rate);
    let times = onsets(&rec.samples, rec.rate);
    let mut out: Vec<Match> = patches
        .iter()
        .filter_map(|p| {
            let audio = render(p, rec.rate, rec.seconds(), &times)?;
            Some(Match { patch: p.clone(), distance: distance(&target, &describe(&audio, rec.rate)) })
        })
        .collect();
    out.sort_by(|a, b| a.distance.total_cmp(&b.distance));
    out
}

/// Adjusts `start`'s numeric parameters (not its choices) to sound like `rec`: a coordinate
/// search over each parameter's range, halving the step when no move helps, for at most
/// `rounds` rounds. The gain is then set to match the recording's level.
pub fn fit(rec: &Recording, start: &Patch, rounds: usize) -> Match {
    let target = describe(&rec.samples, rec.rate);
    let times = onsets(&rec.samples, rec.rate);
    let Some(def) = weavecraft_nodes::def(&start.kind) else { return Match { patch: start.clone(), distance: f64::INFINITY } };
    let score = |p: &Patch| render(p, rec.rate, rec.seconds(), &times).map_or(f64::INFINITY, |a| distance(&target, &describe(&a, rec.rate)));
    let mut best = start.clone();
    let mut best_d = score(&best);
    let tunable: Vec<_> = def.params.iter().filter(|p| p.choices.is_empty() && p.key != "gain" && p.max > p.min).collect();
    let mut step = 0.25;
    for _ in 0..rounds.min(64) {
        let mut moved = false;
        for p in &tunable {
            let now = best.params.get(&p.key).copied().unwrap_or(p.default);
            // Steps are a share of the range, on a log scale for logarithmic parameters.
            for dir in [-1.0, 1.0] {
                let cand_v =
                    if p.log && p.min > 0.0 { (now.max(p.min).ln() + dir * step * (p.max / p.min).ln()).exp() } else { now + dir * step * (p.max - p.min) };
                let cand_v = cand_v.clamp(p.min, p.max);
                if (cand_v - now).abs() < 1e-12 {
                    continue;
                }
                let mut cand = best.clone();
                cand.params.insert(p.key.clone(), cand_v);
                let d = score(&cand);
                if d < best_d {
                    best = cand;
                    best_d = d;
                    moved = true;
                    break;
                }
            }
        }
        if !moved {
            step *= 0.5;
            if step < 0.01 {
                break;
            }
        }
    }
    // Level: scale the gain by the ratio of RMS levels.
    if let Some(g) = def.params.iter().find(|p| p.key == "gain")
        && let Some(audio) = render(&best, rec.rate, rec.seconds(), &times)
    {
        let rms = |x: &[f32]| (x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / x.len().max(1) as f64).sqrt();
        let (want, got) = (rms(&rec.samples), rms(&audio));
        if got > 1e-9 {
            let now = best.params.get("gain").copied().unwrap_or(g.default);
            best.params.insert("gain".into(), (now * want / got).clamp(g.min, g.max));
        }
    }
    Match { patch: best, distance: best_d }
}

/// A document that plays `patch`: the patch's node into an audio output, driven by a metronome
/// when it takes triggers. `None` for an unknown node type.
pub fn document(patch: &Patch, title: &str) -> Option<weavecraft_graph::Document> {
    use weavecraft_graph::{Edge, Socket};
    let def = weavecraft_nodes::def(&patch.kind)?;
    let mut doc = weavecraft_graph::Document::new(title);
    let mut spec = def.spec([260.0, 80.0]);
    spec.name = patch.name.clone();
    for (k, v) in &patch.params {
        spec.params.insert(k.clone(), *v);
    }
    let node = doc.graph.add_node(spec).ok()?;
    let out = doc.graph.add_node(weavecraft_nodes::spec("audio.out", [520.0, 80.0])?).ok()?;
    let audio = def.outputs.iter().position(|(_, k)| *k == DataKind::Audio)?;
    doc.graph.connect(Edge { from: Socket { node, port: u16::try_from(audio).ok()? }, to: Socket { node: out, port: 0 } }).ok()?;
    if let Some(trigger) = def.inputs.iter().position(|(_, k)| *k == DataKind::Events) {
        let metro = doc.graph.add_node(weavecraft_nodes::spec("events.metro", [0.0, 80.0])?).ok()?;
        doc.graph.connect(Edge { from: Socket { node: metro, port: 0 }, to: Socket { node, port: u16::try_from(trigger).ok()? } }).ok()?;
    }
    Some(doc)
}

#[cfg(test)]
mod tests;
