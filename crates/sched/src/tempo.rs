//! The running tempo: the document's, or one followed from outside (MIDI clock, tempo peers on
//! the network), held so that the beat stays continuous when the tempo changes.
//!
//! Nodes read the beat as `time × bpm / 60`. A tempo change on its own would make the beat jump,
//! so [`Runner::retime`](crate::Runner::retime) moves the runner's time with it: the beat stays
//! where it was and only its speed changes.

use weavecraft_nodes::proto::midi::{Message, MidiMsg};

/// MIDI clock ticks per beat.
pub const CLOCK_PER_BEAT: u32 = 24;
/// The slowest and fastest tempo followed or sent.
pub const MIN_BPM: f64 = 20.0;
pub const MAX_BPM: f64 = 400.0;
/// How many (time, ticks) samples the clock follower keeps.
const WINDOW: usize = 64;
/// The shortest stretch of clock the follower measures a tempo over, in seconds.
const MIN_SPAN: f64 = 0.4;

/// What the runner does about tempo beside the document's.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TempoSettings {
    /// Follow the MIDI clock arriving on the input port.
    pub follow_clock: bool,
    /// Send MIDI clock (24 a beat) on the output port.
    pub send_clock: bool,
}

/// The tempo state a runner keeps.
#[derive(Clone, Debug)]
pub struct Tempo {
    /// The tempo in force instead of the document's, while one is followed or set live.
    pub bpm: Option<f64>,
    pub settings: TempoSettings,
    /// Clock ticks counted since the follower started.
    ticks: u64,
    /// (seconds, ticks) at the end of recent blocks that had clock, oldest first (a fixed ring).
    seen: [(f64, u64); WINDOW],
    seen_len: usize,
    seen_at: usize,
    /// A Start arrived: the beat goes back to zero at the next block.
    pub(crate) start: bool,
    /// The next MIDI clock tick to send, in beats.
    pub(crate) next_send: f64,
    /// Ticks in this block (scratch).
    block_ticks: u32,
    /// Seconds of audio run since the runner started: the follower's own clock, which a tempo
    /// change (that moves the runner's time to keep the beat) leaves alone.
    elapsed: f64,
}

impl Default for Tempo {
    fn default() -> Self {
        Tempo {
            bpm: None,
            settings: TempoSettings::default(),
            ticks: 0,
            seen: [(0.0, 0); WINDOW],
            seen_len: 0,
            seen_at: 0,
            start: false,
            next_send: 0.0,
            block_ticks: 0,
            elapsed: 0.0,
        }
    }
}

/// A tempo held to the range, or `None` for a non-finite one.
pub fn clean_bpm(bpm: f64) -> Option<f64> {
    bpm.is_finite().then(|| bpm.clamp(MIN_BPM, MAX_BPM))
}

impl Tempo {
    /// Looks at MIDI that arrived for clock, Start and Stop.
    pub(crate) fn hear(&mut self, msgs: &[MidiMsg]) {
        if !self.settings.follow_clock {
            return;
        }
        for m in msgs {
            match m.message() {
                Some(Message::Clock) => self.block_ticks = self.block_ticks.saturating_add(1),
                Some(Message::Start) => {
                    self.start = true;
                    self.forget();
                }
                _ => {}
            }
        }
    }

    /// Ends a block `dt` seconds long: the tempo the clock showed over the window, when it has
    /// moved by more than a twentieth of a beat a minute.
    pub(crate) fn block_end(&mut self, dt: f64) -> Option<f64> {
        if dt.is_finite() && dt > 0.0 {
            self.elapsed += dt;
        }
        let time = self.elapsed;
        if !self.settings.follow_clock || self.block_ticks == 0 {
            return None;
        }
        self.ticks += u64::from(self.block_ticks);
        self.block_ticks = 0;
        // samples at least a twentieth of a second apart, so the window spans most of a second
        // whatever the block size: a sample too close to the last one replaces it
        let last = (self.seen_at + WINDOW - 1) % WINDOW;
        if self.seen_len > 1 && time - self.seen[last].0 < 0.05 {
            self.seen[last] = (time, self.ticks);
        } else {
            self.seen[self.seen_at] = (time, self.ticks);
            self.seen_at = (self.seen_at + 1) % WINDOW;
            self.seen_len = (self.seen_len + 1).min(WINDOW);
        }
        let oldest = self.seen[(self.seen_at + WINDOW - self.seen_len) % WINDOW];
        let span = time - oldest.0;
        if span < MIN_SPAN {
            return None;
        }
        // the slope of ticks over time, fitted to every sample: a block-sized jitter in when the
        // ticks arrive averages out
        let n = self.seen_len as f64;
        let pts = (0..self.seen_len).map(|k| self.seen[(self.seen_at + WINDOW - self.seen_len + k) % WINDOW]);
        let (mt, mk) = pts.clone().fold((0.0, 0.0), |(a, b), (t, k)| (a + t / n, b + k as f64 / n));
        let (cov, var) = pts.fold((0.0, 0.0), |(c, v), (t, k)| (c + (t - mt) * (k as f64 - mk), v + (t - mt) * (t - mt)));
        if var <= 0.0 {
            return None;
        }
        let bpm = clean_bpm(cov / var / f64::from(CLOCK_PER_BEAT) * 60.0)?;
        // a whole bpm resolution is plenty for MIDI clock, which jitters by a tick's worth
        let bpm = (bpm * 10.0).round() / 10.0;
        match self.bpm {
            Some(old) if (old - bpm).abs() < 0.05 => None,
            _ => Some(bpm),
        }
    }

    /// Drops what the follower measured (a Start, or following turned off).
    pub(crate) fn forget(&mut self) {
        self.ticks = 0;
        self.seen_len = 0;
        self.seen_at = 0;
        self.block_ticks = 0;
    }

    /// The clock ticks to send in a block from beat `from` to beat `to`: how many, starting at
    /// [`Tempo::next_send`], which moves past them.
    pub(crate) fn ticks_to_send(&mut self, from: f64, to: f64) -> u32 {
        if !self.settings.send_clock || from.is_nan() || to.is_nan() || to <= from {
            return 0;
        }
        let step = 1.0 / f64::from(CLOCK_PER_BEAT);
        // a jump (rewind, retime) puts the next tick right after `from`
        if self.next_send < from - step || self.next_send > to + 1.0 {
            self.next_send = (from / step).ceil() * step;
        }
        let mut n = 0;
        while self.next_send < to && n < 1024 {
            self.next_send += step;
            n += 1;
        }
        n
    }
}

/// The MIDI clock message.
pub fn clock_msg() -> Option<MidiMsg> {
    MidiMsg::new(&[0xF8])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_steady_clock_reads_as_its_tempo() {
        let mut t = Tempo::default();
        t.settings.follow_clock = true;
        let clock = clock_msg().unwrap();
        // 140 bpm: 56 ticks a second; blocks of 10 ms
        let mut got = None;
        let mut sent = 0.0f64;
        for b in 1..=200 {
            let time = f64::from(b) * 0.01;
            let due = (time * 140.0 / 60.0 * 24.0).floor();
            let n = (due - sent) as usize;
            sent = due;
            t.hear(&vec![clock; n]);
            if let Some(bpm) = t.block_end(0.01) {
                got = Some(bpm);
                t.bpm = Some(bpm);
            }
        }
        let bpm = got.unwrap();
        assert!((bpm - 140.0).abs() < 1.5, "{bpm}");
    }

    #[test]
    fn ticks_sent_match_the_beats_passed() {
        let mut t = Tempo::default();
        t.settings.send_clock = true;
        let mut n = 0;
        let mut beat = 0.0;
        for _ in 0..100 {
            n += t.ticks_to_send(beat, beat + 0.1);
            beat += 0.1;
        }
        assert!((i64::from(n) - 240).abs() <= 1, "{n}");
    }
}
