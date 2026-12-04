//! Real-time versions for live input: denoise, dialogue isolation and harmonic/percussive
//! separation, one block at a time with a fixed latency of one transform.
//!
//! Everything is allocated when a processor is made; `process` never allocates, locks or waits,
//! so these can run on the audio clock (docs/SPEC.md §2). The noise floor is tracked causally by
//! minimum statistics over sub-windows (Martin 2001), the gain is the decision-directed Wiener
//! gain, and the live separation takes the harmonic part as the median of each bin over the last
//! frames and the percussive part as the median across neighbouring bins.

use crate::fft::{Fft, hann};
use crate::{at, clean};

/// A streaming STFT with overlap-add resynthesis, allocation-free after `new`.
pub struct Stream {
    fft: Fft,
    win: Vec<f32>,
    hop: usize,
    frame: Vec<f32>,
    fresh: Vec<f32>,
    acc: Vec<f32>,
    out: Vec<f32>,
    out_len: usize,
    re: Vec<f32>,
    im: Vec<f32>,
}

impl Stream {
    pub fn new(n: usize) -> Stream {
        let fft = Fft::new(n);
        let n = fft.len();
        Stream {
            win: hann(n),
            hop: n / 4,
            frame: vec![0.0; n],
            fresh: Vec::with_capacity(n),
            acc: vec![0.0; n],
            out: vec![0.0; n * 2],
            out_len: 0,
            re: vec![0.0; n],
            im: vec![0.0; n],
            fft,
        }
    }

    pub fn len(&self) -> usize {
        self.fft.len()
    }

    pub fn is_empty(&self) -> bool {
        self.fft.is_empty()
    }

    /// Feeds `input` (missing samples read silence) and writes as many samples to `output`, one
    /// transform late. `frame(re, im)` edits each frame's lower `len / 2 + 1` bins.
    pub fn process(&mut self, input: Option<&[f32]>, output: &mut [f32], mut frame: impl FnMut(&mut [f32], &mut [f32])) {
        let n = self.len();
        let gain = 1.0 / 1.5; // Hann² at 75 % overlap
        let mut written = 0usize;
        for k in 0..output.len() {
            if self.fresh.len() < self.fresh.capacity() {
                self.fresh.push(input.and_then(|s| s.get(k)).map_or(0.0, |s| clean(*s)));
            }
            if self.fresh.len() >= self.hop {
                self.frame.copy_within(self.hop.., 0);
                let at_ = n - self.hop;
                if let (Some(dst), Some(src)) = (self.frame.get_mut(at_..), self.fresh.get(..self.hop)) {
                    dst.copy_from_slice(src);
                }
                self.fresh.clear();
                for ((r, i), (x, w)) in self.re.iter_mut().zip(self.im.iter_mut()).zip(self.frame.iter().zip(&self.win)) {
                    *r = x * w;
                    *i = 0.0;
                }
                self.fft.run(&mut self.re, &mut self.im, false);
                frame(&mut self.re, &mut self.im);
                for b in 1..n / 2 {
                    let (r, i) = (at(&self.re, b), at(&self.im, b));
                    if let (Some(a), Some(c)) = (self.re.get_mut(n - b), self.im.get_mut(n - b)) {
                        *a = r;
                        *c = -i;
                    }
                }
                self.fft.run(&mut self.re, &mut self.im, true);
                for ((a, r), w) in self.acc.iter_mut().zip(&self.re).zip(&self.win) {
                    *a += clean(r * w * gain);
                }
                // move one hop of finished output into the queue (dropping the oldest if full)
                if self.out_len + self.hop > self.out.len() {
                    let drop = self.out_len + self.hop - self.out.len();
                    self.out.copy_within(drop.min(self.out_len)..self.out_len, 0);
                    self.out_len -= drop.min(self.out_len);
                }
                for j in 0..self.hop {
                    if let Some(o) = self.out.get_mut(self.out_len + j) {
                        *o = at(&self.acc, j);
                    }
                }
                self.out_len += self.hop;
                self.acc.copy_within(self.hop.., 0);
                if let Some(tail) = self.acc.get_mut(at_..) {
                    tail.fill(0.0);
                }
            }
            // emit one sample per input sample once the queue has it
            if let Some(o) = output.get_mut(k) {
                if written < self.out_len {
                    *o = at(&self.out, written);
                    written += 1;
                } else {
                    *o = 0.0;
                }
            }
        }
        // drop what was emitted
        self.out.copy_within(written..self.out_len, 0);
        self.out_len -= written;
    }
}

/// Causal minimum statistics: the minimum of the smoothed power over `U` sub-windows of `V`
/// frames each, per bin.
struct Floor {
    smooth: Vec<f32>,
    sub_min: Vec<f32>,
    mins: Vec<f32>, // U × bins ring
    slot: usize,
    count: usize,
    floor: Vec<f32>,
    started: bool,
}

const U: usize = 8;
const V: usize = 12;

impl Floor {
    fn new(bins: usize) -> Floor {
        Floor {
            smooth: vec![0.0; bins],
            sub_min: vec![f32::MAX; bins],
            mins: vec![f32::MAX; U * bins],
            slot: 0,
            count: 0,
            floor: vec![1e-12; bins],
            started: false,
        }
    }

    fn update(&mut self, power: impl Fn(usize) -> f32) {
        let bins = self.smooth.len();
        for k in 0..bins {
            let p = power(k);
            let s = &mut self.smooth[k];
            *s = if self.started { 0.85 * *s + 0.15 * p } else { p };
            self.sub_min[k] = self.sub_min[k].min(*s);
        }
        self.started = true;
        self.count += 1;
        if self.count >= V {
            self.count = 0;
            for k in 0..bins {
                if let Some(m) = self.mins.get_mut(self.slot * bins + k) {
                    *m = self.sub_min[k];
                }
                self.sub_min[k] = f32::MAX;
            }
            self.slot = (self.slot + 1) % U;
        }
        for k in 0..bins {
            let mut m = self.sub_min[k];
            for u in 0..U {
                m = m.min(at(&self.mins, u * bins + k));
            }
            self.floor[k] = if m < f32::MAX { m * 1.6 + 1e-12 } else { self.smooth[k] + 1e-12 };
        }
    }
}

/// Live denoise and dialogue isolation.
pub struct Denoise {
    stream: Stream,
    floor: Floor,
    prev_g: Vec<f32>,
    prev_gamma: Vec<f32>,
    sample_rate: f32,
}

impl Denoise {
    pub fn new(sample_rate: f64) -> Denoise {
        let sr = if sample_rate.is_finite() { sample_rate.clamp(8000.0, 384_000.0) } else { 48_000.0 };
        let n = ((sr * 0.032) as usize).next_power_of_two();
        let s = Stream::new(n);
        let bins = s.len() / 2 + 1;
        Denoise { stream: s, floor: Floor::new(bins), prev_g: vec![1.0; bins], prev_gamma: vec![1.0; bins], sample_rate: sr as f32 }
    }

    /// The latency in samples.
    pub fn latency(&self) -> usize {
        self.stream.len()
    }

    /// `reduction` 0..1 (how much of the noise goes); `voice` keeps only the speech band and
    /// turns down frames without speech (dialogue isolation).
    pub fn process(&mut self, input: Option<&[f32]>, output: &mut [f32], reduction: f32, voice: bool) {
        let r = if reduction.is_finite() { reduction.clamp(0.0, 1.0) } else { 1.0 };
        let n = self.stream.len();
        let bins = n / 2 + 1;
        let bin_hz = self.sample_rate / n as f32;
        let (floor, pg, pgam) = (&mut self.floor, &mut self.prev_g, &mut self.prev_gamma);
        self.stream.process(input, output, |re, im| {
            floor.update(|k| at(re, k).powi(2) + at(im, k).powi(2));
            let (lo, hi) = ((300.0 / bin_hz) as usize, ((3400.0 / bin_hz) as usize).max(1));
            // speech is present when the voice band holds clearly more power than its floor (a
            // power ratio, so a few strong partials count as much as broadband energy)
            let (mut power, mut noise) = (0.0f32, 0.0f32);
            for (k, f) in floor.floor.iter().enumerate().take(hi.min(bins)).skip(lo) {
                power += at(re, k).powi(2) + at(im, k).powi(2);
                noise += f;
            }
            let speech = power > noise * 2.0;
            for k in 0..bins {
                let p = at(re, k).powi(2) + at(im, k).powi(2);
                let gamma = (p / floor.floor[k]).min(1e6);
                let xi = (0.98 * pg[k] * pg[k] * pgam[k] + 0.02 * (gamma - 1.0).max(0.0)).max(1e-3);
                let mut g = xi / (1.0 + xi);
                pg[k] = g;
                pgam[k] = gamma;
                if voice {
                    let f = k as f32 * bin_hz;
                    if !(70.0..=10_000.0).contains(&f) {
                        g *= 0.2;
                    }
                    if !speech {
                        g *= 0.3;
                    }
                }
                let g = 1.0 - r + r * g;
                if let (Some(a), Some(b)) = (re.get_mut(k), im.get_mut(k)) {
                    *a *= g;
                    *b *= g;
                }
            }
        });
    }
}

/// Live harmonic/percussive separation.
pub struct Split {
    harm: Stream,
    perc: Stream,
    hist: Vec<f32>, // H × bins ring of magnitudes
    slot: usize,
    scratch: Vec<f32>,
    mask: Vec<f32>,
    passthrough: Vec<f32>,
}

const H: usize = 9;

impl Split {
    pub fn new(sample_rate: f64) -> Split {
        let sr = if sample_rate.is_finite() { sample_rate.clamp(8000.0, 384_000.0) } else { 48_000.0 };
        let n = ((sr * 0.043) as usize).next_power_of_two();
        let harm = Stream::new(n);
        let bins = harm.len() / 2 + 1;
        Split {
            perc: Stream::new(n),
            harm,
            hist: vec![0.0; H * bins],
            slot: 0,
            scratch: Vec::with_capacity(H.max(17)),
            mask: vec![0.5; bins],
            passthrough: vec![0.0; 4096],
        }
    }

    pub fn latency(&self) -> usize {
        self.harm.len()
    }

    /// Writes the harmonic part to `harmonic` and the percussive part to `percussive` (both as
    /// long as `harmonic`; they sum to the input, delayed).
    pub fn process(&mut self, input: Option<&[f32]>, harmonic: &mut [f32], percussive: &mut [f32]) {
        const CHUNK: usize = 4096;
        let len = harmonic.len().min(percussive.len());
        let mut at_ = 0;
        while at_ < len {
            let end = (at_ + CHUNK).min(len);
            let inp = input.map(|s| s.get(at_..end.min(s.len())).unwrap_or_default());
            if let (Some(h), Some(p)) = (harmonic.get_mut(at_..end), percussive.get_mut(at_..end)) {
                self.chunk(inp, h, p);
            }
            at_ = end;
        }
    }

    fn chunk(&mut self, input: Option<&[f32]>, harmonic: &mut [f32], percussive: &mut [f32]) {
        let n = self.harm.len();
        let bins = n / 2 + 1;
        let (hist, slot, scratch, mask) = (&mut self.hist, &mut self.slot, &mut self.scratch, &mut self.mask);
        self.harm.process(input, harmonic, |re, im| {
            for k in 0..bins {
                if let Some(h) = hist.get_mut(*slot * bins + k) {
                    *h = (at(re, k).powi(2) + at(im, k).powi(2)).sqrt();
                }
            }
            for (k, mk) in mask.iter_mut().enumerate().take(bins) {
                scratch.clear();
                for u in 0..H {
                    scratch.push(at(hist, u * bins + k));
                }
                let hm = crate::median(scratch);
                scratch.clear();
                for q in k.saturating_sub(8)..(k + 9).min(bins) {
                    scratch.push(at(hist, *slot * bins + q));
                }
                let pm = crate::median(scratch);
                let m = if hm * hm + pm * pm > 1e-20 { hm * hm / (hm * hm + pm * pm) } else { 0.5 };
                *mk = m;
                if let (Some(a), Some(b)) = (re.get_mut(k), im.get_mut(k)) {
                    *a *= m;
                    *b *= m;
                }
            }
            *slot = (*slot + 1) % H;
        });
        // the percussive part is the delayed input minus the harmonic part
        let len = harmonic.len().min(percussive.len()).min(self.passthrough.len());
        let delayed = self.passthrough.get_mut(..len).unwrap_or_default();
        self.perc.process(input, delayed, |_, _| {});
        for ((p, d), h) in percussive.iter_mut().zip(delayed.iter()).zip(harmonic.iter()) {
            *p = clean(d - h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;

    #[test]
    fn the_stream_passes_audio_through_with_a_fixed_delay() {
        let x = noise(8192, 0.5, 1);
        let mut s = Stream::new(512);
        let mut y = vec![0.0f32; x.len()];
        for (a, b) in x.chunks(100).zip(y.chunks_mut(100)) {
            s.process(Some(a), b, |_, _| {});
        }
        // the delay is n - hop... find it by correlation
        let best = (0..1024).max_by(|a, b| corr(&x, &y[*a..]).total_cmp(&corr(&x, &y[*b..]))).unwrap();
        assert!(corr(&x[..6000], &y[best..best + 6000]) > 0.999, "{best}");
    }

    #[test]
    fn the_noise_floor_tracks_the_mean_power() {
        let mut f = Floor::new(4);
        let n = noise(4000, 1.0, 9);
        for t in 0..1000 {
            f.update(|k| n[t * 4 + k].powi(2) * 3.0);
        }
        // uniform ±1 squared has mean 1/3, so the power's mean is 1
        assert!(f.floor.iter().all(|v| (0.4..2.5).contains(v)), "{:?}", f.floor);
    }

    #[test]
    fn live_denoise_turns_hiss_down_and_keeps_a_tone() {
        let mut d = Denoise::new(48_000.0);
        let hiss = noise(192_000, 0.05, 2);
        let mut y = vec![0.0f32; hiss.len()];
        for (a, b) in hiss.chunks(256).zip(y.chunks_mut(256)) {
            d.process(Some(a), b, 1.0, false);
        }
        let (out, inp) = (crate::rms(&y[144_000..]), crate::rms(&hiss[144_000..]));
        assert!(out < inp * 0.3, "{out} vs {inp}");
        // speech-like bursts (a steady tone would be learned as background, as it should be)
        let mut d = Denoise::new(48_000.0);
        let tone = sine(500.0, 4.0, 0.5);
        let t: Vec<f32> = tone.iter().enumerate().zip(noise(192_000, 0.01, 3)).map(|((k, a), b)| if (k / 14_400) % 2 == 0 { a + b } else { b }).collect();
        let mut y = vec![0.0f32; t.len()];
        for (a, b) in t.chunks(256).zip(y.chunks_mut(256)) {
            d.process(Some(a), b, 1.0, true);
        }
        // the burst from 2.4 s to 2.7 s, allowing for the latency
        let lat = d.latency();
        let (out, inp) = (crate::rms(&y[115_200 + lat + 2400..129_600 + lat - 2400]), crate::rms(&t[115_200 + 2400..129_600 - 2400]));
        assert!(out > inp * 0.7, "{out} vs {inp}");
    }

    #[test]
    fn live_split_sums_back_and_separates() {
        let tone_x = sine(440.0, 2.0, 0.4);
        let mut x = tone_x.clone();
        for c in (0..x.len()).step_by(12_000) {
            for (i, v) in noise(200, 0.9, c as u64).iter().enumerate() {
                if let Some(s) = x.get_mut(c + 5000 + i) {
                    *s += v;
                }
            }
        }
        let mut s = Split::new(48_000.0);
        let (mut h, mut p) = (vec![0.0f32; x.len()], vec![0.0f32; x.len()]);
        for ((a, hb), pb) in x.chunks(128).zip(h.chunks_mut(128)).zip(p.chunks_mut(128)) {
            s.process(Some(a), hb, pb);
        }
        let sum: Vec<f32> = h.iter().zip(&p).map(|(a, b)| a + b).collect();
        let lat = (0..s.latency() * 2).max_by(|a, b| corr(&sum[*a..], &x).total_cmp(&corr(&sum[*b..], &x))).unwrap();
        assert!(corr(&sum[lat..], &x) > 0.99, "{}", corr(&sum[lat..], &x));
        assert!(corr(&h[lat..], &tone_x) > 0.9, "{}", corr(&h[lat..], &tone_x));
    }

    #[test]
    fn hostile_blocks() {
        let mut d = Denoise::new(f64::NAN);
        let mut y = vec![0.0f32; 5000];
        d.process(Some(&[f32::NAN; 5000]), &mut y, f32::NAN, true);
        d.process(None, &mut y, 1.0, false);
        assert!(y.iter().all(|v| v.is_finite()));
        let mut s = Split::new(0.0);
        let (mut h, mut p) = (vec![0.0f32; 100_000], vec![0.0f32; 10]);
        s.process(None, &mut h, &mut p);
    }
}
