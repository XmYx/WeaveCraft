//! The device sides of the rings: what runs inside the OS audio callbacks.
//!
//! Everything here is wait-free and allocation-free: copying between a device buffer and an
//! [`rtrb`] ring, and relaxed atomic counters the UI reads.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// Counters shared by the device callbacks, the audio clock and the UI. All atomics, so reading
/// them from any thread never blocks the audio.
#[derive(Debug, Default)]
pub struct Stats {
    /// Output callbacks that found the ring short and played (part) silence.
    xruns: AtomicU64,
    /// Input callbacks whose samples did not fit the ring (the clock stopped reading).
    overruns: AtomicU64,
    /// Device callbacks served (output and input).
    callbacks: AtomicU64,
    /// Blocks the audio clock computed.
    blocks: AtomicU64,
    /// Blocks whose compute took longer than their duration.
    late_blocks: AtomicU64,
    /// Compute time of the last block over its duration, in thousandths.
    load_milli: AtomicU32,
    /// The last block's output peak, as `f32` bits.
    peak_out: AtomicU32,
    /// The last input block's peak, as `f32` bits.
    peak_in: AtomicU32,
    /// Set by a device error callback; the device manager reopens the device.
    lost: AtomicBool,
    /// The largest output callback seen, in samples: the clock keeps at least this much queued.
    out_request: AtomicU32,
}

/// A copy of [`Stats`] for display.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StatsSnapshot {
    pub xruns: u64,
    pub overruns: u64,
    pub callbacks: u64,
    pub blocks: u64,
    pub late_blocks: u64,
    /// Compute time over block time: 1.0 is the whole budget.
    pub load: f32,
    pub peak_out: f32,
    pub peak_in: f32,
    pub lost: bool,
}

impl Stats {
    pub fn snapshot(&self) -> StatsSnapshot {
        StatsSnapshot {
            xruns: self.xruns.load(Ordering::Relaxed),
            overruns: self.overruns.load(Ordering::Relaxed),
            callbacks: self.callbacks.load(Ordering::Relaxed),
            blocks: self.blocks.load(Ordering::Relaxed),
            late_blocks: self.late_blocks.load(Ordering::Relaxed),
            load: self.load_milli.load(Ordering::Relaxed) as f32 / 1000.0,
            peak_out: f32::from_bits(self.peak_out.load(Ordering::Relaxed)),
            peak_in: f32::from_bits(self.peak_in.load(Ordering::Relaxed)),
            lost: self.lost.load(Ordering::Relaxed),
        }
    }

    /// Marks the device as gone (an error callback said so).
    pub fn mark_lost(&self) {
        self.lost.store(true, Ordering::Relaxed);
    }

    /// Clears the lost mark after the device was reopened.
    pub fn clear_lost(&self) {
        self.lost.store(false, Ordering::Relaxed);
    }

    pub(crate) fn block_done(&self, load: f32, peak_out: f32) {
        self.blocks.fetch_add(1, Ordering::Relaxed);
        if load > 1.0 {
            self.late_blocks.fetch_add(1, Ordering::Relaxed);
        }
        let milli = if load.is_finite() { (load * 1000.0).clamp(0.0, u32::MAX as f32) as u32 } else { 0 };
        self.load_milli.store(milli, Ordering::Relaxed);
        self.peak_out.store(peak_out.to_bits(), Ordering::Relaxed);
    }

    /// The largest output device buffer seen so far, in samples (all channels).
    pub fn output_request(&self) -> usize {
        self.out_request.load(Ordering::Relaxed) as usize
    }

    pub(crate) fn input_peak(&self, peak: f32) {
        self.peak_in.store(peak.to_bits(), Ordering::Relaxed);
    }
}

/// The output device's end of the ring: the audio clock writes interleaved frames, the device
/// callback reads them.
pub struct OutputSide {
    pub(crate) ring: rtrb::Consumer<f32>,
    pub(crate) stats: Arc<Stats>,
}

impl std::fmt::Debug for OutputSide {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutputSide").field("queued", &self.ring.slots()).finish_non_exhaustive()
    }
}

impl OutputSide {
    /// Fills one device buffer (interleaved samples). What the ring holds is copied; the rest is
    /// silence and counts as an xrun. Never allocates, locks or waits.
    pub fn fill(&mut self, out: &mut [f32]) {
        self.stats.callbacks.fetch_add(1, Ordering::Relaxed);
        // the device's buffer size, so the clock can queue enough ahead of the next callback
        self.stats.out_request.fetch_max(u32::try_from(out.len()).unwrap_or(u32::MAX), Ordering::Relaxed);
        let n = out.len().min(self.ring.slots());
        let mut copied = 0;
        if let Ok(chunk) = self.ring.read_chunk(n) {
            let (a, b) = chunk.as_slices();
            for (o, s) in out.iter_mut().zip(a.iter().chain(b.iter())) {
                *o = *s;
                copied += 1;
            }
            chunk.commit_all();
        }
        if copied < out.len() {
            if let Some(rest) = out.get_mut(copied..) {
                rest.fill(0.0);
            }
            self.stats.xruns.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Samples waiting in the ring.
    pub fn queued(&self) -> usize {
        self.ring.slots()
    }

    pub fn stats(&self) -> &Arc<Stats> {
        &self.stats
    }
}

/// The input device's end of the ring: the device callback writes interleaved frames, the audio
/// clock reads them.
pub struct InputSide {
    pub(crate) ring: rtrb::Producer<f32>,
    pub(crate) stats: Arc<Stats>,
}

impl std::fmt::Debug for InputSide {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InputSide").field("free", &self.ring.slots()).finish_non_exhaustive()
    }
}

impl InputSide {
    /// Queues one device buffer (interleaved samples). Samples that do not fit are dropped and
    /// counted as an overrun. Never allocates, locks or waits.
    pub fn push(&mut self, data: &[f32]) {
        self.stats.callbacks.fetch_add(1, Ordering::Relaxed);
        let n = data.len().min(self.ring.slots());
        if let Ok(mut chunk) = self.ring.write_chunk(n) {
            let (a, b) = chunk.as_mut_slices();
            for (d, s) in a.iter_mut().chain(b.iter_mut()).zip(data.iter()) {
                *d = *s;
            }
            chunk.commit_all();
        }
        if n < data.len() {
            self.stats.overruns.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn stats(&self) -> &Arc<Stats> {
        &self.stats
    }
}
