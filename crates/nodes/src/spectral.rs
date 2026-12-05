//! Spectral nodes on the audio clock: analysis (spectrum and centroid), a spectral noise gate and
//! a spectral freeze built on one short-time Fourier transform (Hann window, 75 % overlap,
//! overlap-add), and YIN pitch detection.

use std::collections::VecDeque;
use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::fft::{Fft, hann};
use crate::{Cx, Family, NodeDef, Place, Processor, Rng, Setup, Spectrum, Value, audio_out, ctl, finite, input, pv, set};

const fn place() -> Place {
    Place { family: Family::Spectral, workspace: Workspace::Spectral, clock: Clock::Audio }
}

pub(crate) const SIZES: &[&str] = &["256", "512", "1024", "2048", "4096"];

pub(crate) fn size_of(choice: f64) -> usize {
    256 << crate::count(choice, 4)
}

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "spectral.analyze",
            "Analyse",
            place(),
            "The signal's spectrum, for viewers and spectral control, and its brightness (centroid).",
            analyze,
        )
        .i("in", K::Audio)
        .o("spectrum", K::Spectrum)
        .o("centroid", K::Control)
        .c("size", "FFT size", 2, SIZES),
    );
    v.push(
        NodeDef::new("spectral.gate", "Spectral Gate", place(), "Turns down every frequency bin below a threshold: broadband noise reduction.", gate)
            .i("in", K::Audio)
            .o("out", K::Audio)
            .p("threshold", "Threshold (dB)", -50.0, -120.0, 0.0)
            .p("reduction", "Reduction (dB)", -30.0, -96.0, 0.0)
            .p("smooth", "Smoothing", 0.5, 0.0, 0.99)
            .c("size", "FFT size", 2, SIZES),
    );
    v.push(
        NodeDef::new("spectral.freeze", "Spectral Freeze", place(), "Holds the spectrum while frozen and resynthesises it as an endless pad.", freeze)
            .i("in", K::Audio)
            .i("freeze", K::Control)
            .o("out", K::Audio)
            .c("freeze", "Freeze", 0, &["Off", "On"])
            .p("mix", "Mix", 1.0, 0.0, 1.0)
            .c("size", "FFT size", 3, SIZES),
    );
    v.push(
        NodeDef::new("spectral.pitch", "Pitch Detect", place(), "Follows the pitch of a monophonic signal (YIN) and how clear it is.", pitch)
            .i("in", K::Audio)
            .o("freq", K::Control)
            .o("clarity", K::Control)
            .plog("min", "Lowest (Hz)", 60.0, 30.0, 1000.0)
            .plog("max", "Highest (Hz)", 1000.0, 100.0, 4000.0)
            .p("threshold", "Threshold", 0.15, 0.01, 0.5),
    );
    v.push(
        NodeDef::new(
            "spectral.delta",
            "Delta (Removed Sound)",
            place(),
            "Plays exactly what a process took away: the sound before it minus the sound after it. Align the sound before for a process that delays.",
            delta,
        )
        .i("before", K::Audio)
        .i("after", K::Audio)
        .o("out", K::Audio)
        .p("align", "Align before (samples)", 0.0, 0.0, 8192.0)
        .p("gain", "Gain (dB)", 0.0, -24.0, 24.0)
        .c("listen", "Listen to", 0, &["Removed", "After"]),
    );
}

// --- delta ---

/// What a process removed: the delayed sound before it, less the sound after it.
struct Delta {
    line: VecDeque<f32>,
}

fn delta(_: &Setup) -> Box<dyn Processor> {
    Box::new(Delta { line: VecDeque::new() })
}

impl Processor for Delta {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let align = (pv(p, 0).max(0.0) as usize).min(8192);
        let gain = 10f32.powf(pv(p, 1) as f32 / 20.0);
        let after_only = pv(p, 2) >= 0.5;
        let (before, after) = (input(i, 0).audio(), input(i, 1).audio());
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        while self.line.len() > align {
            self.line.pop_front();
        }
        for (k, out) in buf.iter_mut().enumerate() {
            self.line.push_back(before.and_then(|a| a.get(k)).copied().map_or(0.0, finite));
            let delayed = if self.line.len() > align { self.line.pop_front().unwrap_or(0.0) } else { 0.0 };
            let wet = after.and_then(|a| a.get(k)).copied().map_or(0.0, finite);
            *out = if after_only { wet } else { (delayed - wet) * gain };
        }
    }
}

/// Scales a bin so a unit sine reads 1 for this window and size (|X| = A·n/4).
fn norm(n: usize) -> f32 {
    4.0 / n as f32
}

/// A streaming STFT with overlap-add resynthesis; `frame` edits each frame's bins in place.
pub(crate) struct Stft {
    fft: Fft,
    win: Vec<f32>,
    hop: usize,
    frame: Vec<f32>,
    fresh: Vec<f32>,
    acc: Vec<f32>,
    out: VecDeque<f32>,
    re: Vec<f32>,
    im: Vec<f32>,
}

impl Stft {
    pub(crate) fn new(n: usize) -> Stft {
        let fft = Fft::new(n);
        let n = fft.len();
        Stft {
            win: hann(n),
            hop: n / 4,
            frame: vec![0.0; n],
            fresh: Vec::with_capacity(n),
            acc: vec![0.0; n],
            out: VecDeque::with_capacity(n * 2),
            re: vec![0.0; n],
            im: vec![0.0; n],
            fft,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.fft.len()
    }

    /// Feeds `input` and writes the same number of samples to `output`, about `len()` samples
    /// late.
    pub(crate) fn process(&mut self, input: Option<&[f32]>, output: &mut [f32], mut frame: impl FnMut(&mut [f32], &mut [f32])) {
        let n = self.len();
        // Hann² at 75 % overlap sums to 1.5.
        let gain = 1.0 / 1.5;
        for k in 0..output.len() {
            self.fresh.push(input.and_then(|s| s.get(k)).map_or(0.0, |s| finite(*s)));
            if self.fresh.len() >= self.hop {
                self.frame.copy_within(self.hop.., 0);
                let at = n - self.hop;
                if let (Some(dst), Some(src)) = (self.frame.get_mut(at..), self.fresh.get(..self.hop)) {
                    dst.copy_from_slice(src);
                }
                self.fresh.clear();
                for ((r, i), (x, w)) in self.re.iter_mut().zip(self.im.iter_mut()).zip(self.frame.iter().zip(&self.win)) {
                    *r = x * w;
                    *i = 0.0;
                }
                self.fft.run(&mut self.re, &mut self.im, false);
                frame(&mut self.re, &mut self.im);
                self.fft.run(&mut self.re, &mut self.im, true);
                for ((a, r), w) in self.acc.iter_mut().zip(&self.re).zip(&self.win) {
                    *a += finite(r * w * gain);
                }
                self.out.extend(self.acc.iter().take(self.hop).copied());
                self.acc.copy_within(self.hop.., 0);
                if let Some(tail) = self.acc.get_mut(at..) {
                    tail.fill(0.0);
                }
            }
        }
        for o in output.iter_mut() {
            *o = self.out.pop_front().unwrap_or(0.0);
        }
        // the queue never grows, whatever the block size does
        while self.out.len() > n * 2 {
            self.out.pop_front();
        }
    }
}

/// Keeps a real signal's spectrum Hermitian after editing the lower half.
pub(crate) fn mirror(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    for k in 1..n / 2 {
        let (r, i) = (re.get(k).copied().unwrap_or(0.0), im.get(k).copied().unwrap_or(0.0));
        if let (Some(a), Some(b)) = (re.get_mut(n - k), im.get_mut(n - k)) {
            *a = r;
            *b = -i;
        }
    }
}

// --- analysis ---

struct Analyze {
    fft: Fft,
    win: Vec<f32>,
    hist: Vec<f32>,
    re: Vec<f32>,
    im: Vec<f32>,
}

impl Analyze {
    fn sized(n: usize) -> Analyze {
        Analyze { fft: Fft::new(n), win: hann(n), hist: vec![0.0; n], re: vec![0.0; n], im: vec![0.0; n] }
    }
}

fn analyze(_: &Setup) -> Box<dyn Processor> {
    Box::new(Analyze::sized(1024))
}

/// Shifts `hist` left and appends the end of `src`.
fn push_history(hist: &mut [f32], src: &[f32]) {
    let n = hist.len();
    let take = src.len().min(n);
    hist.copy_within(take.., 0);
    if let (Some(dst), Some(s)) = (hist.get_mut(n - take..), src.get(src.len() - take..)) {
        for (d, x) in dst.iter_mut().zip(s) {
            *d = finite(*x);
        }
    }
}

impl Processor for Analyze {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let n = size_of(pv(p, 0));
        if self.fft.len() != n {
            *self = Analyze::sized(n);
        }
        if let Some(src) = input(i, 0).audio() {
            push_history(&mut self.hist, src);
        }
        for ((r, im), (x, w)) in self.re.iter_mut().zip(self.im.iter_mut()).zip(self.hist.iter().zip(&self.win)) {
            *r = x * w;
            *im = 0.0;
        }
        self.fft.run(&mut self.re, &mut self.im, false);
        let k = norm(n);
        let mags: Vec<f32> = self.re.iter().zip(&self.im).take(n / 2 + 1).map(|(a, b)| (a * a + b * b).sqrt() * k).collect();
        let (mut num, mut den) = (0.0f64, 0.0f64);
        for (b, m) in mags.iter().enumerate() {
            num += b as f64 * f64::from(*m);
            den += f64::from(*m);
        }
        let centroid = if den > 1e-9 { num / den * cx.sample_rate / n as f64 } else { 0.0 };
        set(o, 0, Value::Spectrum(Arc::new(Spectrum { sample_rate: cx.sample_rate, mags })));
        set(o, 1, Value::Control(centroid));
    }
}

// --- gate ---

struct Gate {
    stft: Stft,
    gains: Vec<f32>,
}

fn gate(_: &Setup) -> Box<dyn Processor> {
    Box::new(Gate { stft: Stft::new(1024), gains: vec![1.0; 1024] })
}

impl Processor for Gate {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let n = size_of(pv(p, 3));
        if self.stft.len() != n {
            *self = Gate { stft: Stft::new(n), gains: vec![1.0; n] };
        }
        let thr = 10f32.powf(pv(p, 0) as f32 / 20.0);
        let floor = 10f32.powf(pv(p, 1) as f32 / 20.0);
        let smooth = pv(p, 2) as f32;
        let k = norm(n);
        let gains = &mut self.gains;
        let src = input(i, 0).audio();
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        self.stft.process(src, buf, |re, im| {
            for (b, g) in gains.iter_mut().enumerate().take(n / 2 + 1) {
                let (r, m) = (re.get(b).copied().unwrap_or(0.0), im.get(b).copied().unwrap_or(0.0));
                let mag = (r * r + m * m).sqrt() * k;
                let target = if mag >= thr { 1.0 } else { floor };
                *g = target + (*g - target) * smooth;
                if let (Some(a), Some(c)) = (re.get_mut(b), im.get_mut(b)) {
                    *a *= *g;
                    *c *= *g;
                }
            }
            mirror(re, im);
        });
    }
}

// --- freeze ---

struct Freeze {
    stft: Stft,
    held: Vec<f32>,
    frozen: bool,
    rng: Rng,
}

fn freeze(s: &Setup) -> Box<dyn Processor> {
    Box::new(Freeze { stft: Stft::new(2048), held: vec![0.0; 2048], frozen: false, rng: Rng::new(s.seed ^ 0xf00) })
}

impl Processor for Freeze {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let n = size_of(pv(p, 2));
        if self.stft.len() != n {
            self.stft = Stft::new(n);
            self.held = vec![0.0; n];
        }
        let on = ctl(i, 1, pv(p, 0)) >= 0.5;
        let mix = pv(p, 1) as f32;
        let was = self.frozen;
        self.frozen = on;
        let (held, rng) = (&mut self.held, &mut self.rng);
        let src = input(i, 0).audio();
        let Some(buf) = audio_out(o, 0, cx.frames) else { return };
        self.stft.process(src, buf, |re, im| {
            for b in 0..=n / 2 {
                let (r, m) = (re.get(b).copied().unwrap_or(0.0), im.get(b).copied().unwrap_or(0.0));
                if !(on && was)
                    && let Some(h) = held.get_mut(b)
                {
                    *h = (r * r + m * m).sqrt();
                }
                if on {
                    let hm = held.get(b).copied().unwrap_or(0.0);
                    let (s, c) = (rng.unit() as f32 * std::f32::consts::TAU).sin_cos();
                    if let (Some(a), Some(d)) = (re.get_mut(b), im.get_mut(b)) {
                        *a = *a * (1.0 - mix) + hm * c * mix;
                        *d = *d * (1.0 - mix) + hm * s * mix;
                    }
                }
            }
            mirror(re, im);
        });
    }
}

// --- pitch ---

/// Samples between pitch estimates.
const PITCH_HOP: usize = 512;
/// The analysis window.
const PITCH_WIN: usize = 2048;

struct Pitch {
    hist: Vec<f32>,
    since: usize,
    freq: f64,
    clarity: f64,
    diff: Vec<f32>,
}

fn pitch(_: &Setup) -> Box<dyn Processor> {
    Box::new(Pitch { hist: vec![0.0; PITCH_WIN], since: 0, freq: 0.0, clarity: 0.0, diff: vec![0.0; PITCH_WIN / 2] })
}

/// One YIN estimate over `x`: the period in samples (with parabolic refinement) and its clarity,
/// or `None` when no lag in `min_lag..max_lag` dips under `threshold`.
fn yin(x: &[f32], d: &mut [f32], min_lag: usize, max_lag: usize, threshold: f32) -> Option<(f64, f64)> {
    let w = x.len() / 2;
    let max_lag = max_lag.min(w.saturating_sub(1)).min(d.len().saturating_sub(1));
    if min_lag + 2 >= max_lag {
        return None;
    }
    // difference function
    for (tau, dv) in d.iter_mut().enumerate().take(max_lag + 1) {
        *dv = x.iter().take(w).zip(x.iter().skip(tau)).map(|(a, b)| (a - b) * (a - b)).sum();
    }
    // cumulative mean normalized difference
    let mut run = 0.0f32;
    if let Some(d0) = d.first_mut() {
        *d0 = 1.0;
    }
    for (tau, v) in d.iter_mut().enumerate().take(max_lag + 1).skip(1) {
        run += *v;
        *v = if run > 0.0 { *v * tau as f32 / run } else { 1.0 };
    }
    let at = |k: usize| d.get(k).copied().unwrap_or(1.0);
    let mut tau = min_lag;
    while tau < max_lag {
        if at(tau) < threshold {
            while tau + 1 < max_lag && at(tau + 1) < at(tau) {
                tau += 1;
            }
            let (a, b, c) = (at(tau - 1), at(tau), at(tau + 1));
            let den = a - 2.0 * b + c;
            let shift = if den.abs() > 1e-9 { 0.5 * (a - c) / den } else { 0.0 };
            return Some((tau as f64 + f64::from(shift.clamp(-1.0, 1.0)), f64::from(1.0 - b).clamp(0.0, 1.0)));
        }
        tau += 1;
    }
    None
}

impl Processor for Pitch {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        if let Some(src) = input(i, 0).audio() {
            push_history(&mut self.hist, src);
            self.since += src.len();
        }
        if self.since >= PITCH_HOP {
            self.since = 0;
            let sr = cx.sample_rate;
            let (lo, hi) = (pv(p, 0).max(1.0), pv(p, 1).max(2.0));
            let min_lag = (sr / hi.max(lo)).max(2.0) as usize;
            let max_lag = (sr / lo.min(hi)) as usize;
            match yin(&self.hist, &mut self.diff, min_lag, max_lag, pv(p, 2) as f32) {
                Some((period, clarity)) if period > 0.0 => {
                    self.freq = sr / period;
                    self.clarity = clarity;
                }
                _ => self.clarity = 0.0,
            }
        }
        set(o, 0, Value::Control(self.freq));
        set(o, 1, Value::Control(self.clarity));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> Setup {
        Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 }
    }

    fn sine(f: f32, n: usize, start: usize, amp: f32) -> Vec<f32> {
        (start..start + n).map(|k| amp * (std::f32::consts::TAU * f * k as f32 / 48_000.0).sin()).collect()
    }

    fn energy(v: &Value) -> f64 {
        v.audio().map_or(0.0, |a| a.iter().map(|s| f64::from(s * s)).sum())
    }

    #[test]
    fn pitch_detection_finds_a_sine() {
        let mut p = pitch(&setup());
        let mut o = vec![Value::None, Value::None];
        for b in 0..40 {
            let block = Value::Audio(sine(220.0, 256, b * 256, 0.5));
            p.process(&Cx::at(0.0, 256.0 / 48_000.0, 256), &[60.0, 1000.0, 0.15], &[&block], &mut o);
        }
        let f = o[0].control().unwrap();
        assert!((f - 220.0).abs() < 2.0, "{f}");
        assert!(o[1].control().unwrap() > 0.8);
    }

    #[test]
    fn the_gate_keeps_a_loud_tone_and_removes_quiet_noise() {
        let (mut for_noise, mut for_tone) = (gate(&setup()), gate(&setup()));
        let params = [-40.0, -60.0, 0.0, 2.0];
        let mut rng = Rng::new(9);
        let (mut tone, mut noise, mut noise_in) = (0.0f64, 0.0f64, 0.0f64);
        for b in 0..200 {
            let quiet: Vec<f32> = (0..256).map(|_| rng.signed() as f32 * 0.001).collect();
            let loud = sine(1000.0, 256, b * 256, 0.5);
            let (q, l) = (Value::Audio(quiet), Value::Audio(loud));
            let mut o = vec![Value::None];
            for_noise.process(&Cx::at(0.0, 256.0 / 48_000.0, 256), &params, &[&q], &mut o);
            if b > 20 {
                noise += energy(&o[0]);
                noise_in += energy(&q);
            }
            for_tone.process(&Cx::at(0.0, 256.0 / 48_000.0, 256), &params, &[&l], &mut o);
            if b > 20 {
                tone += energy(&o[0]);
            }
        }
        assert!(noise < noise_in * 0.1, "noise {noise} vs {noise_in}");
        assert!(tone > 179.0 * 256.0 * 0.125 * 0.5, "tone {tone}");
    }

    #[test]
    fn the_delta_node_plays_what_a_process_removed_and_can_align_a_delay() {
        let x = sine(440.0, 256, 0, 0.5);
        let half: Vec<f32> = x.iter().map(|s| s * 0.5).collect();
        let mut d = delta(&setup());
        let mut o = vec![Value::None];
        let (before, after) = (Value::Audio(x.clone()), Value::Audio(half));
        d.process(&Cx::at(0.0, 256.0 / 48_000.0, 256), &[0.0, 0.0, 0.0], &[&before, &after], &mut o);
        let out = o[0].audio().unwrap();
        assert!(out.iter().zip(&x).all(|(r, s)| (r - s * 0.5).abs() < 1e-6), "half of the sound was removed");
        // a process that delays the sound by 3 samples removes nothing once the delay is aligned
        let mut delayed = vec![0.0f32; 3];
        delayed.extend(&x[..253]);
        let mut aligned = delta(&setup());
        let (b, a) = (Value::Audio(x.clone()), Value::Audio(delayed));
        aligned.process(&Cx::at(0.0, 256.0 / 48_000.0, 256), &[3.0, 0.0, 0.0], &[&b, &a], &mut o);
        assert!(energy(&o[0]) < 1e-9, "{}", energy(&o[0]));
        aligned.process(&Cx::at(0.0, 256.0 / 48_000.0, 256), &[0.0, 0.0, 1.0], &[&b, &a], &mut o);
        assert!(energy(&o[0]) > 1.0, "After passes the processed sound");
        let mut quiet = delta(&setup());
        quiet.process(&Cx::at(0.0, 256.0 / 48_000.0, 256), &[0.0, 0.0, 0.0], &[&Value::None, &Value::None], &mut o);
        assert_eq!(energy(&o[0]), 0.0);
    }

    #[test]
    fn the_analyser_sees_a_tone() {
        let mut a = analyze(&setup());
        let mut o = vec![Value::None, Value::None];
        for b in 0..8 {
            a.process(&Cx::at(0.0, 256.0 / 48_000.0, 256), &[2.0], &[&Value::Audio(sine(3000.0, 256, b * 256, 0.5))], &mut o);
        }
        let c = o[1].control().unwrap();
        assert!((c - 3000.0).abs() < 300.0, "{c}");
        let s = o[0].spectrum().unwrap();
        let peak = s.mags.iter().fold(0.0f32, |m, v| m.max(*v));
        assert!((peak - 0.5).abs() < 0.1, "{peak}");
    }
}
