//! Laser output over the ILDA Digital Network: the IDN-Hello packet header (UDP port 7255) around
//! IDN-Stream channel messages that carry laser-wave samples (X and Y at 16 bits, red, green and
//! blue at 8 bits), written from ILDA's published IDN-Hello and IDN-Stream specifications.
//!
//! Only the continuous graphic service is written: each message is one chunk of samples with its
//! duration, played back to back by the projector. The channel configuration (which says what a
//! sample holds) travels with the first message and again every so often, so a projector that
//! joins late learns it.

/// IDN-Hello's UDP port.
pub const PORT: u16 = 7255;
/// IDN-Hello: a real-time channel message.
pub const CMD_CHANNEL_MESSAGE: u8 = 0x40;
/// IDN-Hello: close the real-time channel.
pub const CMD_CLOSE: u8 = 0x44;
/// The most samples one message carries, so a packet stays under a common 1500-byte MTU.
pub const MAX_SAMPLES: usize = 180;
/// Bytes in one sample: X and Y as signed 16-bit, then red, green and blue.
pub const SAMPLE_BYTES: usize = 7;

const CONTENT_CHANNEL_MESSAGE: u16 = 0x8000;
const CONTENT_CONFIG: u16 = 0x4000;
/// Chunk type: laser projector graphic, wave samples.
const CHUNK_WAVE: u16 = 0x01;
/// Service mode: graphic, continuous.
const MODE_CONTINUOUS: u8 = 0x01;
/// Configuration flags: routing (the configuration applies to this channel).
const CONFIG_ROUTING: u8 = 0x01;
const CONFIG_CLOSE: u8 = 0x02;

/// The sample layout: X with 16-bit precision, Y with 16-bit precision, red (638 nm), green
/// (532 nm), blue (460 nm), then one void tag to fill the last 32-bit word.
const DESCRIPTORS: [u16; 8] = [0x4200, 0x4010, 0x4210, 0x4010, 0x527e, 0x5214, 0x51cc, 0x0000];

/// One laser sample: position in -1..1 (y up) and colour in 0..1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sample {
    pub x: f32,
    pub y: f32,
    pub rgb: [f32; 3],
}

fn coord(v: f32) -> i16 {
    if v.is_finite() { (v.clamp(-1.0, 1.0) * 32767.0).round() as i16 } else { 0 }
}

fn intensity(v: f32) -> u8 {
    if v.is_finite() { (v.clamp(0.0, 1.0) * 255.0).round() as u8 } else { 0 }
}

/// One IDN-Hello packet holding one IDN-Stream channel message with `samples` (cut to
/// [`MAX_SAMPLES`]) lasting `duration_us`, on `channel` (0..=63), stamped `timestamp_us`, with the
/// channel configuration when `config` is set.
pub fn wave_packet(seq: u16, channel: u8, timestamp_us: u32, duration_us: u32, config: bool, samples: &[Sample]) -> Vec<u8> {
    let samples = &samples[..samples.len().min(MAX_SAMPLES)];
    let config_len = if config { 4 + DESCRIPTORS.len() * 2 } else { 0 };
    let total = 8 + config_len + 4 + samples.len() * SAMPLE_BYTES;
    let mut p = Vec::with_capacity(4 + total);
    p.push(CMD_CHANNEL_MESSAGE);
    p.push(0);
    p.extend(seq.to_be_bytes());
    // channel message header
    p.extend((total as u16).to_be_bytes());
    let mut content = CONTENT_CHANNEL_MESSAGE | (u16::from(channel & 0x3f) << 8) | CHUNK_WAVE;
    if config {
        content |= CONTENT_CONFIG;
    }
    p.extend(content.to_be_bytes());
    p.extend(timestamp_us.to_be_bytes());
    if config {
        p.push((DESCRIPTORS.len() / 2) as u8); // 32-bit words of descriptors
        p.push(CONFIG_ROUTING);
        p.push(0); // service id: the projector's default
        p.push(MODE_CONTINUOUS);
        for d in DESCRIPTORS {
            p.extend(d.to_be_bytes());
        }
    }
    // sample chunk header: flags, then the duration in microseconds (24 bits)
    let d = duration_us.min(0x00ff_ffff);
    p.push(0);
    p.extend(&d.to_be_bytes()[1..]);
    for s in samples {
        p.extend(coord(s.x).to_be_bytes());
        p.extend(coord(s.y).to_be_bytes());
        p.extend(s.rgb.map(intensity));
    }
    p
}

/// The packet that closes `channel`, so the projector blanks at once.
pub fn close_packet(seq: u16, channel: u8) -> Vec<u8> {
    let mut p = vec![CMD_CLOSE, 0];
    p.extend(seq.to_be_bytes());
    p.extend(12u16.to_be_bytes());
    p.extend((CONTENT_CHANNEL_MESSAGE | CONTENT_CONFIG | (u16::from(channel & 0x3f) << 8)).to_be_bytes());
    p.extend(0u32.to_be_bytes());
    p.extend([0, CONFIG_CLOSE, 0, 0]);
    p
}

/// What a decoded wave packet held.
#[derive(Clone, Debug, PartialEq)]
pub struct Wave {
    pub seq: u16,
    pub channel: u8,
    pub configured: bool,
    pub duration_us: u32,
    pub samples: Vec<Sample>,
}

/// Reads a packet written by [`wave_packet`] (the layout of [`DESCRIPTORS`] only); `None` for
/// anything else or anything malformed.
pub fn parse_wave(p: &[u8]) -> Option<Wave> {
    if p.len() < 16 || p[0] != CMD_CHANNEL_MESSAGE {
        return None;
    }
    let seq = u16::from_be_bytes([p[2], p[3]]);
    let total = usize::from(u16::from_be_bytes([p[4], p[5]]));
    let msg = p.get(4..4 + total)?;
    if msg.len() < 12 {
        return None;
    }
    let content = u16::from_be_bytes([msg[2], msg[3]]);
    if content & CONTENT_CHANNEL_MESSAGE == 0 || content & 0xff != CHUNK_WAVE {
        return None;
    }
    let configured = content & CONTENT_CONFIG != 0;
    let mut at = 8;
    if configured {
        let words = usize::from(*msg.get(at)?);
        let tags = msg.get(at + 4..at + 4 + words * 4)?;
        let got: Vec<u16> = tags.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).collect();
        if got != DESCRIPTORS {
            return None;
        }
        at += 4 + words * 4;
    }
    let head = msg.get(at..at + 4)?;
    let duration_us = u32::from_be_bytes([0, head[1], head[2], head[3]]);
    let body = msg.get(at + 4..)?;
    if body.len() % SAMPLE_BYTES != 0 {
        return None;
    }
    let samples = body
        .as_chunks::<SAMPLE_BYTES>()
        .0
        .iter()
        .map(|c| Sample {
            x: f32::from(i16::from_be_bytes([c[0], c[1]])) / 32767.0,
            y: f32::from(i16::from_be_bytes([c[2], c[3]])) / 32767.0,
            rgb: [c[4], c[5], c[6]].map(|v| f32::from(v) / 255.0),
        })
        .collect();
    Some(Wave { seq, channel: ((content >> 8) & 0x3f) as u8, configured, duration_us, samples })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_wave_packet_reads_back_and_fits_a_datagram() {
        let pts: Vec<Sample> = (0..MAX_SAMPLES + 20).map(|k| Sample { x: k as f32 / 200.0, y: -0.5, rgb: [1.0, 0.0, 0.5] }).collect();
        let p = wave_packet(7, 3, 1000, 6000, true, &pts);
        assert!(p.len() <= 1472, "{} bytes", p.len());
        let w = parse_wave(&p).unwrap();
        assert_eq!((w.seq, w.channel, w.configured, w.duration_us), (7, 3, true, 6000));
        assert_eq!(w.samples.len(), MAX_SAMPLES);
        assert!((w.samples[10].x - pts[10].x).abs() < 1e-3 && (w.samples[10].y + 0.5).abs() < 1e-3);
        assert_eq!(w.samples[0].rgb[1], 0.0);
        // the message length counts from the channel message header
        assert_eq!(usize::from(u16::from_be_bytes([p[4], p[5]])), p.len() - 4);
        // without the configuration the message is shorter and still reads
        let q = wave_packet(8, 3, 2000, 6000, false, &pts[..5]);
        assert!(!parse_wave(&q).unwrap().configured);
        // out-of-range input is held to the projector's range
        let r = parse_wave(&wave_packet(0, 0, 0, 1, false, &[Sample { x: 9.0, y: f32::NAN, rgb: [2.0; 3] }])).unwrap();
        assert_eq!((r.samples[0].x, r.samples[0].y, r.samples[0].rgb), (1.0, 0.0, [1.0; 3]));
        assert_eq!(close_packet(1, 3)[0], CMD_CLOSE);
    }

    proptest! {
        #[test]
        fn hostile_packets_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..400)) {
            let _ = parse_wave(&bytes);
        }
    }
}
