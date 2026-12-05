//! MIDI device ports through midir: listing them, an input whose callback only parses and queues,
//! and an output that sends from a thread of its own.
//!
//! - **The input callback** runs on the MIDI system's thread. [`MidiFeed::feed`] parses the bytes
//!   with a fixed-size parser (`weavecraft_nodes::proto::midi::Parser`) and pushes each message
//!   into lock-free rings: one the window reads, and one the audio clock reads once it is attached
//!   ([`MidiIn::engine_queue`]). It never allocates, locks, waits or does I/O; a full ring drops the
//!   newest message and counts it. System exclusive and active sensing are not delivered.
//! - **The output thread** ([`MidiOut`]) owns the port. Producers (the audio clock, the window)
//!   each get their own lock-free queue ([`MidiOut::queue`]); the thread drains them every
//!   millisecond and sends. On closing it sends "all notes off" on every channel, so nothing hangs.
//! - **The watch** ([`MidiWatch`]) lists the ports every few seconds on its own thread, so a port
//!   that comes back can be reopened.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use weavecraft_nodes::proto::midi::{MidiMsg, Parser, is_real_time};

use crate::RtError;
use crate::clock::ClockThread;

/// Where midir has no backend (it has one for Linux, macOS and Windows), and with the `no-midi`
/// feature: the same names with nothing behind them. No port is listed and nothing opens; the
/// error says why. The values that would stand for a device cannot be made, so the methods on
/// them cannot be reached.
#[cfg(any(feature = "no-midi", not(any(target_os = "linux", target_os = "macos", target_os = "windows"))))]
mod midir {
    use std::convert::Infallible;
    use std::marker::PhantomData;

    const NONE: &str = "this build has no MIDI library for this system";

    pub enum Ignore {
        SysexAndActiveSense,
    }

    #[derive(Clone)]
    pub struct MidiInputPort(Infallible);
    #[derive(Clone)]
    pub struct MidiOutputPort(Infallible);
    pub struct MidiInput(Infallible);
    pub struct MidiOutput(Infallible);
    pub type MidiInputConnection<T> = (Infallible, PhantomData<T>);
    pub struct MidiOutputConnection(Infallible);

    impl MidiInputPort {
        pub fn id(&self) -> String {
            match self.0 {}
        }
    }

    impl MidiOutputPort {
        pub fn id(&self) -> String {
            match self.0 {}
        }
    }

    impl MidiInput {
        pub fn new(_client: &str) -> Result<MidiInput, &'static str> {
            Err(NONE)
        }
        pub fn ignore(&mut self, _what: Ignore) {
            match self.0 {}
        }
        pub fn ports(&self) -> Vec<MidiInputPort> {
            match self.0 {}
        }
        pub fn port_name(&self, _port: &MidiInputPort) -> Result<String, &'static str> {
            match self.0 {}
        }
        pub fn connect<F, T>(self, _port: &MidiInputPort, _name: &str, _callback: F, _data: T) -> Result<MidiInputConnection<T>, &'static str>
        where
            F: FnMut(u64, &[u8], &mut T) + Send + 'static,
            T: Send + 'static,
        {
            match self.0 {}
        }
    }

    impl MidiOutput {
        pub fn new(_client: &str) -> Result<MidiOutput, &'static str> {
            Err(NONE)
        }
        pub fn ports(&self) -> Vec<MidiOutputPort> {
            match self.0 {}
        }
        pub fn port_name(&self, _port: &MidiOutputPort) -> Result<String, &'static str> {
            match self.0 {}
        }
        pub fn connect(self, _port: &MidiOutputPort, _name: &str) -> Result<MidiOutputConnection, &'static str> {
            match self.0 {}
        }
    }

    impl MidiOutputConnection {
        pub fn send(&mut self, _bytes: &[u8]) -> Result<(), &'static str> {
            match self.0 {}
        }
    }
}

/// Messages one MIDI queue holds.
pub const MIDI_QUEUE: usize = 4096;
/// The client name other programs see.
const CLIENT: &str = "WeaveCraft";

/// Why a MIDI port could not be used. Each is something the user can act on.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum MidiError {
    #[error("MIDI is not available on this computer: {0}")]
    Unavailable(String),
    #[error("no MIDI port is called “{0}”")]
    NoPort(String),
    #[error("the MIDI port could not open: {0}")]
    Open(String),
    #[error("the MIDI thread could not start: {0}")]
    Thread(String),
}

/// One MIDI port.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MidiPort {
    /// The system's id for the port (it may change when the device is plugged in again).
    pub id: String,
    /// The port's name, which the document saves.
    pub name: String,
}

/// The MIDI ports of this computer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MidiPorts {
    pub inputs: Vec<MidiPort>,
    pub outputs: Vec<MidiPort>,
    /// Why the ports could not be listed (no MIDI system), if so.
    pub error: Option<String>,
}

impl MidiPorts {
    pub fn has_input(&self, name: &str) -> bool {
        self.inputs.iter().any(|p| p.name == name || p.id == name)
    }

    pub fn has_output(&self, name: &str) -> bool {
        self.outputs.iter().any(|p| p.name == name || p.id == name)
    }
}

/// A port name as shown and saved: no control characters, at most 256 characters.
fn clean(name: &str) -> String {
    name.chars().filter(|c| !c.is_control()).take(256).collect::<String>().trim().to_string()
}

/// Lists the MIDI input and output ports.
pub fn midi_ports() -> MidiPorts {
    let mut out = MidiPorts::default();
    match midir::MidiInput::new(CLIENT) {
        Ok(m) => out.inputs = m.ports().iter().filter_map(|p| m.port_name(p).ok().map(|n| MidiPort { id: p.id(), name: clean(&n) })).collect(),
        Err(e) => out.error = Some(e.to_string()),
    }
    match midir::MidiOutput::new(CLIENT) {
        Ok(m) => out.outputs = m.ports().iter().filter_map(|p| m.port_name(p).ok().map(|n| MidiPort { id: p.id(), name: clean(&n) })).collect(),
        Err(e) => {
            if out.error.is_none() {
                out.error = Some(e.to_string());
            }
        }
    }
    out
}

// --- the queues ---

/// The sending end of a lock-free MIDI queue. Sending never allocates, locks or waits.
pub struct MidiTx {
    ring: rtrb::Producer<MidiMsg>,
}

/// The receiving end of a lock-free MIDI queue.
pub struct MidiRx {
    ring: rtrb::Consumer<MidiMsg>,
}

impl std::fmt::Debug for MidiTx {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MidiTx").field("free", &self.ring.slots()).finish_non_exhaustive()
    }
}

impl std::fmt::Debug for MidiRx {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MidiRx").field("queued", &self.ring.slots()).finish_non_exhaustive()
    }
}

/// A queue of `capacity` messages (held to 16..=65 536).
pub fn midi_queue(capacity: usize) -> (MidiTx, MidiRx) {
    let (p, c) = rtrb::RingBuffer::new(capacity.clamp(16, 1 << 16));
    (MidiTx { ring: p }, MidiRx { ring: c })
}

impl MidiTx {
    /// Queues one message; false when the queue is full (the message is dropped).
    pub fn send(&mut self, m: MidiMsg) -> bool {
        self.ring.push(m).is_ok()
    }

    /// Whether the receiving end is gone.
    pub fn abandoned(&self) -> bool {
        self.ring.is_abandoned()
    }
}

impl MidiRx {
    /// Appends up to `max` waiting messages to `out`, oldest first; returns how many.
    pub fn read(&mut self, out: &mut Vec<MidiMsg>, max: usize) -> usize {
        let mut n = 0;
        while n < max {
            let Ok(m) = self.ring.pop() else { break };
            out.push(m);
            n += 1;
        }
        n
    }

    /// The next waiting message.
    pub fn pop(&mut self) -> Option<MidiMsg> {
        self.ring.pop().ok()
    }
}

/// Counters a port shares with the window: all atomics, so reading never blocks the port.
#[derive(Debug, Default)]
pub struct MidiStats {
    /// Messages received (input) or sent (output), not counting clock and other real-time bytes.
    messages: AtomicU64,
    /// Messages dropped because a queue was full.
    dropped: AtomicU64,
    /// Messages the port refused to send.
    errors: AtomicU64,
    /// The last message counted, packed (0: none yet).
    last: AtomicU32,
}

impl MidiStats {
    pub fn messages(&self) -> u64 {
        self.messages.load(Ordering::Relaxed)
    }

    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    pub fn errors(&self) -> u64 {
        self.errors.load(Ordering::Relaxed)
    }

    /// The last message counted.
    pub fn last(&self) -> Option<MidiMsg> {
        MidiMsg::unpack(self.last.load(Ordering::Relaxed))
    }

    fn record(&self, m: MidiMsg) {
        if !is_real_time(m.status()) {
            self.messages.fetch_add(1, Ordering::Relaxed);
            self.last.store(m.pack(), Ordering::Relaxed);
        }
    }

    fn drop_one(&self) {
        self.dropped.fetch_add(1, Ordering::Relaxed);
    }
}

// --- input ---

/// What the input callback owns: the parser and the rings it fills.
pub struct MidiFeed {
    parser: Parser,
    window: MidiTx,
    engine: Option<MidiTx>,
    attach: mpsc::Receiver<MidiTx>,
    stats: Arc<MidiStats>,
}

impl std::fmt::Debug for MidiFeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MidiFeed").field("engine", &self.engine.is_some()).finish_non_exhaustive()
    }
}

impl MidiFeed {
    /// Takes the bytes the device delivered: parses them and queues each message for the window
    /// and, when attached, the audio clock. Never allocates, locks or waits; what does not fit is
    /// dropped and counted.
    pub fn feed(&mut self, bytes: &[u8]) {
        if let Ok(tx) = self.attach.try_recv() {
            self.engine = Some(tx);
        }
        let MidiFeed { parser, window, engine, stats, .. } = self;
        parser.feed(bytes, |m| {
            stats.record(m);
            if !window.send(m) {
                stats.drop_one();
            }
            if let Some(e) = engine.as_mut()
                && !e.send(m)
            {
                stats.drop_one();
            }
        });
        if engine.as_ref().is_some_and(MidiTx::abandoned) {
            *engine = None;
        }
    }
}

/// An open MIDI input port. Dropping it closes the port.
pub struct MidiIn {
    conn: Option<midir::MidiInputConnection<MidiFeed>>,
    window: MidiRx,
    attach: mpsc::Sender<MidiTx>,
    stats: Arc<MidiStats>,
    name: String,
}

impl std::fmt::Debug for MidiIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MidiIn").field("name", &self.name).field("open", &self.conn.is_some()).finish_non_exhaustive()
    }
}

fn find_input(m: &midir::MidiInput, want: &str) -> Option<midir::MidiInputPort> {
    let ports = m.ports();
    let by_name = ports.iter().find(|p| m.port_name(p).ok().is_some_and(|n| clean(&n) == want));
    by_name.or_else(|| ports.iter().find(|p| p.id() == want)).cloned()
}

fn find_output(m: &midir::MidiOutput, want: &str) -> Option<midir::MidiOutputPort> {
    let ports = m.ports();
    let by_name = ports.iter().find(|p| m.port_name(p).ok().is_some_and(|n| clean(&n) == want));
    by_name.or_else(|| ports.iter().find(|p| p.id() == want)).cloned()
}

impl MidiIn {
    /// Opens the input port named `name` (or with that id).
    pub fn open(name: &str) -> Result<MidiIn, MidiError> {
        let mut midi = midir::MidiInput::new(CLIENT).map_err(|e| MidiError::Unavailable(e.to_string()))?;
        midi.ignore(midir::Ignore::SysexAndActiveSense);
        let port = find_input(&midi, name).ok_or_else(|| MidiError::NoPort(name.to_string()))?;
        let (mut me, feed) = MidiIn::detached(name);
        let conn = midi
            .connect(&port, "WeaveCraft in", |_: u64, bytes: &[u8], feed: &mut MidiFeed| feed.feed(bytes), feed)
            .map_err(|e| MidiError::Open(e.to_string()))?;
        me.conn = Some(conn);
        Ok(me)
    }

    /// An input with no device behind it, and the feed a caller drives as the device would (for
    /// tests and synthetic hosts).
    pub fn detached(name: &str) -> (MidiIn, MidiFeed) {
        let (wtx, wrx) = midi_queue(MIDI_QUEUE);
        let (atx, arx) = mpsc::channel();
        let stats = Arc::new(MidiStats::default());
        let me = MidiIn { conn: None, window: wrx, attach: atx, stats: stats.clone(), name: name.to_string() };
        (me, MidiFeed { parser: Parser::new(), window: wtx, engine: None, attach: arx, stats })
    }

    /// The port's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Appends the messages that arrived since the last read (the window's copy) to `out`.
    pub fn read(&mut self, out: &mut Vec<MidiMsg>) -> usize {
        self.window.read(out, MIDI_QUEUE)
    }

    /// A fresh queue the callback fills from its next call on, for the audio clock; it replaces
    /// the one handed out before. `None` once the callback is gone.
    pub fn engine_queue(&self) -> Option<MidiRx> {
        let (tx, rx) = midi_queue(MIDI_QUEUE);
        self.attach.send(tx).ok().map(|()| rx)
    }

    pub fn stats(&self) -> &Arc<MidiStats> {
        &self.stats
    }
}

// --- output ---

/// An open MIDI output port, sending from its own thread. Dropping it sends "all notes off" on
/// every channel, closes the port and waits for the thread.
pub struct MidiOut {
    name: String,
    stop: Arc<AtomicBool>,
    attach: mpsc::Sender<MidiRx>,
    stats: Arc<MidiStats>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for MidiOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MidiOut").field("name", &self.name).finish_non_exhaustive()
    }
}

impl MidiOut {
    /// Opens the output port named `name` (or with that id).
    pub fn open(name: &str) -> Result<MidiOut, MidiError> {
        let want = name.to_string();
        MidiOut::spawn(name, move || {
            let midi = midir::MidiOutput::new(CLIENT).map_err(|e| MidiError::Unavailable(e.to_string()))?;
            let port = find_output(&midi, &want).ok_or_else(|| MidiError::NoPort(want.clone()))?;
            let mut conn = midi.connect(&port, "WeaveCraft out").map_err(|e| MidiError::Open(e.to_string()))?;
            Ok(move |bytes: &[u8]| conn.send(bytes).is_ok())
        })
    }

    /// Makes a port of its own called `name` that other programs connect to (Linux and macOS).
    #[cfg(all(any(target_os = "linux", target_os = "macos"), not(feature = "no-midi")))]
    pub fn open_virtual(name: &str) -> Result<MidiOut, MidiError> {
        use midir::os::unix::VirtualOutput as _;
        let want = name.to_string();
        MidiOut::spawn(name, move || {
            let midi = midir::MidiOutput::new(CLIENT).map_err(|e| MidiError::Unavailable(e.to_string()))?;
            let mut conn = midi.create_virtual(&want).map_err(|e| MidiError::Open(e.to_string()))?;
            Ok(move |bytes: &[u8]| conn.send(bytes).is_ok())
        })
    }

    /// An output that hands each message's bytes to `sink` instead of a device (for tests and
    /// synthetic hosts); `sink` says whether the message went out.
    pub fn with_sink<S>(name: &str, sink: S) -> Result<MidiOut, MidiError>
    where
        S: FnMut(&[u8]) -> bool + Send + 'static,
    {
        MidiOut::spawn(name, move || Ok(sink))
    }

    /// Starts the sending thread; `connect` runs on it, so the connection never crosses threads.
    fn spawn<F, S>(name: &str, connect: F) -> Result<MidiOut, MidiError>
    where
        F: FnOnce() -> Result<S, MidiError> + Send + 'static,
        S: FnMut(&[u8]) -> bool + 'static,
    {
        let (attach, take) = mpsc::channel::<MidiRx>();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), MidiError>>();
        let stop = Arc::new(AtomicBool::new(false));
        let stats = Arc::new(MidiStats::default());
        let (flag, counts) = (stop.clone(), stats.clone());
        let thread = std::thread::Builder::new()
            .name("weavecraft-midi-out".into())
            .spawn(move || {
                let mut sink = match connect() {
                    Ok(s) => {
                        let _ = ready_tx.send(Ok(()));
                        s
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                let mut queues: Vec<MidiRx> = Vec::new();
                while !flag.load(Ordering::Relaxed) {
                    while let Ok(q) = take.try_recv() {
                        queues.push(q);
                    }
                    let mut busy = false;
                    for q in &mut queues {
                        while let Some(m) = q.pop() {
                            busy = true;
                            if sink(m.bytes()) {
                                counts.record(m);
                            } else {
                                counts.errors.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }
                    queues.retain(|q| !(q.ring.is_abandoned() && q.ring.is_empty()));
                    if !busy {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
                // Let go of anything still sounding.
                for channel in 0..16 {
                    let _ = sink(MidiMsg::controller(channel, 123, 0).bytes());
                }
            })
            .map_err(|e| MidiError::Thread(e.to_string()))?;
        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(MidiOut { name: name.to_string(), stop, attach, stats, thread: Some(thread) }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                stop.store(true, Ordering::Relaxed);
                Err(MidiError::Open("the MIDI system did not answer".into()))
            }
        }
    }

    /// The port's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// A queue of its own to this port, for one producer (the audio clock, the window). `None`
    /// when the sending thread has stopped.
    pub fn queue(&self) -> Option<MidiTx> {
        let (tx, rx) = midi_queue(MIDI_QUEUE);
        self.attach.send(rx).ok().map(|()| tx)
    }

    pub fn stats(&self) -> &Arc<MidiStats> {
        &self.stats
    }

    /// Whether the sending thread still runs.
    pub fn running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }
}

impl Drop for MidiOut {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

// --- the watch ---

/// Lists the MIDI ports every few seconds until dropped, so a port that went away can be reopened
/// when it is back without blocking a frame.
pub struct MidiWatch {
    list: Arc<Mutex<(u64, MidiPorts)>>,
    _thread: ClockThread,
}

impl std::fmt::Debug for MidiWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MidiWatch").finish_non_exhaustive()
    }
}

impl MidiWatch {
    pub fn start(seconds: f64) -> Result<MidiWatch, RtError> {
        let list = Arc::new(Mutex::new((0u64, MidiPorts::default())));
        let shared = list.clone();
        let hz = if seconds.is_finite() && seconds > 0.0 { 1.0 / seconds.clamp(0.5, 60.0) } else { 0.5 };
        let thread = ClockThread::spawn("midi-ports", hz, move |_| {
            let ports = midi_ports();
            if let Ok(mut l) = shared.lock()
                && l.1 != ports
            {
                l.0 += 1;
                l.1 = ports;
            }
        })?;
        Ok(MidiWatch { list, _thread: thread })
    }

    /// Rises whenever the lists change.
    pub fn generation(&self) -> u64 {
        self.list.lock().map(|l| l.0).unwrap_or(0)
    }

    /// The latest lists (a copy).
    pub fn ports(&self) -> MidiPorts {
        self.list.lock().map(|l| l.1.clone()).unwrap_or_default()
    }
}
