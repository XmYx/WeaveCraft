//! MIDI device nodes: MIDI In plays the graph from a keyboard or controller, MIDI Out sends notes,
//! a controller, pitch bend and MIDI time code to an instrument or another program.
//!
//! Both run on the audio clock, once per block. The scheduler hands MIDI In the messages that
//! arrived since the last block (`weavecraft_sched::Runner::push_midi`) as one extra input: an
//! event list whose values are packed [`MidiMsg`]s, or nothing when no input port is open. MIDI
//! Out gets one extra input saying whether an output port is open, and gives the messages it made
//! this block through [`Processor::tap`], which the scheduler collects for the host to send.
//! With no port open, both are silent and say why.

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::proto::midi::{Message, MidiMsg};
use crate::proto::timecode::{self, Rate, Timecode};
use crate::value::MAX_EVENTS;
use crate::{Cx, Event, Family, NodeDef, Note, Place, Processor, Setup, Value, count, input, pv, set};

/// The MIDI In node's kind; the scheduler feeds nodes of this kind the live MIDI.
pub const MIDI_INPUT: &str = "midi.input";
/// The MIDI Out node's kind; the scheduler collects what nodes of this kind send.
pub const MIDI_OUTPUT: &str = "midi.output";

/// What MIDI In says when no input port is open.
pub const NO_INPUT: &str = "no MIDI input is open: pick an input port in the Devices pane and start MIDI";
/// What MIDI Out says when no output port is open.
pub const NO_OUTPUT: &str = "no MIDI output is open: pick an output port in the Devices pane and start MIDI";

/// The declared inputs of MIDI Out; the scheduler's "port open" value comes after them.
const OUT_INPUTS: usize = 3;
const TIMECODE: &[&str] = &["Off", "24 fps", "25 fps", "29.97 drop", "30 fps"];

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    let place = Place { family: Family::Midi, workspace: Workspace::Live, clock: Clock::Audio };
    v.push(
        NodeDef::new(
            MIDI_INPUT,
            "MIDI In",
            place,
            "Notes, a controller, pitch bend and the last note from a MIDI keyboard or controller. Pick the port in the Devices pane.",
            make_in,
        )
        .o("notes", K::Midi)
        .o("controller", K::Control)
        .o("bend", K::Control)
        .o("note", K::Control)
        .o("velocity", K::Control)
        .o("gate", K::Control)
        .p("channel", "Channel (0: all)", 0.0, 0.0, 16.0)
        .p("controller", "Controller number", 1.0, 0.0, 127.0),
    );
    v.push(
        NodeDef::new(
            MIDI_OUTPUT,
            "MIDI Out",
            Place { family: Family::Midi, workspace: Workspace::Live, clock: Clock::Audio },
            "Sends the notes wired into it, a controller and pitch bend to a MIDI instrument or program, and MIDI time code when asked. Pick the port in the Devices pane.",
            make_out,
        )
        .i("notes", K::Midi)
        .i("controller", K::Control)
        .i("bend", K::Control)
        .o("sent", K::Control)
        .p("channel", "Channel", 1.0, 1.0, 16.0)
        .p("controller", "Controller number", 1.0, 0.0, 127.0)
        .c("timecode", "Send time code", 0, TIMECODE),
    );
}

/// The keys set in `held`, lowest first.
fn keys(held: u128) -> impl Iterator<Item = u8> {
    (0..128u8).filter(move |k| held & (1u128 << k) != 0)
}

fn at_or(at: f64, fallback: f64) -> f64 {
    if at.is_finite() {
        at
    } else if fallback.is_finite() {
        fallback
    } else {
        0.0
    }
}

// --- MIDI In ---

fn make_in(_: &Setup) -> Box<dyn Processor> {
    Box::new(MidiIn { held: 0, controller: 0.0, bend: 0.0, note: 0.0, velocity: 0.0, problem: None })
}

struct MidiIn {
    /// Keys held, one bit each, so a lost port or an "all notes off" releases them.
    held: u128,
    controller: f64,
    bend: f64,
    note: f64,
    velocity: f64,
    problem: Option<String>,
}

impl MidiIn {
    fn release_all(&mut self, at: f64, notes: &mut Vec<Note>) {
        for key in keys(self.held) {
            notes.push(Note { at, key, velocity: 0.0, on: false });
        }
        self.held = 0;
    }
}

impl Processor for MidiIn {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let channel = count(pv(p, 0).round(), 16);
        let number = count(pv(p, 1).round(), 127) as u8;
        let now = at_or(cx.time, 0.0);
        let mut notes = match o.get_mut(0) {
            Some(Value::Midi(v)) => std::mem::take(v),
            _ => Vec::new(),
        };
        notes.clear();
        match input(i, 0) {
            Value::Events(events) => {
                self.problem = None;
                for e in events.iter().take(MAX_EVENTS) {
                    let Some(m) = MidiMsg::from_value(e.value) else { continue };
                    if channel > 0 && m.channel() != Some((channel - 1) as u8) {
                        continue;
                    }
                    let at = at_or(e.at, now);
                    match m.message() {
                        Some(Message::NoteOn { key, velocity, .. }) => {
                            let v = f32::from(velocity) / 127.0;
                            self.held |= 1u128 << key;
                            self.note = f64::from(key);
                            self.velocity = f64::from(v);
                            notes.push(Note { at, key, velocity: v, on: true });
                        }
                        Some(Message::NoteOff { key, .. }) => {
                            self.held &= !(1u128 << key);
                            notes.push(Note { at, key, velocity: 0.0, on: false });
                        }
                        Some(Message::Controller { number: n, value, .. }) => {
                            if n == number {
                                self.controller = f64::from(value) / 127.0;
                            }
                            // All sound off and all notes off release what is held.
                            if n == 120 || n == 123 {
                                self.release_all(at, &mut notes);
                            }
                        }
                        Some(Message::PitchBend { value, .. }) => self.bend = (f64::from(value) / 8192.0).clamp(-1.0, 1.0),
                        _ => {}
                    }
                }
            }
            _ => {
                // No port: say so, and let go of anything still held so no note hangs.
                self.problem = Some(NO_INPUT.to_string());
                self.release_all(now, &mut notes);
            }
        }
        notes.truncate(MAX_EVENTS);
        set(o, 0, Value::Midi(notes));
        set(o, 1, Value::Control(self.controller));
        set(o, 2, Value::Control(self.bend));
        set(o, 3, Value::Control(self.note));
        set(o, 4, Value::Control(self.velocity));
        set(o, 5, Value::Control(if self.held != 0 { 1.0 } else { 0.0 }));
    }

    fn problem(&self) -> Option<String> {
        self.problem.clone()
    }
}

// --- MIDI Out ---

fn make_out(_: &Setup) -> Box<dyn Processor> {
    Box::new(MidiOut { queued: Value::Events(Vec::new()), held: 0, channel: 0, controller: None, bend: None, quarter: None, sent: 0.0, problem: None })
}

struct MidiOut {
    /// This block's messages, as packed event values, for the scheduler to collect.
    queued: Value,
    /// Keys sent on and not yet off.
    held: u128,
    channel: u8,
    /// The controller (number, value) last sent.
    controller: Option<(u8, u8)>,
    bend: Option<i32>,
    /// The last time code quarter frame sent.
    quarter: Option<i64>,
    sent: f64,
    problem: Option<String>,
}

fn push(out: &mut Vec<Event>, at: f64, m: MidiMsg) {
    if out.len() < MAX_EVENTS {
        out.push(Event { at, value: m.to_value() });
    }
}

impl MidiOut {
    /// Quarter frames of MIDI time code due by `time`, in order; a jump (a restart, a stall)
    /// starts again from the current quarter frame.
    fn timecode(&mut self, rate: Rate, time: f64, at: f64, out: &mut Vec<Event>) {
        let q = (time * rate.fps() * 4.0).floor() as i64;
        let from = match self.quarter {
            Some(last) if q == last => return,
            Some(last) if q > last && q - last <= 8 => last + 1,
            _ => q,
        };
        for k in from..=q {
            let frame = k.div_euclid(8) * 2;
            let piece = k.rem_euclid(8) as usize;
            let pieces = timecode::mtc_quarter_frames(Timecode::from_frames(frame, rate));
            if let Some(m) = pieces.get(piece).and_then(|b| MidiMsg::new(b.as_slice())) {
                push(out, at, m);
            }
        }
        self.quarter = Some(q);
    }
}

impl Processor for MidiOut {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let mut out = match &mut self.queued {
            Value::Events(v) => std::mem::take(v),
            _ => Vec::new(),
        };
        out.clear();
        let open = input(i, OUT_INPUTS).control().is_some_and(|v| v > 0.5);
        if !open {
            // Nothing reaches a device: forget what was sent, so it is all sent again on opening.
            self.problem = Some(NO_OUTPUT.to_string());
            (self.held, self.controller, self.bend, self.quarter) = (0, None, None, None);
            self.queued = Value::Events(out);
            set(o, 0, Value::Control(self.sent));
            return;
        }
        self.problem = None;
        let at = at_or(cx.time, 0.0);
        let channel = (count(pv(p, 0).round(), 16).max(1) - 1) as u8;
        if channel != self.channel {
            // Notes held on the old channel are let go there.
            for key in keys(self.held) {
                push(&mut out, at, MidiMsg::note_off(self.channel, key, 0));
            }
            (self.held, self.controller, self.bend) = (0, None, None);
            self.channel = channel;
        }
        for n in input(i, 0).notes() {
            let key = n.key.min(127);
            let v = if n.velocity.is_finite() { n.velocity.clamp(0.0, 1.0) } else { 0.0 };
            if n.on && v > 0.0 {
                push(&mut out, at_or(n.at, at), MidiMsg::note_on(channel, key, ((v * 127.0).round() as u8).max(1)));
                self.held |= 1u128 << key;
            } else {
                push(&mut out, at_or(n.at, at), MidiMsg::note_off(channel, key, 0));
                self.held &= !(1u128 << key);
            }
        }
        let number = count(pv(p, 1).round(), 127) as u8;
        if let Some(v) = input(i, 1).control() {
            let value = (v.clamp(0.0, 1.0) * 127.0).round() as u8;
            if self.controller != Some((number, value)) {
                push(&mut out, at, MidiMsg::controller(channel, number, value));
                self.controller = Some((number, value));
            }
        }
        if let Some(v) = input(i, 2).control() {
            let b = (v.clamp(-1.0, 1.0) * 8191.0).round() as i32;
            if self.bend != Some(b) {
                push(&mut out, at, MidiMsg::pitch_bend(channel, b));
                self.bend = Some(b);
            }
        }
        let choice = count(pv(p, 2).round(), TIMECODE.len() - 1);
        match Rate::ALL.get(choice.wrapping_sub(1)) {
            Some(rate) if choice > 0 && cx.time.is_finite() && cx.time >= 0.0 => self.timecode(*rate, cx.time, at, &mut out),
            _ => self.quarter = None,
        }
        self.sent += out.len() as f64;
        self.queued = Value::Events(out);
        set(o, 0, Value::Control(self.sent));
    }

    fn tap(&self) -> Option<&Value> {
        Some(&self.queued)
    }

    fn problem(&self) -> Option<String> {
        self.problem.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> Setup {
        Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 }
    }

    fn live(msgs: &[MidiMsg]) -> Value {
        Value::Events(msgs.iter().map(|m| Event { at: 0.5, value: m.to_value() }).collect())
    }

    fn sent(p: &dyn Processor) -> Vec<MidiMsg> {
        p.tap().map(|v| v.events().iter().filter_map(|e| MidiMsg::from_value(e.value)).collect()).unwrap_or_default()
    }

    #[test]
    fn midi_in_turns_messages_into_notes_controls_and_bend_on_its_channel() {
        let mut p = make_in(&setup());
        let mut o = vec![Value::None; 6];
        let cx = Cx::at(0.5, 0.01, 64);
        let msgs = [
            MidiMsg::note_on(0, 60, 127),
            MidiMsg::note_on(4, 72, 100),
            MidiMsg::controller(0, 1, 127),
            MidiMsg::controller(0, 7, 5),
            MidiMsg::pitch_bend(0, 8191),
        ];
        p.process(&cx, &[1.0, 1.0], &[&live(&msgs)], &mut o);
        assert_eq!(o[0].notes().len(), 1, "channel 1 only");
        assert!(o[0].notes()[0].on && o[0].notes()[0].key == 60);
        assert!(o[1].control().unwrap() > 0.99, "the chosen controller");
        assert!(o[2].control().unwrap() > 0.99, "bend up");
        assert_eq!(o[3].control(), Some(60.0));
        assert_eq!(o[5].control(), Some(1.0), "a key is held");
        assert!(p.problem().is_none());
        // Velocity 0 lets go; on every channel the other note is heard too.
        p.process(&cx, &[0.0, 1.0], &[&live(&[MidiMsg::note_on(0, 60, 0), MidiMsg::note_on(4, 72, 100)])], &mut o);
        assert_eq!(o[0].notes().len(), 2);
        assert!(!o[0].notes()[0].on && o[0].notes()[1].on);
    }

    #[test]
    fn midi_in_without_a_port_says_so_and_releases_held_notes() {
        let mut p = make_in(&setup());
        let mut o = vec![Value::None; 6];
        let cx = Cx::at(0.0, 0.01, 64);
        p.process(&cx, &[0.0, 1.0], &[&live(&[MidiMsg::note_on(2, 64, 90)])], &mut o);
        p.process(&cx, &[0.0, 1.0], &[], &mut o);
        assert!(p.problem().is_some_and(|t| t.contains("Devices pane")));
        assert_eq!(o[0].notes().len(), 1);
        assert!(!o[0].notes()[0].on, "the held note is let go");
        assert_eq!(o[5].control(), Some(0.0));
    }

    #[test]
    fn midi_out_sends_notes_a_changed_controller_and_bend_only_when_open() {
        let mut p = make_out(&setup());
        let mut o = vec![Value::None];
        let cx = Cx::at(0.0, 0.01, 64);
        let notes = Value::Midi(vec![Note { at: 0.0, key: 64, velocity: 0.5, on: true }]);
        let (cc, bend, open, closed) = (Value::Control(1.0), Value::Control(-1.0), Value::Control(1.0), Value::None);
        p.process(&cx, &[3.0, 74.0, 0.0], &[&notes, &cc, &bend, &closed], &mut o);
        assert!(sent(p.as_ref()).is_empty() && p.problem().is_some(), "nothing leaves without a port");
        p.process(&cx, &[3.0, 74.0, 0.0], &[&notes, &cc, &bend, &open], &mut o);
        let m = sent(p.as_ref());
        assert_eq!(m.len(), 3);
        assert_eq!(m[0].message(), Some(Message::NoteOn { channel: 2, key: 64, velocity: 64 }));
        assert_eq!(m[1].message(), Some(Message::Controller { channel: 2, number: 74, value: 127 }));
        assert_eq!(m[2].message(), Some(Message::PitchBend { channel: 2, value: -8191 }));
        assert!(p.problem().is_none());
        // The same controller and bend again send nothing new.
        p.process(&cx, &[3.0, 74.0, 0.0], &[&crate::NONE, &cc, &bend, &open], &mut o);
        assert!(sent(p.as_ref()).is_empty());
        // Moving to another channel lets the held note go on the old one.
        p.process(&cx, &[4.0, 74.0, 0.0], &[&crate::NONE, &crate::NONE, &crate::NONE, &open], &mut o);
        assert_eq!(sent(p.as_ref())[0].message(), Some(Message::NoteOff { channel: 2, key: 64, velocity: 0 }));
    }

    #[test]
    fn midi_in_ignores_hostile_live_values_and_caps_a_flood() {
        let mut p = make_in(&setup());
        let mut o = vec![Value::None; 6];
        let cx = Cx::at(f64::NAN, 0.01, 64);
        let junk = Value::Events(
            [f64::NAN, f64::INFINITY, -1.0, 1e300, 0.25, f64::from(u32::MAX), f64::from(0x0390_FF01u32)]
                .iter()
                .map(|v| Event { at: f64::NAN, value: *v })
                .collect(),
        );
        p.process(&cx, &[0.0, 1.0], &[&junk], &mut o);
        assert!(o[0].notes().is_empty() && p.problem().is_none(), "an open port with junk: no notes, no complaint");
        let flood = Value::Events(vec![Event { at: f64::NAN, value: MidiMsg::note_on(0, 1, 1).to_value() }; MAX_EVENTS * 3]);
        p.process(&cx, &[0.0, 1.0], &[&flood], &mut o);
        assert!(o[0].notes().len() <= MAX_EVENTS);
        assert!(o[0].notes().iter().all(|n| n.at.is_finite()));
    }

    #[test]
    fn midi_out_sends_time_code_quarter_frames_in_order_that_a_reader_decodes() {
        let mut p = make_out(&setup());
        let mut o = vec![Value::None];
        let open = Value::Control(1.0);
        let mut reader = timecode::MtcReader::default();
        let mut last = None;
        // 25 fps is 100 quarter frames a second: a second of 2.5 ms blocks.
        for k in 0..400 {
            let t = 3600.0 + f64::from(k) * 0.0025;
            p.process(&Cx::at(t, 0.0025, 120), &[1.0, 1.0, 2.0], &[&crate::NONE, &crate::NONE, &crate::NONE, &open], &mut o);
            for m in sent(p.as_ref()) {
                assert_eq!(m.status(), 0xF1);
                if let Some(tc) = reader.push(m.bytes()[1]) {
                    last = Some(tc);
                }
            }
        }
        let tc = last.expect("a whole address arrived");
        assert_eq!((tc.hours, tc.minutes), (1, 0), "an hour in: {tc}");
        assert!(tc.seconds <= 1);
    }
}
