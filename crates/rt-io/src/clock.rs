//! The clock threads: the audio clock that runs the scheduler ahead of the device, and paced
//! threads for clocks that tick at their own rate.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use weavecraft_graph::{Document, NodeId};
use weavecraft_sched::tempo::TempoSettings;
use weavecraft_sched::{Made, Retired, Runner};

use crate::midi::{MidiRx, MidiTx};
use crate::ring::{InputSide, OutputSide, Stats};
use crate::{MAX_CHANNELS, MAX_LATENCY_BLOCKS, RtError};

/// How the audio clock runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockConfig {
    /// Frames per scheduler block (held to 16..=4096 by the scheduler).
    pub block: usize,
    /// Output channels; the scheduler's mono mix goes to each.
    pub channels: usize,
    /// Input channels (0: no input ring).
    pub input_channels: usize,
    /// Blocks the output ring holds ahead of the device (1..=[`MAX_LATENCY_BLOCKS`]).
    pub latency_blocks: usize,
}

impl Default for ClockConfig {
    fn default() -> Self {
        ClockConfig { block: weavecraft_sched::DEFAULT_BLOCK, channels: 2, input_channels: 0, latency_blocks: 2 }
    }
}

impl ClockConfig {
    /// The same config with every number held to what the host supports.
    pub fn sanitized(self) -> ClockConfig {
        ClockConfig {
            block: self.block.clamp(16, 4096),
            channels: self.channels.clamp(1, MAX_CHANNELS),
            input_channels: self.input_channels.min(MAX_CHANNELS),
            latency_blocks: self.latency_blocks.clamp(1, MAX_LATENCY_BLOCKS),
        }
    }
}

enum Msg {
    /// A changed document and the processors its new nodes need, built on the editing thread:
    /// swapped in on the clock thread between two blocks.
    Update(Box<Document>, Made),
    /// Run at this tempo from now on (`None`: the document's), keeping the beat.
    Retime(Option<f64>),
    /// Move to this beat (a shared beat timeline).
    Beat(f64),
    /// Follow MIDI clock in, send MIDI clock out.
    Tempo(TempoSettings),
    /// A parameter moved live (a fader, a knob): no recompile.
    Param(NodeId, String, f64),
    /// A new output ring, for a reopened output device.
    Output(rtrb::Producer<f32>),
    /// A new input ring, for a reopened input device.
    Input(rtrb::Consumer<f32>),
    /// The MIDI input port's queue, or none (MIDI In nodes go silent).
    MidiIn(Option<MidiRx>),
    /// The MIDI output port's queue, or none (MIDI Out nodes send nothing).
    MidiOut(Option<MidiTx>),
    /// The tracked hands, for the AI Hands and Hand Zone nodes.
    Hands(Vec<weavecraft_nodes::Value>),
}

/// What an edit took out of the running graph, on its way back to the editing thread to be
/// freed there rather than on the clock.
type Graveyard = (Box<Document>, Retired);

/// How edits land on the audio clock and where its beat is, for the window.
#[derive(Debug, Default)]
pub struct ClockInfo {
    swaps: AtomicU64,
    last_swap_us: AtomicU64,
    max_swap_us: AtomicU64,
    bpm_bits: AtomicU64,
    beat_bits: AtomicU64,
}

/// A copy of [`ClockInfo`] for display.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClockInfoSnapshot {
    /// Edits swapped in since the clock started.
    pub swaps: u64,
    /// How long the last swap held the clock, in microseconds.
    pub last_swap_us: u64,
    /// The longest swap so far.
    pub max_swap_us: u64,
    /// The tempo the clock runs at.
    pub bpm: f64,
    /// The beat it is on.
    pub beat: f64,
}

impl ClockInfo {
    pub fn snapshot(&self) -> ClockInfoSnapshot {
        ClockInfoSnapshot {
            swaps: self.swaps.load(Ordering::Relaxed),
            last_swap_us: self.last_swap_us.load(Ordering::Relaxed),
            max_swap_us: self.max_swap_us.load(Ordering::Relaxed),
            bpm: f64::from_bits(self.bpm_bits.load(Ordering::Relaxed)),
            beat: f64::from_bits(self.beat_bits.load(Ordering::Relaxed)),
        }
    }

    fn swapped(&self, us: u64) {
        self.swaps.fetch_add(1, Ordering::Relaxed);
        self.last_swap_us.store(us, Ordering::Relaxed);
        self.max_swap_us.fetch_max(us, Ordering::Relaxed);
    }

    fn beat(&self, bpm: f64, beat: f64) {
        self.bpm_bits.store(bpm.to_bits(), Ordering::Relaxed);
        self.beat_bits.store(beat.to_bits(), Ordering::Relaxed);
    }
}

/// The audio clock: a thread that owns the scheduler and keeps the output ring ahead of the
/// device. Dropping it stops the thread and waits for it.
pub struct AudioClock {
    tx: Option<mpsc::Sender<Msg>>,
    /// What edits took out, sent back by the clock to be freed here.
    graveyard: mpsc::Receiver<Graveyard>,
    /// The nodes the clock runs (id and type), as of the last document handed to it.
    running: Mutex<BTreeMap<NodeId, String>>,
    info: Arc<ClockInfo>,
    stop: Arc<AtomicBool>,
    stats: Arc<Stats>,
    thread: Option<JoinHandle<()>>,
    config: ClockConfig,
    sample_rate: u32,
    tap: Option<InputTap>,
}

impl std::fmt::Debug for AudioClock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioClock").field("config", &self.config).field("sample_rate", &self.sample_rate).finish_non_exhaustive()
    }
}

impl AudioClock {
    /// Starts the audio clock over `doc`. Returns the clock, the output side for the output
    /// device's callback and, when `config.input_channels > 0`, the input side for the input
    /// device's callback. The output ring is filled before this returns, so a device started
    /// right after plays sound from its first callback.
    pub fn spawn(doc: &Document, config: ClockConfig) -> Result<(AudioClock, OutputSide, Option<InputSide>), RtError> {
        let config = config.sanitized();
        let stats = Arc::new(Stats::default());
        let (out_tx, out_rx) = rtrb::RingBuffer::<f32>::new(out_capacity(&config));
        let (input_side, input_ring, tap) = if config.input_channels > 0 {
            let in_len = in_capacity(&config);
            let (p, c) = rtrb::RingBuffer::<f32>::new(in_len);
            // Half a second (at 48 kHz) for the window, which reads once a frame.
            let (tp, tc) = rtrb::RingBuffer::<f32>::new(24_000 * config.input_channels);
            (Some(InputSide { ring: p, stats: stats.clone() }), Some(c), Some((tp, tc)))
        } else {
            (None, None, None)
        };
        let (tap_tx, tap_rx) = match tap {
            Some((p, c)) => (Some(p), Some(InputTap { ring: c, channels: config.input_channels })),
            None => (None, None),
        };
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let mut runner = Runner::new(doc, config.block);
        let running = Mutex::new(runner.running());
        let (grave_tx, graveyard) = mpsc::channel();
        let info = Arc::new(ClockInfo::default());
        runner.set_capture(false);
        runner.set_output_channels(config.channels);
        let sample_rate = runner.sample_rate();
        let mut worker = Worker {
            runner,
            out: out_tx,
            input: input_ring,
            rx,
            stats: stats.clone(),
            config,
            scratch_in: vec![0.0; config.block * config.input_channels],
            tap: tap_tx,
            midi_in: None,
            midi_out: None,
            midi: Vec::with_capacity(weavecraft_sched::MAX_MIDI),
            graveyard: grave_tx,
            info: info.clone(),
        };
        // Prefill on this thread, so the device's first callback finds sound waiting.
        while wants_block(&worker.out, &worker.config, &worker.stats) {
            worker.step();
        }
        let flag = stop.clone();
        let thread =
            std::thread::Builder::new().name("weavecraft-audio-clock".into()).spawn(move || worker.run(&flag)).map_err(|e| RtError::Thread(e.to_string()))?;
        let clock = AudioClock { tx: Some(tx), graveyard, running, info, stop, stats: stats.clone(), thread: Some(thread), config, sample_rate, tap: tap_rx };
        Ok((clock, OutputSide { ring: out_rx, stats }, input_side))
    }

    /// Hands a changed document to the clock; its plan is swapped in at the next block boundary,
    /// keeping the state of nodes that stayed. Returns false when the clock has stopped.
    ///
    /// The processors the edit adds are built here, on the caller's thread, and what the edit
    /// takes out comes back to be freed here too: the clock thread only swaps the plan.
    pub fn update(&self, doc: &Document) -> bool {
        self.collect_garbage();
        let made = match self.running.lock() {
            Ok(mut running) => {
                let made = weavecraft_sched::prebuild(doc, &running, 0);
                *running = doc.graph.flattened().nodes.values().filter(|n| weavecraft_nodes::def(&n.kind).is_some()).map(|n| (n.id, n.kind.clone())).collect();
                made
            }
            // a poisoned lock only means an earlier update panicked; build everything on the clock
            Err(_) => Made::new(),
        };
        self.send(Msg::Update(Box::new(doc.clone()), made))
    }

    /// Frees what earlier edits took out of the running graph.
    pub fn collect_garbage(&self) -> usize {
        self.graveyard.try_iter().count()
    }

    /// How edits land on the clock and where its beat is.
    pub fn info(&self) -> ClockInfoSnapshot {
        self.info.snapshot()
    }

    /// Runs at `bpm` from now on (`None`: the document's tempo), keeping the beat continuous.
    pub fn retime(&self, bpm: Option<f64>) -> bool {
        self.send(Msg::Retime(bpm))
    }

    /// Moves the clock to `beat` (to line up with a shared beat timeline).
    pub fn set_beat(&self, beat: f64) -> bool {
        self.send(Msg::Beat(beat))
    }

    /// Follow MIDI clock on the input port, send MIDI clock on the output port.
    pub fn set_tempo(&self, settings: TempoSettings) -> bool {
        self.send(Msg::Tempo(settings))
    }

    /// Moves one parameter live, without a recompile.
    pub fn set_param(&self, id: NodeId, key: &str, value: f64) -> bool {
        self.send(Msg::Param(id, key.to_string(), value))
    }

    /// Hands the clock the MIDI input port's queue (`None`: no port, the MIDI In nodes go silent
    /// and let go of held notes). Applied between two blocks; from then on each block takes the
    /// messages that arrived before it.
    pub fn set_midi_input(&self, queue: Option<MidiRx>) -> bool {
        self.send(Msg::MidiIn(queue))
    }

    /// Hands the clock the MIDI output port's queue (`None`: no port, the MIDI Out nodes send
    /// nothing). After each block what the MIDI Out nodes made is queued there.
    pub fn set_midi_output(&self, queue: Option<MidiTx>) -> bool {
        self.send(Msg::MidiOut(queue))
    }

    /// Hands the clock the tracked hands (the left, then the right, packed by
    /// `weavecraft_nodes::hands::live_value`), so hand nodes that drive sound follow the hands
    /// without the window. Applied between two blocks.
    pub fn set_hands(&self, hands: &[weavecraft_nodes::Value]) -> bool {
        self.send(Msg::Hands(hands.to_vec()))
    }

    fn send(&self, msg: Msg) -> bool {
        self.tx.as_ref().is_some_and(|tx| tx.send(msg).is_ok())
    }

    pub fn stats(&self) -> &Arc<Stats> {
        &self.stats
    }

    pub fn config(&self) -> ClockConfig {
        self.config
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Frames the output ring holds ahead of the device: the latency this host adds on top of
    /// the device's own buffer. It grows to the device's buffer plus a block once the device
    /// has asked for more than the configured latency in one callback.
    pub fn latency_frames(&self) -> usize {
        target_samples(&self.config, self.stats.output_request()) / self.config.channels.max(1)
    }

    /// A fresh output side for a reopened output device (the old device's side is dropped
    /// with its stream). The graph keeps running and keeps its state: the show goes on where it
    /// was. `None` when the clock has stopped.
    pub fn reattach_output(&self) -> Option<OutputSide> {
        let (p, c) = rtrb::RingBuffer::<f32>::new(out_capacity(&self.config));
        self.send(Msg::Output(p)).then(|| OutputSide { ring: c, stats: self.stats.clone() })
    }

    /// A fresh input side for a reopened input device; `None` when the clock has stopped or was
    /// started without input.
    pub fn reattach_input(&self) -> Option<InputSide> {
        if self.config.input_channels == 0 {
            return None;
        }
        let (p, c) = rtrb::RingBuffer::<f32>::new(in_capacity(&self.config));
        self.send(Msg::Input(c)).then(|| InputSide { ring: p, stats: self.stats.clone() })
    }

    /// The window's copy of the live input; given once (`None` after, or without input).
    pub fn take_input_tap(&mut self) -> Option<InputTap> {
        self.tap.take()
    }

    /// Whether the clock thread is still running.
    pub fn running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }
}

impl Drop for AudioClock {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.tx = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// The output ring's size: room for the most latency a device can ask for
/// ([`MAX_LATENCY_BLOCKS`] blocks, and at least 4096 frames for devices whose own buffer is
/// large), of which the clock keeps [`target_samples`] queued.
fn out_capacity(config: &ClockConfig) -> usize {
    (config.block * MAX_LATENCY_BLOCKS).max(4096 + config.block) * config.channels
}

/// The input ring's size: the output's room plus two blocks, so a device that delivers its
/// buffer in one burst while the clock runs ahead never overflows it.
fn in_capacity(config: &ClockConfig) -> usize {
    ((config.block * MAX_LATENCY_BLOCKS).max(4096 + config.block) + 2 * config.block) * config.input_channels
}

/// Samples the clock keeps queued for the output device: the configured latency, or the
/// largest device buffer seen plus one block when the device asks for more at once (so every
/// callback finds a whole buffer waiting), rounded up to whole blocks and held to the ring.
fn target_samples(config: &ClockConfig, device_request: usize) -> usize {
    let block = config.block * config.channels;
    let configured = block * config.latency_blocks;
    let device = if device_request > 0 { device_request.div_ceil(block.max(1)) * block + block } else { 0 };
    configured.max(device).min(out_capacity(config))
}

/// Whether the output ring `out` has less than the target queued and room for one more block.
fn wants_block(out: &rtrb::Producer<f32>, config: &ClockConfig, stats: &Stats) -> bool {
    let need = config.block * config.channels;
    let queued = out.buffer().capacity().saturating_sub(out.slots());
    out.slots() >= need && queued + need <= target_samples(config, stats.output_request()).max(need)
}

struct Worker {
    runner: Runner,
    out: rtrb::Producer<f32>,
    input: Option<rtrb::Consumer<f32>>,
    rx: mpsc::Receiver<Msg>,
    stats: Arc<Stats>,
    config: ClockConfig,
    scratch_in: Vec<f32>,
    tap: Option<rtrb::Producer<f32>>,
    midi_in: Option<MidiRx>,
    midi_out: Option<MidiTx>,
    /// MIDI in or out of one block (reused, so it stops allocating once warm).
    midi: Vec<weavecraft_nodes::proto::midi::MidiMsg>,
    graveyard: mpsc::Sender<Graveyard>,
    info: Arc<ClockInfo>,
}

impl Worker {
    fn run(mut self, stop: &AtomicBool) {
        let block_time = Duration::from_secs_f64(self.config.block as f64 / f64::from(self.runner.sample_rate().max(1)));
        // Wake at least four times a block, so the ring is refilled well before the device needs it.
        let nap = (block_time / 4).max(Duration::from_micros(100));
        while !stop.load(Ordering::Relaxed) {
            // Edits land here, between two blocks: a plan swap at a block boundary.
            loop {
                match self.rx.try_recv() {
                    Ok(msg) => self.apply(msg),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => return,
                }
            }
            if wants_block(&self.out, &self.config, &self.stats) {
                self.step();
            } else {
                match self.rx.recv_timeout(nap) {
                    Ok(msg) => self.apply(msg),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
        }
    }

    fn apply(&mut self, msg: Msg) {
        match msg {
            Msg::Update(doc, mut made) => {
                let started = Instant::now();
                let retired = self.runner.update_with(&doc, &mut made);
                self.info.swapped(started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64);
                // freed by the window; if it has gone, freeing here is all that is left
                let _ = self.graveyard.send((doc, retired));
            }
            Msg::Retime(bpm) => self.runner.retime(bpm),
            Msg::Beat(beat) => self.runner.set_beat(beat),
            Msg::Tempo(t) => self.runner.set_tempo_settings(t),
            Msg::Param(id, key, value) => self.runner.set_param_live(id, &key, value),
            Msg::Output(ring) => self.out = ring,
            Msg::Input(ring) => self.input = Some(ring),
            Msg::MidiIn(q) => {
                self.midi_in = q;
                self.runner.set_midi_ports(self.midi_in.is_some(), self.midi_out.is_some());
            }
            Msg::MidiOut(q) => {
                self.midi_out = q;
                self.runner.set_midi_ports(self.midi_in.is_some(), self.midi_out.is_some());
            }
            Msg::Hands(hands) => self.runner.set_live_hands(&hands),
        }
    }

    /// Computes one block and queues it for the output device.
    fn step(&mut self) {
        self.read_input();
        if let Some(q) = self.midi_in.as_mut() {
            self.midi.clear();
            q.read(&mut self.midi, weavecraft_sched::MAX_MIDI);
            self.runner.push_midi(&self.midi);
        }
        let started = Instant::now();
        self.runner.step();
        self.midi.clear();
        self.runner.take_midi_out(&mut self.midi);
        if let Some(q) = self.midi_out.as_mut() {
            for m in &self.midi {
                let _ = q.send(*m);
            }
        }
        let budget = self.config.block as f32 / self.runner.sample_rate().max(1) as f32;
        let load = started.elapsed().as_secs_f32() / budget.max(f32::EPSILON);
        let channels = self.config.channels;
        let need = self.config.block * channels;
        let bus = self.runner.last_bus();
        let mut peak = 0.0f32;
        if let Ok(mut chunk) = self.out.write_chunk(need) {
            let (a, b) = chunk.as_mut_slices();
            for (k, d) in a.iter_mut().chain(b.iter_mut()).enumerate() {
                let s = bus.get(k).copied().unwrap_or(0.0);
                let s = if s.is_finite() { s } else { 0.0 };
                peak = peak.max(s.abs());
                *d = s;
            }
            chunk.commit_all();
        }
        self.stats.block_done(load, peak);
        self.info.beat(self.runner.bpm(), self.runner.beat());
    }

    /// Takes one block of input (silence when the device has not delivered one), hands it to
    /// the live input nodes and copies it to the window's tap when there is room.
    fn read_input(&mut self) {
        let Some(ring) = self.input.as_mut() else { return };
        let want = self.scratch_in.len();
        if want == 0 {
            return;
        }
        let mut peak = 0.0f32;
        let mut got = false;
        if ring.slots() >= want
            && let Ok(chunk) = ring.read_chunk(want)
        {
            let (a, b) = chunk.as_slices();
            for (d, s) in self.scratch_in.iter_mut().zip(a.iter().chain(b.iter())) {
                *d = if s.is_finite() { *s } else { 0.0 };
                peak = peak.max(d.abs());
            }
            chunk.commit_all();
            got = true;
        }
        if !got {
            self.scratch_in.fill(0.0);
        }
        self.stats.input_peak(peak);
        self.runner.set_live_input(&self.scratch_in, self.config.input_channels);
        if let Some(tap) = self.tap.as_mut()
            && tap.slots() >= want
            && let Ok(mut chunk) = tap.write_chunk(want)
        {
            let (a, b) = chunk.as_mut_slices();
            for (d, s) in a.iter_mut().chain(b.iter_mut()).zip(self.scratch_in.iter()) {
                *d = *s;
            }
            chunk.commit_all();
        }
    }
}

/// A copy of the live input for the window, which runs its own scheduler for the viewers. The
/// audio clock writes each input block when there is room and never waits for the window.
pub struct InputTap {
    ring: rtrb::Consumer<f32>,
    channels: usize,
}

impl std::fmt::Debug for InputTap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InputTap").field("channels", &self.channels).finish_non_exhaustive()
    }
}

impl InputTap {
    /// Interleaved channels in what [`InputTap::read`] returns.
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Appends up to `frames` frames of input that arrived since the last read to `out`.
    pub fn read(&mut self, out: &mut Vec<f32>, frames: usize) -> usize {
        let n = (frames * self.channels).min(self.ring.slots());
        let n = n - n % self.channels.max(1);
        if let Ok(chunk) = self.ring.read_chunk(n) {
            let (a, b) = chunk.as_slices();
            out.extend_from_slice(a);
            out.extend_from_slice(b);
            chunk.commit_all();
        }
        n / self.channels.max(1)
    }
}

/// A thread that ticks at a fixed rate, for a clock that is not the audio clock (a camera's
/// frames on the render clock, a 1 kHz control source). Ticks that start late are counted, and a
/// tick that overran is never made up with a burst. Dropping it stops the thread and waits.
pub struct ClockThread {
    stop: Arc<AtomicBool>,
    ticks: Arc<AtomicU64>,
    late: Arc<AtomicU64>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for ClockThread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClockThread").field("ticks", &self.ticks()).field("late", &self.late()).finish_non_exhaustive()
    }
}

impl ClockThread {
    /// Starts `tick` on its own thread `hz` times a second (held to 0.1..=10 000). The tick gets
    /// its index.
    pub fn spawn<F>(name: &str, hz: f64, mut tick: F) -> Result<ClockThread, RtError>
    where
        F: FnMut(u64) + Send + 'static,
    {
        let hz = if hz.is_finite() { hz.clamp(0.1, 10_000.0) } else { 60.0 };
        let period = Duration::from_secs_f64(1.0 / hz);
        let stop = Arc::new(AtomicBool::new(false));
        let ticks = Arc::new(AtomicU64::new(0));
        let late = Arc::new(AtomicU64::new(0));
        let (s, t, l) = (stop.clone(), ticks.clone(), late.clone());
        let thread = std::thread::Builder::new()
            .name(format!("weavecraft-clock-{name}"))
            .spawn(move || {
                let mut next = Instant::now();
                let mut n = 0u64;
                while !s.load(Ordering::Relaxed) {
                    tick(n);
                    n += 1;
                    t.store(n, Ordering::Relaxed);
                    next += period;
                    let now = Instant::now();
                    if next > now {
                        // Sleep in short naps so a stop is noticed within a few milliseconds.
                        let mut left = next - now;
                        while left > Duration::ZERO && !s.load(Ordering::Relaxed) {
                            let nap = left.min(Duration::from_millis(5));
                            std::thread::sleep(nap);
                            left = left.saturating_sub(nap);
                        }
                    } else {
                        l.fetch_add(1, Ordering::Relaxed);
                        next = now;
                    }
                }
            })
            .map_err(|e| RtError::Thread(e.to_string()))?;
        Ok(ClockThread { stop, ticks, late, thread: Some(thread) })
    }

    /// Ticks run so far.
    pub fn ticks(&self) -> u64 {
        self.ticks.load(Ordering::Relaxed)
    }

    /// Ticks that started after their time.
    pub fn late(&self) -> u64 {
        self.late.load(Ordering::Relaxed)
    }
}

impl Drop for ClockThread {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
