//! Serial devices: the Serial Port node (lines of text in and out, as microcontrollers and many
//! sensors print them) and the Board node (a microcontroller board running Firmata: its analog
//! inputs as controls, and a PWM pin and a digital pin driven from controls).
//!
//! A serial device is opened as the file the system gives it (`/dev/ttyUSB0`, `/dev/ttyACM0`,
//! `/dev/cu.usbmodem…`, or `COM3` on Windows). On Linux and macOS the port is set to raw mode at
//! the chosen speed with the system's own `stty` tool, so no driver code of ours touches the
//! device; on Windows the `mode` tool sets the speed. Reading and writing run on the node's own
//! threads: a tick only hands over what to write and picks up what was read, so a device that
//! stalls or vanishes never stalls a clock, and says why on the node's error mark.

use std::io::{Read as _, Write as _};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::proto::firmata;
use crate::websocket::number_in;
use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, count, input, pv, set};

/// Speeds offered, in bits per second.
const BAUDS: &[&str] = &["9600", "19200", "38400", "57600", "115200", "230400", "250000", "500000", "1000000"];
/// The longest line kept, in bytes; a longer one is cut.
pub const MAX_LINE: usize = 4096;
/// Chunks waiting in each direction at most.
const QUEUE: usize = 256;

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    let place = || Place { family: Family::Data, workspace: Workspace::Live, clock: Clock::Control };
    v.push(
        NodeDef::new(
            "data.serial",
            "Serial Port",
            place(),
            "Reads lines of text from a serial device (a microcontroller, a sensor) and gives the latest line and a number from it; writes its inputs as lines.",
            serial_port,
        )
        .i("send", K::Data)
        .i("value", K::Control)
        .o("line", K::Data)
        .o("value", K::Control)
        .o("open", K::Control)
        .c("baud", "Speed (bits per second)", 4, BAUDS)
        .t("device", "Device (for example /dev/ttyUSB0 or COM3)", "", false)
        .t("field", "Number from JSON field (empty: the first number)", "", false),
    );
    v.push(
        NodeDef::new(
            "data.board",
            "Microcontroller Board",
            place(),
            "Talks to a microcontroller board running Firmata over a serial device: four analog inputs as controls, one PWM pin and one digital pin driven from controls.",
            board,
        )
        .i("pwm", K::Control)
        .i("digital", K::Control)
        .o("a0", K::Control)
        .o("a1", K::Control)
        .o("a2", K::Control)
        .o("a3", K::Control)
        .o("open", K::Control)
        .c("baud", "Speed (bits per second)", 3, BAUDS)
        .p("pwm_pin", "PWM pin", 9.0, 0.0, 127.0)
        .p("digital_pin", "Digital pin", 13.0, 0.0, 127.0)
        .t("device", "Device (for example /dev/ttyACM0 or COM3)", "", false),
    );
}

fn baud(p: f64) -> u32 {
    BAUDS.get(count(p.round(), BAUDS.len() - 1)).and_then(|b| b.parse().ok()).unwrap_or(115_200)
}

// --- the link to the device ---

/// A device path as typed, or why it cannot be one.
fn device_path(text: &str) -> Result<String, String> {
    let t = text.trim();
    if t.len() > 256 || t.chars().any(char::is_control) {
        return Err("the device name is too long or has control characters".into());
    }
    if cfg!(windows) && !t.starts_with('\\') && t.to_ascii_uppercase().starts_with("COM") {
        return Ok(format!(r"\\.\{t}"));
    }
    Ok(t.to_string())
}

/// Sets a terminal device to raw mode at `baud` with the system's tools; a plain file (used to
/// stand in for a device) is left as it is.
fn configure(path: &str, baud: u32) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt as _;
        let is_tty = std::fs::metadata(path).map_err(|e| format!("cannot open {path}: {e}"))?.file_type().is_char_device();
        if !is_tty {
            return Ok(());
        }
        let flag = if cfg!(target_os = "linux") { "-F" } else { "-f" };
        // raw bytes, no echo, reads return after 0.1 s without data so the thread can stop
        let speed = baud.to_string();
        let out = std::process::Command::new("stty")
            .args([flag, path, "raw", "-echo", "min", "0", "time", "1", speed.as_str()])
            .output()
            .map_err(|e| format!("cannot run stty to set up {path}: {e}"))?;
        if !out.status.success() {
            let why = String::from_utf8_lossy(&out.stderr).trim().chars().take(200).collect::<String>();
            return Err(format!("cannot set up {path} at {baud} bits per second: {why}"));
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        let port = path.trim_start_matches(r"\\.\");
        let (name, speed) = (format!("{port}:"), format!("BAUD={baud}"));
        let out = std::process::Command::new("mode")
            .args([name.as_str(), speed.as_str(), "PARITY=n", "DATA=8", "STOP=1", "to=on"])
            .output()
            .map_err(|e| format!("cannot run mode to set up {port}: {e}"))?;
        if !out.status.success() {
            return Err(format!("cannot set up {port} at {baud} bits per second"));
        }
        Ok(())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (path, baud);
        Ok(())
    }
}

enum Event {
    Open,
    Bytes(Vec<u8>),
}

/// An open device: a reading thread and a writing thread.
struct Link {
    out: SyncSender<Vec<u8>>,
    events: Receiver<Event>,
    stop: Arc<AtomicBool>,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn open(path: String, baud: u32, problem: &Arc<Mutex<Option<String>>>) -> Result<Link, String> {
    let (out_tx, out_rx) = sync_channel::<Vec<u8>>(QUEUE);
    let (ev_tx, ev_rx) = sync_channel::<Event>(QUEUE);
    let stop = Arc::new(AtomicBool::new(false));
    let say = {
        let problem = Arc::clone(problem);
        move |e: String| {
            if let Ok(mut g) = problem.lock() {
                *g = Some(e);
            }
        }
    };
    let stop2 = Arc::clone(&stop);
    std::thread::Builder::new()
        .name("weavecraft-serial".into())
        .spawn(move || {
            if let Err(e) = configure(&path, baud) {
                return say(e);
            }
            let mut reader = match std::fs::File::open(&path) {
                Ok(f) => f,
                Err(e) => return say(format!("cannot open {path}: {e}")),
            };
            let mut writer = match std::fs::OpenOptions::new().append(true).open(&path) {
                Ok(f) => f,
                Err(e) => return say(format!("cannot write to {path}: {e}")),
            };
            let (stop3, path2, say2) = (Arc::clone(&stop2), path.clone(), say.clone());
            // the writer: what the node hands over, in order
            let _ = std::thread::Builder::new().name("weavecraft-serial-out".into()).spawn(move || {
                while !stop3.load(Ordering::Relaxed) {
                    match out_rx.recv_timeout(Duration::from_millis(100)) {
                        Ok(bytes) => {
                            if let Err(e) = writer.write_all(&bytes).and_then(|()| writer.flush()) {
                                return say2(format!("cannot write to {path2}: {e}"));
                            }
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
            });
            let _ = ev_tx.try_send(Event::Open);
            let mut buf = vec![0u8; 4096];
            while !stop2.load(Ordering::Relaxed) {
                match reader.read(&mut buf) {
                    Ok(0) => std::thread::sleep(Duration::from_millis(20)),
                    Ok(n) => {
                        let _ = ev_tx.try_send(Event::Bytes(buf.get(..n).unwrap_or_default().to_vec()));
                    }
                    Err(e) if matches!(e.kind(), std::io::ErrorKind::Interrupted | std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                    Err(e) => return say(format!("{path} stopped: {e}")),
                }
            }
        })
        .map_err(|e| format!("cannot start reading the device: {e}"))?;
    Ok(Link { out: out_tx, events: ev_rx, stop })
}

/// What a node keeps about its serial device (the Serial Port and Board nodes, and DMX Out for a
/// USB DMX widget).
pub(crate) struct Port {
    link: Option<Link>,
    device: String,
    /// The speed the link was opened at.
    baud: Option<u32>,
    open: bool,
    problem: Arc<Mutex<Option<String>>>,
}

impl Port {
    pub(crate) fn new() -> Port {
        Port { link: None, device: String::new(), baud: None, open: false, problem: Arc::new(Mutex::new(None)) }
    }

    fn say(&self, p: Option<String>) {
        if let Ok(mut g) = self.problem.lock() {
            *g = p;
        }
    }

    pub(crate) fn set_device(&mut self, text: &str) {
        self.device = text.trim().to_string();
        self.baud = None; // opens again on the next tick
    }

    /// Opens (or reopens, after the speed changed) the device and drains what arrived into
    /// `got`. True on the tick the device opened.
    pub(crate) fn tick(&mut self, baud: u32, got: &mut Vec<u8>) -> bool {
        if self.baud != Some(baud) {
            self.link = None;
            self.open = false;
            self.baud = Some(baud);
            self.say(None);
            if !self.device.is_empty() {
                match device_path(&self.device).and_then(|p| open(p, baud, &self.problem)) {
                    Ok(l) => self.link = Some(l),
                    Err(e) => self.say(Some(e)),
                }
            }
        }
        let mut opened = false;
        if let Some(link) = &self.link {
            for _ in 0..QUEUE {
                match link.events.try_recv() {
                    Ok(Event::Open) => {
                        self.open = true;
                        opened = true;
                    }
                    Ok(Event::Bytes(b)) => got.extend(b),
                    Err(_) => break,
                }
            }
        }
        if self.open && self.problem.lock().ok().is_some_and(|g| g.is_some()) {
            self.open = false; // the device stopped
        }
        opened
    }

    pub(crate) fn write(&self, bytes: Vec<u8>) -> bool {
        self.open && self.link.as_ref().is_some_and(|l| l.out.try_send(bytes).is_ok())
    }

    pub(crate) fn problem(&self) -> Option<String> {
        self.problem.lock().ok().and_then(|g| g.clone())
    }

    /// Closes the device and forgets it.
    pub(crate) fn close(&mut self) {
        self.link = None;
        self.open = false;
        self.device.clear();
        self.baud = None;
        self.say(None);
    }
}

// --- Serial Port ---

struct Serial {
    port: Port,
    field: String,
    partial: Vec<u8>,
    line: Option<Arc<str>>,
    value: f64,
    sent: Option<String>,
}

fn serial_port(_: &Setup) -> Box<dyn Processor> {
    Box::new(Serial { port: Port::new(), field: String::new(), partial: Vec::new(), line: None, value: 0.0, sent: None })
}

impl Processor for Serial {
    fn set_texts(&mut self, texts: &[String]) {
        self.port.set_device(texts.first().map_or("", String::as_str));
        self.field = texts.get(1).map_or("", |s| s.trim()).to_string();
        self.sent = None;
    }

    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let mut got = Vec::new();
        if self.port.tick(baud(pv(p, 0)), &mut got) {
            self.sent = None;
        }
        for b in got {
            if b == b'\n' {
                let text = String::from_utf8_lossy(&self.partial).trim_end_matches('\r').to_string();
                self.partial.clear();
                if let Some(v) = number_in(&text, &self.field) {
                    self.value = v;
                }
                self.line = Some(Arc::from(text.as_str()));
            } else if self.partial.len() < MAX_LINE {
                self.partial.push(b);
            }
        }
        // the text input wins; else the number, each written as one line when it changes
        let want = match input(i, 0).text() {
            Some(t) => Some(t.chars().filter(|c| *c != '\n' && *c != '\r').take(MAX_LINE).collect::<String>()),
            None => input(i, 1).control().filter(|v| v.is_finite()).map(|v| format!("{v}")),
        };
        if let Some(w) = want.filter(|w| self.sent.as_ref() != Some(w))
            && self.port.write(format!("{w}\n").into_bytes())
        {
            self.sent = Some(w);
        }
        set(o, 0, self.line.as_ref().map_or(Value::None, |l| Value::Data(Arc::clone(l))));
        set(o, 1, Value::Control(self.value));
        set(o, 2, Value::Control(if self.port.open { 1.0 } else { 0.0 }));
    }

    fn problem(&self) -> Option<String> {
        self.port.problem()
    }
}

// --- Board ---

struct Board {
    port: Port,
    decoder: firmata::Decoder,
    analog: [f64; 4],
    /// The (pin, level) last written to the PWM pin and to the digital pin.
    pwm: Option<(u8, u16)>,
    digital: Option<(u8, bool)>,
}

fn board(_: &Setup) -> Box<dyn Processor> {
    Box::new(Board { port: Port::new(), decoder: firmata::Decoder::default(), analog: [0.0; 4], pwm: None, digital: None })
}

impl Processor for Board {
    fn set_texts(&mut self, texts: &[String]) {
        self.port.set_device(texts.first().map_or("", String::as_str));
        (self.pwm, self.digital) = (None, None);
    }

    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let mut got = Vec::new();
        if self.port.tick(baud(pv(p, 0)), &mut got) {
            // a fresh board: ask for its version and its first four analog inputs
            let mut hello = firmata::report_version().to_vec();
            for pin in 0..4 {
                hello.extend(firmata::report_analog(pin, true));
            }
            self.port.write(hello);
            (self.pwm, self.digital) = (None, None);
        }
        let mut reports = Vec::new();
        self.decoder.feed(&got, &mut reports);
        for r in reports {
            if let firmata::Report::Analog { pin, value } = r
                && let Some(a) = self.analog.get_mut(usize::from(pin))
            {
                *a = f64::from(value.min(1023)) / 1023.0;
            }
        }
        let pwm_pin = count(pv(p, 1).round(), 127) as u8;
        if let Some(v) = input(i, 0).control().filter(|v| v.is_finite()) {
            let level = (v.clamp(0.0, 1.0) * 255.0).round() as u16;
            if self.pwm != Some((pwm_pin, level)) {
                let mut m = Vec::new();
                if self.pwm.is_none_or(|(pin, _)| pin != pwm_pin) {
                    m.extend(firmata::set_pin_mode(pwm_pin, firmata::MODE_PWM));
                }
                m.extend(firmata::analog_write(pwm_pin, level));
                if self.port.write(m) {
                    self.pwm = Some((pwm_pin, level));
                }
            }
        }
        let digital_pin = count(pv(p, 2).round(), 127) as u8;
        if let Some(v) = input(i, 1).control().filter(|v| v.is_finite()) {
            let high = v >= 0.5;
            if self.digital != Some((digital_pin, high)) {
                let mut m = Vec::new();
                if self.digital.is_none_or(|(pin, _)| pin != digital_pin) {
                    m.extend(firmata::set_pin_mode(digital_pin, firmata::MODE_OUTPUT));
                }
                m.extend(firmata::set_digital(digital_pin, high));
                if self.port.write(m) {
                    self.digital = Some((digital_pin, high));
                }
            }
        }
        for (k, a) in self.analog.iter().enumerate() {
            set(o, k, Value::Control(*a));
        }
        set(o, 4, Value::Control(if self.port.open { 1.0 } else { 0.0 }));
    }

    fn problem(&self) -> Option<String> {
        self.port.problem()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plain file standing in for a device: what the "device" says is written to it first; what
    /// the node writes is appended after it.
    fn fake_device(name: &str, says: &[u8]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("weavecraft-serial-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("tty");
        std::fs::write(&f, says).unwrap();
        f
    }

    fn run(node: &mut dyn Processor, p: &[f64], i: &[&Value], o: &mut [Value], done: impl Fn(&[Value]) -> bool) {
        for _ in 0..300 {
            node.process(&Cx::at(0.0, 0.01, 0), p, i, o);
            if done(o) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("never got there: {o:?} ({:?})", node.problem());
    }

    #[test]
    fn the_serial_port_reads_lines_and_writes_its_input() {
        let f = fake_device("lines", b"temp 20.5\r\n{\"t\": 21.25}\npartial");
        let d = crate::def("data.serial").unwrap();
        let mut n = d.make(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        n.set_texts(&[f.display().to_string(), "t".into()]);
        let p = d.resolve(&Default::default());
        let mut o = vec![Value::None; 3];
        let go = Value::Data(Arc::from("go"));
        run(n.as_mut(), &p, &[&go, &crate::NONE], &mut o, |o| o[1] == Value::Control(21.25));
        assert_eq!(o[2], Value::Control(1.0));
        assert_eq!(o[0].text(), Some("{\"t\": 21.25}"), "the unfinished line is not given yet");
        // the input went out once, as a line
        for _ in 0..50 {
            n.process(&Cx::at(0.0, 0.01, 0), &p, &[&go, &crate::NONE], &mut o);
            std::thread::sleep(Duration::from_millis(5));
        }
        let written = std::fs::read(&f).unwrap();
        assert!(written.ends_with(b"partialgo\n"), "{:?}", String::from_utf8_lossy(&written));
        let _ = std::fs::remove_dir_all(f.parent().unwrap());
    }

    #[test]
    fn the_board_reads_analog_inputs_and_drives_its_pins() {
        // the board reports analog pin 2 at full scale and pin 0 at about half
        let f = fake_device("board", &[0xF9, 2, 5, 0xE2, 0x7f, 0x07, 0xE0, 0x00, 0x04]);
        let d = crate::def("data.board").unwrap();
        let mut n = d.make(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        n.set_texts(&[f.display().to_string()]);
        let p = d.resolve(&Default::default());
        let mut o = vec![Value::None; 5];
        let (half, on) = (Value::Control(0.5), Value::Control(1.0));
        run(n.as_mut(), &p, &[&half, &on], &mut o, |o| o[2] == Value::Control(1.0));
        assert!((o[0].control().unwrap() - 0.5).abs() < 0.01, "{:?}", o[0]);
        for _ in 0..50 {
            n.process(&Cx::at(0.0, 0.01, 0), &p, &[&half, &on], &mut o);
            std::thread::sleep(Duration::from_millis(5));
        }
        let written = std::fs::read(&f).unwrap();
        let has = |m: &[u8]| written.windows(m.len()).any(|w| w == m);
        assert!(has(&firmata::report_analog(3, true)), "analog reporting is asked for");
        assert!(has(&[0xF4, 9, firmata::MODE_PWM, 0xE9, 128 & 0x7f, 1]), "pin 9 set to PWM at half");
        assert!(has(&[0xF4, 13, firmata::MODE_OUTPUT, 0xF5, 13, 1]), "pin 13 set high");
        let _ = std::fs::remove_dir_all(f.parent().unwrap());
    }

    #[test]
    fn a_missing_device_says_so_and_nothing_opens_without_one() {
        let d = crate::def("data.serial").unwrap();
        let mut n = d.make(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        let p = d.resolve(&Default::default());
        let mut o = vec![Value::None; 3];
        n.set_texts(&[String::new(), String::new()]);
        n.process(&Cx::at(0.0, 0.01, 0), &p, &[&crate::NONE, &crate::NONE], &mut o);
        assert_eq!((n.problem(), &o[2]), (None, &Value::Control(0.0)));
        n.set_texts(&["/no/such/weavecraft-device".into(), String::new()]);
        for _ in 0..100 {
            n.process(&Cx::at(0.0, 0.01, 0), &p, &[&crate::NONE, &crate::NONE], &mut o);
            if n.problem().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(n.problem().is_some_and(|e| e.contains("/no/such/weavecraft-device")), "{:?}", n.problem());
        assert_eq!(o[2], Value::Control(0.0));
    }
}
