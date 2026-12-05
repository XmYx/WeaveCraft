//! A clip deck: four picture clips on one layer, launched on the beat. A launch (from the clip
//! parameter, a Perform control, a link or the launch input) waits for the next beat or bar at
//! the document's tempo, then the new clip fades in over a set number of beats. Several decks
//! stacked through Blend nodes are layers, each with its blend mode.

use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::{Cx, Family, Image, NodeDef, Place, Processor, Setup, Value, count, input, pv, set};

/// The clips one deck holds.
pub const CLIPS: usize = 4;

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "texture.clip_deck",
            "Clip Deck",
            Place { family: Family::Texture, workspace: Workspace::Live, clock: Clock::Render },
            "Four clips on one layer: the one launched starts on the next beat or bar and fades in over a number of beats.",
            make,
        )
        .i("clip 1", K::Texture)
        .i("clip 2", K::Texture)
        .i("clip 3", K::Texture)
        .i("clip 4", K::Texture)
        .i("launch", K::Control)
        .o("out", K::Texture)
        .o("playing", K::Control)
        .o("beat", K::Control)
        .c("clip", "Clip", 1, &["Stopped", "Clip 1", "Clip 2", "Clip 3", "Clip 4"])
        .c("quantise", "Starts on", 1, &["At once", "The next beat", "The next bar"])
        .p("bar", "Beats in a bar", 4.0, 1.0, 16.0)
        .p("fade", "Fade (beats)", 0.0, 0.0, 16.0),
    );
}

/// The beat a launch at `beat` starts on: at once, the next whole beat or the next bar of `bar`
/// beats (a launch exactly on a boundary starts there).
pub fn launch_beat(beat: f64, quantise: usize, bar: f64) -> f64 {
    let step = match quantise {
        0 => return beat,
        1 => 1.0,
        _ => bar.clamp(1.0, 16.0),
    };
    (beat / step).ceil() * step
}

struct Deck {
    /// The clip on screen (0 stopped, 1..=4).
    playing: usize,
    /// The clip it fades from, and the beat the fade began.
    from: Option<(usize, f64)>,
    /// A launch waiting for its beat: (clip, beat).
    pending: Option<(usize, f64)>,
    /// The clip last asked for, so a held request launches once.
    asked: Option<usize>,
}

fn make(_: &Setup) -> Box<dyn Processor> {
    Box::new(Deck { playing: 0, from: None, pending: None, asked: None })
}

fn clip<'a>(i: &[&'a Value], n: usize) -> Option<&'a Arc<Image>> {
    if n == 0 { None } else { input(i, n - 1).texture() }
}

fn mix(a: Option<&Arc<Image>>, b: Option<&Arc<Image>>, t: f32) -> Value {
    match (a, b) {
        (_, Some(b)) if t >= 1.0 => Value::Texture(Arc::clone(b)),
        (Some(_), None) if t >= 1.0 => Value::None,
        (Some(a), b) => {
            let mut img = Image::new(a.width, a.height);
            let w = img.width as usize;
            for (k, px) in img.px.iter_mut().enumerate() {
                let (u, v) = (((k % w) as f32 + 0.5) / a.width as f32, ((k / w) as f32 + 0.5) / a.height as f32);
                let from = a.sample(u, v);
                let to = b.map_or([0.0; 4], |b| b.sample(u, v));
                *px = std::array::from_fn(|c| from[c] + (to[c] - from[c]) * t);
            }
            Value::Texture(Arc::new(img))
        }
        (None, Some(b)) => Value::Texture(Arc::clone(b)),
        (None, None) => Value::None,
    }
}

impl Processor for Deck {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let bpm = if cx.bpm.is_finite() { cx.bpm.clamp(1.0, 999.0) } else { 120.0 };
        let time = if cx.time.is_finite() { cx.time } else { 0.0 };
        let beat = time * bpm / 60.0;
        let want = match input(i, 4).control() {
            Some(v) if v.is_finite() => count(v.round(), CLIPS),
            _ => count(pv(p, 0).round(), CLIPS),
        };
        if self.asked != Some(want) {
            self.asked = Some(want);
            if want != self.playing || self.pending.is_some() {
                self.pending = Some((want, launch_beat(beat, count(pv(p, 1).round(), 2), pv(p, 2))));
            }
        }
        if let Some((n, at)) = self.pending
            && beat >= at - 1.0e-9
        {
            self.from = Some((self.playing, at));
            self.playing = n;
            self.pending = None;
        }
        let fade = pv(p, 3).clamp(0.0, 16.0);
        let t = match self.from {
            Some((_, began)) if fade > 0.0 => ((beat - began) / fade).clamp(0.0, 1.0) as f32,
            _ => 1.0,
        };
        if t >= 1.0 {
            self.from = None;
        }
        let out = match self.from {
            Some((from, _)) => mix(clip(i, from), clip(i, self.playing), t),
            None => clip(i, self.playing).map_or(Value::None, |c| Value::Texture(Arc::clone(c))),
        };
        set(o, 0, out);
        set(o, 1, Value::Control(self.playing as f64));
        set(o, 2, Value::Control(beat.rem_euclid(pv(p, 2).clamp(1.0, 16.0))));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tex(v: f32) -> Value {
        Value::Texture(Arc::new(Image::filled(4, 4, [v, v, v, 1.0])))
    }

    fn at(t: f64) -> Cx {
        Cx { sample_rate: 48_000.0, frame_rate: 60.0, bpm: 120.0, time: t, dt: 1.0 / 60.0, frames: 0 }
    }

    #[test]
    fn launches_wait_for_the_beat_or_the_bar() {
        assert_eq!(launch_beat(2.3, 0, 4.0), 2.3);
        assert_eq!(launch_beat(2.3, 1, 4.0), 3.0);
        assert_eq!(launch_beat(2.3, 2, 4.0), 4.0);
        assert_eq!(launch_beat(4.0, 2, 4.0), 4.0);
    }

    #[test]
    fn a_launched_clip_starts_on_the_next_beat_and_fades_in() {
        let mut d = make(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        let mut o = vec![Value::None; 3];
        // clip 1, on the next beat, no fade
        let mut p = [1.0, 1.0, 4.0, 0.0];
        assert_eq!(step(d.as_mut(), &mut o, &p, 0.0, None), Some(0.0), "clip 1 starts at beat 0");
        // ask for clip 2 at 120 BPM a little after beat 0: it waits for beat 1 (0.5 s)
        assert_eq!(step(d.as_mut(), &mut o, &p, 0.1, Some(2.0)), Some(0.0));
        assert_eq!(step(d.as_mut(), &mut o, &p, 0.45, Some(2.0)), Some(0.0));
        assert_eq!(step(d.as_mut(), &mut o, &p, 0.5, Some(2.0)), Some(1.0));
        assert_eq!(o[1], Value::Control(2.0));
        // back to clip 1 with a two-beat fade on the next beat (1.0 s): half way at 1.5 s
        p[3] = 2.0;
        step(d.as_mut(), &mut o, &p, 0.6, Some(1.0));
        let mid = step(d.as_mut(), &mut o, &p, 1.5, Some(1.0)).unwrap();
        assert!((mid - 0.5).abs() < 0.01, "{mid}");
        assert_eq!(step(d.as_mut(), &mut o, &p, 2.1, Some(1.0)), Some(0.0));
        // stopped shows nothing
        step(d.as_mut(), &mut o, &p, 2.2, Some(0.0));
        p[3] = 0.0;
        assert_eq!(step(d.as_mut(), &mut o, &p, 3.6, Some(0.0)), None);
    }

    /// One tick with clips 1 (black) and 2 (white) and an optional launch; the picture's level.
    fn step(d: &mut dyn Processor, o: &mut [Value], p: &[f64], t: f64, launch: Option<f64>) -> Option<f32> {
        let v = [tex(0.0), tex(1.0), Value::None, Value::None, launch.map_or(Value::None, Value::Control)];
        let r: Vec<&Value> = v.iter().collect();
        d.process(&at(t), p, &r, o);
        o[0].texture().map(|t| t.mean()[0])
    }
}
