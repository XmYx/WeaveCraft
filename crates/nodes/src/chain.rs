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

/// `x` (mono, at `sample_rate`) through every step in order.
pub fn run(x: &[f32], sample_rate: u32, steps: &[Step]) -> Result<Vec<f32>, String> {
    check(steps)?;
    let sr = weavecraft_spectral::rate(sample_rate);
    let mut cur = weavecraft_spectral::clip(x, sr);
    for s in steps {
        if s.node == "tool.declip" {
            cur = assist::declip(&cur);
            continue;
        }
        let Some(def) = crate::def(&s.node) else { continue };
        let given: std::collections::BTreeMap<String, f64> = s.params.iter().cloned().collect();
        let params = def.resolve(&given);
        let mut proc = def.make(&Setup { sample_rate: f64::from(sr), frame_rate: 60.0, seed: 1 });
        let mut out = Vec::with_capacity(cur.len());
        let mut outputs = vec![Value::None; def.outputs.len()];
        for (b, chunk) in cur.chunks(BLOCK).enumerate() {
            let block = Value::Audio(chunk.to_vec());
            let mut inputs: Vec<&Value> = vec![&NONE; def.inputs.len()];
            if let Some(first) = inputs.first_mut() {
                *first = &block;
            }
            let time = (b * BLOCK) as f64 / f64::from(sr);
            let cx = Cx { sample_rate: f64::from(sr), frame_rate: 60.0, bpm: 120.0, time, dt: chunk.len() as f64 / f64::from(sr), frames: chunk.len() };
            proc.process(&cx, &params, &inputs, &mut outputs);
            match outputs.first().and_then(Value::audio) {
                Some(a) => out.extend(a.iter().take(chunk.len()).map(|v| weavecraft_spectral::clean(*v))),
                None => out.extend(std::iter::repeat_n(0.0, chunk.len())),
            }
        }
        cur = out;
    }
    Ok(cur)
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
    fn bad_chains_are_refused_before_anything_runs() {
        assert!(run(&[0.0; 10], 48_000, &[step("nope.node", &[])]).is_err());
        assert!(run(&[0.0; 10], 48_000, &[step("control.lfo", &[])]).is_err(), "not a sound node");
        assert!(run(&[0.0; 10], 48_000, &[step("audio.gain", &[("volume", 1.0)])]).is_err(), "no such parameter");
        assert!(run(&[0.0; 10], 48_000, &vec![step("audio.gain", &[]); MAX_STEPS + 1]).is_err());
        assert_eq!(run(&[f32::NAN; 10], 48_000, &[step("tool.declip", &[])]).unwrap().len(), 10);
    }
}
