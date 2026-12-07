//! Runs a chain of audio nodes over a whole clip offline: the repair assistant's proposed chain,
//! or one saved as JSON, applied to many files by `weavecraft-cli spectral batch`.

use weavecraft_core::DataKind;
use weavecraft_spectral::assist::{self, Step};

use crate::{Cx, NONE, Setup, Value};

/// The most steps one chain runs.
pub const MAX_STEPS: usize = 64;
/// Samples per processing block.
const BLOCK: usize = 512;

/// Checks a chain without running it: every step names an audio-in, audio-out node (or an
/// offline clip tool) and only that node's parameters.
pub fn check(steps: &[Step]) -> Result<(), String> {
    if steps.len() > MAX_STEPS {
        return Err(format!("a chain has at most {MAX_STEPS} steps"));
    }
    for (k, s) in steps.iter().enumerate() {
        if s.node == "tool.declip" {
            continue;
        }
        let def = crate::def(&s.node).ok_or_else(|| format!("step {}: no node type `{}`", k + 1, s.node))?;
        let audio_in = def.inputs.first().is_some_and(|i| i.1 == DataKind::Audio);
        let audio_out = def.outputs.first().is_some_and(|o| o.1 == DataKind::Audio);
        if !(audio_in && audio_out) {
            return Err(format!("step {}: `{}` does not take and give sound", k + 1, s.node));
        }
        if let Some((key, _)) = s.params.iter().find(|(key, _)| !def.params.iter().any(|p| p.key == *key)) {
            return Err(format!("step {}: `{}` has no parameter `{key}`", k + 1, s.node));
        }
    }
    Ok(())
}

/// `x` (mono, at `sample_rate`) through every step in order. Each node's processing delay is
/// measured and taken out, so the result lines up with the input sample for sample.
pub fn run(x: &[f32], sample_rate: u32, steps: &[Step]) -> Result<Vec<f32>, String> {
    check(steps)?;
    let sr = weavecraft_spectral::rate(sample_rate);
    let mut cur = weavecraft_spectral::clip(x, sr);
    for s in steps {
        let len = cur.len();
        cur = run_in(&cur, 0..len, sr, s)?;
    }
    Ok(cur)
}

/// The longest processing delay a step may have, in samples; a longer one is not taken out.
pub const MAX_LATENCY: usize = 16_384;
/// How much audio before a region is run through a step first, so filters and noise trackers
/// have settled when the region starts, in seconds.
const PRE_ROLL: f64 = 0.5;

/// Step `s` run on `x[range]` with the audio around it as context: up to [`PRE_ROLL`] before it
/// and the step's delay after it. Returns exactly `range.len()` samples, aligned with the input.
pub fn run_in(x: &[f32], range: std::ops::Range<usize>, sample_rate: u32, s: &Step) -> Result<Vec<f32>, String> {
    check(std::slice::from_ref(s))?;
    let sr = weavecraft_spectral::rate(sample_rate);
    let end = range.end.min(x.len());
    let start = range.start.min(end);
    let len = end - start;
    if s.node == "tool.declip" {
        let pre = start.min((PRE_ROLL * f64::from(sr)) as usize);
        let post = (x.len() - end).min(pre.max(1024));
        let y = assist::declip(x.get(start - pre..end + post).unwrap_or_default());
        return Ok(y.get(pre..pre + len).map(<[f32]>::to_vec).unwrap_or_else(|| vec![0.0; len]));
    }
    let def = crate::def(&s.node).ok_or_else(|| format!("no node type `{}`", s.node))?;
    let given: std::collections::BTreeMap<String, f64> = s.params.iter().cloned().collect();
    let params = def.resolve(&given);
    let lat = latency(def, &params, sr);
    let pre = start.min((PRE_ROLL * f64::from(sr)) as usize);
    let post = (x.len() - end).min(lat);
    let mut input: Vec<f32> = x.get(start - pre..end + post).unwrap_or_default().iter().map(|v| weavecraft_spectral::clean(*v)).collect();
    input.resize(pre + len + lat, 0.0);
    let y = raw(def, &params, &input, sr);
    Ok((0..len).map(|k| y.get(pre + lat + k).copied().unwrap_or(0.0)).collect())
}

/// `x` through one fresh instance of `def`, block by block, as long as `x`.
fn raw(def: &crate::NodeDef, params: &[f64], x: &[f32], sr: u32) -> Vec<f32> {
    let mut proc = def.make(&Setup { sample_rate: f64::from(sr), frame_rate: 60.0, seed: 1 });
    let mut out = Vec::with_capacity(x.len());
    let mut outputs = vec![Value::None; def.outputs.len()];
    for (b, chunk) in x.chunks(BLOCK).enumerate() {
        let block = Value::Audio(chunk.to_vec());
        let mut inputs: Vec<&Value> = vec![&NONE; def.inputs.len()];
        if let Some(first) = inputs.first_mut() {
            *first = &block;
        }
        let time = (b * BLOCK) as f64 / f64::from(sr);
        let cx = Cx { sample_rate: f64::from(sr), frame_rate: 60.0, bpm: 120.0, time, dt: chunk.len() as f64 / f64::from(sr), frames: chunk.len() };
        proc.process(&cx, params, &inputs, &mut outputs);
        match outputs.first().and_then(Value::audio) {
            Some(a) => out.extend((0..chunk.len()).map(|k| weavecraft_spectral::clean(a.get(k).copied().unwrap_or(0.0)))),
            None => out.extend(std::iter::repeat_n(0.0, chunk.len())),
        }
    }
    out
}

/// Samples in the probe a step's delay is measured with.
const PROBE: usize = 16_384;

/// A rising sweep from 150 Hz with soft ends: broadband over time and unlike itself at any
/// shift, so its cross-correlation has one clear peak, and kept by repair tools (it is neither
/// noise, nor hum, nor a click).
fn probe(sr: u32) -> Vec<f32> {
    let f0 = 150.0f64;
    let f1 = (f64::from(sr) / 3.0).min(8_000.0);
    let dur = PROBE as f64 / f64::from(sr);
    let k = (f1 / f0).ln() / dur;
    (0..PROBE)
        .map(|n| {
            let t = n as f64 / f64::from(sr);
            let phase = std::f64::consts::TAU * f0 * ((k * t).exp() - 1.0) / k;
            let edge = (n.min(PROBE - 1 - n) as f64 / 256.0).min(1.0);
            (0.3 * edge * phase.sin()) as f32
        })
        .collect()
}

/// The delay `def` adds with `params`, in samples, measured by cross-correlating a probe with
/// what the node makes of it; 0 when the result no longer looks like the probe (a pitch change).
pub fn latency(def: &crate::NodeDef, params: &[f64], sr: u32) -> usize {
    let p = probe(sr);
    let mut input = p.clone();
    input.resize(PROBE + MAX_LATENCY, 0.0);
    let y = raw(def, params, &input, sr);
    let n = (PROBE + MAX_LATENCY) * 2;
    let fft = weavecraft_spectral::fft::Fft::new(n);
    let n = fft.len();
    let (mut ar, mut ai) = (vec![0.0f32; n], vec![0.0f32; n]);
    let (mut br, mut bi) = (vec![0.0f32; n], vec![0.0f32; n]);
    for (d, s) in ar.iter_mut().zip(&p) {
        *d = *s;
    }
    for (d, s) in br.iter_mut().zip(&y) {
        *d = *s;
    }
    fft.run(&mut ar, &mut ai, false);
    fft.run(&mut br, &mut bi, false);
    // conj(A) * B: the correlation of the output against the probe at every lag
    let (mut cr, mut ci): (Vec<f32>, Vec<f32>) = ar.iter().zip(&ai).zip(br.iter().zip(&bi)).map(|((a, b), (c, d))| (a * c + b * d, a * d - b * c)).unzip();
    fft.run(&mut cr, &mut ci, true);
    let (mut best, mut at) = (0.0f32, 0usize);
    for (lag, v) in cr.iter().enumerate().take(MAX_LATENCY + 1) {
        if *v > best {
            best = *v;
            at = lag;
        }
    }
    let energy = |v: &[f32]| v.iter().map(|s| f64::from(s * s)).sum::<f64>();
    let norm = (energy(&p) * energy(&y)).sqrt();
    if norm > 1e-12 && f64::from(best) / norm > 0.3 { at } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(node: &str, params: &[(&str, f64)]) -> Step {
        Step { node: node.into(), params: params.iter().map(|(k, v)| ((*k).into(), *v)).collect() }
    }

    #[test]
    fn a_chain_runs_its_steps_in_order() {
        let x: Vec<f32> = (0..4000).map(|k| ((k as f32) * 0.05).sin() * 0.5).collect();
        let y = run(&x, 48_000, &[step("audio.gain", &[("gain", 0.5)]), step("audio.gain", &[("gain", 0.5)])]).unwrap();
        assert_eq!(y.len(), x.len());
        assert!(x.iter().zip(&y).all(|(a, b)| (a * 0.25 - b).abs() < 1e-6));
        // the assistant's fix for a DC offset runs as proposed
        let offset: Vec<f32> = x.iter().map(|s| s + 0.3).collect();
        let findings = assist::diagnose(&offset, 48_000);
        let dc = findings.into_iter().find(|f| f.problem == assist::Problem::DcOffset).unwrap();
        let fixed = run(&offset, 48_000, &[dc.fix]).unwrap();
        let mean = |v: &[f32]| v.iter().map(|s| f64::from(*s)).sum::<f64>() / v.len() as f64;
        assert!(mean(&fixed[2000..]).abs() < mean(&offset).abs() / 2.0, "the offset is reduced");
    }

    #[test]
    fn a_delaying_node_is_lined_up_with_its_input() {
        // the spectral gate works on whole transform frames, so it answers late; the chain takes
        // the delay out and the kept sound sits where it was
        let x: Vec<f32> = (0..48_000).map(|k| ((k as f32) * 0.07).sin() * 0.5 * if (12_000..36_000).contains(&k) { 1.0 } else { 0.0 }).collect();
        let def = crate::def("spectral.gate").unwrap();
        assert!(latency(def, &def.resolve(&Default::default()), 48_000) > 0, "the gate delays its output");
        let y = run(&x, 48_000, &[step("spectral.gate", &[("threshold", -90.0)])]).unwrap();
        assert_eq!(y.len(), x.len());
        let err: f64 = x[14_000..34_000].iter().zip(&y[14_000..34_000]).map(|(a, b)| f64::from((a - b).powi(2))).sum();
        let sig: f64 = x[14_000..34_000].iter().map(|a| f64::from(a * a)).sum();
        assert!(err < sig * 0.05, "the kept tone lines up with the input ({err} against {sig})");
        // a region with context comes back exactly as long as asked
        assert_eq!(run_in(&x, 20_000..21_000, 48_000, &step("spectral.gate", &[])).unwrap().len(), 1000);
    }

    #[test]
    fn bad_chains_are_refused_before_anything_runs() {
        assert!(run(&[0.0; 10], 48_000, &[step("nope.node", &[])]).is_err());
        assert!(run(&[0.0; 10], 48_000, &[step("control.lfo", &[])]).is_err(), "not a sound node");
        assert!(run(&[0.0; 10], 48_000, &[step("audio.gain", &[("volume", 1.0)])]).is_err(), "no such parameter");
        assert!(run(&[0.0; 10], 48_000, &vec![step("audio.gain", &[]); MAX_STEPS + 1]).is_err());
        assert_eq!(run(&[f32::NAN; 10], 48_000, &[step("tool.declip", &[])]).unwrap().len(), 10);
    }
}
