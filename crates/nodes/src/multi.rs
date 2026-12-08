//! Multichannel audio: several channels on one audio wire ([`Value::Multi`]). Pack mono signals
//! into one wire, take channels back out, fold them to mono. A multichannel wire into an Audio
//! Output plays channel n on device channel n (from the output's first channel); the Poly Synth
//! puts each voice on its own channel, and the Audio Expression runs once per channel with its
//! own state, so per-voice processing is one node.

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::value::MAX_CHANNELS;
use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, audio_out, count, finite, input, multi_out, pv};

/// Mono inputs a pack node has, and outputs an unpack node has.
pub const PORTS: usize = 8;

/// Listed with the signal tools of the Effects family.
fn place() -> Place {
    Place { family: Family::Effects, workspace: Workspace::Live, clock: Clock::Audio }
}

const INS: [&str; PORTS] = ["1", "2", "3", "4", "5", "6", "7", "8"];

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    let mut pack = NodeDef::new("audio.pack", "Channels Pack", place(), "Puts up to eight mono signals on one multichannel wire, one channel each.", make_pack);
    for n in INS {
        pack = pack.i(n, K::Audio);
    }
    v.push(pack.o("out", K::Audio).p("channels", "Channels", 2.0, 1.0, PORTS as f64));
    let mut unpack = NodeDef::new(
        "audio.unpack",
        "Channels Unpack",
        place(),
        "Takes eight channels of a multichannel wire out as mono signals, from a first channel on.",
        make_unpack,
    );
    unpack = unpack.i("in", K::Audio);
    for n in INS {
        unpack = unpack.o(n, K::Audio);
    }
    v.push(unpack.p("first", "First channel", 1.0, 1.0, MAX_CHANNELS as f64));
    v.push(
        NodeDef::new(
            "audio.mixdown",
            "Channels Mix",
            place(),
            "Folds every channel of a multichannel wire into one mono signal: summed or averaged.",
            make_mixdown,
        )
        .i("in", K::Audio)
        .o("out", K::Audio)
        .o("channels", K::Control)
        .c("mode", "Mode", 0, &["Sum", "Average"])
        .p("gain", "Gain", 1.0, 0.0, 4.0),
    );
}

fn make_pack(_: &Setup) -> Box<dyn Processor> {
    Box::new(Pack)
}

fn make_unpack(_: &Setup) -> Box<dyn Processor> {
    Box::new(Unpack)
}

fn make_mixdown(_: &Setup) -> Box<dyn Processor> {
    Box::new(Mixdown)
}

struct Pack;

impl Processor for Pack {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let n = count(pv(p, 0).round(), PORTS).max(1);
        let Some(m) = multi_out(o, 0, n, cx.frames) else { return };
        for c in 0..n {
            if let Some(src) = input(i, c).audio() {
                for (d, s) in m.channel_mut(c).iter_mut().zip(src) {
                    *d = finite(*s);
                }
            }
        }
    }
}

struct Unpack;

impl Processor for Unpack {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let first = count(pv(p, 0).round(), MAX_CHANNELS).max(1) - 1;
        let src = input(i, 0);
        for k in 0..PORTS {
            let ch = src.channel(first + k);
            let Some(buf) = audio_out(o, k, cx.frames) else { continue };
            if let Some(ch) = ch {
                for (d, s) in buf.iter_mut().zip(ch) {
                    *d = finite(*s);
                }
            }
        }
    }
}

struct Mixdown;

impl Processor for Mixdown {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let src = input(i, 0);
        let n = src.channels();
        let average = count(pv(p, 0).round(), 1) == 1 && n > 0;
        let scale = pv(p, 1) as f32 / if average { n as f32 } else { 1.0 };
        if let Some(buf) = audio_out(o, 0, cx.frames) {
            for c in 0..n {
                if let Some(ch) = src.channel(c) {
                    for (d, s) in buf.iter_mut().zip(ch) {
                        *d += *s * scale;
                    }
                }
            }
            for d in buf.iter_mut() {
                *d = finite(*d);
            }
        }
        if let Some(slot) = o.get_mut(1) {
            *slot = Value::Control(n as f64);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cx() -> Cx {
        Cx::at(0.0, 64.0 / 48_000.0, 64)
    }

    fn make(kind: &str) -> Box<dyn Processor> {
        crate::def(kind).unwrap().make(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 })
    }

    #[test]
    fn packed_channels_come_back_out_and_fold_to_mono() {
        let (a, b) = (Value::Audio(vec![0.25; 64]), Value::Audio(vec![-0.5; 64]));
        let mut o = vec![Value::None];
        make("audio.pack").process(&cx(), &[3.0], &[&a, &b], &mut o);
        let packed = o[0].clone();
        assert_eq!(packed.channels(), 3);
        assert_eq!(packed.channel(1).unwrap()[10], -0.5);
        assert!(packed.channel(2).unwrap().iter().all(|s| *s == 0.0), "an unwired channel is silent");
        let mut outs = vec![Value::None; PORTS];
        make("audio.unpack").process(&cx(), &[2.0], &[&packed], &mut outs);
        assert_eq!(outs[0].audio().unwrap()[5], -0.5, "from the second channel on");
        assert!(outs[3].audio().unwrap().iter().all(|s| *s == 0.0), "past the last channel is silence");
        let mut mono = vec![Value::None, Value::None];
        make("audio.mixdown").process(&cx(), &[0.0, 1.0], &[&packed], &mut mono);
        assert!((mono[0].audio().unwrap()[0] + 0.25).abs() < 1e-6, "the sum");
        assert_eq!(mono[1].control(), Some(3.0));
    }
}
