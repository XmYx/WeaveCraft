//! Playing a finished buffer: a recording, a preview, a stem. A [`Player`] opens its own output
//! stream on the default (or a named) device and plays a mono or interleaved buffer once or
//! looped, reporting where it is, until it ends or is dropped.
//!
//! The threads follow the crate's rules (see the crate docs):
//!
//! - **The device callback** is the crate's [`OutputSide::fill`]: it only copies from a lock-free
//!   ring and bumps atomics. A ring that runs dry plays silence.
//! - **The feeder thread** owns a [`Feed`] (the buffer, the loop, the position and the
//!   resampling) and keeps the ring about [`AHEAD_SECS`] full. It publishes the position the
//!   listener hears now (what it has fed minus what still waits in the ring) through an atomic.
//!
//! [`Feed`] has no device in it, so the feeding logic is tested without one.
//!
//! The player opens a stream of its own. When the app's audio clock already plays on the same
//! device, most systems (PipeWire, PulseAudio, CoreAudio, WASAPI shared mode) mix the two; a
//! device that can be opened only once fails here with [`RtError::Device`], which the caller
//! shows the user. When the device does not offer the buffer's rate, the player opens the device
//! at a rate it does offer and the feed resamples by linear interpolation.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::device::{OutputStream, StreamInfo, open_output};
use crate::ring::{OutputSide, Stats};
use crate::{MAX_CHANNELS, RtError};

/// How far ahead of the device the feeder keeps the ring, in seconds.
pub const AHEAD_SECS: f64 = 0.15;
/// How long the feeder sleeps between fills.
const FEED_PERIOD: Duration = Duration::from_millis(5);
/// The rates tried, after the buffer's own, when the device does not offer it.
const DEVICE_RATES: [u32; 6] = [48_000, 44_100, 96_000, 88_200, 32_000, 22_050];
/// The lowest and highest sample rates a feed accepts; others are held to them.
const RATES: (u32, u32) = (1_000, 1_536_000);

/// How a buffer is played.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlayOptions {
    /// Start again from the beginning at the end, until stopped.
    pub looping: bool,
    /// The buffer frame to start at (held inside the buffer).
    pub start: usize,
}

/// The feeding logic, without a device: a buffer read at its own rate, written as device frames
/// at the device's rate and channel count, once or looped.
#[derive(Clone, Debug)]
pub struct Feed {
    samples: Arc<[f32]>,
    channels: usize,
    frames: usize,
    out_channels: usize,
    /// Buffer frames per device frame.
    step: f64,
    /// The buffer frame of device frame 0.
    start: f64,
    looping: bool,
    /// Device frames written so far.
    fed: u64,
}

impl Feed {
    /// A feed of `samples` (`channels` interleaved, at `rate` Hz) for a device of
    /// `device_channels` at `device_rate` Hz. Hostile numbers are held to sane ones.
    pub fn new(samples: Arc<[f32]>, channels: u16, rate: u32, device_rate: u32, device_channels: u16, opts: PlayOptions) -> Feed {
        let channels = usize::from(channels).clamp(1, MAX_CHANNELS);
        let out_channels = usize::from(device_channels).clamp(1, MAX_CHANNELS);
        let frames = samples.len() / channels;
        let (rate, device_rate) = (rate.clamp(RATES.0, RATES.1), device_rate.clamp(RATES.0, RATES.1));
        let start = if opts.start >= frames { 0 } else { opts.start };
        Feed { samples, channels, frames, out_channels, step: f64::from(rate) / f64::from(device_rate), start: start as f64, looping: opts.looping, fed: 0 }
    }

    /// Frames in the buffer.
    pub fn frames(&self) -> usize {
        self.frames
    }

    /// Device frames written so far.
    pub fn fed(&self) -> u64 {
        self.fed
    }

    pub fn out_channels(&self) -> usize {
        self.out_channels
    }

    /// The buffer position (in frames, fractional) of device frame `n`: inside the buffer while
    /// looping, `None` once a one-shot has run past its end.
    pub fn source_at(&self, n: u64) -> Option<f64> {
        if self.frames == 0 {
            return None;
        }
        let p = self.start + n as f64 * self.step;
        let len = self.frames as f64;
        if !p.is_finite() {
            return None;
        }
        if self.looping {
            Some(p % len)
        } else if p < len {
            Some(p)
        } else {
            None
        }
    }

    /// A one-shot has written its last frame (a looping feed never finishes).
    pub fn finished(&self) -> bool {
        self.source_at(self.fed).is_none()
    }

    /// One sample of the buffer: channel `ch` of frame `k`, silence past a one-shot's end and for
    /// a value that is not a number, held to full scale.
    fn at(&self, k: usize, ch: usize) -> f32 {
        let k = if self.looping && self.frames > 0 { k % self.frames } else { k };
        if k >= self.frames {
            return 0.0;
        }
        let s = self.samples.get(k * self.channels + ch).copied().unwrap_or(0.0);
        if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 }
    }

    /// Channel `ch` of the buffer at fractional frame `p`, linearly interpolated.
    fn sample(&self, p: f64, ch: usize) -> f32 {
        let k = p.floor().max(0.0) as usize;
        let t = (p - p.floor()) as f32;
        let (a, b) = (self.at(k, ch), self.at(k + 1, ch));
        a + (b - a) * t
    }

    /// Writes device frames into `out` (interleaved, a whole number of frames used) and returns
    /// how many it wrote; fewer than fit once a one-shot ends, and the rest is left as it was.
    /// A mono buffer goes to every device channel; several channels go to a mono device averaged,
    /// otherwise channel by channel, with silence on device channels the buffer does not have.
    pub fn fill(&mut self, out: &mut [f32]) -> usize {
        let oc = self.out_channels;
        let mut written = 0;
        for frame in out.chunks_exact_mut(oc) {
            let Some(p) = self.source_at(self.fed) else { break };
            if self.channels == 1 {
                frame.fill(self.sample(p, 0));
            } else if oc == 1 {
                let sum: f32 = (0..self.channels).map(|c| self.sample(p, c)).sum();
                frame.fill(sum / self.channels as f32);
            } else {
                for (c, o) in frame.iter_mut().enumerate() {
                    *o = if c < self.channels { self.sample(p, c) } else { 0.0 };
                }
            }
            self.fed += 1;
            written += 1;
        }
        written
    }
}

/// What the feeder thread and the player share: atomics only.
#[derive(Debug, Default)]
struct Shared {
    stop: AtomicBool,
    /// The buffer frame heard now, as `f64` bits.
    heard: AtomicU64,
    /// A one-shot has played to its end.
    done: AtomicBool,
}

/// A buffer playing on an output device. Dropping it stops it.
pub struct Player {
    stream: Option<OutputStream>,
    feeder: Option<JoinHandle<()>>,
    shared: Arc<Shared>,
    info: StreamInfo,
    rate: u32,
    frames: usize,
    looping: bool,
}

impl std::fmt::Debug for Player {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Player").field("info", &self.info).field("rate", &self.rate).field("frames", &self.frames).finish_non_exhaustive()
    }
}

impl Player {
    /// Plays `samples` (`channels` interleaved at `rate` Hz) on `device` (`None` or empty: the
    /// default output). The device is opened at the buffer's rate when it offers it, otherwise at
    /// a common rate it does offer, with the feed resampling. An error says why nothing plays
    /// (no device, the device refused, a busy device); nothing panics.
    pub fn open(device: Option<&str>, samples: Arc<[f32]>, channels: u16, rate: u32, opts: PlayOptions) -> Result<Player, RtError> {
        let rate = rate.clamp(RATES.0, RATES.1);
        let channels = channels.clamp(1, MAX_CHANNELS as u16);
        let mut last = RtError::Unsupported { rate };
        let rates = std::iter::once(rate).chain(DEVICE_RATES.into_iter().filter(|r| *r != rate));
        for device_rate in rates {
            for device_channels in [2u16, 1] {
                let feed = Feed::new(samples.clone(), channels, rate, device_rate, device_channels, opts);
                let oc = feed.out_channels();
                let capacity = ((f64::from(device_rate) * AHEAD_SECS) as usize).max(256) * oc;
                let (mut producer, consumer) = rtrb::RingBuffer::new(capacity);
                let mut feed = feed;
                let mut scratch = vec![0.0f32; capacity];
                push(&mut feed, &mut producer, &mut scratch);
                let side = OutputSide { ring: consumer, stats: Arc::new(Stats::default()) };
                match open_output(device, device_rate, device_channels, None, side) {
                    Ok(stream) => return Player::start(stream, feed, producer, scratch, rate),
                    Err(e @ RtError::Unsupported { .. }) => last = e,
                    Err(e) => return Err(e),
                }
            }
        }
        Err(last)
    }

    fn start(stream: OutputStream, feed: Feed, producer: rtrb::Producer<f32>, scratch: Vec<f32>, rate: u32) -> Result<Player, RtError> {
        let shared = Arc::new(Shared::default());
        shared.heard.store(feed.source_at(0).unwrap_or(0.0).to_bits(), Ordering::Relaxed);
        let (frames, looping, info) = (feed.frames(), feed.looping, stream.info().clone());
        let s = shared.clone();
        let feeder = std::thread::Builder::new()
            .name("weavecraft-player".into())
            .spawn(move || feed_loop(feed, producer, scratch, &s))
            .map_err(|e| RtError::Thread(e.to_string()))?;
        Ok(Player { stream: Some(stream), feeder: Some(feeder), shared, info, rate, frames, looping })
    }

    /// What the device opened with (its rate may differ from the buffer's).
    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    /// Where the listener is in the buffer, in seconds from its start.
    pub fn position(&self) -> f64 {
        let frames = f64::from_bits(self.shared.heard.load(Ordering::Relaxed));
        if frames.is_finite() { frames.max(0.0) / f64::from(self.rate.max(1)) } else { 0.0 }
    }

    /// The buffer's length in seconds.
    pub fn duration(&self) -> f64 {
        self.frames as f64 / f64::from(self.rate.max(1))
    }

    pub fn looping(&self) -> bool {
        self.looping
    }

    /// A one-shot played to its end (a looping player never finishes).
    pub fn finished(&self) -> bool {
        self.shared.done.load(Ordering::Relaxed)
    }

    /// The device reported itself gone.
    pub fn lost(&self) -> bool {
        self.stream.as_ref().is_some_and(OutputStream::lost)
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.stream = None;
        if let Some(t) = self.feeder.take() {
            let _ = t.join();
        }
    }
}

/// Writes as many whole frames into the ring as fit.
fn push(feed: &mut Feed, ring: &mut rtrb::Producer<f32>, scratch: &mut [f32]) {
    let oc = feed.out_channels();
    let room = (ring.slots() / oc * oc).min(scratch.len() / oc * oc);
    if room == 0 {
        return;
    }
    let Some(buf) = scratch.get_mut(..room) else { return };
    let n = feed.fill(buf) * oc;
    if let (Ok(mut chunk), Some(src)) = (ring.write_chunk(n), buf.get(..n)) {
        let (a, b) = chunk.as_mut_slices();
        for (d, s) in a.iter_mut().chain(b.iter_mut()).zip(src) {
            *d = *s;
        }
        chunk.commit_all();
    }
}

/// The feeder thread: keeps the ring full and publishes the heard position until stopped or a
/// one-shot has been heard to its end.
fn feed_loop(mut feed: Feed, mut ring: rtrb::Producer<f32>, mut scratch: Vec<f32>, shared: &Shared) {
    let capacity = ring.buffer().capacity();
    let oc = feed.out_channels();
    while !shared.stop.load(Ordering::Relaxed) {
        push(&mut feed, &mut ring, &mut scratch);
        let queued = (capacity.saturating_sub(ring.slots()) / oc) as u64;
        let heard = feed.fed().saturating_sub(queued);
        match feed.source_at(heard) {
            Some(p) => shared.heard.store(p.to_bits(), Ordering::Relaxed),
            None => {
                shared.heard.store((feed.frames() as f64).to_bits(), Ordering::Relaxed);
                shared.done.store(true, Ordering::Relaxed);
                break;
            }
        }
        std::thread::sleep(FEED_PERIOD);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(x: Vec<f32>, ch: u16, rate: u32, dev_rate: u32, dev_ch: u16, opts: PlayOptions) -> Feed {
        Feed::new(Arc::from(x), ch, rate, dev_rate, dev_ch, opts)
    }

    fn drain(f: &mut Feed, oc: usize) -> Vec<f32> {
        let mut out = Vec::new();
        let mut block = vec![0.0f32; 512 * oc];
        loop {
            let n = f.fill(&mut block);
            out.extend_from_slice(&block[..n * oc]);
            if n == 0 || out.len() > 10_000_000 {
                return out;
            }
        }
    }

    #[test]
    fn a_one_shot_at_the_devices_rate_plays_the_buffer_once_then_finishes() {
        let x: Vec<f32> = (0..1000).map(|k| (k as f32 / 1000.0) - 0.5).collect();
        let mut f = feed(x.clone(), 1, 48_000, 48_000, 1, PlayOptions::default());
        let out = drain(&mut f, 1);
        assert_eq!(out, x, "copied as it was");
        assert!(f.finished());
        let mut block = [9.0f32; 8];
        assert_eq!(f.fill(&mut block), 0, "nothing more once it ends");
        assert_eq!(block, [9.0; 8], "and the rest is left alone");
    }

    #[test]
    fn mono_goes_to_every_channel_and_stereo_is_averaged_for_a_mono_device() {
        let mut f = feed(vec![0.25, -0.5], 1, 48_000, 48_000, 2, PlayOptions::default());
        assert_eq!(drain(&mut f, 2), vec![0.25, 0.25, -0.5, -0.5]);
        let mut g = feed(vec![0.2, 0.4, -0.2, 0.0], 2, 48_000, 48_000, 1, PlayOptions::default());
        let out = drain(&mut g, 1);
        assert!((out[0] - 0.3).abs() < 1e-6 && (out[1] + 0.1).abs() < 1e-6, "{out:?}");
        let mut h = feed(vec![0.2, 0.4], 2, 48_000, 48_000, 4, PlayOptions::default());
        assert_eq!(drain(&mut h, 4), vec![0.2, 0.4, 0.0, 0.0], "channels the buffer lacks are silent");
    }

    #[test]
    fn a_different_device_rate_keeps_the_length_and_the_pitch() {
        let sr = 44_100u32;
        let hz = 441.0f32;
        let x: Vec<f32> = (0..sr as usize).map(|k| 0.5 * (std::f32::consts::TAU * hz * k as f32 / sr as f32).sin()).collect();
        let mut f = feed(x, 1, sr, 48_000, 1, PlayOptions::default());
        let out = drain(&mut f, 1);
        assert!((out.len() as i64 - 48_000).abs() <= 2, "one second stays one second: {}", out.len());
        let crossings = out.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
        assert!((crossings as f32 - hz).abs() <= 2.0, "the pitch is kept: {crossings} cycles");
        let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak > 0.45 && peak <= 0.5 + 1e-6, "the level is kept: {peak}");
    }

    #[test]
    fn a_loop_wraps_inside_the_buffer_and_starts_where_asked() {
        let x: Vec<f32> = (0..100).map(|k| k as f32 / 100.0).collect();
        let mut f = feed(x, 1, 48_000, 48_000, 1, PlayOptions { looping: true, start: 60 });
        assert_eq!(f.source_at(0), Some(60.0));
        let mut block = vec![0.0f32; 250];
        assert_eq!(f.fill(&mut block), 250, "a loop never runs out");
        assert!((block[0] - 0.6).abs() < 1e-6 && (block[40] - 0.0).abs() < 1e-6, "it wraps to the start");
        assert!(!f.finished());
        for n in [0u64, 39, 40, 1_000, 123_456_789] {
            let p = f.source_at(n).unwrap();
            assert!((0.0..100.0).contains(&p), "{n}: {p}");
        }
        let resampled = feed((0..100).map(|k| k as f32).collect(), 1, 44_100, 48_000, 1, PlayOptions { looping: true, start: 0 });
        assert!((0..10_000u64).all(|n| resampled.source_at(n).is_some_and(|p| (0.0..100.0).contains(&p))));
    }

    #[test]
    fn hostile_buffers_and_numbers_play_silence_or_nothing_and_never_panic() {
        let mut f = feed(vec![f32::NAN, f32::INFINITY, 7.0, -7.0], 1, 0, u32::MAX, 0, PlayOptions { looping: false, start: usize::MAX });
        let out = drain(&mut f, 1);
        assert!(out.iter().all(|s| s.is_finite() && s.abs() <= 1.0), "{out:?}");
        let mut empty = feed(Vec::new(), 1, 48_000, 48_000, 2, PlayOptions { looping: true, start: 0 });
        assert!(empty.finished() && drain(&mut empty, 2).is_empty(), "an empty loop is over at once");
        let mut odd = feed(vec![0.1, 0.2, 0.3], 2, 48_000, 48_000, 2, PlayOptions::default());
        assert_eq!(drain(&mut odd, 2), vec![0.1, 0.2], "a partial frame is left out");
        let mut tiny = [0.0f32; 1];
        let mut stereo = feed(vec![0.1, 0.2], 1, 48_000, 48_000, 2, PlayOptions::default());
        assert_eq!(stereo.fill(&mut tiny), 0, "no room for a whole frame");
    }

    #[test]
    fn a_device_that_is_not_there_is_an_error_not_a_crash() {
        let r = Player::open(Some("weavecraft-no-such-device-for-tests"), Arc::from(vec![0.0f32; 480]), 1, 48_000, PlayOptions::default());
        assert!(r.is_err(), "a missing device is refused");
    }

    #[test]
    fn a_real_device_plays_silence_and_its_position_moves_or_the_test_says_why_it_skipped() {
        // Silence, so a machine with speakers hears nothing.
        let x: Arc<[f32]> = Arc::from(vec![0.0f32; 48_000]);
        let p = match Player::open(None, x, 1, 48_000, PlayOptions { looping: true, start: 0 }) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("skipped: no output device could be opened here ({e})");
                return;
            }
        };
        let mut moved = false;
        for _ in 0..200 {
            std::thread::sleep(Duration::from_millis(10));
            if p.position() > 0.0 {
                moved = true;
                break;
            }
        }
        assert!(moved, "the heard position moves while the device plays ({:?})", p.info());
        assert!(p.position() < p.duration() && !p.finished(), "a loop stays inside the buffer");
        drop(p);
    }
}
