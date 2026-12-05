//! Cross synthesis: one sound's spectral envelope imprinted on another. Each short-time frame of
//! the carrier is flattened by its own envelope and shaped by the modulator's (both smoothed over
//! neighbouring bins), so a synth pad can speak with a voice's formants or a noise take on a
//! drum's colour.

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::spectral::{SIZES, Stft, mirror, size_of};
use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, audio_out, ctl, input, pv};

/// Frames a block may hold before the carrier catches up (a block of 4096 at the smallest hop).
const RING: usize = 80;

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "spectral.cross",
            "Cross Synthesis",
            Place { family: Family::Spectral, workspace: Workspace::Spectral, clock: Clock::Audio },
            "Imprints the modulator's spectral envelope on the carrier: a pad that speaks with a voice's formants.",
            cross,
        )
        .i("carrier", K::Audio)
        .i("modulator", K::Audio)
        .i("amount", K::Control)
        .o("out", K::Audio)
        .p("amount", "Amount", 1.0, 0.0, 1.0)
        .p("smooth", "Envelope width (bins)", 8.0, 1.0, 64.0)
        .c("size", "FFT size", 2, SIZES),
    );
}

struct Cross {
    car: Stft,
    modu: Stft,
    /// The modulator's envelopes, one per frame, waiting for the carrier's frame.
    ring: Vec<Vec<f32>>,
    head: usize,
    count: usize,
    mags: Vec<f32>,
    env: Vec<f32>,
    sink: Vec<f32>,
}

impl Cross {
    fn sized(n: usize) -> Cross {
        let car = Stft::new(n);
        let bins = car.len() / 2 + 1;
        Cross {
            modu: Stft::new(n),
            ring: vec![vec![0.0; bins]; RING],
            head: 0,
            count: 0,
            mags: vec![0.0; bins],
            env: vec![0.0; bins],
            sink: Vec::with_capacity(4096),
            car,
        }
    }
}

fn cross(_: &Setup) -> Box<dyn Processor> {
    Box::new(Cross::sized(1024))
}

/// The moving average of `mags` over `±w` bins, into `env` (no allocation).
fn envelope(mags: &[f32], w: usize, env: &mut [f32]) {
    let n = mags.len();
    let mut sum = 0.0f32;
    let mut lo = 0usize;
    let mut hi = 0usize; // window is mags[lo..hi]
    for (k, e) in env.iter_mut().enumerate().take(n) {
        let (want_lo, want_hi) = (k.saturating_sub(w), (k + w + 1).min(n));
        while hi < want_hi {
            sum += mags.get(hi).copied().unwrap_or(0.0);
            hi += 1;
        }
        while lo < want_lo {
            sum -= mags.get(lo).copied().unwrap_or(0.0);
            lo += 1;
        }
        *e = (sum / (hi - lo).max(1) as f32).max(0.0);
    }
}

impl Processor for Cross {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let n = size_of(pv(p, 2));
        if self.car.len() != n {
            *self = Cross::sized(n);
        }
        let amount = ctl(i, 2, pv(p, 0)).clamp(0.0, 1.0) as f32;
        let w = (pv(p, 1).max(1.0) as usize).min(64);
        let frames = cx.frames.min(1 << 16);
        let bins = n / 2 + 1;
        // the modulator's frames first: keep each one's envelope
        self.sink.resize(frames, 0.0);
        let (ring, head, count, env) = (&mut self.ring, &mut self.head, &mut self.count, &mut self.env);
        let mags = &mut self.mags;
        self.modu.process(input(i, 1).audio(), &mut self.sink, |re, im| {
            for ((m, r), q) in mags.iter_mut().zip(re.iter()).zip(im.iter()) {
                *m = (r * r + q * q).sqrt();
            }
            envelope(mags, w, env);
            if let Some(slot) = ring.get_mut((*head + *count) % RING) {
                for (d, s) in slot.iter_mut().zip(env.iter()) {
                    *d = *s;
                }
            }
            if *count < RING {
                *count += 1;
            } else {
                *head = (*head + 1) % RING;
            }
        });
        let Some(out) = audio_out(o, 0, frames) else { return };
        let (ring, head, count, car_env, mags) = (&self.ring, &mut self.head, &mut self.count, &mut self.env, &mut self.mags);
        self.car.process(input(i, 0).audio(), out, |re, im| {
            let Some(target) = ring.get(*head).filter(|_| *count > 0) else { return };
            *head = (*head + 1) % RING;
            *count -= 1;
            for ((m, r), q) in mags.iter_mut().zip(re.iter()).zip(im.iter()) {
                *m = (r * r + q * q).sqrt();
            }
            envelope(mags, w, car_env);
            for (k, (r, q)) in re.iter_mut().zip(im.iter_mut()).enumerate().take(bins) {
                let (c, t) = (car_env.get(k).copied().unwrap_or(0.0), target.get(k).copied().unwrap_or(0.0));
                let g = if c > 1e-9 { (t / c).min(1000.0) } else { 0.0 };
                let g = 1.0 + (g - 1.0) * amount;
                *r *= g;
                *q *= g;
            }
            mirror(re, im);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Rng;
    use crate::fft::Fft;

    fn band_energy(x: &[f32], lo: f64, hi: f64) -> f64 {
        let n = 8192;
        let fft = Fft::new(n);
        let mut re: Vec<f32> = x.iter().rev().take(n).copied().collect();
        re.resize(n, 0.0);
        let mut im = vec![0.0; n];
        fft.run(&mut re, &mut im, false);
        (0..n / 2).filter(|k| (lo..hi).contains(&(*k as f64 * 48_000.0 / n as f64))).map(|k| f64::from(re[k] * re[k] + im[k] * im[k])).sum()
    }

    #[test]
    fn noise_takes_on_the_modulators_colour() {
        let mut node = cross(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        let mut rng = Rng::new(5);
        let block = 256;
        let mut out = Vec::new();
        let mut o = vec![Value::None];
        for b in 0..120 {
            let noise: Vec<f32> = (0..block).map(|_| rng.signed() as f32 * 0.3).collect();
            let tone: Vec<f32> = (0..block).map(|k| (std::f64::consts::TAU * 1000.0 * (b * block + k) as f64 / 48_000.0).sin() as f32 * 0.5).collect();
            let t = (b * block) as f64 / 48_000.0;
            node.process(&Cx::at(t, block as f64 / 48_000.0, block), &[1.0, 4.0, 2.0], &[&Value::Audio(noise), &Value::Audio(tone)], &mut o);
            out.extend_from_slice(o[0].audio().unwrap());
        }
        assert!(out.iter().all(|s| s.is_finite()));
        let near = band_energy(&out, 800.0, 1200.0);
        let far = band_energy(&out, 4000.0, 8000.0);
        assert!(near > far * 20.0, "{near} {far}");
    }
}
