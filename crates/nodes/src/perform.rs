//! Performance nodes: a beat looper that records and replays a stretch of sound locked to the
//! tempo, and an A/B crossfader with transition effects for textures.

use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::{Cx, Family, Image, NodeDef, Place, Processor, Setup, Value, audio_out, count, ctl, finite, input, pv, set};

/// The longest loop the beat looper holds, in seconds.
pub const MAX_LOOP_SECONDS: f64 = 16.0;

const LOOPER_MODES: &[&str] = &["Pass through", "Record", "Play", "Overdub"];
const TRANSITIONS: &[&str] = &["Mix", "Wipe across", "Wipe down", "Dissolve", "Through black", "Iris"];

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "audio.looper",
            "Beat Looper",
            Place { family: Family::Audio, workspace: Workspace::Live, clock: Clock::Audio },
            "Records a loop a set number of beats long, in time with the tempo, then plays or layers over it.",
            looper,
        )
        .i("in", K::Audio)
        .i("mode", K::Control)
        .o("out", K::Audio)
        .c("mode", "Mode", 0, LOOPER_MODES)
        .p("beats", "Length (beats)", 4.0, 0.0625, 64.0)
        .p("feedback", "Overdub keeps", 0.8, 0.0, 1.0)
        .p("mix", "Loop level", 1.0, 0.0, 2.0),
    );
    v.push(
        NodeDef::new(
            "texture.xfade",
            "Crossfader",
            Place { family: Family::Texture, workspace: Workspace::Live, clock: Clock::Render },
            "Fades from texture A to texture B with a transition: mix, wipes, dissolve, through black or iris.",
            xfade,
        )
        .i("a", K::Texture)
        .i("b", K::Texture)
        .i("position", K::Control)
        .o("out", K::Texture)
        .p("position", "Position (A to B)", 0.0, 0.0, 1.0)
        .c("transition", "Transition", 0, TRANSITIONS)
        .p("soft", "Edge softness", 0.05, 0.0, 1.0),
    );
}

// --- beat looper ---

struct Looper {
    buf: Vec<f32>,
    sr: f64,
}

fn looper(s: &Setup) -> Box<dyn Processor> {
    let sr = if s.sample_rate.is_finite() { s.sample_rate.clamp(8_000.0, 384_000.0) } else { 48_000.0 };
    // allocated once, here, never on the audio clock
    Box::new(Looper { buf: vec![0.0; (sr * MAX_LOOP_SECONDS) as usize], sr })
}

impl Processor for Looper {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let mode = count(ctl(i, 1, pv(p, 0)).round(), 3);
        let (keep, level) = (pv(p, 2) as f32, pv(p, 3) as f32);
        let len = ((pv(p, 1) * 60.0 / cx.bpm.clamp(1.0, 999.0)) * self.sr) as usize;
        let len = len.clamp(1, self.buf.len().max(1));
        let start = if cx.time.is_finite() { (cx.time.max(0.0) * self.sr).round() as u64 } else { 0 };
        let src = input(i, 0).audio();
        let Some(out) = audio_out(o, 0, cx.frames) else { return };
        for (k, d) in out.iter_mut().enumerate() {
            let x = src.and_then(|s| s.get(k)).copied().map_or(0.0, finite);
            // the loop position follows the transport, so it stays on the beat
            let at = ((start + k as u64) % len as u64) as usize;
            let Some(slot) = self.buf.get_mut(at) else { continue };
            *d = match mode {
                1 => {
                    *slot = x;
                    x
                }
                2 => finite(*slot * level),
                3 => {
                    *slot = finite(*slot * keep + x);
                    finite(*slot * level)
                }
                _ => x,
            };
        }
    }
}

// --- crossfader ---

struct Xfade;

fn xfade(_: &Setup) -> Box<dyn Processor> {
    Box::new(Xfade)
}

fn hash(k: usize) -> f32 {
    let mut h = (k as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    h ^= h >> 31;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 29;
    (h >> 40) as f32 / (1u64 << 24) as f32
}

/// How much of B shows at `(x, y)` (0..1 each) for transition `kind` at `t` with edge softness
/// `soft`.
fn mask(kind: usize, t: f32, soft: f32, x: f32, y: f32, k: usize) -> f32 {
    let edge = |d: f32| if soft <= 1e-6 { if d >= 0.0 { 1.0 } else { 0.0 } } else { (d / soft + 0.5).clamp(0.0, 1.0) };
    // A wipe's front runs from -soft to 1 + soft, so position 0 shows only A and 1 only B.
    let front = t * (1.0 + soft * 2.0) - soft;
    match kind {
        1 => edge(front - x),
        2 => edge(front - y),
        3 => edge(t - hash(k) * (1.0 - soft) - soft * 0.5),
        5 => {
            let r = ((x - 0.5).powi(2) + (y - 0.5).powi(2)).sqrt() / std::f32::consts::FRAC_1_SQRT_2;
            edge(front - r)
        }
        _ => t,
    }
}

/// Transition `kind` (an index into the Crossfader's transitions) from `a` to `b` at `t` (0..1)
/// with edge softness `soft`, as a new texture the size of `a` (or `b`).
pub(crate) fn transition(kind: usize, a: Option<&Arc<Image>>, b: Option<&Arc<Image>>, t: f32, soft: f32) -> Value {
    let kind = kind.min(TRANSITIONS.len() - 1);
    let (w, h) = match (a, b) {
        (Some(a), _) => (a.width, a.height),
        (None, Some(b)) => (b.width, b.height),
        (None, None) => (16, 16),
    };
    let clear = [0.0; 4];
    let mut img = Image::new(w, h);
    let (wf, hf) = (img.width as f32, img.height as f32);
    let width = img.width as usize;
    for (k, px) in img.px.iter_mut().enumerate() {
        let (x, y) = (((k % width) as f32 + 0.5) / wf, ((k / width) as f32 + 0.5) / hf);
        let pa = a.map_or(clear, |a| a.sample(x, y));
        let pb = b.map_or(clear, |b| b.sample(x, y));
        *px = if kind == 4 {
            // through black: A fades out over the first half, B in over the second
            let (c, s) = if t < 0.5 { (pa, 1.0 - t * 2.0) } else { (pb, t * 2.0 - 1.0) };
            [c[0] * s, c[1] * s, c[2] * s, c[3].max(if a.is_some() || b.is_some() { 1.0 } else { 0.0 })]
        } else {
            let m = mask(kind, t, soft, x, y, k);
            let mut out = [0.0; 4];
            for ((o, x), y) in out.iter_mut().zip(pa).zip(pb) {
                *o = x + (y - x) * m;
            }
            out
        };
    }
    Value::Texture(Arc::new(img))
}

/// The transitions' names, for nodes that offer them.
pub(crate) fn transitions() -> &'static [&'static str] {
    TRANSITIONS
}

impl Processor for Xfade {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let t = ctl(i, 2, pv(p, 0)).clamp(0.0, 1.0) as f32;
        let kind = count(pv(p, 1), TRANSITIONS.len() - 1);
        let soft = pv(p, 2).clamp(0.0, 1.0) as f32;
        set(o, 0, transition(kind, input(i, 0).texture(), input(i, 1).texture(), t, soft));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> Setup {
        Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 }
    }

    #[test]
    fn the_looper_replays_what_it_recorded_on_the_beat() {
        let mut l = looper(&setup());
        // one beat at 120 BPM is 0.5 s = 24 000 frames
        let p = |mode: f64| [mode, 1.0, 0.8, 1.0];
        let block = 480;
        let ramp: Vec<f32> = (0..block).map(|k| k as f32 / block as f32).collect();
        let mut o = vec![Value::None];
        let mut t = 0.0;
        let dt = block as f64 / 48_000.0;
        for _ in 0..50 {
            l.process(&Cx::at(t, dt, block), &p(1.0), &[&Value::Audio(ramp.clone())], &mut o);
            t += dt;
        }
        // half a second later, the loop is back at its start: playing gives the ramp again
        l.process(&Cx::at(t, dt, block), &p(2.0), &[&Value::Audio(vec![0.0; block])], &mut o);
        let got = o[0].audio().unwrap();
        assert!(got.iter().zip(&ramp).all(|(a, b)| (a - b).abs() < 1e-6));
        // overdub layers the input over the loop
        l.process(&Cx::at(t, dt, block), &p(3.0), &[&Value::Audio(vec![0.5; block])], &mut o);
        let got = o[0].audio().unwrap();
        assert!((got[block - 1] - (ramp[block - 1] * 0.8 + 0.5)).abs() < 1e-5);
        // the mode can follow a control input
        l.process(&Cx::at(t, dt, block), &p(2.0), &[&Value::Audio(vec![0.25; block]), &Value::Control(0.0)], &mut o);
        assert!(o[0].audio().unwrap().iter().all(|s| *s == 0.25), "pass through");
    }

    fn tex(c: f32) -> Value {
        Value::Texture(Arc::new(Image::filled(32, 16, [c, c, c, 1.0])))
    }

    #[test]
    fn every_transition_runs_from_a_to_b() {
        let (a, b) = (tex(0.0), tex(1.0));
        let mut x = xfade(&setup());
        for kind in 0..TRANSITIONS.len() {
            let mut means = Vec::new();
            for t in [0.0, 0.25, 0.5, 0.75, 1.0] {
                let mut o = vec![Value::None];
                x.process(&Cx::at(0.0, 0.016, 0), &[t, kind as f64, 0.05], &[&a, &b], &mut o);
                means.push(o[0].texture().unwrap().mean()[0]);
            }
            assert!(means[0] < 1e-3, "{kind}: position 0 is all A");
            assert!(means[4] > 0.999, "{kind}: position 1 is all B");
            if kind != 4 {
                assert!(means.windows(2).all(|w| w[1] >= w[0] - 1e-6), "{kind}: B grows: {means:?}");
            }
        }
        // a wipe halfway shows B on one side and A on the other
        let mut o = vec![Value::None];
        x.process(&Cx::at(0.0, 0.016, 0), &[0.5, 1.0, 0.0], &[&a, &b], &mut o);
        let img = o[0].texture().unwrap();
        assert!(img.get(2, 8)[0] > 0.99 && img.get(29, 8)[0] < 0.01, "B comes in from the left");
    }
}
