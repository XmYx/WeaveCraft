//! MIDI 1.0 messages from the open MIDI 1.0 specification: the short channel and system
//! messages, how many data bytes each status takes, running status, and a byte-stream parser for
//! what a MIDI device delivers.
//!
//! Every byte from a device is hostile. The parser keeps a fixed amount of state and never
//! allocates, so it can run inside a device callback: a status byte in the middle of a message
//! drops the partial message, system real-time bytes (clock, start, stop) are delivered at once
//! wherever they fall without disturbing the message they interrupt, data bytes with no status
//! are dropped and counted, and system exclusive messages are skipped (counted, never stored),
//! however long they are.
//!
//! A [`MidiMsg`] is at most three bytes and `Copy`, so it travels through lock-free rings. It
//! packs into a `u32` ([`MidiMsg::pack`]) to ride on an event wire inside the engine.

/// One short MIDI message: a status byte and up to two data bytes, always well formed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct MidiMsg {
    bytes: [u8; 3],
    len: u8,
}

/// What one message means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Message {
    /// A key pressed; `velocity` 1..=127 (a note on with velocity 0 is a [`Message::NoteOff`]).
    NoteOn {
        channel: u8,
        key: u8,
        velocity: u8,
    },
    NoteOff {
        channel: u8,
        key: u8,
        velocity: u8,
    },
    /// Pressure on one held key (polyphonic aftertouch).
    KeyPressure {
        channel: u8,
        key: u8,
        pressure: u8,
    },
    /// A controller (knob, fader, pedal) moved.
    Controller {
        channel: u8,
        number: u8,
        value: u8,
    },
    Program {
        channel: u8,
        program: u8,
    },
    /// Pressure on the whole keyboard (channel aftertouch).
    ChannelPressure {
        channel: u8,
        pressure: u8,
    },
    /// Pitch bend, -8192..=8191 with 0 at rest.
    PitchBend {
        channel: u8,
        value: i16,
    },
    /// One MIDI time code quarter frame (its data byte).
    TimecodeQuarter(u8),
    /// The song position, in sixteenth notes.
    SongPosition(u16),
    SongSelect(u8),
    TuneRequest,
    Clock,
    Start,
    Continue,
    Stop,
    ActiveSensing,
    Reset,
}

/// How many data bytes follow `status`; `None` for a byte that does not start a short message
/// (a data byte, system exclusive start and end, the undefined statuses).
pub fn data_len(status: u8) -> Option<usize> {
    match status {
        0x80..=0xBF | 0xE0..=0xEF | 0xF2 => Some(2),
        0xC0..=0xDF | 0xF1 | 0xF3 => Some(1),
        0xF6 | 0xF8 | 0xFA | 0xFB | 0xFC | 0xFE | 0xFF => Some(0),
        _ => None,
    }
}

/// Is `b` a system real-time byte (deliverable between any two bytes of another message)?
pub fn is_real_time(b: u8) -> bool {
    b >= 0xF8
}

impl MidiMsg {
    /// The message in `bytes`, when they are exactly one well-formed short message.
    pub fn new(bytes: &[u8]) -> Option<MidiMsg> {
        let (&status, data) = bytes.split_first()?;
        if data_len(status)? != data.len() || data.iter().any(|b| *b >= 0x80) {
            return None;
        }
        let mut out = MidiMsg { bytes: [status, 0, 0], len: bytes.len() as u8 };
        for (d, s) in out.bytes.iter_mut().skip(1).zip(data) {
            *d = *s;
        }
        Some(out)
    }

    /// A channel message; the channel (0..=15) and data are held to their ranges.
    fn channel_msg(kind: u8, channel: u8, a: u8, b: u8) -> MidiMsg {
        let status = (kind & 0xF0) | (channel & 0x0F);
        let len = if data_len(status) == Some(1) { 2 } else { 3 };
        MidiMsg { bytes: [status, a & 0x7F, if len == 3 { b & 0x7F } else { 0 }], len }
    }

    /// Note on, channel 0..=15.
    pub fn note_on(channel: u8, key: u8, velocity: u8) -> MidiMsg {
        MidiMsg::channel_msg(0x90, channel, key, velocity)
    }

    pub fn note_off(channel: u8, key: u8, velocity: u8) -> MidiMsg {
        MidiMsg::channel_msg(0x80, channel, key, velocity)
    }

    pub fn controller(channel: u8, number: u8, value: u8) -> MidiMsg {
        MidiMsg::channel_msg(0xB0, channel, number, value)
    }

    /// Pitch bend, `value` held to -8192..=8191.
    pub fn pitch_bend(channel: u8, value: i32) -> MidiMsg {
        let v = (value.clamp(-8192, 8191) + 8192) as u16;
        MidiMsg::channel_msg(0xE0, channel, (v & 0x7F) as u8, (v >> 7) as u8)
    }

    /// The message's bytes.
    pub fn bytes(&self) -> &[u8] {
        self.bytes.get(..usize::from(self.len)).unwrap_or(&[])
    }

    pub fn status(&self) -> u8 {
        self.bytes[0]
    }

    /// The channel (0..=15) of a channel message.
    pub fn channel(&self) -> Option<u8> {
        (self.status() < 0xF0).then_some(self.status() & 0x0F)
    }

    /// What the message means; `None` only for a message that cannot be built (never, for one
    /// made by [`MidiMsg::new`] or the parser).
    pub fn message(&self) -> Option<Message> {
        let [s, a, b] = self.bytes;
        let ch = s & 0x0F;
        Some(match s {
            0x80..=0x8F => Message::NoteOff { channel: ch, key: a, velocity: b },
            0x90..=0x9F if b == 0 => Message::NoteOff { channel: ch, key: a, velocity: 0 },
            0x90..=0x9F => Message::NoteOn { channel: ch, key: a, velocity: b },
            0xA0..=0xAF => Message::KeyPressure { channel: ch, key: a, pressure: b },
            0xB0..=0xBF => Message::Controller { channel: ch, number: a, value: b },
            0xC0..=0xCF => Message::Program { channel: ch, program: a },
            0xD0..=0xDF => Message::ChannelPressure { channel: ch, pressure: a },
            0xE0..=0xEF => Message::PitchBend { channel: ch, value: ((i16::from(b) << 7) | i16::from(a)) - 8192 },
            0xF1 => Message::TimecodeQuarter(a),
            0xF2 => Message::SongPosition((u16::from(b) << 7) | u16::from(a)),
            0xF3 => Message::SongSelect(a),
            0xF6 => Message::TuneRequest,
            0xF8 => Message::Clock,
            0xFA => Message::Start,
            0xFB => Message::Continue,
            0xFC => Message::Stop,
            0xFE => Message::ActiveSensing,
            0xFF => Message::Reset,
            _ => return None,
        })
    }

    /// The message as one number: length, status and data bytes, eight bits each.
    pub fn pack(&self) -> u32 {
        let [s, a, b] = self.bytes;
        (u32::from(self.len) << 24) | (u32::from(s) << 16) | (u32::from(a) << 8) | u32::from(b)
    }

    /// The message a [`MidiMsg::pack`] number stands for; `None` for any other number.
    pub fn unpack(v: u32) -> Option<MidiMsg> {
        let len = (v >> 24) as usize;
        let all = [(v >> 16) as u8, (v >> 8) as u8, v as u8];
        let m = MidiMsg::new(all.get(..len)?)?;
        (m.pack() == v).then_some(m)
    }

    /// The message an event value carries (see [`MidiMsg::pack`]); `None` for anything else,
    /// including non-finite and fractional values.
    pub fn from_value(v: f64) -> Option<MidiMsg> {
        if !(v.is_finite() && (0.0..=f64::from(u32::MAX)).contains(&v) && v.fract() == 0.0) {
            return None;
        }
        MidiMsg::unpack(v as u32)
    }

    /// The message as an event value.
    pub fn to_value(&self) -> f64 {
        f64::from(self.pack())
    }
}

/// Turns a MIDI byte stream into messages. Fixed size; never allocates.
#[derive(Clone, Debug, Default)]
pub struct Parser {
    /// The running status: the last channel status, reused by data bytes that come without one.
    running: u8,
    /// The status of the message being assembled (0: none).
    pending: u8,
    data: [u8; 2],
    have: u8,
    in_sysex: bool,
    /// System exclusive messages skipped.
    pub sysex_skipped: u64,
    /// Bytes dropped: data with no status, partial messages cut by a new status, undefined
    /// statuses.
    pub stray: u64,
}

impl Parser {
    pub fn new() -> Parser {
        Parser::default()
    }

    /// Takes one byte; the message it completes, if any.
    pub fn push(&mut self, b: u8) -> Option<MidiMsg> {
        if is_real_time(b) {
            // Delivered at once; the message it interrupted carries on. Undefined ones are dropped.
            let m = MidiMsg::new(&[b]);
            if m.is_none() {
                self.stray = self.stray.saturating_add(1);
            }
            return m;
        }
        if b >= 0x80 {
            return self.status(b);
        }
        if self.in_sysex {
            return None;
        }
        if self.pending == 0 {
            if self.running == 0 {
                self.stray = self.stray.saturating_add(1);
                return None;
            }
            self.pending = self.running;
        }
        let need = data_len(self.pending).unwrap_or(0);
        if let Some(slot) = self.data.get_mut(usize::from(self.have)) {
            *slot = b;
            self.have += 1;
        }
        if usize::from(self.have) < need {
            return None;
        }
        let status = self.pending;
        let [a, c] = self.data;
        self.have = 0;
        self.pending = 0;
        let all = [status, a, c];
        MidiMsg::new(all.get(..=need)?)
    }

    fn status(&mut self, b: u8) -> Option<MidiMsg> {
        if self.in_sysex {
            // End of exclusive, or any status that cuts one short, ends it.
            self.in_sysex = false;
            self.sysex_skipped = self.sysex_skipped.saturating_add(1);
        } else if self.have > 0 {
            self.stray = self.stray.saturating_add(u64::from(self.have));
        }
        self.have = 0;
        self.pending = 0;
        match b {
            0xF0 => {
                self.in_sysex = true;
                self.running = 0;
                None
            }
            0xF7 => None,
            0xF1..=0xF6 => {
                // System common messages cancel the running status.
                self.running = 0;
                match data_len(b) {
                    Some(0) => MidiMsg::new(&[b]),
                    Some(_) => {
                        self.pending = b;
                        None
                    }
                    None => {
                        self.stray = self.stray.saturating_add(1);
                        None
                    }
                }
            }
            _ => {
                self.running = b;
                self.pending = b;
                None
            }
        }
    }

    /// Feeds `bytes` and hands each completed message to `out`.
    pub fn feed(&mut self, bytes: &[u8], mut out: impl FnMut(MidiMsg)) {
        for b in bytes {
            if let Some(m) = self.push(*b) {
                out(m);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(bytes: &[u8]) -> Vec<MidiMsg> {
        let mut p = Parser::new();
        let mut out = Vec::new();
        p.feed(bytes, |m| out.push(m));
        out
    }

    #[test]
    fn running_status_repeats_the_last_channel_status() {
        let got = parse(&[0x90, 60, 100, 64, 90, 67, 0]);
        assert_eq!(got.len(), 3);
        assert!(got.iter().all(|m| m.status() == 0x90));
        assert_eq!(got[2].message(), Some(Message::NoteOff { channel: 0, key: 67, velocity: 0 }), "velocity 0 is a note off");
        // A system common message cancels running status: the data after it is stray.
        let mut p = Parser::new();
        let mut n = 0;
        p.feed(&[0xB3, 1, 2, 0xF6, 5, 6], |_| n += 1);
        assert_eq!(n, 2, "controller and tune request only");
        assert!(p.stray > 0);
    }

    #[test]
    fn real_time_bytes_inside_a_message_are_delivered_and_the_message_completes() {
        let got = parse(&[0x91, 0xF8, 60, 0xFA, 100]);
        assert_eq!(
            got.iter().map(MidiMsg::message).collect::<Vec<_>>(),
            vec![Some(Message::Clock), Some(Message::Start), Some(Message::NoteOn { channel: 1, key: 60, velocity: 100 })]
        );
    }

    #[test]
    fn a_truncated_message_is_dropped_when_a_new_status_arrives() {
        let mut p = Parser::new();
        let mut got = Vec::new();
        p.feed(&[0x90, 60, 0xB0, 7, 99], |m| got.push(m));
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].message(), Some(Message::Controller { channel: 0, number: 7, value: 99 }));
        assert_eq!(p.stray, 1);
    }

    #[test]
    fn system_exclusive_of_any_length_is_skipped_and_counted() {
        let mut p = Parser::new();
        let mut got = Vec::new();
        let mut long = vec![0xF0];
        long.extend(std::iter::repeat_n(0x11, 1 << 20));
        long.extend([0xF8, 0x22, 0xF7, 0x80, 60, 0]);
        p.feed(&long, |m| got.push(m));
        assert_eq!(p.sysex_skipped, 1);
        assert_eq!(got.len(), 2, "the clock byte inside it and the note off after it");
        // An exclusive cut short by a status ends there, and that status starts a message.
        let got = parse(&[0xF0, 1, 2, 0xC5, 9]);
        assert_eq!(got[0].message(), Some(Message::Program { channel: 5, program: 9 }));
    }

    #[test]
    fn messages_pack_into_one_number_and_back_and_reject_anything_else() {
        for m in [MidiMsg::note_on(15, 127, 1), MidiMsg::pitch_bend(3, -8192), MidiMsg::new(&[0xF8]).unwrap(), MidiMsg::new(&[0xC2, 5]).unwrap()] {
            assert_eq!(MidiMsg::unpack(m.pack()), Some(m));
            assert_eq!(MidiMsg::from_value(m.to_value()), Some(m));
        }
        for v in [f64::NAN, -1.0, 1e300, 0.5, 0.0, f64::from(u32::MAX)] {
            assert_eq!(MidiMsg::from_value(v), None, "{v}");
        }
        assert!(MidiMsg::new(&[0x90, 200, 1]).is_none() && MidiMsg::new(&[0x90, 1]).is_none() && MidiMsg::new(&[0xF0]).is_none());
        assert_eq!(MidiMsg::pitch_bend(0, 0).message(), Some(Message::PitchBend { channel: 0, value: 0 }));
        assert_eq!(MidiMsg::pitch_bend(0, 99_999).message(), Some(Message::PitchBend { channel: 0, value: 8191 }));
    }

    #[test]
    fn hostile_byte_streams_never_panic_and_only_give_well_formed_messages() {
        let mut rng = crate::Rng::new(0x5EED);
        let mut p = Parser::new();
        for round in 0..2000 {
            let len = (rng.next_u64() % 64) as usize;
            // Some rounds are biased toward data bytes, some toward statuses.
            let bias = round % 3;
            let bytes: Vec<u8> = (0..len)
                .map(|_| {
                    let r = rng.next_u64() as u8;
                    match bias {
                        0 => r,
                        1 => r & 0x7F,
                        _ => r | 0x80,
                    }
                })
                .collect();
            p.feed(&bytes, |m| {
                assert_eq!(MidiMsg::new(m.bytes()), Some(m), "{:?} from {bytes:?}", m.bytes());
                assert!(m.message().is_some());
                assert_eq!(MidiMsg::unpack(m.pack()), Some(m));
            });
        }
    }
}
