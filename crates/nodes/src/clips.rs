//! A clip deck: four picture clips on one layer, launched on the beat. A launch (from the clip
//! parameter, a Perform control, a link or the launch input) waits for the next beat or bar at
//! the document's tempo, then the new clip comes in over a set number of beats with a transition
//! (a mix, wipes, a dissolve, through black or an iris, as the Crossfader). A follow action
//! launches another clip by itself after a number of bars (stop, again, next, previous, first,
//! last, any other or any). Several decks stacked through Blend nodes are layers, each with its
//! blend mode.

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
        .p("fade", "Fade (beats)", 0.0, 0.0, 16.0)
        .c("transition", "Transition", 0, crate::perform::transitions())
        .p("soft", "Edge softness", 0.05, 0.0, 1.0)
        .c("follow", "Then", 0, FOLLOW)
        .p("follow_bars", "After (bars)", 4.0, 1.0, 64.0),
    );
}

/// What a clip does when it has played for its follow time.
pub const FOLLOW: &[&str] = &["Keep playing", "Stop", "Play again", "Next clip", "Previous clip", "First clip", "Last clip", "Any other clip", "Any clip"];

/// The clip a follow action `kind` launches after `playing`, among the clips with a picture
/// (`has`); `roll` (0..1) picks for the random ones. `None` keeps playing.
pub fn follow_target(kind: usize, playing: usize, has: [bool; CLIPS], roll: f64) -> Option<usize> {
    let wired: Vec<usize> = (1..=CLIPS).filter(|n| has.get(n - 1).copied().unwrap_or(false)).collect();
    let step = |dir: isize| -> usize {
        let mut n = playing;
        for _ in 0..CLIPS {
            n = ((n as isize - 1 + dir).rem_euclid(CLIPS as isize) + 1) as usize;
            if wired.contains(&n) {
                return n;
            }
        }
        playing
    };
    let pick = |from: &[usize]| -> usize {
        if from.is_empty() {
            return playing;
        }
        let k = ((roll.clamp(0.0, 0.999_999)) * from.len() as f64) as usize;
        from.get(k).copied().unwrap_or(playing)
    };
    match kind {
        1 => Some(0),
        2 => Some(playing),
        3 => Some(step(1)),
        4 => Some(step(-1)),
        5 => Some(wired.first().copied().unwrap_or(playing)),
        6 => Some(wired.last().copied().unwrap_or(playing)),
        7 => {
            let others: Vec<usize> = wired.iter().copied().filter(|n| *n != playing).collect();
            Some(pick(&others))
        }
        8 => Some(pick(&wired)),
        _ => None,
    }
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
    /// The beat the clip on screen started on, for its follow action.
    started: f64,
}

fn make(_: &Setup) -> Box<dyn Processor> {
    Box::new(Deck { playing: 0, from: None, pending: None, asked: None, started: 0.0 })
}

fn clip<'a>(i: &[&'a Value], n: usize) -> Option<&'a Arc<Image>> {
    if n == 0 { None } else { input(i, n - 1).texture() }
}

fn mix(kind: usize, soft: f32, a: Option<&Arc<Image>>, b: Option<&Arc<Image>>, t: f32) -> Value {
    match (a, b) {
        (_, Some(b)) if t >= 1.0 => Value::Texture(Arc::clone(b)),
        (_, None) if t >= 1.0 => Value::None,
        (None, None) => Value::None,
        _ => crate::perform::transition(kind, a, b, t, soft),
    }
}

/// A number from a beat, 0..1, for the random follow actions: the same beat gives the same pick.
fn roll(beat: f64) -> f64 {
    let mut h = (beat * 1000.0).to_bits().wrapping_mul(0x9E37_79B9_7F4A_7C15);
    h ^= h >> 31;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 29;
    (h >> 11) as f64 / (1u64 << 53) as f64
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
            self.started = at;
            self.pending = None;
        }
        // the follow action: after its bars, the clip on screen hands over by itself
        let bar = pv(p, 2).clamp(1.0, 16.0);
        let follow_at = self.started + pv(p, 7).clamp(1.0, 64.0) * bar;
        if self.playing > 0 && self.pending.is_none() && beat >= follow_at - 1.0e-9 {
            let has: [bool; CLIPS] = std::array::from_fn(|k| input(i, k).texture().is_some());
            match follow_target(count(pv(p, 6).round(), FOLLOW.len() - 1), self.playing, has, roll(follow_at)) {
                Some(n) => {
                    if n != self.playing {
                        self.from = Some((self.playing, follow_at));
                    }
                    self.playing = n;
                    self.started = follow_at;
                }
                None => self.started = follow_at,
            }
        }
        let fade = pv(p, 3).clamp(0.0, 16.0);
        let t = match self.from {
            Some((_, began)) if fade > 0.0 => ((beat - began) / fade).clamp(0.0, 1.0) as f32,
            _ => 1.0,
        };
        if t >= 1.0 {
            self.from = None;
        }
        let (kind, soft) = (count(pv(p, 4).round(), crate::perform::transitions().len() - 1), pv(p, 5).clamp(0.0, 1.0) as f32);
        let out = match self.from {
            Some((from, _)) => mix(kind, soft, clip(i, from), clip(i, self.playing), t),
            None => clip(i, self.playing).map_or(Value::None, |c| Value::Texture(Arc::clone(c))),
        };
        set(o, 0, out);
        set(o, 1, Value::Control(self.playing as f64));
        set(o, 2, Value::Control(beat.rem_euclid(bar)));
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
        let mut p = [1.0, 1.0, 4.0, 0.0, 0.0, 0.0, 0.0, 4.0];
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

    #[test]
    fn follow_actions_pick_among_the_clips_that_have_a_picture() {
        let has = [true, false, true, true];
        assert_eq!(follow_target(0, 1, has, 0.5), None, "keep playing");
        assert_eq!(follow_target(1, 1, has, 0.5), Some(0), "stop");
        assert_eq!(follow_target(3, 1, has, 0.5), Some(3), "next skips the empty clip 2");
        assert_eq!(follow_target(3, 4, has, 0.5), Some(1), "next wraps round");
        assert_eq!(follow_target(4, 1, has, 0.5), Some(4), "previous wraps round");
        assert_eq!(follow_target(6, 1, has, 0.5), Some(4));
        for r in [0.0, 0.3, 0.7, 0.999, f64::NAN] {
            let n = follow_target(7, 3, has, r).unwrap();
            assert!(n != 3 && has[n - 1], "any other: {n}");
        }
        assert_eq!(follow_target(7, 1, [true, false, false, false], 0.5), Some(1), "no other clip: the same");
    }

    #[test]
    fn a_clip_hands_over_by_its_follow_action_after_its_bars() {
        let mut d = make(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        let mut o = vec![Value::None; 3];
        // clip 1 at once, then "next clip" after one bar of four beats (2 s at 120 BPM)
        let p = [1.0, 0.0, 4.0, 0.0, 0.0, 0.0, 3.0, 1.0];
        assert_eq!(step(d.as_mut(), &mut o, &p, 0.0, None), Some(0.0));
        assert_eq!(step(d.as_mut(), &mut o, &p, 1.9, None), Some(0.0), "still clip 1");
        assert_eq!(step(d.as_mut(), &mut o, &p, 2.0, None), Some(1.0), "the bar is up: clip 2");
        assert_eq!(o[1], Value::Control(2.0));
        assert_eq!(step(d.as_mut(), &mut o, &p, 4.0, None), Some(0.0), "and back round to clip 1, the only other");
    }

    #[test]
    fn a_wipe_shows_both_clips_part_way() {
        let mut d = make(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        let mut o = vec![Value::None; 3];
        // clip 1, then clip 2 with a two-beat wipe across, no softness
        let mut p = [1.0, 0.0, 4.0, 2.0, 1.0, 0.0, 0.0, 4.0];
        step(d.as_mut(), &mut o, &p, 0.0, None);
        p[0] = 2.0;
        step(d.as_mut(), &mut o, &p, 1.0, None);
        step(d.as_mut(), &mut o, &p, 1.5, None);
        let img = o[0].texture().cloned().unwrap();
        let (left, right) = (img.sample(0.05, 0.5)[0], img.sample(0.95, 0.5)[0]);
        assert!(left > 0.9 && right < 0.1, "half way through a wipe: the new clip on the left only ({left}, {right})");
    }

    /// One tick with clips 1 (black) and 2 (white) and an optional launch; the picture's level.
    fn step(d: &mut dyn Processor, o: &mut [Value], p: &[f64], t: f64, launch: Option<f64>) -> Option<f32> {
        let v = [tex(0.0), tex(1.0), Value::None, Value::None, launch.map_or(Value::None, Value::Control)];
        let r: Vec<&Value> = v.iter().collect();
        d.process(&at(t), p, &r, o);
        o[0].texture().map(|t| t.mean()[0])
    }
}
