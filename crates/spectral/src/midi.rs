//! Standard MIDI File export (the MIDI Association's public SMF 1.0 format): audio-to-MIDI from
//! note objects, and the chord track as a second track.

use crate::notes::Notes;
use crate::scales::Chord;

/// Ticks per quarter note.
pub const PPQ: u16 = 480;

/// One MIDI note to write.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MidiNote {
    /// Seconds.
    pub start: f64,
    pub end: f64,
    pub key: u8,
    pub velocity: u8,
}

/// The active notes of a clip as MIDI notes (their edited pitch, time and level).
pub fn from_notes(notes: &Notes) -> Vec<MidiNote> {
    let fps = notes.fps();
    let peak = notes.notes.iter().filter(|n| n.active).map(|n| n.level + n.edit.gain).fold(-200.0f64, f64::max);
    notes
        .notes
        .iter()
        .filter(|n| n.active)
        .filter_map(|n| {
            let start = n.start as f64 / fps + n.edit.shift;
            let end = start + n.frames() as f64 / fps * n.edit.stretch;
            let key = (n.pitch + n.edit.pitch).round();
            if !(0.0..=127.0).contains(&key) || end <= start {
                return None;
            }
            // 40 dB below the loudest note is velocity 1
            let rel = ((n.level + n.edit.gain - peak) / 40.0 + 1.0).clamp(0.0, 1.0);
            Some(MidiNote { start: start.max(0.0), end, key: key as u8, velocity: (1.0 + rel * 126.0).round() as u8 })
        })
        .collect()
}

/// Chords as block-chord MIDI notes around middle C.
pub fn from_chords(chords: &[Chord]) -> Vec<MidiNote> {
    let mut out = Vec::new();
    for c in chords {
        let iv = crate::scales::CHORDS.iter().find(|q| q.0 == c.quality).map_or(&[0u8, 4, 7][..], |q| q.1);
        for i in iv {
            out.push(MidiNote { start: c.start, end: c.end, key: 48 + (c.root % 12) + i, velocity: 80 });
        }
    }
    out
}

fn vlq(mut v: u32, out: &mut Vec<u8>) {
    let mut bytes = [0u8; 5];
    let mut n = 0;
    loop {
        if let Some(b) = bytes.get_mut(n) {
            *b = (v & 0x7f) as u8;
        }
        n += 1;
        v >>= 7;
        if v == 0 || n >= 5 {
            break;
        }
    }
    for i in (0..n).rev() {
        let b = bytes.get(i).copied().unwrap_or(0);
        out.push(if i > 0 { b | 0x80 } else { b });
    }
}

/// A type-1 Standard MIDI File with one named track per entry, at `bpm`.
pub fn write_smf(tracks: &[(&str, Vec<MidiNote>)], bpm: f64) -> Vec<u8> {
    let bpm = if bpm.is_finite() { bpm.clamp(20.0, 400.0) } else { 120.0 };
    let ticks = |s: f64| -> u32 { (s.max(0.0) * bpm / 60.0 * f64::from(PPQ)).round().min(f64::from(u32::MAX >> 4)) as u32 };
    let mut file = Vec::new();
    file.extend_from_slice(b"MThd");
    file.extend_from_slice(&6u32.to_be_bytes());
    file.extend_from_slice(&1u16.to_be_bytes());
    file.extend_from_slice(&u16::try_from(tracks.len().min(0xfffe) + 1).unwrap_or(u16::MAX).to_be_bytes());
    file.extend_from_slice(&PPQ.to_be_bytes());
    // tempo track
    let mut t = Vec::new();
    let us = (60_000_000.0 / bpm).round() as u32;
    t.extend_from_slice(&[0x00, 0xff, 0x51, 0x03]);
    t.extend_from_slice(us.to_be_bytes().get(1..).unwrap_or_default());
    t.extend_from_slice(&[0x00, 0xff, 0x2f, 0x00]);
    chunk(&mut file, &t);
    for (name, notes) in tracks.iter().take(0xfffe) {
        let mut ev: Vec<(u32, u8, u8, u8)> = Vec::new(); // (tick, status, key, vel); offs sort first
        for n in notes {
            let (a, b) = (ticks(n.start), ticks(n.end).max(ticks(n.start) + 1));
            ev.push((a, 0x90, n.key.min(127), n.velocity.clamp(1, 127)));
            ev.push((b, 0x80, n.key.min(127), 0));
        }
        ev.sort_by_key(|e| (e.0, e.1 == 0x90));
        let mut t = Vec::new();
        let name: Vec<u8> = name.bytes().take(127).collect();
        t.extend_from_slice(&[0x00, 0xff, 0x03, name.len() as u8]);
        t.extend_from_slice(&name);
        let mut last = 0u32;
        for (tick, status, key, vel) in ev {
            vlq(tick - last.min(tick), &mut t);
            last = tick;
            t.extend_from_slice(&[status, key, vel]);
        }
        t.extend_from_slice(&[0x00, 0xff, 0x2f, 0x00]);
        chunk(&mut file, &t);
    }
    file
}

fn chunk(file: &mut Vec<u8>, data: &[u8]) {
    file.extend_from_slice(b"MTrk");
    file.extend_from_slice(&u32::try_from(data.len()).unwrap_or(u32::MAX).to_be_bytes());
    file.extend_from_slice(data);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::*;

    #[test]
    fn a_detected_melody_becomes_midi_notes() {
        let mut x = tone(|_| 261.63, 0.4, 0.5);
        x.extend(tone(|_| 392.0, 0.4, 0.25));
        let n = Notes::detect(&x, 48_000);
        let m = from_notes(&n);
        assert_eq!(m.iter().map(|n| n.key).collect::<Vec<_>>(), [60, 67]);
        assert!(m[0].velocity > m[1].velocity);
        let smf = write_smf(&[("Melody", m)], 120.0);
        assert_eq!(&smf[0..4], b"MThd");
        assert_eq!(u16::from_be_bytes([smf[10], smf[11]]), 2);
        // a note-on for middle C with a running time of zero
        assert!(smf.windows(3).any(|w| w == [0x90, 60, w[2]] && w[2] > 0));
    }

    #[test]
    fn variable_length_quantities() {
        let mut v = Vec::new();
        vlq(0x3fff, &mut v);
        assert_eq!(v, [0xff, 0x7f]);
        v.clear();
        vlq(0, &mut v);
        assert_eq!(v, [0]);
        let chord = from_chords(&[Chord { start: 0.0, end: 1.0, root: 9, quality: "m".into() }]);
        assert_eq!(chord.iter().map(|n| n.key).collect::<Vec<_>>(), [57, 60, 64]);
    }
}
