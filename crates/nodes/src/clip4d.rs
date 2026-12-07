//! 4D splat clips on the timeline: `splat.clip4d` plays a `.4dgs` clip as splats on the render
//! clock and `audio.clip4d` plays the spatial audio stored with it on the audio clock, both
//! following the transport (or a time input), so several clips stay in sync with each other, with
//! renders and with the rest of the graph. Loop, once or ping-pong, at any speed, from an offset.
//!
//! The audio is mixed for a listener that circles the clip (an angle and a distance), with
//! distance fall-off and equal-power panning (`weavecraft-splat4d`); the mix reuses buffers made
//! when the file is read, so the audio clock never allocates.

use std::path::Path;

use weavecraft_core::{Clock, DataKind as K, Workspace};
use weavecraft_splat4d::{Clip, ClipId, ClipLibrary, PlayMode, Playback, Timeline, TimelineEntry, Trim};

use crate::value::MAX_SPLATS;
use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Splat, Splats, Value, audio_out, ctl, finite, pv, set};

/// The largest `.4dgs` file read.
const MAX_FILE: u64 = 2 << 30;
/// The longest audio block mixed at once (frames).
const MAX_BLOCK: usize = 16_384;

const MODES: [&str; 3] = ["Loop", "Once", "Ping-pong"];

fn mode(v: f64) -> PlayMode {
    match v.round() as i64 {
        1 => PlayMode::Once,
        2 => PlayMode::PingPong,
        _ => PlayMode::Loop,
    }
}

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "splat.clip4d",
            "4D Splat Clip",
            Place { family: Family::Splat, workspace: Workspace::Splat, clock: Clock::Render },
            "Plays a 4D splat clip (.4dgs) as splats, following the transport or a time input: loop, once or ping-pong, at any speed.",
            clip,
        )
        .i("seconds", K::Control)
        .o("splats", K::Splat)
        .o("clip_time", K::Control)
        .o("length", K::Control)
        .p("offset", "Starts at (seconds)", 0.0, -3600.0, 3600.0)
        .p("speed", "Speed", 1.0, -8.0, 8.0)
        .c("mode", "Play", 0, &MODES)
        .t("file", "4D clip (.4dgs)", "", false),
    );
    v.push(
        NodeDef::new(
            "audio.clip4d",
            "4D Clip Audio",
            Place { family: Family::Audio, workspace: Workspace::Splat, clock: Clock::Audio },
            "Plays the spatial audio stored with a 4D splat clip, in step with 4D Splat Clip, heard from a listener circling the clip.",
            clip_audio,
        )
        .i("seconds", K::Control)
        .o("left", K::Audio)
        .o("right", K::Audio)
        .p("offset", "Starts at (seconds)", 0.0, -3600.0, 3600.0)
        .p("speed", "Speed", 1.0, -8.0, 8.0)
        .c("mode", "Play", 0, &MODES)
        .p("angle", "Listener angle (°)", 0.0, -360.0, 360.0)
        .p("distance", "Listener distance", 3.0, 0.0, 1000.0)
        .p("gain", "Gain", 1.0, 0.0, 4.0)
        .t("file", "4D clip (.4dgs)", "", false),
    );
}

/// Reads a `.4dgs` file.
pub fn read_clip(path: &Path) -> Result<Clip, String> {
    let len = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?.len();
    if len > MAX_FILE {
        return Err(format!("{} is larger than {} MB", path.display(), MAX_FILE >> 20));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    weavecraft_splat4d::load_4dgs(&bytes).map_err(|e| format!("{}: {e}", path.display()))
}

/// The clip loaded from the node's file text.
fn load(texts: &[String]) -> (Option<Clip>, Option<String>) {
    let path = texts.first().map_or("", |s| s.trim());
    if path.is_empty() {
        return (None, None);
    }
    match read_clip(Path::new(path)) {
        Ok(c) => (Some(c), None),
        Err(e) => (None, Some(e)),
    }
}

struct ClipPlayer {
    clip: Option<Clip>,
    problem: Option<String>,
}

fn clip(_: &Setup) -> Box<dyn Processor> {
    Box::new(ClipPlayer { clip: None, problem: None })
}

impl Processor for ClipPlayer {
    fn set_texts(&mut self, texts: &[String]) {
        (self.clip, self.problem) = load(texts);
    }

    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(clip) = &self.clip else {
            set(o, 0, Value::None);
            set(o, 1, Value::Control(-1.0));
            set(o, 2, Value::Control(0.0));
            return;
        };
        set(o, 2, Value::Control(clip.duration));
        let local = ctl(i, 0, cx.time) - pv(p, 0);
        let Some((t, _)) = Playback::new(mode(pv(p, 2)), pv(p, 1)).map(local, clip.duration) else {
            set(o, 0, Value::None);
            set(o, 1, Value::Control(-1.0));
            return;
        };
        let items: Vec<Splat> = clip
            .sample(t)
            .into_iter()
            .take(MAX_SPLATS)
            .map(|(_, g)| Splat { pos: g.pos, scale: g.scale, rot: g.rot, color: g.color, opacity: g.opacity })
            .collect();
        set(o, 0, Value::Splats(std::sync::Arc::new(Splats { items })));
        set(o, 1, Value::Control(t));
    }

    fn problem(&self) -> Option<String> {
        self.problem.clone()
    }
}

struct AudioPlayer {
    clips: ClipLibrary,
    timeline: Timeline,
    centre: [f32; 3],
    mix: Vec<[f32; 2]>,
    problem: Option<String>,
}

fn clip_audio(_: &Setup) -> Box<dyn Processor> {
    Box::new(AudioPlayer { clips: ClipLibrary::new(), timeline: Timeline { entries: Vec::new() }, centre: [0.0; 3], mix: Vec::new(), problem: None })
}

impl Processor for AudioPlayer {
    fn set_texts(&mut self, texts: &[String]) {
        let (clip, problem) = load(texts);
        self.problem = problem;
        self.clips.clear();
        self.timeline.entries.clear();
        if let Some(clip) = clip {
            if clip.audio.is_empty() {
                self.problem = Some("the clip has no audio".into());
            }
            // the listener circles the centre of the first frame
            let first = clip.sample(0.0);
            let n = first.len().max(1) as f32;
            self.centre = first.iter().fold([0.0f32; 3], |a, (_, g)| [a[0] + g.pos[0] / n, a[1] + g.pos[1] / n, a[2] + g.pos[2] / n]);
            self.clips.insert(ClipId(0), clip);
            self.timeline.entries.push(TimelineEntry { clip: ClipId(0), start: 0.0, playback: Playback::default(), trim: Trim::full() });
        }
        // made here, never on the audio clock
        self.mix = vec![[0.0; 2]; MAX_BLOCK];
    }

    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let frames = cx.frames.min(MAX_BLOCK).min(self.mix.len());
        if let Some(entry) = self.timeline.entries.first_mut() {
            entry.playback = Playback::new(mode(pv(p, 2)), pv(p, 1));
            entry.start = pv(p, 0);
        }
        let angle = (pv(p, 3) as f32).to_radians();
        let d = pv(p, 4) as f32;
        let gain = pv(p, 5) as f32;
        let (s, c) = angle.sin_cos();
        let pos = [self.centre[0] + d * s, self.centre[1], self.centre[2] + d * c];
        let forward = [-s, 0.0, -c];
        let t = ctl(i, 0, cx.time);
        let mixed = match self.mix.get_mut(..frames) {
            Some(block) if !self.timeline.entries.is_empty() => self.timeline.mix(&self.clips, pos, forward, t, block, cx.sample_rate.round() as u32).is_ok(),
            _ => false,
        };
        for side in [0usize, 1] {
            if let Some(out) = audio_out(o, side, frames) {
                for (dst, f) in out.iter_mut().zip(self.mix.iter()) {
                    *dst = if mixed { finite(f[side] * gain) } else { 0.0 };
                }
            }
        }
    }

    fn problem(&self) -> Option<String> {
        self.problem.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_splat4d::{AudioPosition, AudioTrack, Gaussian, SaveOptions, save_4dgs};

    fn moving_clip_file(audio: bool) -> std::path::PathBuf {
        let frames: Vec<Vec<Gaussian>> = (0..10)
            .map(|f| {
                (0..20)
                    .map(|k| Gaussian {
                        pos: [k as f32 * 0.1 + f as f32 * 0.2, 0.0, 0.0],
                        scale: [0.05; 3],
                        rot: [1.0, 0.0, 0.0, 0.0],
                        color: [0.8, 0.4, 0.2],
                        opacity: 0.9,
                    })
                    .collect()
            })
            .collect();
        let mut clip = Clip::from_frames(&frames, 10.0).unwrap();
        if audio {
            let tone: Vec<f32> = (0..48_000).map(|n| (n as f32 * 0.05).sin() * 0.5).collect();
            clip.audio.push(AudioTrack::new("tone", tone, 48_000, 0.0, 1.0, AudioPosition::Fixed([-3.0, 0.0, 0.0])).unwrap());
        }
        let path = std::env::temp_dir().join(format!("weavecraft-clip4d-{}-{audio}.4dgs", std::process::id()));
        std::fs::write(&path, save_4dgs(&clip, &SaveOptions::default()).unwrap()).unwrap();
        path
    }

    fn centre_x(v: &Value) -> f32 {
        let s = v.splats().unwrap();
        s.items.iter().map(|g| g.pos[0]).sum::<f32>() / s.items.len() as f32
    }

    #[test]
    fn a_clip_follows_the_transport_and_its_play_mode() {
        let path = moving_clip_file(false);
        let mut p = clip(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        p.set_texts(&[path.display().to_string()]);
        assert!(p.problem().is_none(), "{:?}", p.problem());
        let mut o = vec![Value::None, Value::None, Value::None];
        let params = [0.0, 1.0, 0.0];
        p.process(&Cx::at(0.1, 0.016, 0), &params, &[], &mut o);
        let early = centre_x(&o[0]);
        p.process(&Cx::at(0.7, 0.016, 0), &params, &[], &mut o);
        assert!(centre_x(&o[0]) > early, "the splats move with the transport");
        assert!(o[2].control().unwrap() > 0.5, "its length is reported");
        // once: after the end there is nothing
        p.process(&Cx::at(50.0, 0.016, 0), &[0.0, 1.0, 1.0], &[], &mut o);
        assert!(matches!(o[0], Value::None));
        let mut bad = clip(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        bad.set_texts(&["/no/such/clip.4dgs".into()]);
        assert!(bad.problem().is_some());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn the_clips_audio_pans_with_the_listener_and_the_mix_does_not_allocate() {
        let path = moving_clip_file(true);
        let mut p = clip_audio(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        p.set_texts(&[path.display().to_string()]);
        let mut o = vec![Value::Audio(vec![0.0; 512]), Value::Audio(vec![0.0; 512])];
        let energy = |v: &Value| v.audio().unwrap().iter().map(|s| s * s).sum::<f32>();
        // the source is at -x: a listener at +z facing the clip hears it on the left
        let params = [0.0, 1.0, 0.0, 0.0, 3.0, 1.0];
        p.process(&Cx::at(0.2, 512.0 / 48_000.0, 512), &params, &[], &mut o);
        let (l, r) = (energy(&o[0]), energy(&o[1]));
        assert!(l > 0.0 && l > r, "left {l} right {r}");
        let info = allocation_counter::measure(|| {
            p.process(&Cx::at(0.3, 512.0 / 48_000.0, 512), &params, &[], &mut o);
        });
        assert_eq!(info.count_total, 0, "the audio clock never allocates");
        std::fs::remove_file(&path).unwrap();
    }
}
