//! Selections on the spectrogram: a time range and a frequency range with adjustable fades,
//! the saved-selection book, and the search for events that sound like the selected one.

use std::ops::Range;

use super::stft::{Column, column_at, column_time, snap_fft};

/// The most selections a book keeps.
pub const MAX_SAVED: usize = 256;
/// The longest selection (in analysis columns) the similarity search will match.
const MAX_PATCH: usize = 600;

/// A rectangle on the spectrogram.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Selection {
    pub name: String,
    /// Seconds from the clip's start.
    pub start: f64,
    pub end: f64,
    /// The band, Hz.
    pub low: f64,
    pub high: f64,
    /// Seconds over which a processed selection blends in and out of the audio around it.
    pub fade_in: f64,
    pub fade_out: f64,
}

fn finite(v: f64, default: f64) -> f64 {
    if v.is_finite() { v } else { default }
}

impl Selection {
    /// A selection between two times and two frequencies, in whichever order they come, with
    /// no fades.
    pub fn new(a: f64, b: f64, f0: f64, f1: f64) -> Selection {
        let (a, b) = (finite(a, 0.0).max(0.0), finite(b, 0.0).max(0.0));
        let (f0, f1) = (finite(f0, 0.0).max(0.0), finite(f1, 0.0).max(0.0));
        Selection { name: String::new(), start: a.min(b), end: a.max(b), low: f0.min(f1), high: f0.max(f1), fade_in: 0.0, fade_out: 0.0 }
    }

    pub fn len(&self) -> f64 {
        (self.end - self.start).max(0.0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() <= 0.0
    }

    /// This selection held inside a clip of `duration` seconds and a band up to `nyquist`, with
    /// fades that fit (together they never exceed the selection) and a name of sane length.
    pub fn sanitised(&self, duration: f64, nyquist: f64) -> Selection {
        let mut s = Selection::new(self.start, self.end, self.low, self.high);
        s.name = self.name.chars().take(64).collect();
        let d = finite(duration, 0.0).max(0.0);
        s.start = s.start.min(d);
        s.end = s.end.min(d);
        s.high = s.high.min(nyquist.max(0.0));
        s.low = s.low.min(s.high);
        let (fi, fo) = (finite(self.fade_in, 0.0).max(0.0), finite(self.fade_out, 0.0).max(0.0));
        let total = fi + fo;
        let k = if total > s.len() && total > 0.0 { s.len() / total } else { 1.0 };
        s.fade_in = fi * k;
        s.fade_out = fo * k;
        s
    }

    /// The sample range of this selection in a clip of `total` samples.
    pub fn samples(&self, sample_rate: f64, total: usize) -> Range<usize> {
        let at = |t: f64| ((t * sample_rate).round().max(0.0) as usize).min(total);
        let a = at(self.start);
        a..at(self.end).max(a)
    }

    /// How much of the processed audio each of the selection's `n` samples gets, 0 to 1:
    /// raised-cosine fades at both ends and full strength between.
    pub fn envelope(&self, n: usize, sample_rate: f64) -> Vec<f32> {
        let fi = ((self.fade_in * sample_rate) as usize).min(n);
        let fo = ((self.fade_out * sample_rate) as usize).min(n.saturating_sub(fi));
        (0..n)
            .map(|k| {
                let up = if k < fi { 0.5 - 0.5 * (std::f32::consts::PI * (k as f32 + 0.5) / fi as f32).cos() } else { 1.0 };
                let from_end = n - 1 - k;
                let down = if from_end < fo { 0.5 - 0.5 * (std::f32::consts::PI * (from_end as f32 + 0.5) / fo as f32).cos() } else { 1.0 };
                up * down
            })
            .collect()
    }
}

/// `wet` mixed into `dry` by `envelope` (1 is all processed). The three must be as long as the
/// shortest; anything past it is dropped.
pub fn blend(dry: &[f32], wet: &[f32], envelope: &[f32]) -> Vec<f32> {
    dry.iter().zip(wet).zip(envelope).map(|((d, w), e)| d + (w - d) * e.clamp(0.0, 1.0)).collect()
}

/// The saved selections of a clip, by name.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Book {
    pub items: Vec<Selection>,
}

impl Book {
    /// Saves `sel` under `name` (a selection of that name is replaced). A full book refuses.
    pub fn save(&mut self, name: &str, sel: &Selection) -> Result<(), String> {
        let name: String = name.trim().chars().take(64).collect();
        if name.is_empty() {
            return Err("A saved selection needs a name".into());
        }
        let mut s = sel.clone();
        s.name = name.clone();
        match self.items.iter().position(|i| i.name == name) {
            Some(at) => self.items[at] = s,
            None if self.items.len() >= MAX_SAVED => return Err("Too many saved selections".into()),
            None => self.items.push(s),
        }
        Ok(())
    }

    pub fn get(&self, name: &str) -> Option<&Selection> {
        self.items.iter().find(|i| i.name == name)
    }

    pub fn remove(&mut self, name: &str) -> bool {
        let before = self.items.len();
        self.items.retain(|i| i.name != name);
        self.items.len() != before
    }

    /// The book as a loaded file may have left it: every selection sane, at most [`MAX_SAVED`].
    pub fn sanitised(self, duration: f64, nyquist: f64) -> Book {
        Book { items: self.items.iter().take(MAX_SAVED).map(|s| s.sanitised(duration, nyquist)).collect() }
    }
}

/// How close in shape (Pearson correlation of the decibels, -1 to 1) another event must be.
pub const DEFAULT_SIMILARITY: f32 = 0.8;

/// Finds the events in `cols` (analysed at `fft`, from a clip at `sample_rate`) that look like
/// what `sel` holds: the same band over the same stretch of time, matching in shape and within
/// 15 dB in level. The selection itself is not returned; hits do not overlap each other. At
/// most `max` come back, in time order, named "Similar 1", "Similar 2"…
pub fn find_similar(cols: &[Column], fft: usize, sample_rate: f64, sel: &Selection, threshold: f32, max: usize) -> Vec<Selection> {
    let fft = snap_fft(fft);
    let Some(first) = cols.first() else { return Vec::new() };
    let bins = first.len();
    if bins < 2 || sample_rate <= 0.0 || sel.is_empty() || max == 0 {
        return Vec::new();
    }
    let bin_hz = sample_rate / fft as f64;
    let b0 = ((sel.low / bin_hz).floor() as usize).min(bins - 2);
    let b1 = ((sel.high / bin_hz).ceil() as usize).clamp(b0 + 1, bins - 1);
    let step = ((b1 - b0) / 48).max(1);
    let band: Vec<usize> = (b0..=b1).step_by(step).collect();
    let c0 = column_at(sel.start, fft, sample_rate);
    let c1 = column_at(sel.end, fft, sample_rate).max(c0);
    let w = c1 - c0 + 1;
    if w > MAX_PATCH || w > cols.len() || band.len() < 2 {
        return Vec::new();
    }
    let patch = |at: usize| -> Vec<f32> {
        (at..at + w).flat_map(|c| band.iter().map(move |b| (c, *b))).map(|(c, b)| cols.get(c).and_then(|col| col.get(b)).copied().unwrap_or(-200.0)).collect()
    };
    let template = patch(c0);
    let (t_mean, t_dev) = stats(&template);
    if t_dev < 1e-3 {
        return Vec::new();
    }
    let mut hits: Vec<(usize, f32)> = Vec::new();
    // a very long clip is searched on a coarser grid so the work stays bounded
    let stride = (cols.len() * template.len() / 20_000_000).max(1);
    for at in (0..=cols.len() - w).step_by(stride) {
        if at.abs_diff(c0) < w {
            continue;
        }
        let p = patch(at);
        let (mean, dev) = stats(&p);
        if dev < 1e-3 || (mean - t_mean).abs() > 15.0 {
            continue;
        }
        let corr = template.iter().zip(&p).map(|(a, b)| (a - t_mean) * (b - mean)).sum::<f32>() / (t_dev * dev);
        if corr >= threshold {
            hits.push((at, corr));
        }
    }
    hits.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut kept: Vec<usize> = Vec::new();
    for (at, _) in hits {
        if kept.iter().all(|k| at.abs_diff(*k) >= w) {
            kept.push(at);
            if kept.len() >= max {
                break;
            }
        }
    }
    kept.sort_unstable();
    kept.iter()
        .enumerate()
        .map(|(n, at)| Selection {
            name: format!("Similar {}", n + 1),
            start: column_time(*at, fft, sample_rate),
            end: column_time(*at + w - 1, fft, sample_rate),
            ..sel.clone()
        })
        .collect()
}

/// The mean and the root of the summed squared deviation (so a correlation is one division).
fn stats(v: &[f32]) -> (f32, f32) {
    if v.is_empty() {
        return (0.0, 0.0);
    }
    let mean = v.iter().sum::<f32>() / v.len() as f32;
    (mean, v.iter().map(|x| (x - mean) * (x - mean)).sum::<f32>().sqrt())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::stft::analyse;

    const SR: f64 = 48_000.0;

    #[test]
    fn a_selection_is_ordered_and_held_inside_the_clip() {
        let s = Selection::new(3.0, 1.0, 5000.0, 200.0);
        assert_eq!((s.start, s.end, s.low, s.high), (1.0, 3.0, 200.0, 5000.0));
        let held = Selection::new(1.0, 99.0, 0.0, 99_999.0).sanitised(4.0, 24_000.0);
        assert_eq!((held.end, held.high), (4.0, 24_000.0));
        let bad = Selection { fade_in: f64::NAN, fade_out: -1.0, ..Selection::new(f64::NAN, f64::INFINITY, f64::NAN, 1.0) };
        let bad = bad.sanitised(2.0, 24_000.0);
        assert!(bad.start.is_finite() && bad.end.is_finite() && bad.fade_in == 0.0 && bad.fade_out == 0.0);
        let long_fades = Selection { fade_in: 3.0, fade_out: 1.0, ..Selection::new(0.0, 2.0, 0.0, 100.0) }.sanitised(10.0, 24_000.0);
        assert!((long_fades.fade_in + long_fades.fade_out - 2.0).abs() < 1e-9, "fades shrink to fit");
        assert_eq!(Selection::new(0.5, 1.5, 0.0, 1.0).samples(48_000.0, 60_000), 24_000..60_000);
    }

    #[test]
    fn the_envelope_fades_at_the_ends_and_is_full_between() {
        let s = Selection { fade_in: 0.01, fade_out: 0.02, ..Selection::new(0.0, 0.1, 0.0, 100.0) };
        let e = s.envelope(4800, SR);
        assert_eq!(e.len(), 4800);
        assert!(e[0] < 0.01 && e[4799] < 0.01);
        assert!((e[2400] - 1.0).abs() < 1e-6);
        assert!(e[240] > 0.4 && e[240] < 0.6, "halfway up the fade-in");
        assert!(e.windows(2).take(400).all(|w| w[1] >= w[0] - 1e-6), "rising through the fade-in");
        assert!(Selection::new(0.0, 0.0, 0.0, 1.0).envelope(0, SR).is_empty());
        let none = Selection::new(0.0, 0.1, 0.0, 100.0).envelope(100, SR);
        assert!(none.iter().all(|v| *v == 1.0), "no fades, full strength");
    }

    #[test]
    fn blend_mixes_by_the_envelope() {
        let out = blend(&[1.0, 1.0, 1.0], &[0.0, 0.0, 0.0], &[0.0, 0.5, 1.0]);
        assert_eq!(out, vec![1.0, 0.5, 0.0]);
        assert_eq!(blend(&[1.0, 1.0], &[0.0], &[1.0, 1.0]).len(), 1);
    }

    #[test]
    fn the_book_saves_replaces_loads_and_is_bounded() {
        let mut b = Book::default();
        let s = Selection::new(1.0, 2.0, 100.0, 200.0);
        assert!(b.save("  ", &s).is_err());
        b.save("click", &s).unwrap();
        b.save("click", &Selection::new(3.0, 4.0, 1.0, 2.0)).unwrap();
        assert_eq!(b.items.len(), 1);
        assert_eq!(b.get("click").unwrap().start, 3.0);
        assert!(b.get("nope").is_none());
        for k in 0..MAX_SAVED {
            let _ = b.save(&format!("s{k}"), &s);
        }
        assert!(b.save("one too many", &s).is_err());
        assert_eq!(b.items.len(), MAX_SAVED);
        assert!(b.remove("click") && !b.remove("click"));
        assert_eq!(b.clone().sanitised(100.0, 24_000.0), b);
    }

    fn burst(x: &mut [f32], at: f64, secs: f64, hz: f32, amp: f32) {
        let (a, n) = ((at * SR) as usize, (secs * SR) as usize);
        for k in 0..n {
            x[a + k] += amp * (std::f32::consts::TAU * hz * k as f32 / SR as f32).sin();
        }
    }

    #[test]
    fn select_similar_finds_the_other_tone_bursts_and_not_the_noise() {
        let mut x = vec![0.0f32; 48_000 * 5];
        burst(&mut x, 0.5, 0.4, 1000.0, 0.5);
        burst(&mut x, 1.6, 0.4, 1000.0, 0.45);
        burst(&mut x, 3.1, 0.4, 1000.0, 0.5);
        let mut seed = 7u32;
        for s in x.iter_mut().skip(48_000 * 2 + 20_000).take(19_200) {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *s = (seed >> 8) as f32 / 8_388_608.0 - 1.0;
            *s *= 0.4;
        }
        let cols = analyse(&x, 2048);
        let sel = Selection::new(0.55, 0.85, 500.0, 2000.0);
        let hits = find_similar(&cols, 2048, SR, &sel, DEFAULT_SIMILARITY, 8);
        assert_eq!(hits.len(), 2, "{hits:?}");
        assert!(hits[0].start > 1.55 && hits[0].end < 2.05, "{:?}", hits[0]);
        assert!(hits[1].start > 3.05 && hits[1].end < 3.55, "{:?}", hits[1]);
        assert_eq!((hits[0].low, hits[0].high), (500.0, 2000.0));
        assert_eq!(hits[0].name, "Similar 1");
        assert!(find_similar(&cols, 2048, SR, &sel, DEFAULT_SIMILARITY, 1).len() == 1, "max applies");
    }

    #[test]
    fn select_similar_gives_nothing_for_nothing_to_match() {
        let cols = analyse(&vec![0.0f32; 48_000], 2048);
        let sel = Selection::new(0.1, 0.3, 100.0, 5000.0);
        assert!(find_similar(&cols, 2048, SR, &sel, 0.8, 5).is_empty(), "silence has no shape");
        assert!(find_similar(&[], 2048, SR, &sel, 0.8, 5).is_empty());
        assert!(find_similar(&cols, 2048, SR, &Selection::new(1.0, 1.0, 0.0, 1.0), 0.8, 5).is_empty());
        assert!(find_similar(&cols, 2048, 0.0, &sel, 0.8, 5).is_empty());
    }
}
