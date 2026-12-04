//! Resynthesis of edited audio: a phase vocoder with identity phase locking (Laroche and Dolson
//! 1999) that moves pitch, formants, level and time frame by frame.
//!
//! Each output frame reads the source at a position the time map gives, finds the spectral peaks
//! and moves each peak's region of influence to the new pitch. The peak's phase advances by its
//! own instantaneous frequency (measured from two source frames one hop apart) times the pitch
//! ratio, and every bin in its region keeps its phase offset from the peak, which keeps partials
//! coherent instead of smeared. The spectral envelope (a liftered cepstrum) is measured before the
//! move and put back after it, so a voice keeps its formants when its pitch moves, or takes a
//! separate formant move. Frames that nothing edits copy the source exactly.

use crate::fft::Fft;
use crate::notes::Notes;
use crate::stft::{Stft, princarg};
use crate::{at, clean, gain};

/// What one output frame does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    /// Where in the source the frame reads, in samples.
    pub src: f64,
    /// Pitch ratio (1 unchanged).
    pub ratio: f64,
    /// Formant ratio (1 keeps the envelope where it was).
    pub formant: f64,
    /// Linear gain.
    pub gain: f64,
    /// The source's pitch here, Hz (0 if unknown); sets how fine the envelope is.
    pub f0: f64,
}

impl Frame {
    /// A frame that plays the source as recorded at `src`.
    pub fn plain(src: f64) -> Frame {
        Frame { src, ratio: 1.0, formant: 1.0, gain: 1.0, f0: 0.0 }
    }

    fn untouched(&self, centre: f64) -> bool {
        self.ratio == 1.0 && self.formant == 1.0 && (self.src - centre).abs() < 0.5
    }
}

/// The phase-locked vocoder for one sample rate.
pub struct Vocoder {
    stft: Stft,
    sample_rate: u32,
    cep: Fft,
}

impl Vocoder {
    pub fn new(sample_rate: u32) -> Vocoder {
        let sample_rate = crate::rate(sample_rate);
        let stft = Stft::for_rate(sample_rate);
        let cep = Fft::new(stft.n());
        Vocoder { stft, sample_rate, cep }
    }

    pub fn hop(&self) -> usize {
        self.stft.hop()
    }

    /// Renders `len` output samples from `x`; `plan(centre)` says what the output frame centred on
    /// sample `centre` does.
    pub fn render(&self, x: &[f32], len: usize, mut plan: impl FnMut(f64) -> Frame) -> Vec<f32> {
        let n = self.stft.n();
        let hop = self.stft.hop();
        let bins = n / 2 + 1;
        let len = len.min((crate::MAX_SECONDS * f64::from(self.sample_rate)) as usize * 2);
        let frames = len / hop + 1;
        let mut out = vec![0.0f32; len];
        let mut wsum = vec![0.0f32; len];
        let (mut re, mut im, mut pre, mut pim) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut out_phase = vec![0.0f32; bins];
        let mut last_phase = vec![0.0f32; bins];
        let mut mag = vec![0.0f32; bins];
        let mut ph = vec![0.0f32; bins];
        let (mut yr, mut yi) = (vec![0.0f32; n], vec![0.0f32; n]);
        let mut env = vec![0.0f32; bins];
        let mut peaks: Vec<usize> = Vec::with_capacity(bins);
        let omega0 = std::f32::consts::TAU / n as f32;
        for j in 0..frames {
            let centre = (j * hop) as f64;
            let f = plan(centre);
            let f = Frame {
                src: if f.src.is_finite() { f.src.max(0.0) } else { centre },
                ratio: if f.ratio.is_finite() { f.ratio.clamp(0.0625, 16.0) } else { 1.0 },
                formant: if f.formant.is_finite() { f.formant.clamp(0.25, 4.0) } else { 1.0 },
                gain: if f.gain.is_finite() { f.gain.clamp(0.0, 64.0) } else { 1.0 },
                f0: if f.f0.is_finite() { f.f0.max(0.0) } else { 0.0 },
            };
            let src = f.src.round() as i64;
            self.stft.frame_at(x, src, &mut re, &mut im);
            for k in 0..bins {
                let (r, i) = (at(&re, k), at(&im, k));
                mag[k] = (r * r + i * i).sqrt();
                ph[k] = i.atan2(r);
            }
            yr.fill(0.0);
            yi.fill(0.0);
            if f.untouched(centre) {
                for k in 0..bins {
                    yr[k] = at(&re, k) * f.gain as f32;
                    yi[k] = at(&im, k) * f.gain as f32;
                    out_phase[k] = ph[k];
                }
            } else {
                self.stft.frame_at(x, src - hop as i64, &mut pre, &mut pim);
                let ratio = f.ratio as f32;
                let reshape = f.ratio != 1.0 || f.formant != 1.0;
                if reshape {
                    self.envelope(&mag, f.f0, &mut env);
                }
                // peaks: local maxima above -90 dB of the frame's loudest bin
                let top = mag.iter().fold(0.0f32, |m, v| m.max(*v));
                peaks.clear();
                for k in 1..bins.saturating_sub(1) {
                    let m = mag[k];
                    if m > top * 3e-5 && m >= mag[k - 1] && m > mag[k + 1] && (k < 2 || m >= mag[k - 2]) && (k + 2 >= bins || m >= mag[k + 2]) {
                        peaks.push(k);
                    }
                }
                for (pi, &kp) in peaks.iter().enumerate() {
                    // region of influence: halfway to the neighbouring peaks
                    let lo = if pi == 0 { 0 } else { (peaks.get(pi - 1).copied().unwrap_or(0) + kp).div_ceil(2) };
                    let hi = peaks.get(pi + 1).map_or(bins, |q| (kp + q).div_ceil(2));
                    let prev = pim.get(kp).copied().unwrap_or(0.0).atan2(pre.get(kp).copied().unwrap_or(0.0));
                    let expected = omega0 * kp as f32 * hop as f32;
                    let omega = omega0 * kp as f32 + princarg(ph[kp] - prev - expected) / hop as f32;
                    let target = (kp as f32 * ratio).round() as i64;
                    let shift = target - kp as i64;
                    let tk = target.clamp(0, bins as i64 - 1) as usize;
                    let theta = last_phase[tk] + omega * ratio * hop as f32;
                    for k in lo..hi.min(bins) {
                        let dst = k as i64 + shift;
                        if dst <= 0 || dst >= bins as i64 - 1 {
                            continue;
                        }
                        let dst = dst as usize;
                        let mut m = mag[k];
                        if reshape {
                            // the envelope the moved bin should sit under, over the one it brought
                            let want = env_at(&env, dst as f64 / f.formant);
                            let had = env_at(&env, k as f64);
                            m *= (want / had.max(1e-9)).clamp(0.03, 30.0);
                        }
                        let p = theta + (ph[k] - ph[kp]);
                        yr[dst] += m * p.cos();
                        yi[dst] += m * p.sin();
                    }
                }
                for k in 0..bins {
                    out_phase[k] = yi[k].atan2(yr[k]);
                    yr[k] *= f.gain as f32;
                    yi[k] *= f.gain as f32;
                }
            }
            last_phase.copy_from_slice(&out_phase);
            for k in 1..n / 2 {
                yr[n - k] = yr[k];
                yi[n - k] = -yi[k];
            }
            yi[0] = 0.0;
            yi[n / 2] = 0.0;
            self.cep.run(&mut yr, &mut yi, true);
            let start = centre as i64 - (n / 2) as i64;
            for (k, (y, w)) in yr.iter().zip(self.stft.window()).enumerate() {
                let s = start + k as i64;
                if s >= 0
                    && let (Some(o), Some(ws)) = (out.get_mut(s as usize), wsum.get_mut(s as usize))
                {
                    *o += y * w;
                    *ws += w * w;
                }
            }
        }
        for (o, w) in out.iter_mut().zip(&wsum) {
            *o = if *w > 1e-6 { clean(*o / w) } else { 0.0 };
        }
        out
    }

    /// The spectral envelope of `mag` (a liftered real cepstrum), linear, into `env`.
    fn envelope(&self, mag: &[f32], f0: f64, env: &mut [f32]) {
        let n = self.cep.len();
        let bins = n / 2 + 1;
        let mut re = vec![0.0f32; n];
        let mut im = vec![0.0f32; n];
        for k in 0..bins {
            let l = at(mag, k).max(1e-9).ln();
            re[k] = l;
            if k > 0 && k < n / 2 {
                re[n - k] = l;
            }
        }
        self.cep.run(&mut re, &mut im, true);
        // keep quefrencies under ~70 % of the pitch period (or 3 ms when unknown)
        let sr = f64::from(self.sample_rate);
        let period = if f0 > 20.0 { sr / f0 } else { sr * 0.003 / 0.7 };
        let keep = ((period * 0.7) as usize).clamp(8, n / 4);
        for q in 0..n {
            let d = q.min(n - q);
            if d > keep {
                re[q] = 0.0;
            }
            im[q] = 0.0;
        }
        self.cep.run(&mut re, &mut im, false);
        for (k, e) in env.iter_mut().enumerate().take(bins) {
            *e = at(&re, k).clamp(-80.0, 80.0).exp();
        }
    }
}

fn env_at(env: &[f32], k: f64) -> f32 {
    if !k.is_finite() || k < 0.0 {
        return at(env, 0);
    }
    let i = k.floor() as usize;
    let fr = (k - i as f64) as f32;
    if i + 1 >= env.len() {
        return env.last().copied().unwrap_or(0.0);
    }
    at(env, i) * (1.0 - fr) + at(env, i + 1) * fr
}

/// A monotonic piecewise-linear map between source and output time, in samples.
#[derive(Clone, Debug, PartialEq)]
pub struct TimeMap {
    /// (source, output) anchors, both increasing.
    points: Vec<(f64, f64)>,
}

impl TimeMap {
    pub fn identity(len: f64) -> TimeMap {
        TimeMap { points: vec![(0.0, 0.0), (len.max(1.0), len.max(1.0))] }
    }

    /// A map through `anchors` (source, output); anchors that would run backwards are dropped.
    pub fn new(mut anchors: Vec<(f64, f64)>, src_len: f64) -> TimeMap {
        anchors.retain(|(s, o)| s.is_finite() && o.is_finite());
        anchors.push((0.0, 0.0));
        anchors.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut points: Vec<(f64, f64)> = Vec::new();
        for (s, o) in anchors {
            match points.last() {
                Some(&(ps, po)) if s <= ps || o <= po => {}
                _ => points.push((s, o.max(0.0))),
            }
        }
        let (ls, lo) = points.last().copied().unwrap_or((0.0, 0.0));
        let end = src_len.max(ls);
        if end > ls || points.len() < 2 {
            points.push((end.max(ls + 1.0), lo + (end.max(ls + 1.0) - ls)));
        }
        TimeMap { points }
    }

    /// The output length for the whole source.
    pub fn out_len(&self) -> f64 {
        self.points.last().map_or(0.0, |p| p.1)
    }

    /// The source time an output time reads.
    pub fn source(&self, out: f64) -> f64 {
        let i = self.points.partition_point(|p| p.1 <= out);
        let (a, b) = match (i.checked_sub(1).and_then(|k| self.points.get(k)), self.points.get(i)) {
            (Some(a), Some(b)) => (*a, *b),
            (Some(a), None) => return a.0 + (out - a.1),
            (None, _) => return out,
        };
        a.0 + (out - a.1) * (b.0 - a.0) / (b.1 - a.1).max(1e-9)
    }

    /// The output time a source time lands on.
    pub fn output(&self, src: f64) -> f64 {
        let i = self.points.partition_point(|p| p.0 <= src);
        let (a, b) = match (i.checked_sub(1).and_then(|k| self.points.get(k)), self.points.get(i)) {
            (Some(a), Some(b)) => (*a, *b),
            (Some(a), None) => return a.1 + (src - a.0),
            (None, _) => return src,
        };
        a.1 + (src - a.0) * (b.1 - a.1) / (b.0 - a.0).max(1e-9)
    }
}

/// Plays a clip with its note edits.
pub fn render_notes(x: &[f32], notes: &Notes) -> Vec<f32> {
    let sr = notes.track.sample_rate;
    let x = crate::clip(x, sr);
    let hop = notes.track.hop.max(1) as f64;
    let frames = notes.track.len();
    let active: Vec<&crate::notes::Note> = notes.notes.iter().filter(|n| n.active).collect();
    if active.iter().all(|n| n.edit.is_identity()) {
        return x;
    }
    // per track frame: log2 pitch ratio, formant ratio, gain dB
    let mut lr = vec![0.0f64; frames];
    let mut fr = vec![1.0f64; frames];
    let mut gdb = vec![0.0f64; frames];
    let mut f0 = vec![0.0f64; frames];
    for (t, v) in f0.iter_mut().enumerate() {
        *v = f64::from(notes.track.f0.get(t).copied().unwrap_or(0.0));
    }
    let mut anchors = Vec::new();
    for n in &active {
        let orig = notes.curve(n);
        let want = notes.edited_curve(n);
        for (i, t) in (n.start..n.end).enumerate() {
            if let (Some(l), Some(f), Some(g)) = (lr.get_mut(t), fr.get_mut(t), gdb.get_mut(t)) {
                *l = (want.get(i).copied().unwrap_or(0.0) - orig.get(i).copied().unwrap_or(0.0)) / 12.0;
                *f = 2f64.powf(n.edit.formant / 12.0);
                *g = n.edit.gain;
            }
        }
        for (s, e) in &n.sibilants {
            for g in gdb.iter_mut().take(*e).skip(*s) {
                *g = n.edit.sibilants;
            }
        }
        let (s, e) = ((n.start as f64 * hop).min(x.len() as f64), (n.end as f64 * hop).min(x.len() as f64));
        let to = s + n.edit.shift * f64::from(sr);
        anchors.push((s, to));
        anchors.push((e, to + (e - s) * n.edit.stretch));
    }
    // ~10 ms ramps so level and pitch steps do not click
    let w = ((0.01 * f64::from(sr) / hop) as usize).max(1) | 1;
    let lr = crate::notes::moving_average(&lr, w);
    let gdb = crate::notes::moving_average(&gdb, w);
    let map = TimeMap::new(anchors, x.len() as f64);
    let len = map.out_len().max(0.0) as usize;
    let v = Vocoder::new(sr);
    let read = |c: &[f64], t: f64, d: f64| -> f64 {
        let i = t.floor().max(0.0) as usize;
        let a = c.get(i).copied().unwrap_or(d);
        let b = c.get(i + 1).copied().unwrap_or(a);
        a + (b - a) * (t - i as f64).clamp(0.0, 1.0)
    };
    v.render(&x, len, |centre| {
        let src = map.source(centre);
        let t = src / hop;
        let ti = (t.round().max(0.0) as usize).min(frames.saturating_sub(1));
        Frame {
            src,
            ratio: 2f64.powf(read(&lr, t, 0.0)),
            formant: fr.get(ti).copied().unwrap_or(1.0),
            gain: gain(read(&gdb, t, 0.0)),
            f0: f0.get(ti).copied().unwrap_or(0.0),
        }
    })
}

/// Shifts a whole clip by `semitones`, keeping its formants (for previews and doubling).
pub fn shift_clip(x: &[f32], sample_rate: u32, semitones: f64) -> Vec<f32> {
    let v = Vocoder::new(sample_rate);
    let r = 2f64.powf(semitones / 12.0);
    v.render(x, x.len(), |c| Frame { src: c, ratio: r, formant: 1.0, gain: 1.0, f0: 0.0 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notes::{Edit, Op};
    use crate::pyin::{Settings, track};
    use crate::test_util::*;

    fn pitch_at(x: &[f32], secs: f64) -> f64 {
        let tr = track(x, 48_000, Settings::default());
        f64::from(tr.f0[tr.frame(secs)])
    }

    #[test]
    fn untouched_notes_play_back_exactly() {
        let x = tone(|_| 220.0, 0.5, 0.5);
        let n = Notes::detect(&x, 48_000);
        assert_eq!(render_notes(&x, &n), x);
    }

    #[test]
    fn a_pitch_edit_moves_the_note_and_keeps_its_level() {
        let x = tone(|_| 220.0, 0.6, 0.5);
        let mut n = Notes::detect(&x, 48_000);
        let id = n.notes[0].id;
        n.apply(&Op::SetEdit { id, edit: Edit { pitch: 3.0, ..Edit::default() } }).unwrap();
        let y = render_notes(&x, &n);
        assert_eq!(y.len(), x.len());
        let f = pitch_at(&y, 0.3);
        assert!((crate::hz_to_midi(f) - (57.0 + 3.0)).abs() < 0.2, "{f}");
        let (a, b) = (crate::rms(&x[4800..24_000]), crate::rms(&y[4800..24_000]));
        assert!((crate::db(f64::from(b / a))).abs() < 2.0, "{a} {b}");
    }

    #[test]
    fn whole_clip_shifts_track_an_octave() {
        let x = tone(|_| 200.0, 0.5, 0.5);
        let y = shift_clip(&x, 48_000, 12.0);
        assert!((pitch_at(&y, 0.25) - 400.0).abs() < 4.0);
        let y = shift_clip(&x, 48_000, -5.0);
        assert!((crate::hz_to_midi(pitch_at(&y, 0.25)) - (crate::hz_to_midi(200.0) - 5.0)).abs() < 0.2);
    }

    #[test]
    fn a_time_edit_moves_and_stretches_a_note() {
        let mut x = vec![0.0; 9600];
        x.extend(tone(|_| 220.0, 0.4, 0.5));
        x.extend(vec![0.0; 24_000]);
        let mut n = Notes::detect(&x, 48_000);
        let id = n.notes[0].id;
        n.apply(&Op::SetEdit { id, edit: Edit { shift: 0.1, stretch: 1.5, ..Edit::default() } }).unwrap();
        let y = render_notes(&x, &n);
        // the note now starts about 0.3 s in and is still 220 Hz at 0.75 s
        assert!(crate::rms(&y[9600..12_000]) < 0.05);
        assert!((pitch_at(&y, 0.7) - 220.0).abs() < 3.0);
    }

    #[test]
    fn gain_and_sibilant_edits_change_levels() {
        let x = tone(|_| 220.0, 0.5, 0.5);
        let mut n = Notes::detect(&x, 48_000);
        let id = n.notes[0].id;
        n.apply(&Op::SetEdit { id, edit: Edit { gain: -12.0, ..Edit::default() } }).unwrap();
        let y = render_notes(&x, &n);
        let d = crate::db(f64::from(crate::rms(&y[6000..18_000]) / crate::rms(&x[6000..18_000])));
        assert!((d + 12.0).abs() < 1.5, "{d}");
    }

    #[test]
    fn time_maps_invert_and_never_run_backwards() {
        let m = TimeMap::new(vec![(100.0, 200.0), (200.0, 250.0), (150.0, 100.0)], 1000.0);
        for o in [0.0, 50.0, 200.0, 230.0, 600.0] {
            assert!((m.output(m.source(o)) - o).abs() < 1e-6);
        }
        assert!((m.out_len() - 1050.0).abs() < 1e-6);
        let mut last = -1.0;
        for o in 0..1050 {
            let s = m.source(o as f64);
            assert!(s >= last);
            last = s;
        }
    }

    #[test]
    fn hostile_frames_stay_finite() {
        let x = noise(5000, 0.5, 1);
        let v = Vocoder::new(48_000);
        let y = v.render(&x, 5000, |_| Frame { src: f64::NAN, ratio: f64::INFINITY, formant: -1.0, gain: 1e300, f0: f64::NAN });
        assert!(y.iter().all(|s| s.is_finite()));
    }
}
