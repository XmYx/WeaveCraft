//! Firmata, the open serial protocol many microcontroller boards run to expose their pins to a
//! computer (written from the protocol's published documentation): the messages the Board node
//! sends to set pin modes and outputs, and a decoder for the analog and digital reports a board
//! sends back.

/// Firmata's usual serial speed.
pub const BAUD: u32 = 57_600;
/// Pin mode: digital output.
pub const MODE_OUTPUT: u8 = 1;
/// Pin mode: PWM output.
pub const MODE_PWM: u8 = 3;
/// The longest system-exclusive message kept while decoding; longer ones are skipped.
const MAX_SYSEX: usize = 256;

/// Asks the board for its protocol version (it answers with a version report).
pub fn report_version() -> [u8; 1] {
    [0xF9]
}

/// Turns reporting of analog input `pin` (0..=15) on or off.
pub fn report_analog(pin: u8, on: bool) -> [u8; 2] {
    [0xC0 | (pin & 0x0f), u8::from(on)]
}

/// Sets `pin` to `mode`.
pub fn set_pin_mode(pin: u8, mode: u8) -> [u8; 3] {
    [0xF4, pin & 0x7f, mode & 0x7f]
}

/// Sets digital output `pin` high or low.
pub fn set_digital(pin: u8, high: bool) -> [u8; 3] {
    [0xF5, pin & 0x7f, u8::from(high)]
}

/// Writes `value` (0..=16383) to PWM `pin`: the short message for pins 0..=15, the extended one
/// (a system-exclusive message) above.
pub fn analog_write(pin: u8, value: u16) -> Vec<u8> {
    let v = value.min(0x3fff);
    let (lsb, msb) = ((v & 0x7f) as u8, (v >> 7) as u8);
    if pin < 16 { vec![0xE0 | pin, lsb, msb] } else { vec![0xF0, 0x6F, pin & 0x7f, lsb, msb, 0xF7] }
}

/// One report from the board.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Report {
    /// An analog input's reading (0..=16383; 10-bit boards give 0..=1023).
    Analog {
        pin: u8,
        value: u16,
    },
    /// The eight digital pins of `port` (port 0 is pins 0..=7).
    Digital {
        port: u8,
        bits: u8,
    },
    Version {
        major: u8,
        minor: u8,
    },
}

/// Turns the board's bytes into reports, across reads: a message split between two reads is
/// completed by the second. Unknown messages and stray bytes are skipped.
#[derive(Debug, Default)]
pub struct Decoder {
    status: Option<u8>,
    data: Vec<u8>,
    in_sysex: bool,
}

impl Decoder {
    pub fn feed(&mut self, bytes: &[u8], out: &mut Vec<Report>) {
        for &b in bytes {
            if self.in_sysex {
                if b == 0xF7 {
                    self.in_sysex = false;
                } else if b >= 0x80 {
                    // a status byte inside a system-exclusive message ends it early
                    self.in_sysex = false;
                    self.start(b);
                }
                continue;
            }
            if b >= 0x80 {
                self.start(b);
                continue;
            }
            let Some(status) = self.status else { continue };
            if self.data.len() < MAX_SYSEX {
                self.data.push(b);
            }
            if self.data.len() == 2 {
                let (lsb, msb) = (self.data[0], self.data[1]);
                self.data.clear();
                match status & 0xf0 {
                    0xE0 => out.push(Report::Analog { pin: status & 0x0f, value: u16::from(lsb) | (u16::from(msb) << 7) }),
                    0x90 => out.push(Report::Digital { port: status & 0x0f, bits: lsb | (msb << 7) }),
                    _ if status == 0xF9 => {
                        out.push(Report::Version { major: lsb, minor: msb });
                        self.status = None;
                    }
                    _ => self.status = None,
                }
            }
        }
    }

    fn start(&mut self, b: u8) {
        self.data.clear();
        self.status = None;
        match b {
            0xF0 => self.in_sysex = true,
            0xE0..=0xEF | 0x90..=0x9F | 0xF9 => self.status = Some(b),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn reports_decode_across_reads_and_noise_is_skipped() {
        let mut d = Decoder::default();
        let mut out = Vec::new();
        // a version report, a split analog reading, a system-exclusive message, stray data, a digital port
        d.feed(&[0xF9, 2, 5, 0xE1, 0x7f], &mut out);
        d.feed(&[0x07, 0xF0, 0x79, 1, 2, 3, 0xF7, 0x11, 0x92, 0x05, 0x01, 0xE1, 0x00, 0x01], &mut out);
        assert_eq!(
            out,
            vec![
                Report::Version { major: 2, minor: 5 },
                Report::Analog { pin: 1, value: 1023 },
                Report::Digital { port: 2, bits: 0x85 },
                Report::Analog { pin: 1, value: 128 },
            ]
        );
        assert_eq!(analog_write(9, 255), vec![0xE9, 0x7f, 0x01]);
        assert_eq!(analog_write(20, 1)[..3], [0xF0, 0x6F, 20]);
    }

    proptest! {
        #[test]
        fn hostile_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..600)) {
            let mut d = Decoder::default();
            let mut out = Vec::new();
            d.feed(&bytes, &mut out);
            prop_assert!(out.len() <= bytes.len());
        }
    }
}
