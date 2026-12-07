//! The further clip tools: fades, DC offset, peak normalising, reverse, phase rotation, and the
//! restoration set beyond the shared effects (rumble, wind, hiss, crackle, rustle, steady
//! tones, levelling, room tone, and learned rebuilding of a long missing stretch).
//!
//! Each works on the selection alone and keeps its length; the room-tone fill and the learned
//! rebuild also read the audio around the selection. Methods are the usual published ones:
//! Butterworth high-pass run forwards and backwards (zero phase), short-time spectral gains
//! against a per-bin percentile noise floor (Boll 1979; Martin 2001), median-absolute-deviation
//! outlier detection for crackle, and the phase rotation of the analytic signal.

use std::ops::Range;

use weavecraft_spectral::stft::Stft;

use super::{Group, ModuleDef, Param, Values, p, tool, val};
use crate::analysis::{clean, gain};

fn choice(key: &str, label: &str, choices: Vec<&'static str>) -> Param {
    let mut c = p(key, label, 0.0, (choices.len().max(1) - 1) as f64, 0.0, "");
    c.choices = choices;
    c
}

/// The tools of this file, in the order they are listed.
pub(super) fn defs() -> Vec<ModuleDef> {
    let shape = || choice("shape", "Shape", vec!["Linear", "Equal power", "S-curve"]);
    vec![
        tool("fade_in", "Fade In", "Fades the selection up from silence.", Group::Edit, vec![shape()]),
        tool("fade_out", "Fade Out", "Fades the selection down to silence.", Group::Edit, vec![shape()]),
        tool("peak_normalise", "Peak Normalise", "Sets the selection's highest peak to a level.", Group::Edit, vec![p("peak", "Peak", -40.0, 0.0, -1.0, "dB")]),
        tool("reverse", "Reverse", "Plays the selection backwards.", Group::Edit, Vec::new()),
        tool(
            "phase_rotate",
            "Phase Rotate",
            "Turns the phase of every frequency by the same angle: evens out a lopsided waveform for more headroom without changing the sound.",
            Group::Edit,
            vec![p("angle", "Angle", -180.0, 180.0, 90.0, "°")],
        ),
        tool(
            "dc_offset",
            "DC Offset",
            "Removes a constant offset and very slow drift from the waveform.",
            Group::Repair,
            vec![p("cutoff", "Below", 1.0, 20.0, 5.0, "Hz")],
        ),
        tool(
            "derumble",
            "De-rumble",
            "Takes out low rumble (traffic, handling, air conditioning) below a frequency, without phase shift.",
            Group::Repair,
            vec![p("cutoff", "Below", 20.0, 200.0, 70.0, "Hz"), choice("slope", "Slope", vec!["12 dB per octave", "24 dB per octave"])],
        ),
        tool(
            "dewind",
            "De-wind",
            "Turns down gusts of wind noise: low-frequency bursts well above the selection's usual low end.",
            Group::Repair,
            vec![p("cutoff", "Up to", 100.0, 800.0, 300.0, "Hz"), p("strength", "Strength", 0.0, 100.0, 80.0, "%")],
        ),
        tool(
            "dehiss",
            "De-hiss",
            "Turns down steady hiss above a frequency, measured from the selection's quietest moments.",
            Group::Repair,
            vec![p("from", "From", 500.0, 8_000.0, 2_000.0, "Hz"), p("reduction", "Reduction", 0.0, 40.0, 15.0, "dB")],
        ),
        tool(
            "decrackle",
            "De-crackle",
            "Finds the many small clicks of crackle and rebuilds the samples under them.",
            Group::Repair,
            vec![p("sensitivity", "Sensitivity", 1.0, 10.0, 5.0, "")],
        ),
        tool(
            "derustle",
            "De-rustle",
            "Turns down short bursts of clothing and handling rustle in the high frequencies.",
            Group::Repair,
            vec![p("threshold", "Above usual by", 3.0, 24.0, 8.0, "dB"), p("strength", "Strength", 0.0, 100.0, 80.0, "%")],
        ),
        tool(
            "detone",
            "De-tone",
            "Finds steady tones that stand out from the sound around them (whistles, buzz, feedback) and notches them.",
            Group::Repair,
            vec![p("threshold", "Stands out by", 6.0, 40.0, 15.0, "dB"), p("reduction", "Reduction", 0.0, 60.0, 30.0, "dB")],
        ),
        tool(
            "room_tone",
            "Room Tone Fill",
            "Replaces the selection with the room's own background, learned from the quietest moments around it.",
            Group::Repair,
            vec![p("level", "Level", -12.0, 12.0, 0.0, "dB")],
        ),
        tool(
            "rebuild",
            "Learned Rebuild",
            "Rebuilds a long missing or damaged stretch with a model learned from the sound around it.",
            Group::Repair,
            Vec::new(),
        ),
        tool(
            "leveler",
            "Leveller",
            "Rides the level of speech or music toward a target, like a careful hand on the fader.",
            Group::Tone,
            vec![
                p("target", "Target", -40.0, -6.0, -20.0, "dB"),
                p("range", "Most change", 0.0, 24.0, 9.0, "dB"),
                p("speed", "Speed", 50.0, 3_000.0, 400.0, "ms"),
            ],
        ),
    ]
}

/// How far around the selection the room-tone fill looks for quiet, in seconds.
const ROOM_CONTEXT: f64 = 15.0;

/// Runs tool `id` over `clip[range]`; `None` when `id` is not one of this file's tools.
pub(super) fn run(id: &str, v: &Values, clip: &[f32], range: Range<usize>, sr: u32) -> Option<Result<Vec<f32>, String>> {
    let x: Vec<f32> = clip.get(range.clone()).unwrap_or_default().iter().map(|s| clean(*s)).collect();
    let fs = f64::from(sr);
    Some(Ok(match id {
        "fade_in" => fade(&x, val(v, "shape"), true),
        "fade_out" => fade(&x, val(v, "shape"), false),
        "peak_normalise" => {
            let peak = x.iter().fold(0.0f32, |m, s| m.max(s.abs()));
            let g = if peak > 1e-9 { gain(val(v, "peak")) / peak } else { 1.0 };
            x.iter().map(|s| s * g).collect()
        }
        "reverse" => x.iter().rev().copied().collect(),
        "phase_rotate" => phase_rotate(&x, sr, val(v, "angle").to_radians() as f32),
        "dc_offset" => {
            let mean = x.iter().map(|s| f64::from(*s)).sum::<f64>() / x.len().max(1) as f64;
            let y: Vec<f32> = x.iter().map(|s| s - mean as f32).collect();
            highpass(&y, fs, val(v, "cutoff"), 1)
        }
        "derumble" => highpass(&x, fs, val(v, "cutoff"), if val(v, "slope") >= 0.5 { 2 } else { 1 }),
        "dewind" => suppress_bursts(&x, sr, (0.0, val(v, "cutoff")), 0.0, val(v, "strength") / 100.0, 2.0),
        "derustle" => suppress_bursts(&x, sr, (1_500.0, fs / 2.0), val(v, "threshold"), val(v, "strength") / 100.0, 0.5),
        "dehiss" => dehiss(&x, sr, val(v, "from"), val(v, "reduction")),
        "decrackle" => decrackle(&x, val(v, "sensitivity")),
        "detone" => detone(&x, sr, val(v, "threshold"), val(v, "reduction")),
        "leveler" => leveler(&x, fs, val(v, "target"), val(v, "range"), val(v, "speed")),
        "room_tone" => match room_tone(clip, range, sr, val(v, "level")) {
            Ok(y) => y,
            Err(e) => return Some(Err(e)),
        },
        "rebuild" => {
            let ctx = (weavecraft_spectral::learned::CONTEXT * fs) as usize;
            let a = range.start.saturating_sub(ctx);
            let b = (range.end + ctx).min(clip.len());
            let around = clip.get(a..b).unwrap_or_default();
            let models = crate::spectral_models::Models::installed();
            let gap = (range.start.saturating_sub(a), range.end.min(b).saturating_sub(a));
            match models.rebuild(around, sr, gap, &|| false) {
                Ok(y) => y.get(gap.0..gap.1).map(<[f32]>::to_vec).unwrap_or_else(|| x.clone()),
                Err(e) => return Some(Err(e)),
            }
        }
        _ => return None,
    }))
}

/// `x` faded in (or out) along `shape` (0 linear, 1 equal power, 2 S-curve).
fn fade(x: &[f32], shape: f64, up: bool) -> Vec<f32> {
    let n = x.len().max(1) as f32;
    x.iter()
        .enumerate()
        .map(|(i, s)| {
            let t = (i as f32 + 0.5) / n;
            let t = if up { t } else { 1.0 - t };
            let g = match shape.round() as i64 {
                1 => (t * std::f32::consts::FRAC_PI_2).sin(),
                2 => t * t * (3.0 - 2.0 * t),
                _ => t,
            };
            s * g
        })
        .collect()
}

/// `x` with every frequency's phase turned by `angle` (the real part of the analytic signal
/// times e^{iθ}), done on the short-time spectrum so any length works.
fn phase_rotate(x: &[f32], sr: u32, angle: f32) -> Vec<f32> {
    if x.is_empty() {
        return Vec::new();
    }
    let stft = Stft::for_rate(sr);
    let mut spec = stft.analyse(x);
    let (c, s) = (angle.cos(), angle.sin());
    for t in 0..spec.frames {
        // DC and the top bin have no phase to turn
        for k in 1..spec.bins.saturating_sub(1) {
            let Some(i) = spec.idx(t, k) else { continue };
            if let (Some(re), Some(im)) = (spec.re.get(i).copied(), spec.im.get(i).copied()) {
                if let Some(o) = spec.re.get_mut(i) {
                    *o = re * c - im * s;
                }
                if let Some(o) = spec.im.get_mut(i) {
                    *o = re * s + im * c;
                }
            }
        }
    }
    let mut y = stft.synthesise(&spec);
    y.resize(x.len(), 0.0);
    y
}

/// One second-order Butterworth high-pass section's coefficients (b0, b1, b2, a1, a2).
fn hp_coeffs(fs: f64, fc: f64) -> [f64; 5] {
    let fc = fc.clamp(1.0, fs * 0.45);
    let w = std::f64::consts::TAU * fc / fs;
    let (cw, alpha) = (w.cos(), w.sin() / std::f64::consts::SQRT_2);
    let a0 = 1.0 + alpha;
    [(1.0 + cw) / 2.0 / a0, -(1.0 + cw) / a0, (1.0 + cw) / 2.0 / a0, -2.0 * cw / a0, (1.0 - alpha) / a0]
}

fn biquad(x: &mut [f64], c: &[f64; 5]) {
    let [b0, b1, b2, a1, a2] = *c;
    let (mut x1, mut x2, mut y1, mut y2) = (0.0, 0.0, 0.0, 0.0);
    for s in x.iter_mut() {
        let y = b0 * *s + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
        (x2, x1, y2, y1) = (x1, *s, y1, y);
        *s = y;
    }
}

/// `x` high-passed at `fc` by `sections` Butterworth sections, run forwards and backwards so
/// nothing is delayed or phase-shifted.
fn highpass(x: &[f32], fs: f64, fc: f64, sections: usize) -> Vec<f32> {
    let c = hp_coeffs(fs, fc);
    let mut y: Vec<f64> = x.iter().map(|s| f64::from(*s)).collect();
    for _ in 0..sections {
        biquad(&mut y, &c);
        y.reverse();
        biquad(&mut y, &c);
        y.reverse();
    }
    y.iter().map(|s| clean(*s as f32)).collect()
}

/// The `q`-th quantile of `v` (reorders it).
fn quantile(v: &mut [f32], q: f64) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    let i = ((v.len() - 1) as f64 * q.clamp(0.0, 1.0)) as usize;
    v.select_nth_unstable_by(i, |a, b| a.total_cmp(b));
    v.get(i).copied().unwrap_or(0.0)
}

/// `x` with the band `lo`..`hi` Hz turned down in the frames where its energy rises more than
/// `threshold` dB above its running median (over `window` seconds), by up to that excess times
/// `strength`.
fn suppress_bursts(x: &[f32], sr: u32, (lo, hi): (f64, f64), threshold: f64, strength: f64, window: f64) -> Vec<f32> {
    if x.is_empty() {
        return Vec::new();
    }
    let stft = Stft::for_rate(sr);
    let spec = stft.analyse(x);
    let (frames, bins) = (spec.frames, spec.bins);
    let k0 = spec.bin(lo, sr);
    let k1 = spec.bin(hi, sr).max(k0 + 1).min(bins);
    let energy: Vec<f32> = (0..frames).map(|t| (k0..k1).map(|k| spec.mag(t, k).powi(2)).sum::<f32>() + 1e-12).collect();
    let half = ((window * f64::from(sr) / spec.hop.max(1) as f64) as usize / 2).max(2);
    let mut gains = vec![1.0f32; frames];
    for (t, g) in gains.iter_mut().enumerate() {
        let mut around: Vec<f32> = energy.get(t.saturating_sub(half)..(t + half + 1).min(frames)).unwrap_or_default().to_vec();
        let med = quantile(&mut around, 0.5);
        let excess = 10.0 * f64::from(energy.get(t).copied().unwrap_or(0.0) / med.max(1e-12)).log10() - threshold;
        if excess > 0.0 {
            *g = gain(-excess * strength.clamp(0.0, 1.0));
        }
    }
    // the lowest gain of three neighbouring frames, so a burst's edges go down too
    let smooth: Vec<f32> =
        (0..frames).map(|t| (t.saturating_sub(1)..(t + 2).min(frames)).map(|u| gains.get(u).copied().unwrap_or(1.0)).fold(1.0f32, f32::min)).collect();
    let mask: Vec<f32> = (0..frames * bins)
        .map(|i| {
            let (t, k) = (i / bins.max(1), i % bins.max(1));
            if (k0..k1).contains(&k) { smooth.get(t).copied().unwrap_or(1.0) } else { 1.0 }
        })
        .collect();
    let mut y = stft.synthesise(&spec.masked(&mask));
    y.resize(x.len(), 0.0);
    y
}

/// `x` with steady hiss above `from` Hz turned down by up to `reduction` dB: the floor of each
/// bin is its 10th percentile over the selection, and each bin gets a Wiener-like gain.
fn dehiss(x: &[f32], sr: u32, from: f64, reduction: f64) -> Vec<f32> {
    if x.is_empty() {
        return Vec::new();
    }
    let stft = Stft::for_rate(sr);
    let spec = stft.analyse(x);
    let (frames, bins) = (spec.frames, spec.bins);
    let k0 = spec.bin(from, sr);
    let floor_gain = gain(-reduction);
    let floors: Vec<f32> = (0..bins)
        .map(|k| {
            let mut col: Vec<f32> = (0..frames).map(|t| spec.mag(t, k)).collect();
            quantile(&mut col, 0.1)
        })
        .collect();
    let mask: Vec<f32> = (0..frames * bins)
        .map(|i| {
            let (t, k) = (i / bins.max(1), i % bins.max(1));
            if k < k0 {
                return 1.0;
            }
            let m = spec.mag(t, k).max(1e-12);
            // twice the floor: enough over-subtraction that the hiss between the peaks goes too
            let n = floors.get(k).copied().unwrap_or(0.0) * 2.0;
            (1.0 - (n / m).powi(2)).max(0.0).sqrt().max(floor_gain)
        })
        .collect();
    let mut y = stft.synthesise(&spec.masked(&mask));
    y.resize(x.len(), 0.0);
    y
}

/// `x` with crackle rebuilt: samples whose second difference stands out by more than a
/// multiple of the local median absolute deviation (fewer for a higher `sensitivity`) are
/// replaced by a straight line between the good samples on either side.
fn decrackle(x: &[f32], sensitivity: f64) -> Vec<f32> {
    const BLOCK: usize = 1024;
    let n = x.len();
    if n < 8 {
        return x.to_vec();
    }
    let at = |i: usize| x.get(i).copied().unwrap_or(0.0);
    let d: Vec<f32> = (0..n).map(|i| if i == 0 || i + 1 >= n { 0.0 } else { at(i - 1) - 2.0 * at(i) + at(i + 1) }).collect();
    let k = (12.0 - sensitivity) as f32;
    let mut bad = vec![false; n];
    for start in (0..n).step_by(BLOCK) {
        let end = (start + BLOCK).min(n);
        let mut abs: Vec<f32> = d.get(start..end).unwrap_or_default().iter().map(|v| v.abs()).collect();
        let mad = quantile(&mut abs, 0.5).max(1e-6);
        for i in start..end {
            if d.get(i).is_some_and(|v| v.abs() > k * mad * 1.4826) {
                // a crackle bends the wave one sample either side of its peak curvature
                for b in bad.iter_mut().take((i + 2).min(n)).skip(i.saturating_sub(1)) {
                    *b = true;
                }
            }
        }
    }
    let mut y = x.to_vec();
    let mut i = 0;
    while i < n {
        if !bad.get(i).copied().unwrap_or(false) {
            i += 1;
            continue;
        }
        let s = i;
        while i < n && bad.get(i).copied().unwrap_or(false) && i - s < 64 {
            i += 1;
        }
        let a = s.checked_sub(1).map_or(0.0, at);
        let b = if i < n { at(i) } else { a };
        let len = (i - s + 1) as f32;
        for (j, o) in y.iter_mut().enumerate().take(i).skip(s) {
            let t = (j - s + 1) as f32 / len;
            *o = a + (b - a) * t;
        }
    }
    y
}

/// `x` with steady tones that stand more than `threshold` dB above their neighbouring bins
/// (by the median over the selection) notched by `reduction` dB.
fn detone(x: &[f32], sr: u32, threshold: f64, reduction: f64) -> Vec<f32> {
    if x.is_empty() {
        return Vec::new();
    }
    let stft = Stft::for_rate(sr);
    let spec = stft.analyse(x);
    let (frames, bins) = (spec.frames, spec.bins);
    let med: Vec<f32> = (0..bins)
        .map(|k| {
            let mut col: Vec<f32> = (0..frames).map(|t| spec.mag(t, k)).collect();
            quantile(&mut col, 0.5) + 1e-9
        })
        .collect();
    let g = gain(-reduction);
    let tonal: Vec<bool> = (0..bins)
        .map(|k| {
            let mut around: Vec<f32> = (k.saturating_sub(8)..(k + 9).min(bins)).filter(|j| j.abs_diff(k) > 2).filter_map(|j| med.get(j).copied()).collect();
            let base = quantile(&mut around, 0.5).max(1e-9);
            k > 0 && 20.0 * f64::from(med.get(k).copied().unwrap_or(0.0) / base).log10() > threshold
        })
        .collect();
    // a tone's energy spreads over the neighbouring bins of the window
    let notch: Vec<bool> = (0..bins).map(|k| (k.saturating_sub(1)..(k + 2).min(bins)).any(|j| tonal.get(j).copied().unwrap_or(false))).collect();
    let mask: Vec<f32> = (0..frames * bins).map(|i| if notch.get(i % bins.max(1)).copied().unwrap_or(false) { g } else { 1.0 }).collect();
    let mut y = stft.synthesise(&spec.masked(&mask));
    y.resize(x.len(), 0.0);
    y
}

/// `x` brought toward `target` dB RMS, measured over a centred window of `speed` ms, changing
/// by at most `range` dB and leaving near-silence alone. It runs offline, so the window looks
/// both ways and the gain is smoothed forwards and backwards: no lag, no pumping ahead of a change.
fn leveler(x: &[f32], fs: f64, target: f64, range: f64, speed: f64) -> Vec<f32> {
    if x.is_empty() {
        return Vec::new();
    }
    let n = x.len();
    let half = ((speed.max(1.0) / 2000.0 * fs) as usize).max(1);
    let mut sums = Vec::with_capacity(n + 1);
    sums.push(0.0f64);
    for s in x {
        let last = sums.last().copied().unwrap_or(0.0);
        sums.push(last + f64::from(*s).powi(2));
    }
    let mut g: Vec<f64> = (0..n)
        .map(|i| {
            let (a, b) = (i.saturating_sub(half), (i + half + 1).min(n));
            let power = (sums.get(b).copied().unwrap_or(0.0) - sums.get(a).copied().unwrap_or(0.0)) / (b - a).max(1) as f64;
            let level = 10.0 * power.max(1e-12).log10();
            if level > target - 30.0 { (target - level).clamp(-range, range) } else { 0.0 }
        })
        .collect();
    let a = (-1.0 / (speed.max(1.0) / 4000.0 * fs)).exp();
    for _ in 0..2 {
        let mut state = g.first().copied().unwrap_or(0.0);
        for v in g.iter_mut() {
            state = a * state + (1.0 - a) * *v;
            *v = state;
        }
        g.reverse();
    }
    x.iter().zip(&g).map(|(s, d)| clean(s * gain(*d))).collect()
}

/// Room tone for `clip[range]`: noise shaped to the median spectrum of the quietest tenth of
/// the frames around the selection (outside it), at the level offset `level` dB.
fn room_tone(clip: &[f32], range: Range<usize>, sr: u32, level: f64) -> Result<Vec<f32>, String> {
    let len = range.len();
    if len == 0 {
        return Ok(Vec::new());
    }
    let ctx = (ROOM_CONTEXT * f64::from(sr)) as usize;
    let end = range.end.min(clip.len());
    let mut around: Vec<f32> = clip.get(range.start.saturating_sub(ctx)..range.start.min(end)).unwrap_or_default().to_vec();
    around.extend_from_slice(clip.get(end..(end + ctx).min(clip.len())).unwrap_or_default());
    let around: Vec<f32> = around.iter().map(|s| clean(*s)).collect();
    let stft = Stft::for_rate(sr);
    if around.len() < stft.n() * 2 {
        return Err("There is too little sound around the selection to learn the room tone from".into());
    }
    let spec = stft.analyse(&around);
    let (frames, bins) = (spec.frames, spec.bins);
    let mut energy: Vec<(f32, usize)> = (0..frames).map(|t| ((0..bins).map(|k| spec.mag(t, k).powi(2)).sum::<f32>(), t)).collect();
    energy.sort_by(|a, b| a.0.total_cmp(&b.0));
    let quiet: Vec<usize> = energy.iter().take((frames / 10).max(1)).map(|e| e.1).collect();
    let profile: Vec<f32> = (0..bins)
        .map(|k| {
            let mut col: Vec<f32> = quiet.iter().map(|t| spec.mag(*t, k)).collect();
            quantile(&mut col, 0.5)
        })
        .collect();
    // white noise, given the profile's magnitudes and kept phases
    let mut seed = 0x2545_F491_4F6C_DD1Du64 ^ len as u64;
    let noise: Vec<f32> = (0..len)
        .map(|_| {
            seed ^= seed >> 12;
            seed ^= seed << 25;
            seed ^= seed >> 27;
            ((seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0
        })
        .collect();
    let mut ns = stft.analyse(&noise);
    for t in 0..ns.frames {
        for k in 0..ns.bins {
            let Some(i) = ns.idx(t, k) else { continue };
            let want = profile.get(k).copied().unwrap_or(0.0) / ns.mag(t, k).max(1e-12);
            if let Some(o) = ns.re.get_mut(i) {
                *o *= want;
            }
            if let Some(o) = ns.im.get_mut(i) {
                *o *= want;
            }
        }
    }
    let mut y = stft.synthesise(&ns);
    y.resize(len, 0.0);
    // the shape comes from the spectrum, the level from the quiet frames themselves
    let hop = spec.hop.max(1);
    let (mut sum, mut count) = (0.0f64, 0usize);
    for t in &quiet {
        for v in around.get((t * hop).saturating_sub(hop / 2)..(t * hop + hop / 2).min(around.len())).unwrap_or_default() {
            sum += f64::from(*v).powi(2);
            count += 1;
        }
    }
    let want = (sum / count.max(1) as f64).sqrt();
    let have = (y.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / y.len().max(1) as f64).sqrt();
    let g = if have > 1e-12 { (want / have) as f32 * gain(level) } else { 0.0 };
    Ok(y.iter().map(|v| clean(v * g)).collect())
}

#[cfg(test)]
mod tests {
    use super::super::{Context, all, defaults, module, process, process_in};
    use super::*;

    const SR: f64 = 48_000.0;

    fn sine(secs: f64, hz: f32, amp: f32) -> Vec<f32> {
        (0..(secs * SR) as usize).map(|k| amp * (std::f32::consts::TAU * hz * k as f32 / SR as f32).sin()).collect()
    }

    fn noise(n: usize, amp: f32, seed: u64) -> Vec<f32> {
        let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        (0..n)
            .map(|_| {
                s ^= s >> 12;
                s ^= s << 25;
                s ^= s >> 27;
                amp * (((s.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64) * 2.0 - 1.0) as f32
            })
            .collect()
    }

    fn rms(x: &[f32]) -> f64 {
        (x.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / x.len().max(1) as f64).sqrt()
    }

    fn level_at(x: &[f32], hz: f32) -> f64 {
        let (mut c, mut s) = (0.0f64, 0.0f64);
        for (k, v) in x.iter().enumerate() {
            let ph = f64::from(std::f32::consts::TAU * hz) * k as f64 / SR;
            c += f64::from(*v) * ph.cos();
            s += f64::from(*v) * ph.sin();
        }
        2.0 * (c * c + s * s).sqrt() / x.len().max(1) as f64
    }

    fn run_tool(id: &str, set: &[(&str, f64)], x: &[f32]) -> Vec<f32> {
        let mut v = defaults(module(id).unwrap());
        for (k, x) in set {
            v.insert((*k).into(), *x);
        }
        process(id, &v, x, SR).unwrap().samples
    }

    #[test]
    fn the_module_list_reaches_fifty() {
        let repair = all().iter().filter(|m| m.group == Group::Repair).count();
        assert!(all().len() >= 50, "{} modules", all().len());
        assert!(repair >= 20, "{repair} repair modules");
        let mut ids: Vec<&str> = all().iter().map(|m| m.id.as_str()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), all().len(), "ids are unique");
    }

    #[test]
    fn fades_start_or_end_silent_and_reverse_twice_is_the_clip() {
        let x = sine(0.5, 440.0, 0.5);
        for shape in [0.0, 1.0, 2.0] {
            let i = run_tool("fade_in", &[("shape", shape)], &x);
            let o = run_tool("fade_out", &[("shape", shape)], &x);
            assert!(rms(&i[..2400]) < rms(&i[21_600..]), "fade in rises");
            assert!(rms(&o[..2400]) > rms(&o[21_600..]), "fade out falls");
        }
        assert_eq!(run_tool("reverse", &[], &run_tool("reverse", &[], &x)), x);
    }

    #[test]
    fn peak_normalise_and_phase_rotate_keep_the_sound_and_move_the_peak() {
        let x = sine(0.5, 300.0, 0.2);
        let y = run_tool("peak_normalise", &[("peak", -6.0)], &x);
        let peak = y.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!((peak - 0.501).abs() < 0.01, "{peak}");
        // a lopsided wave (a tone and its second harmonic peaking together) has a lower peak turned by 90°
        let lop: Vec<f32> = (0..48_000)
            .map(|k| {
                let ph = std::f32::consts::TAU * 200.0 * k as f32 / SR as f32;
                0.4 * ph.cos() + 0.3 * (2.0 * ph).cos()
            })
            .collect();
        let r = run_tool("phase_rotate", &[("angle", 90.0)], &lop);
        let pk = |v: &[f32]| v[4800..43_200].iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(pk(&r) < pk(&lop), "{} vs {}", pk(&r), pk(&lop));
        assert!((rms(&r[4800..43_200]) - rms(&lop[4800..43_200])).abs() < 0.02, "the level stays");
    }

    #[test]
    fn low_cuts_take_out_rumble_and_offset_and_keep_the_voice() {
        let x: Vec<f32> = sine(1.0, 30.0, 0.3).iter().zip(sine(1.0, 800.0, 0.3)).map(|(a, b)| a + b + 0.2).collect();
        for id in ["derumble", "dc_offset"] {
            let y = run_tool(id, &[], &x);
            let mid = &y[9600..38_400];
            assert!((mid.iter().sum::<f32>() / mid.len() as f32).abs() < 0.02, "{id}: no offset left");
            assert!((level_at(mid, 800.0) - 0.3).abs() < 0.03, "{id}: the voice stays");
        }
        assert!(level_at(&run_tool("derumble", &[], &x)[9600..38_400], 30.0) < 0.1, "rumble turned down");
    }

    #[test]
    fn bursts_hiss_tones_and_crackle_are_turned_down_and_the_tone_kept() {
        let base = sine(2.0, 1_000.0, 0.3);
        // a gust of low-passed noise a third of a second long
        let mut lp = 0.0f32;
        let gust: Vec<f32> = noise(96_000, 0.6, 3)
            .iter()
            .enumerate()
            .map(|(i, v)| {
                lp = 0.97 * lp + 0.03 * v;
                if (40_000..56_000).contains(&i) { lp * 4.0 } else { 0.0 }
            })
            .collect();
        let x: Vec<f32> = base.iter().zip(&gust).map(|(a, b)| a + b).collect();
        let y = run_tool("dewind", &[], &x);
        assert!(rms(&y[42_000..54_000]) < rms(&x[42_000..54_000]) * 0.9, "the gust is turned down");
        assert!((level_at(&y[4800..36_000], 1_000.0) - 0.3).abs() < 0.03, "outside the gust nothing changes");

        let hissy: Vec<f32> = base.iter().zip(noise(96_000, 0.05, 9)).map(|(a, b)| a + b).collect();
        let d = run_tool("dehiss", &[("from", 2_000.0), ("reduction", 20.0)], &hissy);
        let hiss_left: f64 = d.iter().zip(&base).map(|(a, b)| f64::from(a - b).powi(2)).sum();
        let hiss_was: f64 = hissy.iter().zip(&base).map(|(a, b)| f64::from(a - b).powi(2)).sum();
        assert!(hiss_left < hiss_was * 0.8, "hiss down: {hiss_left} vs {hiss_was}");

        let whistle: Vec<f32> = noise(96_000, 0.1, 5).iter().zip(sine(2.0, 3_000.0, 0.2)).map(|(a, b)| a + b).collect();
        let t = run_tool("detone", &[], &whistle);
        assert!(level_at(&t[4800..91_200], 3_000.0) < 0.2 * 0.3, "the whistle is notched");

        let mut cr = base.clone();
        for i in (1_000..90_000).step_by(3_001) {
            cr[i] += 0.5;
        }
        let c = run_tool("decrackle", &[], &cr);
        let err = |v: &[f32]| v.iter().zip(&base).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(err(&c) < err(&cr) * 0.5, "crackle fixed: {} vs {}", err(&c), err(&cr));
    }

    #[test]
    fn the_leveler_evens_a_loud_and_a_quiet_part() {
        let mut x = sine(2.0, 440.0, 0.5);
        for v in x.iter_mut().skip(48_000) {
            *v *= 0.1;
        }
        let y = run_tool("leveler", &[("target", -15.0), ("range", 12.0)], &x);
        let (a, b) = (rms(&y[24_000..48_000]), rms(&y[72_000..96_000]));
        let (a0, b0) = (rms(&x[24_000..48_000]), rms(&x[72_000..96_000]));
        assert!(a / b < a0 / b0 * 0.5, "the parts are closer: {} vs {}", a / b, a0 / b0);
    }

    #[test]
    fn room_tone_fill_sounds_like_the_room_and_rebuild_fills_a_hole() {
        let room = noise(192_000, 0.02, 4);
        let tone = sine(4.0, 500.0, 0.3);
        let mut x: Vec<f32> = room.iter().zip(&tone).enumerate().map(|(i, (r, t))| if (48_000..96_000).contains(&i) { r + t } else { *r }).collect();
        x[120_000..144_000].fill(0.0);
        let p = process_in("room_tone", &Values::new(), &x, 120_000..144_000, SR, &Context::default()).unwrap();
        let (got, want) = (rms(&p.samples), rms(&room[0..40_000]));
        assert!(got > want * 0.5 && got < want * 2.0, "room level {got} vs {want}");

        let mut held = sine(3.0, 330.0, 0.3);
        held[60_000..76_800].fill(0.0);
        let r = process_in("rebuild", &Values::new(), &held, 60_000..76_800, SR, &Context::default()).unwrap();
        assert!(rms(&r.samples) > 0.1, "the hole is filled: {}", rms(&r.samples));
        assert!(level_at(&r.samples, 330.0) > 0.15, "with the note: {}", level_at(&r.samples, 330.0));
    }
}
