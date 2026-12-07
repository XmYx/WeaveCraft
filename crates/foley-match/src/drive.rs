//! Playing a patch the way a recording plays: one trigger per onset found in the recording.

use weavecraft_core::DataKind;
use weavecraft_nodes::{Cx, Event, NONE, Setup, Value};

use crate::Patch;

const HOP: usize = 256;
const BLOCK: usize = 128;

/// Onsets in `samples`: `(seconds, strength 0..1)`. A rise of 9 dB or more over the recent
/// minimum, within 45 dB of the loudest moment, at least 60 ms after the previous one. A sound
/// with none still has one, at its start.
pub fn onsets(samples: &[f32], rate: f64) -> Vec<(f64, f64)> {
    let hops = samples.len() / HOP;
    let env: Vec<f32> = (0..hops)
        .map(|h| {
            let s = samples.get(h * HOP..(h + 1) * HOP).unwrap_or(&[]);
            10.0 * (s.iter().map(|v| v * v).sum::<f32>() / HOP as f32).max(1e-12).log10()
        })
        .collect();
    let peak = env.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let gap = ((0.06 * rate) as usize / HOP).max(1);
    let mut out: Vec<(f64, f64)> = Vec::new();
    let mut last: Option<usize> = None;
    for h in 1..hops {
        let floor = env[h.saturating_sub(3)..h].iter().copied().fold(f32::INFINITY, f32::min);
        if env[h] > peak - 45.0 && env[h] - floor >= 9.0 && last.is_none_or(|l| h - l >= gap) {
            let strength = 10f32.powf((env[h..(h + 3).min(hops)].iter().copied().fold(f32::NEG_INFINITY, f32::max) - peak) / 20.0);
            out.push(((h * HOP) as f64 / rate, f64::from(strength.clamp(0.05, 1.0))));
            last = Some(h);
        }
        if out.len() >= 256 {
            break;
        }
    }
    if out.is_empty() && peak.is_finite() {
        out.push((0.0, 1.0));
    }
    out
}

/// Renders `patch` for `seconds` at `rate`, with a trigger at each onset on every events input.
/// `None` for an unknown node type or one with no audio output.
pub fn render(patch: &Patch, rate: f64, seconds: f64, onsets: &[(f64, f64)]) -> Option<Vec<f32>> {
    let def = weavecraft_nodes::def(&patch.kind)?;
    let audio_out = def.outputs.iter().position(|(_, k)| *k == DataKind::Audio)?;
    let events_in: Vec<usize> = def.inputs.iter().enumerate().filter(|(_, (_, k))| *k == DataKind::Events).map(|(i, _)| i).collect();
    let mut proc = def.make(&Setup { sample_rate: rate, frame_rate: 60.0, seed: 7 });
    let params = def.resolve(&patch.params);
    let total = (seconds.clamp(0.0, crate::MAX_SECONDS) * rate) as usize;
    let mut out = Vec::with_capacity(total);
    let mut outputs = vec![Value::None; def.outputs.len()];
    let dt = BLOCK as f64 / rate;
    let mut pos = 0usize;
    while pos < total {
        let t0 = pos as f64 / rate;
        let hits: Vec<Event> = onsets.iter().filter(|(t, _)| *t >= t0 && *t < t0 + dt).map(|&(at, value)| Event { at, value }).collect();
        let ev = Value::Events(hits);
        let inputs: Vec<&Value> = (0..def.inputs.len()).map(|i| if events_in.contains(&i) { &ev } else { &NONE }).collect();
        let cx = Cx { sample_rate: rate, frame_rate: 60.0, bpm: 120.0, time: t0, dt, frames: BLOCK };
        proc.process(&cx, &params, &inputs, &mut outputs);
        let block = outputs.get(audio_out).and_then(Value::audio).unwrap_or(&[]);
        let n = BLOCK.min(total - pos);
        out.extend((0..n).map(|k| block.get(k).copied().filter(|v| v.is_finite()).unwrap_or(0.0)));
        pos += BLOCK;
    }
    Some(out)
}

/// Renders `patch`, an effect, with `source` on every audio input. `None` for an unknown node type
/// or one with no audio output.
pub fn render_through(patch: &Patch, rate: f64, source: &[f32]) -> Option<Vec<f32>> {
    let def = weavecraft_nodes::def(&patch.kind)?;
    let audio_out = def.outputs.iter().position(|(_, k)| *k == DataKind::Audio)?;
    let audio_in: Vec<usize> = def.inputs.iter().enumerate().filter(|(_, (_, k))| *k == DataKind::Audio).map(|(i, _)| i).collect();
    let mut proc = def.make(&Setup { sample_rate: rate, frame_rate: 60.0, seed: 7 });
    let params = def.resolve(&patch.params);
    let total = source.len().min((crate::MAX_SECONDS * rate) as usize);
    let mut out = Vec::with_capacity(total);
    let mut outputs = vec![Value::None; def.outputs.len()];
    let dt = BLOCK as f64 / rate;
    let mut pos = 0usize;
    while pos < total {
        let end = (pos + BLOCK).min(total);
        let mut block = source.get(pos..end).unwrap_or(&[]).to_vec();
        block.resize(BLOCK, 0.0);
        let src = Value::Audio(block);
        let inputs: Vec<&Value> = (0..def.inputs.len()).map(|i| if audio_in.contains(&i) { &src } else { &NONE }).collect();
        let cx = Cx { sample_rate: rate, frame_rate: 60.0, bpm: 120.0, time: pos as f64 / rate, dt, frames: BLOCK };
        proc.process(&cx, &params, &inputs, &mut outputs);
        let got = outputs.get(audio_out).and_then(Value::audio).unwrap_or(&[]);
        out.extend((0..end - pos).map(|k| got.get(k).copied().filter(|v| v.is_finite()).unwrap_or(0.0)));
        pos += BLOCK;
    }
    Some(out)
}
