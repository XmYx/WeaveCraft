//! Short-time analysis for the spectrogram: a Hann-windowed transform at 75 % overlap, one
//! column of decibels per hop, mapped onto the display's rows through a frequency scale and a
//! brightness and contrast curve.

use std::ops::Range;

use super::scale::FreqScale;
use crate::fft::{Fft, hann};

/// The transform sizes the view offers.
pub const FFT_SIZES: [usize; 6] = [512, 1024, 2048, 4096, 8192, 16384];

/// One analysed hop: decibels (0 dB is a full-scale sine) for each of `size / 2 + 1` bins.
pub type Column = Vec<f32>;

/// How the spectrogram is drawn.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Display {
    pub scale: FreqScale,
    /// The transform size: one of [`FFT_SIZES`].
    pub fft: usize,
    /// Shifts the picture up in level, in decibels (-40 darker .. 40 brighter).
    pub brightness: f32,
    /// The curve's exponent: above 1 hides the quiet parts, below 1 lifts them.
    pub contrast: f32,
    /// The decibels between black and the brightest colour (30 .. 120).
    pub range_db: f32,
}

impl Default for Display {
    fn default() -> Self {
        Display { scale: FreqScale::Log, fft: 2048, brightness: 0.0, contrast: 1.0, range_db: 90.0 }
    }
}

/// The offered size nearest to `n`.
pub fn snap_fft(n: usize) -> usize {
    FFT_SIZES.into_iter().min_by_key(|s| s.abs_diff(n)).unwrap_or(2048)
}

impl Display {
    /// This display with every number held to its range (a loaded file may say anything).
    pub fn sanitised(self) -> Display {
        let f = |v: f32, lo: f32, hi: f32, d: f32| if v.is_finite() { v.clamp(lo, hi) } else { d };
        Display {
            scale: self.scale,
            fft: snap_fft(self.fft),
            brightness: f(self.brightness, -40.0, 40.0, 0.0),
            contrast: f(self.contrast, 0.4, 3.0, 1.0),
            range_db: f(self.range_db, 30.0, 120.0, 90.0),
        }
    }

    /// How bright a bin of `db` decibels draws, 0 (black) to 1.
    pub fn level(&self, db: f32) -> f32 {
        let d = self.sanitised();
        let x = if db.is_finite() { (db + d.brightness + d.range_db) / d.range_db } else { 0.0 };
        x.clamp(0.0, 1.0).powf(d.contrast)
    }
}

/// An incremental analyser: feed it samples as they arrive and it yields a column per hop.
pub struct Analyzer {
    size: usize,
    fft: Fft,
    win: Vec<f32>,
    norm: f32,
    pending: Vec<f32>,
    re: Vec<f32>,
    im: Vec<f32>,
}

impl Analyzer {
    /// An analyser of the offered size nearest to `size`.
    pub fn new(size: usize) -> Analyzer {
        let size = snap_fft(size);
        let win = hann(size);
        let sum: f32 = win.iter().sum();
        Analyzer {
            size,
            fft: Fft::new(size),
            norm: if sum > 0.0 { 2.0 / sum } else { 1.0 },
            win,
            pending: Vec::new(),
            re: vec![0.0; size],
            im: vec![0.0; size],
        }
    }

    pub fn size(&self) -> usize {
        self.size
    }

    /// Samples between two columns.
    pub fn hop(&self) -> usize {
        self.size / 4
    }

    pub fn bins(&self) -> usize {
        self.size / 2 + 1
    }

    /// Forgets the samples waiting for the next column.
    pub fn reset(&mut self) {
        self.pending.clear();
    }

    /// Appends the columns `samples` complete to `out`.
    pub fn push(&mut self, samples: &[f32], out: &mut Vec<Column>) {
        self.pending.extend(samples.iter().map(|s| super::clean(*s)));
        let hop = self.hop();
        while self.pending.len() >= self.size {
            for ((r, w), s) in self.re.iter_mut().zip(&self.win).zip(&self.pending) {
                *r = s * w;
            }
            self.im.iter_mut().for_each(|v| *v = 0.0);
            self.fft.run(&mut self.re, &mut self.im, false);
            let col = self
                .re
                .iter()
                .zip(&self.im)
                .take(self.bins())
                .map(|(a, b)| {
                    let mag = (a * a + b * b).sqrt() * self.norm;
                    20.0 * mag.max(1e-9).log10()
                })
                .collect();
            out.push(col);
            self.pending.drain(..hop.min(self.pending.len()));
        }
    }
}

/// All the columns of a clip.
pub fn analyse(samples: &[f32], size: usize) -> Vec<Column> {
    let mut a = Analyzer::new(size);
    let mut out = Vec::new();
    a.push(samples, &mut out);
    out
}

/// The time at the centre of column `k`, in seconds.
pub fn column_time(k: usize, fft: usize, sample_rate: f64) -> f64 {
    let fft = snap_fft(fft);
    if sample_rate > 0.0 { (k * (fft / 4) + fft / 2) as f64 / sample_rate } else { 0.0 }
}

/// The column whose centre is nearest to `seconds` (0 for a time before the first).
pub fn column_at(seconds: f64, fft: usize, sample_rate: f64) -> usize {
    let fft = snap_fft(fft);
    let hop = (fft / 4) as f64;
    if !seconds.is_finite() || sample_rate <= 0.0 {
        return 0;
    }
    ((seconds * sample_rate - (fft / 2) as f64) / hop).round().max(0.0) as usize
}

/// What one display row reads from a column.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Row {
    lo: usize,
    hi: usize,
    frac: f32,
    /// A row narrower than a bin interpolates between two; a wider one takes its loudest bin.
    interp: bool,
}

/// The rows of a display of `height` pixels over bins of one transform size, bottom row first.
#[derive(Clone, Debug, PartialEq)]
pub struct RowMap {
    rows: Vec<Row>,
    /// The frequency at the bottom edge and at the top edge, in Hz.
    pub fmin: f64,
    pub fmax: f64,
}

impl RowMap {
    /// The rows for `scale` over `fmin..=fmax` (held to the scale's lowest frequency and the
    /// Nyquist frequency), for columns of `bins` bins from a clip at `sample_rate`.
    pub fn new(scale: FreqScale, bins: usize, sample_rate: f64, height: usize, fmin: f64, fmax: f64) -> RowMap {
        let nyquist = (sample_rate / 2.0).max(1.0);
        let fmax = if fmax.is_finite() { fmax.clamp(10.0, nyquist) } else { nyquist };
        let fmin = if fmin.is_finite() { fmin.max(scale.min_hz()).min(fmax * 0.99) } else { scale.min_hz() };
        let height = height.clamp(1, 8192);
        let bin_hz = nyquist / (bins.max(2) - 1) as f64;
        let last = bins.saturating_sub(1);
        let rows = (0..height)
            .map(|i| {
                let a = scale.at(i as f64 / height as f64, fmin, fmax) / bin_hz;
                let b = scale.at((i + 1) as f64 / height as f64, fmin, fmax) / bin_hz;
                if b - a < 1.0 {
                    let pos = ((a + b) / 2.0).clamp(0.0, last as f64);
                    let lo = pos.floor() as usize;
                    Row { lo, hi: (lo + 1).min(last), frac: (pos - lo as f64) as f32, interp: true }
                } else {
                    let lo = (a + 0.5).floor().clamp(0.0, last as f64) as usize;
                    let hi = ((b + 0.5).floor().clamp(0.0, last as f64) as usize).max(lo);
                    Row { lo, hi, frac: 0.0, interp: false }
                }
            })
            .collect();
        RowMap { rows, fmin, fmax }
    }

    pub fn height(&self) -> usize {
        self.rows.len()
    }

    /// The decibels row `i` (0 at the bottom) shows for `col`.
    pub fn sample(&self, col: &[f32], i: usize) -> f32 {
        let Some(r) = self.rows.get(i) else { return -200.0 };
        let at = |k: usize| col.get(k).copied().unwrap_or(-200.0);
        if r.interp { at(r.lo) * (1.0 - r.frac) + at(r.hi) * r.frac } else { (r.lo..=r.hi).map(at).fold(-200.0, f32::max) }
    }

    /// The row (0 at the bottom) that frequency `hz` falls in.
    pub fn row_of(&self, scale: FreqScale, hz: f64) -> usize {
        let t = scale.position(hz, self.fmin, self.fmax);
        ((t * self.rows.len() as f64) as usize).min(self.rows.len().saturating_sub(1))
    }
}

/// The brightness (0..1) of every pixel of the columns `range.start`, `range.start + stride`,
/// … below `range.end`, through `map` and `display`, row by row from the top (the highest
/// frequency) down: `width * map.height()` numbers, `width` being the number of columns taken
/// (a stride above 1 thins a wide view). A column past `cols` reads as silence.
pub fn levels(cols: &[Column], range: Range<usize>, stride: usize, map: &RowMap, display: &Display) -> Vec<f32> {
    let stride = stride.max(1);
    let width = range.len().div_ceil(stride).min(1 << 14);
    let height = map.height();
    let mut out = vec![0.0f32; width * height];
    for x in 0..width {
        let col = cols.get(range.start + x * stride).map(Vec::as_slice).unwrap_or(&[]);
        for i in 0..height {
            let y = height - 1 - i;
            if let Some(px) = out.get_mut(y * width + x) {
                *px = display.level(map.sample(col, i));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f64 = 48_000.0;

    fn sine(hz: f32, n: usize, amp: f32) -> Vec<f32> {
        (0..n).map(|k| amp * (std::f32::consts::TAU * hz * k as f32 / SR as f32).sin()).collect()
    }

    fn loudest(col: &[f32]) -> usize {
        col.iter().enumerate().fold((0, f32::MIN), |m, (k, v)| if *v > m.1 { (k, *v) } else { m }).0
    }

    #[test]
    fn a_full_scale_sine_reads_near_zero_db_in_its_bin() {
        let cols = analyse(&sine(3000.0, 20_000, 1.0), 2048);
        assert!(cols.len() > 20);
        let c = &cols[10];
        assert_eq!(c.len(), 1025);
        let bin = (3000.0 / (SR / 2048.0)).round() as usize;
        assert!(loudest(c).abs_diff(bin) <= 1, "{}", loudest(c));
        assert!(c[loudest(c)] > -2.0 && c[loudest(c)] < 1.0, "{}", c[loudest(c)]);
    }

    #[test]
    fn streaming_in_odd_pieces_gives_the_same_columns_as_one_go() {
        let x = sine(700.0, 30_000, 0.5);
        let whole = analyse(&x, 1024);
        let mut a = Analyzer::new(1024);
        let mut parts = Vec::new();
        for chunk in x.chunks(333) {
            a.push(chunk, &mut parts);
        }
        assert_eq!(whole, parts);
    }

    #[test]
    fn hostile_samples_never_make_a_non_finite_column() {
        let mut x = sine(500.0, 5000, 1.0);
        x[10] = f32::NAN;
        x[20] = f32::INFINITY;
        x[30] = f32::NEG_INFINITY;
        for c in analyse(&x, 512) {
            assert!(c.iter().all(|v| v.is_finite()));
        }
        assert!(analyse(&[], 512).is_empty());
        assert_eq!(Analyzer::new(7).size(), 512, "an odd size snaps to an offered one");
    }

    #[test]
    fn column_times_round_trip() {
        for k in [0usize, 1, 17, 400] {
            let t = column_time(k, 2048, SR);
            assert_eq!(column_at(t, 2048, SR), k);
        }
        assert_eq!(column_at(f64::NAN, 2048, SR), 0);
        assert_eq!(column_at(-3.0, 2048, SR), 0);
    }

    #[test]
    fn every_scale_puts_a_tone_on_the_row_its_frequency_maps_to() {
        let cols = analyse(&sine(1000.0, 20_000, 1.0), 4096);
        for scale in FreqScale::ALL {
            let map = RowMap::new(scale, 2049, SR, 400, scale.min_hz(), 24_000.0);
            let brightest = (0..map.height()).fold((0, f32::MIN), |m, i| {
                let v = map.sample(&cols[5], i);
                if v > m.1 { (i, v) } else { m }
            });
            let want = map.row_of(scale, 1000.0);
            assert!(brightest.0.abs_diff(want) <= 2, "{scale:?}: row {} vs {want}", brightest.0);
        }
    }

    #[test]
    fn a_log_axis_gives_the_low_end_more_rows_than_a_linear_one() {
        let (lin, log) = (RowMap::new(FreqScale::Linear, 2049, SR, 400, 0.0, 24_000.0), RowMap::new(FreqScale::Log, 2049, SR, 400, 20.0, 24_000.0));
        let below_1k = |m: &RowMap, s| m.row_of(s, 1000.0);
        assert!(below_1k(&log, FreqScale::Log) > below_1k(&lin, FreqScale::Linear) * 5);
    }

    #[test]
    fn the_curve_follows_brightness_contrast_and_range() {
        let d = Display::default();
        assert!((d.level(0.0) - 1.0).abs() < 1e-6);
        assert!(d.level(-90.0) < 1e-6);
        assert!(d.level(-45.0) > 0.4 && d.level(-45.0) < 0.6);
        assert!(Display { brightness: 20.0, ..d }.level(-45.0) > d.level(-45.0));
        assert!(Display { contrast: 2.0, ..d }.level(-45.0) < d.level(-45.0));
        assert!(Display { range_db: 40.0, ..d }.level(-45.0) < d.level(-45.0));
        assert_eq!(d.level(f32::NAN), 0.0);
        let wild = Display { scale: FreqScale::Mel, fft: 77, brightness: f32::NAN, contrast: -4.0, range_db: 1e9 }.sanitised();
        assert_eq!((wild.fft, wild.brightness, wild.contrast, wild.range_db), (512, 0.0, 0.4, 120.0));
    }

    #[test]
    fn levels_come_top_row_first_and_a_range_past_the_end_is_black() {
        let cols = analyse(&sine(10_000.0, 12_000, 1.0), 1024);
        let map = RowMap::new(FreqScale::Linear, 513, SR, 64, 0.0, 24_000.0);
        let d = Display::default();
        let px = levels(&cols, 0..4, 1, &map, &d);
        assert_eq!(px.len(), 4 * 64);
        let row_of_max = |x: usize| (0..64).max_by(|a, b| px[a * 4 + x].total_cmp(&px[b * 4 + x])).unwrap();
        let want = 64 - 1 - map.row_of(FreqScale::Linear, 10_000.0);
        assert!(row_of_max(1).abs_diff(want) <= 2);
        let past = levels(&cols, cols.len()..cols.len() + 3, 1, &map, &d);
        assert!(past.iter().all(|v| *v == 0.0));
        assert!(levels(&cols, 5..5, 1, &map, &d).is_empty());
        assert_eq!(levels(&cols, 0..10, 4, &map, &d).len(), 3 * 64, "a stride thins the view");
    }
}
