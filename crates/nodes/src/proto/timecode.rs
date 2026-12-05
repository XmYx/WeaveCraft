//! Timecode for show control, from the open MIDI 1.0 and SMPTE 12M descriptions: hours,
//! minutes, seconds and frames at 24, 25, 29.97 drop-frame or 30 frames a second; MIDI time code
//! quarter frames and full-frame messages; MIDI show control cue messages; and linear time code
//! (LTC), the 80-bit frame carried as a biphase-mark audio signal, written and read.

/// The frame rates timecode counts in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rate {
    Fps24,
    Fps25,
    /// 29.97 frames a second, dropping frame numbers 0 and 1 each minute except every tenth.
    Fps2997Drop,
    Fps30,
}

impl Rate {
    pub const ALL: [Rate; 4] = [Rate::Fps24, Rate::Fps25, Rate::Fps2997Drop, Rate::Fps30];

    /// Frame numbers per timecode second.
    pub fn nominal(self) -> u32 {
        match self {
            Rate::Fps24 => 24,
            Rate::Fps25 => 25,
            Rate::Fps2997Drop | Rate::Fps30 => 30,
        }
    }

    /// Frames per real second.
    pub fn fps(self) -> f64 {
        match self {
            Rate::Fps2997Drop => 30_000.0 / 1001.0,
            r => f64::from(r.nominal()),
        }
    }

    /// The two-bit code MIDI time code uses.
    pub fn code(self) -> u8 {
        match self {
            Rate::Fps24 => 0,
            Rate::Fps25 => 1,
            Rate::Fps2997Drop => 2,
            Rate::Fps30 => 3,
        }
    }

    pub fn from_code(c: u8) -> Rate {
        match c & 3 {
            0 => Rate::Fps24,
            1 => Rate::Fps25,
            2 => Rate::Fps2997Drop,
            _ => Rate::Fps30,
        }
    }
}

/// Frames in one day at `rate`.
fn day(rate: Rate) -> i64 {
    match rate {
        Rate::Fps2997Drop => 17_982 * 6 * 24,
        r => i64::from(r.nominal()) * 86_400,
    }
}

/// A timecode address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timecode {
    pub hours: u8,
    pub minutes: u8,
    pub seconds: u8,
    pub frames: u8,
    pub rate: Rate,
}

impl Timecode {
    /// The address of frame `n` counted from midnight (wrapping at a day).
    pub fn from_frames(n: i64, rate: Rate) -> Timecode {
        let mut n = n.rem_euclid(day(rate));
        if rate == Rate::Fps2997Drop {
            let (d, m) = (n / 17_982, n % 17_982);
            n += 18 * d + if m > 1 { 2 * ((m - 2) / 1798) } else { 0 };
        }
        let fps = i64::from(rate.nominal());
        Timecode {
            frames: (n % fps) as u8,
            seconds: ((n / fps) % 60) as u8,
            minutes: ((n / (fps * 60)) % 60) as u8,
            hours: ((n / (fps * 3600)) % 24) as u8,
            rate,
        }
    }

    /// The frame count from midnight this address names.
    pub fn to_frames(self) -> i64 {
        let fps = i64::from(self.rate.nominal());
        let (h, m, s, f) = (i64::from(self.hours), i64::from(self.minutes), i64::from(self.seconds), i64::from(self.frames));
        let n = ((h * 60 + m) * 60 + s) * fps + f;
        if self.rate == Rate::Fps2997Drop {
            let total = h * 60 + m;
            n - 2 * (total - total / 10)
        } else {
            n
        }
    }

    /// The address at `seconds` of real time (non-finite is 0).
    pub fn from_seconds(seconds: f64, rate: Rate) -> Timecode {
        let s = if seconds.is_finite() { seconds.clamp(-1.0e9, 1.0e9) } else { 0.0 };
        Timecode::from_frames((s * rate.fps() + 1.0e-6).floor() as i64, rate)
    }

    /// Real seconds from midnight to the start of this frame.
    pub fn to_seconds(self) -> f64 {
        self.to_frames() as f64 / self.rate.fps()
    }

    /// Are the fields inside their ranges (and not a dropped frame number)?
    pub fn is_valid(self) -> bool {
        let dropped = self.rate == Rate::Fps2997Drop && self.seconds == 0 && self.frames < 2 && !self.minutes.is_multiple_of(10);
        self.hours < 24 && self.minutes < 60 && self.seconds < 60 && u32::from(self.frames) < self.rate.nominal() && !dropped
    }
}

impl std::fmt::Display for Timecode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let sep = if self.rate == Rate::Fps2997Drop { ';' } else { ':' };
        write!(f, "{:02}:{:02}:{:02}{sep}{:02}", self.hours, self.minutes, self.seconds, self.frames)
    }
}

// --- MIDI time code ---

/// The eight quarter-frame messages (status 0xF1 and one data byte each) that send `tc`.
pub fn mtc_quarter_frames(tc: Timecode) -> [[u8; 2]; 8] {
    let v = [
        tc.frames & 0x0f,
        (tc.frames >> 4) & 0x01,
        tc.seconds & 0x0f,
        (tc.seconds >> 4) & 0x03,
        tc.minutes & 0x0f,
        (tc.minutes >> 4) & 0x03,
        tc.hours & 0x0f,
        (tc.rate.code() << 1) | ((tc.hours >> 4) & 0x01),
    ];
    let mut out = [[0xf1, 0]; 8];
    for (k, (o, d)) in out.iter_mut().zip(v).enumerate() {
        o[1] = ((k as u8) << 4) | d;
    }
    out
}

/// Assembles quarter frames into addresses.
#[derive(Clone, Debug, Default)]
pub struct MtcReader {
    pieces: [u8; 8],
    seen: u8,
}

impl MtcReader {
    /// Takes one quarter frame's data byte; the address when the eighth piece completes a set.
    /// The address is the one being sent, two frames behind the moment the set completes.
    pub fn push(&mut self, data: u8) -> Option<Timecode> {
        let k = usize::from((data >> 4) & 7);
        if let Some(p) = self.pieces.get_mut(k) {
            *p = data & 0x0f;
        }
        self.seen |= 1 << k;
        if k != 7 || self.seen != 0xff {
            if k == 7 {
                self.seen = 0;
            }
            return None;
        }
        self.seen = 0;
        let p = self.pieces;
        let tc = Timecode {
            frames: p[0] | ((p[1] & 1) << 4),
            seconds: p[2] | ((p[3] & 3) << 4),
            minutes: p[4] | ((p[5] & 3) << 4),
            hours: p[6] | ((p[7] & 1) << 4),
            rate: Rate::from_code(p[7] >> 1),
        };
        tc.is_valid().then_some(tc)
    }
}

/// The full-frame system-exclusive message that jumps a receiver to `tc`.
pub fn mtc_full_frame(tc: Timecode) -> [u8; 10] {
    [0xf0, 0x7f, 0x7f, 0x01, 0x01, (tc.rate.code() << 5) | (tc.hours & 0x1f), tc.minutes, tc.seconds, tc.frames, 0xf7]
}

/// The address a full-frame message carries.
pub fn parse_mtc_full_frame(m: &[u8]) -> Option<Timecode> {
    if m.len() != 10 || m[..5] != [0xf0, 0x7f, 0x7f, 0x01, 0x01] || m[9] != 0xf7 {
        return None;
    }
    let tc = Timecode { hours: m[5] & 0x1f, minutes: m[6], seconds: m[7], frames: m[8], rate: Rate::from_code(m[5] >> 5) };
    tc.is_valid().then_some(tc)
}

// --- MIDI show control ---

/// The longest cue number sent or read.
pub const MAX_CUE: usize = 32;

/// MIDI show control commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShowCommand {
    Go,
    Stop,
    Resume,
    Load,
    AllOff,
    Reset,
}

impl ShowCommand {
    fn code(self) -> u8 {
        match self {
            ShowCommand::Go => 0x01,
            ShowCommand::Stop => 0x02,
            ShowCommand::Resume => 0x03,
            ShowCommand::Load => 0x05,
            ShowCommand::AllOff => 0x08,
            ShowCommand::Reset => 0x0a,
        }
    }

    fn from_code(c: u8) -> Option<ShowCommand> {
        Some(match c {
            0x01 => ShowCommand::Go,
            0x02 => ShowCommand::Stop,
            0x03 => ShowCommand::Resume,
            0x05 => ShowCommand::Load,
            0x08 => ShowCommand::AllOff,
            0x0a => ShowCommand::Reset,
            _ => return None,
        })
    }
}

/// A show-control message to `device` (0..=0x7f; 0x7f is everyone) in command format `format`
/// (0x01 lighting, 0x10 sound, 0x7f all), with a cue number of digits and points.
pub fn msc(device: u8, format: u8, cmd: ShowCommand, cue: &str) -> Vec<u8> {
    let mut m = vec![0xf0, 0x7f, device & 0x7f, 0x02, format & 0x7f, cmd.code()];
    m.extend(cue.bytes().filter(|b| b.is_ascii_digit() || *b == b'.').take(MAX_CUE));
    m.push(0xf7);
    m
}

/// The device, format, command and cue number of a show-control message.
pub fn parse_msc(m: &[u8]) -> Option<(u8, u8, ShowCommand, String)> {
    if m.len() < 7 || m.len() > 7 + MAX_CUE || m[..2] != [0xf0, 0x7f] || m[3] != 0x02 || m.last() != Some(&0xf7) {
        return None;
    }
    let cmd = ShowCommand::from_code(m[5])?;
    let cue = &m[6..m.len() - 1];
    if !cue.iter().all(|b| b.is_ascii_digit() || *b == b'.') {
        return None;
    }
    Some((m[2], m[4], cmd, String::from_utf8_lossy(cue).into_owned()))
}

// --- linear time code ---

const SYNC: [bool; 16] = [false, false, true, true, true, true, true, true, true, true, true, true, true, true, false, true];

/// The 80 bits of one LTC frame for `tc`, user bits zero, with the polarity bit set so every
/// frame starts at the same level.
pub fn ltc_bits(tc: Timecode) -> [bool; 80] {
    let mut b = [false; 80];
    let mut put = |at: usize, width: usize, v: u8| {
        for k in 0..width {
            if let Some(slot) = b.get_mut(at + k) {
                *slot = (v >> k) & 1 == 1;
            }
        }
    };
    put(0, 4, tc.frames % 10);
    put(8, 2, tc.frames / 10);
    put(10, 1, u8::from(tc.rate == Rate::Fps2997Drop));
    put(16, 4, tc.seconds % 10);
    put(24, 3, tc.seconds / 10);
    put(32, 4, tc.minutes % 10);
    put(40, 3, tc.minutes / 10);
    put(48, 4, tc.hours % 10);
    put(56, 2, tc.hours / 10);
    for (slot, s) in b[64..].iter_mut().zip(SYNC) {
        *slot = s;
    }
    let polarity = if tc.rate == Rate::Fps25 { 59 } else { 27 };
    if b.iter().filter(|x| **x).count() % 2 == 1 {
        b[polarity] = true;
    }
    b
}

fn decode_bits(bit: impl Fn(usize) -> bool, rate: Rate) -> Option<Timecode> {
    let field = |at: usize, width: usize| (0..width).fold(0u8, |v, k| v | (u8::from(bit(at + k)) << k));
    let tc = Timecode {
        frames: field(0, 4) + 10 * field(8, 2),
        seconds: field(16, 4) + 10 * field(24, 3),
        minutes: field(32, 4) + 10 * field(40, 3),
        hours: field(48, 4) + 10 * field(56, 2),
        rate,
    };
    tc.is_valid().then_some(tc)
}

/// Writes LTC as audio, following a clock: the level at any time is worked out from the frame
/// it falls in, so the signal stays locked to the transport through jumps and loops.
#[derive(Clone, Debug)]
pub struct LtcWriter {
    rate: Rate,
    frame: i64,
    bits: [bool; 80],
    ones: [u8; 81],
}

impl LtcWriter {
    pub fn new(rate: Rate) -> LtcWriter {
        let mut w = LtcWriter { rate, frame: i64::MIN, bits: [false; 80], ones: [0; 81] };
        w.load(0);
        w
    }

    fn load(&mut self, frame: i64) {
        self.frame = frame;
        self.bits = ltc_bits(Timecode::from_frames(frame, self.rate));
        let mut acc = 0u8;
        for (o, b) in self.ones.iter_mut().skip(1).zip(self.bits) {
            acc += u8::from(b);
            *o = acc;
        }
    }

    /// Changes the frame rate.
    pub fn set_rate(&mut self, rate: Rate) {
        if rate != self.rate {
            self.rate = rate;
            self.load(0);
        }
    }

    /// The signal's level (+1 or -1) at `seconds` from midnight.
    pub fn level(&mut self, seconds: f64) -> f32 {
        let s = if seconds.is_finite() { seconds.clamp(0.0, 1.0e9) } else { 0.0 };
        let pos = s * self.rate.fps();
        let frame = pos.floor() as i64;
        if frame != self.frame {
            self.load(frame);
        }
        let within = ((pos - frame as f64) * 80.0).clamp(0.0, 79.999);
        let bit = within as usize;
        let half = within - bit as f64 >= 0.5;
        // one change at every bit's start, and another half-way through a one
        let changes = bit + 1 + usize::from(self.ones[bit]) + usize::from(half && self.bits[bit]);
        if changes % 2 == 1 { 1.0 } else { -1.0 }
    }
}

/// Reads LTC from audio: finds the signal's changes, tells half bits from whole ones against a
/// tracked bit length, and decodes each frame that ends in a sync word.
#[derive(Clone, Debug)]
pub struct LtcReader {
    rate: Rate,
    nominal: f32,
    period: f32,
    high: bool,
    since: u32,
    half: bool,
    reg: u128,
    count: u32,
    last: Option<Timecode>,
    /// Samples since the last frame decoded.
    quiet: u64,
}

impl LtcReader {
    pub fn new(rate: Rate, sample_rate: f64) -> LtcReader {
        let sr = if sample_rate.is_finite() { sample_rate.clamp(8_000.0, 384_000.0) } else { 48_000.0 };
        let nominal = (sr / (rate.fps() * 80.0)) as f32;
        LtcReader { rate, nominal, period: nominal, high: false, since: 0, half: false, reg: 0, count: 0, last: None, quiet: u64::MAX / 2 }
    }

    pub fn rate(&self) -> Rate {
        self.rate
    }

    fn push(&mut self, bit: bool) -> Option<Timecode> {
        self.reg = (self.reg >> 1) | (u128::from(bit) << 79);
        // a frame is read only once 80 bits have come in since the start, never from a part
        self.count = self.count.saturating_add(1);
        if self.count < 80 {
            return None;
        }
        let sync_ok = SYNC.iter().enumerate().all(|(k, s)| ((self.reg >> (64 + k)) & 1 == 1) == *s);
        if !sync_ok {
            return None;
        }
        let reg = self.reg;
        decode_bits(|i| (reg >> i) & 1 == 1, self.rate)
    }

    /// Reads one sample; the address of a frame that just ended.
    pub fn sample(&mut self, x: f32) -> Option<Timecode> {
        let x = if x.is_finite() { x } else { 0.0 };
        self.since = self.since.saturating_add(1);
        self.quiet = self.quiet.saturating_add(1);
        let edge = if self.high { x < -0.01 } else { x > 0.01 };
        if !edge {
            return None;
        }
        self.high = !self.high;
        let interval = self.since as f32;
        self.since = 0;
        let (lo, hi) = (self.nominal * 0.5, self.nominal * 1.5);
        let got = if interval > self.period * 0.75 {
            // a whole bit: a zero
            self.half = false;
            if interval < self.period * 1.5 {
                self.period = (self.period * 0.9 + interval * 0.1).clamp(lo, hi);
            }
            self.push(false)
        } else if self.half {
            self.half = false;
            self.period = (self.period * 0.9 + interval * 2.0 * 0.1).clamp(lo, hi);
            self.push(true)
        } else {
            self.half = true;
            None
        };
        if got.is_some() {
            self.last = got;
            self.quiet = 0;
        }
        got
    }

    /// The last address read, while frames keep arriving (within a few frames' time).
    pub fn current(&self) -> Option<Timecode> {
        self.last.filter(|_| (self.quiet as f32) < self.nominal * 80.0 * 4.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_counts_and_addresses_agree() {
        for rate in Rate::ALL {
            for n in [0i64, 1, 1799, 1800, 17_982, 107_892, 2_589_407] {
                let tc = Timecode::from_frames(n, rate);
                assert!(tc.is_valid(), "{rate:?} {n} {tc}");
                assert_eq!(tc.to_frames(), n % day(rate), "{rate:?} {n}");
            }
        }
        // drop-frame skips 00 and 01 at the start of a minute, except every tenth minute
        assert_eq!(Timecode::from_frames(1800, Rate::Fps2997Drop).to_string(), "00:01:00;02");
        assert_eq!(Timecode::from_frames(17_982, Rate::Fps2997Drop).to_string(), "00:10:00;00");
    }

    #[test]
    fn mtc_quarter_and_full_frames_round_trip() {
        let tc = Timecode { hours: 23, minutes: 59, seconds: 58, frames: 24, rate: Rate::Fps25 };
        let mut r = MtcReader::default();
        let mut got = None;
        for q in mtc_quarter_frames(tc) {
            assert_eq!(q[0], 0xf1);
            got = r.push(q[1]).or(got);
        }
        assert_eq!(got, Some(tc));
        assert_eq!(parse_mtc_full_frame(&mtc_full_frame(tc)), Some(tc));
        // a set missing a piece gives nothing
        let mut r = MtcReader::default();
        assert!(mtc_quarter_frames(tc).iter().skip(1).all(|q| r.push(q[1]).is_none()));
    }

    #[test]
    fn show_control_cues_round_trip() {
        let m = msc(1, 0x01, ShowCommand::Go, "12.5");
        assert_eq!(m[..6], [0xf0, 0x7f, 1, 0x02, 0x01, 0x01]);
        assert_eq!(parse_msc(&m), Some((1, 1, ShowCommand::Go, "12.5".into())));
        assert!(parse_msc(&[0xf0, 0x7f, 1, 2, 1, 0x7e, 0xf7]).is_none());
        assert!(parse_msc(&[0xf0]).is_none());
    }

    #[test]
    fn ltc_frames_carry_sync_and_even_polarity() {
        for rate in Rate::ALL {
            let b = ltc_bits(Timecode::from_frames(123_456, rate));
            assert_eq!(b[64..], SYNC);
            assert_eq!(b.iter().filter(|x| **x).count() % 2, 0);
            assert_eq!(decode_bits(|i| b[i], rate), Some(Timecode::from_frames(123_456, rate)));
        }
    }

    #[test]
    fn written_ltc_reads_back() {
        for rate in [Rate::Fps25, Rate::Fps2997Drop] {
            let sr = 48_000.0;
            let mut w = LtcWriter::new(rate);
            let mut r = LtcReader::new(rate, sr);
            let start = 3_600.0 + 12.0;
            let mut read = Vec::new();
            for k in 0..(sr as usize) {
                let t = start + k as f64 / sr;
                if let Some(tc) = r.sample(w.level(t) * 0.5) {
                    read.push(tc);
                }
            }
            // about one frame a frame-time once locked, each one after the last
            assert!(read.len() as f64 > rate.fps() * 0.8, "{rate:?}: {}", read.len());
            assert!(read.windows(2).all(|p| p[1].to_frames() == p[0].to_frames() + 1));
            let first = read[0].to_seconds();
            assert!(first >= start && first < start + 0.2, "{rate:?}: {first}");
            assert!(r.current().is_some());
        }
    }

    #[test]
    fn the_reader_survives_noise() {
        let mut r = LtcReader::new(Rate::Fps30, 48_000.0);
        let mut seed = 99u64;
        for _ in 0..100_000 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let x = (seed % 2001) as f32 / 1000.0 - 1.0;
            let _ = r.sample(x);
        }
        let _ = r.sample(f32::NAN);
    }
}
