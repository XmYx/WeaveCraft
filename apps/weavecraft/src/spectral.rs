//! The Spectral workspace's recording and its spectrogram: what an audio node (or the mix of
//! every output) played is kept as a clip, analysed as it arrives and drawn as a scrolling
//! spectrogram. The numbers behind the picture (scales, curves, loudness) live in
//! `weavecraft_nodes::analysis`; this holds the state and builds the picture.

use egui::{Color32, ColorImage, Context, TextureHandle, TextureOptions};
use weavecraft_graph::NodeId;
use weavecraft_nodes::analysis::loudness::{self, Meter, Reading};
use weavecraft_nodes::analysis::stft::{Analyzer, Column, Display, RowMap, column_at, levels, snap_fft};

use crate::theme::Palette;

/// The longest take the view keeps, in seconds; a longer one stops recording.
pub const MAX_SECS: f64 = 120.0;
/// The widest picture built, in columns (a wider view is thinned).
const MAX_PICTURE_COLUMNS: usize = 2048;

/// What the picture was built from, so an unchanged view is not built again.
#[derive(Clone, Debug, PartialEq)]
struct PictureKey {
    revision: u64,
    columns: usize,
    display: Display,
    start: f64,
    window: f64,
    size: (usize, usize),
    light: bool,
    sample_rate: u32,
}

pub struct SpectralView {
    pub sample_rate: u32,
    clip: Vec<f32>,
    pub display: Display,
    analyzer: Analyzer,
    cols: Vec<Column>,
    /// Seconds of the clip across the view.
    pub window: f64,
    /// The view follows the end of the clip while it records.
    pub follow: bool,
    /// The left edge in seconds when not following.
    pub start: f64,
    /// The node whose first output is recorded; `None` is the mix of every audio output.
    pub source: Option<NodeId>,
    meter: Meter,
    pub reading: Reading,
    /// The index in [`loudness::TARGETS`] the readout compares with.
    pub target: usize,
    /// Moves whenever the clip changes other than by appending.
    revision: u64,
    full: bool,
    picture: Option<(TextureHandle, PictureKey)>,
}

impl Default for SpectralView {
    fn default() -> Self {
        SpectralView::new()
    }
}

impl SpectralView {
    pub fn new() -> SpectralView {
        let display = Display::default();
        SpectralView {
            sample_rate: 48_000,
            clip: Vec::new(),
            display,
            analyzer: Analyzer::new(display.fft),
            cols: Vec::new(),
            window: 8.0,
            follow: true,
            start: 0.0,
            source: None,
            meter: Meter::new(48_000.0),
            reading: Reading::SILENT,
            target: 0,
            revision: 0,
            full: false,
            picture: None,
        }
    }

    pub fn clip(&self) -> &[f32] {
        &self.clip
    }

    #[cfg(test)]
    pub fn columns(&self) -> &[Column] {
        &self.cols
    }

    pub fn duration(&self) -> f64 {
        self.clip.len() as f64 / f64::from(self.sample_rate.max(1))
    }

    /// The recording stopped at [`MAX_SECS`].
    pub fn is_full(&self) -> bool {
        self.full
    }

    /// Forgets the take: a new one starts.
    pub fn clear(&mut self) {
        self.clip.clear();
        self.cols.clear();
        self.analyzer.reset();
        self.meter.reset();
        self.reading = Reading::SILENT;
        self.full = false;
        self.start = 0.0;
        self.revision += 1;
    }

    /// Appends audio the engine played at `sample_rate`. A different rate starts a new take.
    pub fn ingest(&mut self, samples: &[f32], sample_rate: u32) {
        if samples.is_empty() {
            return;
        }
        let rate = sample_rate.clamp(8_000, 768_000);
        if rate != self.sample_rate {
            self.sample_rate = rate;
            self.meter = Meter::new(f64::from(rate));
            self.clear();
        }
        let room = ((MAX_SECS * f64::from(rate)) as usize).saturating_sub(self.clip.len());
        let take = &samples[..samples.len().min(room)];
        self.full = take.len() < samples.len() || room == take.len();
        if take.is_empty() {
            return;
        }
        self.clip.extend_from_slice(take);
        self.analyzer.push(take, &mut self.cols);
        self.meter.push(take);
        self.reading = self.meter.reading();
    }

    /// Starts the programme measurement again from now; the recording stays.
    pub fn reset_loudness(&mut self) {
        self.meter.reset();
        self.reading = Reading::SILENT;
    }

    /// Changes how the picture is drawn; a new transform size analyses the clip again.
    pub fn set_display(&mut self, d: Display) {
        let d = d.sanitised();
        if d.fft != self.display.fft {
            self.analyzer = Analyzer::new(d.fft);
            self.cols.clear();
            self.analyzer.push(&self.clip, &mut self.cols);
        }
        self.display = d;
    }

    /// The span shown, in seconds: (left edge, right edge).
    pub fn visible(&self) -> (f64, f64) {
        let window = self.window.clamp(1.0, 60.0);
        let start = if self.follow { (self.duration() - window).max(0.0) } else { self.start.clamp(0.0, (self.duration() - window).max(0.0)) };
        (start, start + window)
    }

    /// The decibels at `seconds` and `hz` in the analysis, for the pointer readout.
    pub fn db_at(&self, seconds: f64, hz: f64) -> Option<f32> {
        let k = column_at(seconds, self.display.fft, f64::from(self.sample_rate));
        let col = self.cols.get(k)?;
        let bin = (hz / (f64::from(self.sample_rate) / self.display.fft as f64)).round() as usize;
        col.get(bin).copied()
    }

    /// The picture of the visible span in `size` pixels, coloured from the theme: quiet is the
    /// panel's sunken colour, loud runs through the accent to the text colour. Built again only
    /// when something it shows has changed.
    pub fn picture(&mut self, ctx: &Context, pal: &Palette, light: bool, size: (usize, usize)) -> Option<egui::TextureId> {
        let (w, h) = (size.0.clamp(16, 4096), size.1.clamp(16, 2048));
        let (start, _) = self.visible();
        let key = PictureKey {
            revision: self.revision,
            columns: self.cols.len(),
            display: self.display,
            start,
            window: self.window,
            size: (w, h),
            light,
            sample_rate: self.sample_rate,
        };
        if let Some((tex, k)) = &self.picture
            && *k == key
        {
            return Some(tex.id());
        }
        let sr = f64::from(self.sample_rate);
        let fft = snap_fft(self.display.fft);
        let hop = fft / 4;
        let first = column_at(start, fft, sr);
        let count = ((self.window.clamp(1.0, 60.0) * sr) / hop as f64).ceil() as usize;
        let stride = count.div_ceil(MAX_PICTURE_COLUMNS).max(1);
        let map = RowMap::new(self.display.scale, fft / 2 + 1, sr, h, self.display.scale.min_hz(), sr / 2.0);
        let px = levels(&self.cols, first..first + count, stride, &map, &self.display);
        let width = count.div_ceil(stride).min(1 << 14);
        if width == 0 || px.len() != width * map.height() {
            return None;
        }
        let image = ColorImage::new([width, map.height()], px.iter().map(|t| ramp(*t, pal)).collect());
        match self.picture.as_mut() {
            Some((tex, k)) => {
                tex.set(image, TextureOptions::LINEAR);
                *k = key;
            }
            None => self.picture = Some((ctx.load_texture("weavecraft-spectrogram", image, TextureOptions::LINEAR), key)),
        }
        self.picture.as_ref().map(|(t, _)| t.id())
    }

    /// The loudness target the readout compares with.
    pub fn target(&self) -> &'static loudness::Target {
        loudness::TARGETS.get(self.target).unwrap_or(&loudness::TARGETS[0])
    }
}

/// The colour of a brightness from 0 to 1: sunken, through the accent, to the text colour.
pub fn ramp(t: f32, pal: &Palette) -> Color32 {
    let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
    if t < 0.55 { mix(pal.sunken, pal.accent, t / 0.55) } else { mix(pal.accent, pal.text, (t - 0.55) / 0.45) }
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let f = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_nodes::analysis::scale::FreqScale;

    fn sine(hz: f32, secs: f64, sr: u32) -> Vec<f32> {
        (0..(secs * f64::from(sr)) as usize).map(|k| 0.5 * (std::f32::consts::TAU * hz * k as f32 / sr as f32).sin()).collect()
    }

    #[test]
    fn audio_arrives_in_pieces_and_the_columns_and_loudness_follow() {
        let mut v = SpectralView::new();
        let x = sine(1000.0, 5.0, 48_000);
        for c in x.chunks(800) {
            v.ingest(c, 48_000);
        }
        assert_eq!(v.clip().len(), x.len());
        assert!(v.columns().len() > 400);
        assert!(v.reading.integrated.is_finite() && v.reading.integrated > -12.0 && v.reading.integrated < -6.0, "{}", v.reading.integrated);
        v.clear();
        assert!(v.clip().is_empty() && v.columns().is_empty() && !v.reading.integrated.is_finite());
    }

    #[test]
    fn a_new_transform_size_analyses_the_whole_clip_again_and_keeps_streaming() {
        let mut v = SpectralView::new();
        v.ingest(&sine(500.0, 3.0, 48_000), 48_000);
        let before = v.columns().len();
        v.set_display(Display { fft: 8192, scale: FreqScale::Mel, ..Display::default() });
        assert_eq!(v.display.fft, 8192);
        assert_eq!(v.columns()[0].len(), 4097);
        assert!(v.columns().len() < before, "bigger transform, fewer columns");
        let n = v.columns().len();
        v.ingest(&sine(500.0, 1.0, 48_000), 48_000);
        assert!(v.columns().len() > n);
        v.set_display(Display { fft: 99, ..v.display });
        assert_eq!(v.display.fft, 512, "an odd size snaps to an offered one");
    }

    #[test]
    fn a_different_sample_rate_starts_a_new_take_and_a_full_clip_stops_recording() {
        let mut v = SpectralView::new();
        v.ingest(&sine(500.0, 1.0, 48_000), 48_000);
        v.ingest(&sine(500.0, 1.0, 44_100), 44_100);
        assert_eq!(v.sample_rate, 44_100);
        assert_eq!(v.clip().len(), 44_100, "the first take went");
        let mut w = SpectralView::new();
        let minute = vec![0.1f32; 48_000 * 60];
        w.ingest(&minute, 48_000);
        assert!(!w.is_full());
        w.ingest(&minute, 48_000);
        assert!(w.is_full(), "exactly full");
        w.ingest(&minute, 48_000);
        assert!(w.is_full());
        assert_eq!(w.clip().len(), 48_000 * 120);
    }

    #[test]
    fn the_view_follows_the_end_or_stays_where_it_was_put() {
        let mut v = SpectralView::new();
        v.ingest(&sine(500.0, 20.0, 48_000), 48_000);
        v.window = 8.0;
        assert_eq!(v.visible(), (12.0, 20.0));
        v.follow = false;
        v.start = 3.0;
        assert_eq!(v.visible(), (3.0, 11.0));
        v.start = 500.0;
        assert_eq!(v.visible().0, 12.0, "held inside the clip");
        v.window = f64::NAN.clamp(1.0, 60.0);
        assert!(v.visible().0.is_finite());
    }

    #[test]
    fn the_ramp_runs_from_sunken_through_the_accent_to_the_text() {
        let pal = crate::theme::Theme::load(true, None).palette(false);
        assert_eq!(ramp(0.0, &pal), pal.sunken);
        assert_eq!(ramp(1.0, &pal), pal.text);
        assert_eq!(ramp(0.55, &pal), pal.accent);
        assert_eq!(ramp(f32::NAN, &pal), pal.sunken);
    }
}
