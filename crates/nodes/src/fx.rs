//! Every mono-usable audio effect in craft-audio-dsp as a node (`fx.<effect id>`): filters,
//! dynamics, delays, reverbs, modulation, pitch and the restoration set (de-noise, de-hum,
//! de-click, de-reverb, de-ess). The effect code is shared with the rest of the suite; this module
//! only maps its parameters and runs it one block at a time.

use craft_audio_dsp::{AudioEffect, Category, create_effect, effects};
use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::{Cx, Family, Maker, NodeDef, ParamDef, Processor, Setup, Value, audio_out, finite, input};

/// Effects that need more than one channel, measure without changing the sound, or only make
/// sense on a track, left out of the node library.
const SKIP: &[&str] = &[
    "ambisonics_panner",
    "balance",
    "binauralizer",
    "channel_mixer",
    "channel_volume",
    "fill_left",
    "fill_right",
    "loudness_meter",
    "mute",
    "signal_generator",
    "stereo_expander",
    "stereo_width",
    "surround_reverb",
    "swap_channels",
];

fn workspace(c: Category) -> Workspace {
    match c {
        Category::Restoration | Category::Pitch => Workspace::Spectral,
        _ => Workspace::Live,
    }
}

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    for e in effects().iter().filter(|e| !SKIP.contains(&e.id)) {
        let params = e
            .params
            .iter()
            .map(|p| {
                let (lo, hi) = (f64::from(p.min.min(p.max)), f64::from(p.max.max(p.min)));
                ParamDef {
                    key: p.id.into(),
                    label: p.name.into(),
                    default: f64::from(p.default).clamp(lo, hi),
                    min: lo,
                    max: hi,
                    choices: if p.choices.len() >= 2 && lo == 0.0 && (hi - lo - (p.choices.len() - 1) as f64).abs() < 1e-6 {
                        p.choices.to_vec()
                    } else {
                        Vec::new()
                    },
                    log: p.log_scale && lo > 0.0,
                }
            })
            .collect();
        v.push(NodeDef {
            kind: format!("fx.{}", e.id),
            label: e.name.into(),
            family: Family::Effects,
            workspace: workspace(e.category),
            clock: Clock::Audio,
            inputs: vec![("in", K::Audio)],
            outputs: vec![("out", K::Audio)],
            params,
            texts: Vec::new(),
            about: "A shared Craft audio effect.",
            icon: crate::icons::family_icon(Family::Effects),
            maker: Maker::Effect(e.id),
            steady: false,
        });
    }
}

struct Effect {
    fx: Option<Box<dyn AudioEffect>>,
    /// The parameter values last sent, so unchanged ones are not set again every block.
    sent: Vec<f64>,
}

pub(crate) fn make(id: &'static str, s: &Setup) -> Box<dyn Processor> {
    Box::new(Effect { fx: create_effect(id, s.sample_rate as f32, 1), sent: Vec::new() })
}

impl Processor for Effect {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let src = input(i, 0).audio();
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        if let Some(src) = src {
            for (d, s) in buf.iter_mut().zip(src) {
                *d = finite(*s).clamp(-8.0, 8.0);
            }
        }
        let Some(fx) = self.fx.as_mut() else { return };
        for (k, (spec, v)) in fx.params().iter().zip(p).enumerate() {
            if self.sent.get(k) != Some(v) {
                fx.set_param(spec.id, *v as f32);
            }
        }
        self.sent.clear();
        self.sent.extend_from_slice(p);
        fx.process(&mut [&mut *buf]);
        let mut bad = false;
        for s in buf.iter_mut() {
            bad |= !s.is_finite();
            *s = finite(*s).clamp(-4.0, 4.0);
        }
        if bad {
            // a blown-up state never sticks: start the effect fresh
            fx.reset();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restoration_effects_are_nodes_in_the_spectral_workspace() {
        let d = crate::def("fx.denoise").unwrap();
        assert_eq!(d.workspace, Workspace::Spectral);
        assert!(crate::def("fx.reverb").is_some());
        assert!(crate::def("fx.stereo_width").is_none());
    }

    #[test]
    fn a_reverb_node_keeps_ringing() {
        let d = crate::def("fx.reverb").unwrap();
        let s = Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 0 };
        let mut p = d.make(&s);
        let params = d.resolve(&Default::default());
        let mut click = vec![0.0f32; 256];
        click[0] = 1.0;
        let click = Value::Audio(click);
        let mut o = vec![Value::None];
        p.process(&Cx::at(0.0, 256.0 / 48_000.0, 256), &params, &[&click], &mut o);
        let mut tail = 0.0f32;
        for _ in 0..20 {
            p.process(&Cx::at(0.0, 256.0 / 48_000.0, 256), &params, &[&crate::NONE], &mut o);
            tail = tail.max(o[0].audio().unwrap().iter().fold(0.0, |m, s| m.max(s.abs())));
        }
        assert!(tail > 1e-4, "{tail}");
    }
}
