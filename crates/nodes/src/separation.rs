//! Live separation nodes on the audio clock: denoise, dialogue isolation and harmonic/percussive
//! split for live input, over the streaming processors in `weavecraft-spectral` (which allocate
//! only when made, so the audio thread never does). Each adds one transform of latency.

use weavecraft_core::{Clock, DataKind as K, Workspace};
use weavecraft_spectral::live::{Denoise, Split};

use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, audio_out, ctl, input, pv};

const fn place() -> Place {
    Place { family: Family::Spectral, workspace: Workspace::Spectral, clock: Clock::Audio }
}

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new("spectral.live_denoise", "Live Denoise", place(), "Removes steady background noise from live input as it plays.", denoise)
            .i("in", K::Audio)
            .i("amount", K::Control)
            .o("out", K::Audio)
            .p("amount", "Amount", 0.8, 0.0, 1.0),
    );
    v.push(
        NodeDef::new("spectral.live_dialogue", "Live Dialogue", place(), "Keeps the voice in live input and turns the background around it down.", dialogue)
            .i("in", K::Audio)
            .i("amount", K::Control)
            .o("out", K::Audio)
            .p("amount", "Amount", 0.9, 0.0, 1.0),
    );
    v.push(
        NodeDef::new("spectral.live_split", "Live Split", place(), "Splits live input into its sustained (harmonic) and struck (percussive) parts.", split)
            .i("in", K::Audio)
            .o("harmonic", K::Audio)
            .o("percussive", K::Audio),
    );
}

struct LiveDenoise {
    d: Denoise,
    voice: bool,
}

fn denoise(s: &Setup) -> Box<dyn Processor> {
    Box::new(LiveDenoise { d: Denoise::new(s.sample_rate), voice: false })
}

fn dialogue(s: &Setup) -> Box<dyn Processor> {
    Box::new(LiveDenoise { d: Denoise::new(s.sample_rate), voice: true })
}

impl Processor for LiveDenoise {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let amount = ctl(i, 1, pv(p, 0)) as f32;
        let src = input(i, 0).audio();
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        self.d.process(src, buf, amount, self.voice);
    }
}

struct LiveSplit {
    s: Split,
}

fn split(s: &Setup) -> Box<dyn Processor> {
    Box::new(LiveSplit { s: Split::new(s.sample_rate) })
}

impl Processor for LiveSplit {
    fn process(&mut self, cx: &Cx, _: &[f64], i: &[&Value], o: &mut [Value]) {
        let src = input(i, 0).audio();
        let (a, b) = o.split_at_mut(1.min(o.len()));
        let (Some(h), Some(p)) = (audio_out(a, 0, cx.frames), audio_out(b, 0, cx.frames)) else { return };
        self.s.process(src, h, p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_nodes_run_block_by_block() {
        let setup = Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 };
        for kind in ["spectral.live_denoise", "spectral.live_dialogue", "spectral.live_split"] {
            let d = crate::def(kind).unwrap();
            let mut p = d.make(&setup);
            let params = d.resolve(&Default::default());
            let block = Value::Audio((0..256).map(|k| (k as f32 * 0.05).sin() * 0.5).collect());
            let mut outs = vec![Value::None; d.outputs.len()];
            let mut energy = 0.0f32;
            for _ in 0..200 {
                p.process(&Cx::at(0.0, 256.0 / 48_000.0, 256), &params, &[&block, &Value::None], &mut outs);
                energy += outs.iter().filter_map(Value::audio).flatten().map(|s| s * s).sum::<f32>();
            }
            assert!(energy > 1.0, "{kind} {energy}");
        }
    }
}
