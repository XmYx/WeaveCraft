//! Live input nodes: audio an interface or microphone delivers, as a source on the audio clock,
//! and pictures a camera delivers, as a texture source on the render clock.
//!
//! The scheduler hands a live input node every input channel of the current block as its
//! inputs, one [`Value::Audio`] per channel (`weavecraft_sched::Runner::set_live_input`); the
//! node picks its channel or pair, applies the gain and, with monitoring on, is heard in the
//! output mix like an Audio Out. With no device (offline renders, tests, a closed input) the
//! channels are absent and the node is silent.

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, audio_out, finite, pv};

/// The live audio input node's kind; the scheduler feeds nodes of this kind.
pub const AUDIO_INPUT: &str = "audio.input";

/// The most channels one live input node reads.
pub const MAX_LIVE_CHANNELS: usize = 64;

/// The live camera node's kind; the scheduler hands it the live video sources.
pub const CAMERA_INPUT: &str = "texture.camera";

/// The most live video sources (cameras, capture cards, streams) one document reads.
pub const MAX_LIVE_VIDEO: usize = 8;

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            AUDIO_INPUT,
            "Live Audio In",
            Place { family: Family::Audio, workspace: Workspace::Live, clock: Clock::Audio },
            "Audio from an interface or microphone: one channel, a pair summed to mono, or every channel mixed. Turn monitoring on to hear it directly.",
            make,
        )
        .o("out", K::Audio)
        .p("channel", "Channel", 1.0, 1.0, MAX_LIVE_CHANNELS as f64)
        .c("take", "Take", 0, &["One channel", "Pair summed", "All channels mixed"])
        .p("gain", "Gain (dB)", 0.0, -60.0, 24.0)
        .c("monitor", "Monitor", 0, &["Off", "On"]),
    );
    v.push(
        NodeDef::new(
            CAMERA_INPUT,
            "Live Camera In",
            Place { family: Family::Texture, workspace: Workspace::Live, clock: Clock::Render },
            "Pictures from a webcam or USB camera as a texture, newest frame each tick; the last frame holds when none arrived. Pick the camera for each source in the Devices pane.",
            make_camera,
        )
        .o("out", K::Texture)
        .p("source", "Source", 1.0, 1.0, MAX_LIVE_VIDEO as f64)
        .c("mirror", "Mirror", 0, &["Off", "On"]),
    );
}

fn make_camera(_: &Setup) -> Box<dyn Processor> {
    Box::new(CameraIn { last: None, mirrored: false })
}

struct CameraIn {
    /// The last frame shown, by identity, so a held frame is not mirrored again each tick.
    last: Option<std::sync::Arc<crate::value::Image>>,
    mirrored: bool,
}

impl Processor for CameraIn {
    fn process(&mut self, _: &Cx, p: &[f64], inputs: &[&Value], o: &mut [Value]) {
        let source = (pv(p, 0).round().max(1.0) as usize).saturating_sub(1).min(MAX_LIVE_VIDEO - 1);
        let mirror = pv(p, 1) >= 0.5;
        let Some(Value::Texture(frame)) = inputs.get(source).copied() else { return };
        let same = self.last.as_ref().is_some_and(|l| std::sync::Arc::ptr_eq(l, frame)) && self.mirrored == mirror;
        if same {
            return;
        }
        self.last = Some(frame.clone());
        self.mirrored = mirror;
        let shown = if mirror {
            let mut m = (**frame).clone();
            let w = m.width as usize;
            if w > 0 {
                for row in m.px.chunks_exact_mut(w) {
                    row.reverse();
                }
            }
            std::sync::Arc::new(m)
        } else {
            frame.clone()
        };
        crate::set(o, 0, Value::Texture(shown));
    }
}

fn make(_: &Setup) -> Box<dyn Processor> {
    Box::new(LiveIn { heard: Value::None, monitor: false })
}

struct LiveIn {
    /// The block as heard, kept for [`Processor::tap`] while monitoring.
    heard: Value,
    monitor: bool,
}

impl Processor for LiveIn {
    fn process(&mut self, cx: &Cx, p: &[f64], inputs: &[&Value], o: &mut [Value]) {
        let channel = (pv(p, 0).round().max(1.0) as usize).saturating_sub(1);
        let take = pv(p, 1).round() as usize;
        let gain_db = pv(p, 2);
        let gain = if gain_db.is_finite() { 10f64.powf(gain_db.clamp(-60.0, 24.0) / 20.0) as f32 } else { 1.0 };
        self.monitor = pv(p, 3) >= 0.5;
        let chans: &[&Value] = inputs.get(..inputs.len().min(MAX_LIVE_CHANNELS)).unwrap_or(&[]);
        let picked: &[&Value] = match take {
            0 => chans.get(channel..channel + 1).unwrap_or(&[]),
            1 => chans.get(channel..(channel + 2).min(chans.len())).unwrap_or(&[]),
            _ => chans,
        };
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        for ch in picked {
            let Some(a) = ch.audio() else { continue };
            for (d, s) in buf.iter_mut().zip(a) {
                *d += *s;
            }
        }
        // A sum of several channels is scaled back to one channel's level.
        let scale = if picked.len() > 1 { gain / picked.len() as f32 } else { gain };
        for d in buf.iter_mut() {
            *d = finite(*d * scale);
        }
        if self.monitor {
            match (&mut self.heard, o.first()) {
                (Value::Audio(h), Some(Value::Audio(src))) => {
                    h.clear();
                    h.extend_from_slice(src);
                }
                (h, Some(src)) => *h = src.clone(),
                _ => {}
            }
        }
    }

    fn tap(&self) -> Option<&Value> {
        self.monitor.then_some(&self.heard)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(params: &[f64], chans: &[Value]) -> (Vec<f32>, bool) {
        let mut p = make(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        let ins: Vec<&Value> = chans.iter().collect();
        let mut out = vec![Value::None];
        p.process(&Cx::at(0.0, 64.0 / 48_000.0, 64), params, &ins, &mut out);
        (out[0].audio().map(<[f32]>::to_vec).unwrap_or_default(), p.tap().is_some())
    }

    #[test]
    fn the_chosen_channel_is_taken_and_only_heard_when_monitored() {
        let chans = [Value::Audio(vec![0.1; 64]), Value::Audio(vec![0.5; 64])];
        let (out, heard) = run(&[2.0, 0.0, 0.0, 0.0], &chans);
        assert!(out.iter().all(|s| (*s - 0.5).abs() < 1e-6), "channel 2 is the second input");
        assert!(!heard);
        let (_, heard) = run(&[2.0, 0.0, 0.0, 1.0], &chans);
        assert!(heard);
    }

    #[test]
    fn a_pair_or_a_mix_stays_at_one_channels_level_and_gain_raises_it() {
        let chans = [Value::Audio(vec![0.4; 64]), Value::Audio(vec![0.4; 64]), Value::Audio(vec![0.4; 64])];
        let (pair, _) = run(&[1.0, 1.0, 0.0, 0.0], &chans);
        let (mix, _) = run(&[1.0, 2.0, 0.0, 0.0], &chans);
        assert!(pair.iter().chain(&mix).all(|s| (*s - 0.4).abs() < 1e-5));
        let (louder, _) = run(&[1.0, 0.0, 6.0, 0.0], &chans);
        assert!(louder[0] > 0.4);
    }

    #[test]
    fn a_camera_source_shows_its_frame_holds_it_and_mirrors_it() {
        let mut p = make_camera(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        let mut img = crate::value::Image::new(2, 1);
        img.px[0] = [1.0, 0.0, 0.0, 1.0];
        let frame = Value::Texture(std::sync::Arc::new(img));
        let none = Value::None;
        let mut out = vec![Value::None];
        let cx = Cx::at(0.0, 1.0 / 60.0, 0);
        p.process(&cx, &[2.0, 0.0], &[&none, &frame], &mut out);
        assert_eq!(out[0].texture().map(|t| t.px[0][0]), Some(1.0), "source 2 is the second input");
        p.process(&cx, &[2.0, 0.0], &[&none, &none], &mut out);
        assert!(out[0].texture().is_some(), "the last frame holds");
        p.process(&cx, &[2.0, 1.0], &[&none, &frame], &mut out);
        assert_eq!(out[0].texture().map(|t| t.px[1][0]), Some(1.0), "mirrored left to right");
        p.process(&cx, &[f64::NAN, f64::NAN], &[], &mut out);
    }

    #[test]
    fn a_channel_the_device_lacks_is_silence_not_a_crash() {
        let chans = [Value::Audio(vec![f32::NAN; 64])];
        let (out, _) = run(&[64.0, 1.0, 24.0, 1.0], &chans);
        assert!(out.iter().all(|s| *s == 0.0));
        let (out, _) = run(&[1.0, 0.0, f64::NAN, 1.0], &chans);
        assert!(out.iter().all(|s| s.is_finite()));
    }
}
