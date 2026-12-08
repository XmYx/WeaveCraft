//! The multi-rate scheduler (layer 4): compiles a document's graph into one flat,
//! topologically sorted plan per clock and runs the plans in time (docs/SPEC.md §2).
//!
//! A [`Runner`] advances in audio blocks. Within each block it ticks the control (1 kHz) and
//! physics (120 Hz) clocks as often as they fall due, runs the audio plan once and the render
//! plan whenever a frame falls due. Values cross clocks as SPEC §2.2 says:
//!
//! - a control, texture, geometry or other state value is read as its latest value
//!   (sample-and-hold) by a node on another clock;
//! - events and MIDI cross through a bounded queue per wire, so a render node that ticks once per
//!   frame still sees every trigger a 1 kHz node sent; a full queue drops its oldest items and
//!   counts them.
//!
//! This runner is single-threaded and deterministic, which makes offline renders and tests
//! exact. The real-time host (one thread per clock, the audio device and plan swaps at block
//! boundaries) wraps the same plans; it is the next M2 slice (docs/ROADMAP.md).
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::time::Instant;

use weavecraft_core::{Clock, DataKind};
use weavecraft_graph::{Document, NodeId, Transport};
use weavecraft_nodes::proto::midi::{Message, MidiMsg};
use weavecraft_nodes::value::MAX_EVENTS;
use weavecraft_nodes::{Cx, Event, Image, NONE, Note, Processor, Setup, Value};

mod links;
pub mod tempo;
pub mod variation;
pub use links::EXPR_VARS as LINK_EXPR_VARS;

/// Audio frames per block unless the caller asks for another size.
pub const DEFAULT_BLOCK: usize = 128;
/// Inputs (ports and live channels) a node's tick gathers on the stack; a node with more uses
/// the heap.
const STACK_INPUTS: usize = 96;
/// The longest stretch of captured audio a runner keeps (ten minutes at 48 kHz).
pub const MAX_CAPTURE: usize = 48_000 * 600;
/// Items one cross-clock queue holds.
const QUEUE_CAP: usize = MAX_EVENTS;

/// The most MIDI messages waiting in either direction between two blocks; more are dropped and
/// counted ([`Runner::midi_dropped`]).
pub const MAX_MIDI: usize = MAX_EVENTS;

/// How many probe samples one watched output keeps.
pub const PROBE_LEN: usize = 512;
/// The most outputs watched at once.
pub const MAX_PROBES: usize = 64;
/// How many block times the monitor keeps.
pub const MONITOR_LEN: usize = 240;

/// What one node's processing costs, in microseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cook {
    /// The last tick.
    pub last_us: f32,
    /// A running average (an exponential one, so it follows a changing load).
    pub avg_us: f32,
    /// The slowest tick since the last [`Runner::reset_cook`].
    pub max_us: f32,
    /// Ticks measured.
    pub calls: u64,
    /// All the time measured, for each node's share of the total.
    pub total_us: f64,
}

impl Cook {
    fn add(&mut self, us: f32) {
        self.last_us = us;
        self.avg_us = if self.calls == 0 { us } else { self.avg_us + (us - self.avg_us) * 0.05 };
        self.max_us = self.max_us.max(us);
        self.total_us += f64::from(us);
        self.calls += 1;
    }
}

/// How the whole graph keeps up: the time each audio block took against the time it plays for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Monitor {
    /// The last [`MONITOR_LEN`] block times, in microseconds, oldest first.
    pub history: std::collections::VecDeque<f32>,
    /// The time a block lasts: what the engine may spend on it before sound drops out.
    pub budget_us: f32,
    /// Blocks that took longer than the budget.
    pub overruns: u64,
}

impl Monitor {
    /// The mean of the kept block times.
    pub fn avg_us(&self) -> f32 {
        if self.history.is_empty() { 0.0 } else { self.history.iter().sum::<f32>() / self.history.len() as f32 }
    }

    /// The slowest of the kept block times.
    pub fn peak_us(&self) -> f32 {
        self.history.iter().fold(0.0, |m, v| m.max(*v))
    }

    /// The share of the budget the average block uses (1 is the limit).
    pub fn load(&self) -> f32 {
        if self.budget_us > 0.0 { self.avg_us() / self.budget_us } else { 0.0 }
    }
}

/// Something wrong with one node while the graph runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// An error stops the node doing its work; otherwise it is a warning.
    pub error: bool,
    pub text: String,
}

/// Where an input reads from.
#[derive(Clone, Copy, Debug)]
enum Src {
    None,
    /// An output of another slot: (slot, port).
    Direct(usize, usize),
    /// A cross-clock queue's inbox.
    Queue(usize),
}

enum Item {
    Event(Event),
    Note(Note),
}

/// A bounded queue carrying events or notes across clocks.
struct Queue {
    from: (usize, usize),
    items: VecDeque<Item>,
    inbox: Value,
    midi: bool,
}

impl Queue {
    /// Moves everything queued into the inbox the consumer reads.
    fn deliver(&mut self) {
        let items = self.items.drain(..);
        self.inbox = if self.midi {
            Value::Midi(items.filter_map(|i| if let Item::Note(n) = i { Some(n) } else { None }).collect())
        } else {
            Value::Events(items.filter_map(|i| if let Item::Event(e) = i { Some(e) } else { None }).collect())
        };
    }
}

/// Which live input a slot reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Live {
    No,
    Audio,
    Video,
    /// MIDI In: the messages of this block, or nothing without an input port.
    MidiIn,
    /// MIDI Out: whether an output port is open; what it sends is collected after its tick.
    MidiOut,
    /// AI Hands and Hand Zone: the tracked hands, the left then the right.
    Hands,
}

struct Slot {
    id: NodeId,
    kind: String,
    clock: Clock,
    proc: Option<Box<dyn Processor>>,
    params: Vec<f64>,
    /// The text parameters last handed to the processor.
    texts: Vec<String>,
    inputs: Vec<Src>,
    outputs: Vec<Value>,
    /// Ticks this slot ran, for the inspector.
    ticks: u64,
    cook: Cook,
    /// A live input node: the scheduler hands it the live audio channels or video sources as
    /// its inputs.
    live: Live,
    /// Whether this node's processor said what stops it (a missing model, a failed job); its
    /// problem mark goes when the processor stops saying so.
    proc_problem: bool,
    /// The parameters linked to a source, worked out before each tick.
    links: Vec<links::LinkRun>,
    /// Parameters gliding to their values after a recall with a fade: (parameter index, start
    /// value, target, the time the fade began, seconds).
    fades: Vec<(usize, f64, f64, f64, f64)>,
    /// Its outputs depend only on its inputs and parameters ([`weavecraft_nodes::STEADY`]).
    steady: bool,
    /// What a steady node last ran on (its inputs and parameters), while lazy evaluation keeps
    /// its result; `None` until it ran.
    seen: Option<(Vec<Value>, Vec<f64>)>,
}

/// A running parameter fade: its serial, start value, seconds, target and the time it began.
type RunningFade = (u64, f64, f64, f64, f64);

/// One compiled graph running in time.
pub struct Runner {
    transport: Transport,
    block: usize,
    slots: Vec<Slot>,
    index: BTreeMap<NodeId, usize>,
    plans: BTreeMap<Clock, Vec<usize>>,
    queues: Vec<Queue>,
    /// The sample position of the next block.
    pos: u64,
    /// The next tick of each fixed-rate clock, in samples.
    next: BTreeMap<Clock, f64>,
    capture: Vec<f32>,
    capturing: bool,
    /// What a viewer asked to listen to: one node's first audio output, or (`None` inside) the
    /// mix every audio output plays. `None` outside means no probe.
    probe: Option<Option<NodeId>>,
    probed: Vec<f32>,
    last_block: Vec<f32>,
    /// The last block on each output channel, interleaved (see [`Runner::set_output_channels`]).
    bus: Vec<f32>,
    bus_channels: usize,
    frame: Option<Arc<Image>>,
    frames: u64,
    dropped: u64,
    warnings: Vec<String>,
    problems: BTreeMap<NodeId, Problem>,
    /// Mixed into every node's seed, so a batch can make takes that differ.
    seed: u64,
    probes: BTreeMap<(NodeId, usize), std::collections::VecDeque<f32>>,
    monitor: Monitor,
    /// The current block of live input, one audio value per device channel.
    live: Vec<Value>,
    /// The newest frame of each live video source (a texture, or none yet).
    video: Vec<Value>,
    /// The tracked hands, the left then the right (none while no hand is seen).
    hands: Vec<Value>,
    /// The output level parameter links read (0..1), smoothed over the blocks.
    level: f64,
    /// Octave bands of the output for audio-band links: each band's filter and smoothed level.
    bands: Bands,
    /// The document's named channels and the time each one's glide began.
    channels: BTreeMap<String, (weavecraft_graph::Channel, f64)>,
    /// Each parameter fade that is running: its start value, seconds and target, and the time it
    /// began, so an unrelated edit does not start it again.
    fades: BTreeMap<(NodeId, String), RunningFade>,
    /// Compute only what is seen ([`weavecraft_graph::Extras::lazy`]).
    lazy: bool,
    /// The nodes a window shows (selected, watched, probed): with lazy evaluation they and what
    /// feeds them run even when no output needs them.
    views: BTreeSet<NodeId>,
    /// Nodes left out of every plan by lazy evaluation.
    idle: BTreeSet<NodeId>,
    /// Ticks a steady node skipped because nothing it reads had changed.
    reused: u64,
    /// MIDI that arrived since the last block, for the MIDI In nodes (at most [`MAX_MIDI`]).
    midi_pending: Vec<MidiMsg>,
    /// This block's MIDI for the MIDI In nodes, as packed events; `None` without an input port.
    midi_in: Value,
    /// `Control(1)` while an output port is open, for the MIDI Out nodes.
    midi_out_open: Value,
    /// What the MIDI Out nodes sent, waiting for the host (at most [`MAX_MIDI`]).
    midi_sent: Vec<MidiMsg>,
    midi_dropped: u64,
    /// The last controller that arrived: (channel, number, value), for learning a link.
    last_controller: Option<(u8, u8, u8)>,
    /// Each controller's last value (0..1), for links: 128 numbers on any channel, then 128 on
    /// each of the 16 channels.
    midi_cc: Vec<Option<f64>>,
    /// The tempo followed or set live, and MIDI clock in and out ([`tempo`]).
    tempo: tempo::Tempo,
    /// The document's own tempo (what a live tempo goes back to).
    doc_bpm: f64,
}

impl std::fmt::Debug for Runner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Runner").field("nodes", &self.slots.len()).field("time", &self.time()).finish_non_exhaustive()
    }
}

/// What one offline render produced.
#[derive(Clone, Debug, Default)]
pub struct Rendered {
    pub sample_rate: u32,
    /// Mono samples from every audio output, summed.
    pub audio: Vec<f32>,
    /// The last frame a texture output showed.
    pub frame: Option<Arc<Image>>,
    /// Frames the render clock produced.
    pub frames: u64,
    pub warnings: Vec<String>,
    /// Events and notes dropped by full cross-clock queues.
    pub dropped: u64,
}

/// Processors built ahead of an edit, by node id ([`prebuild`], [`Runner::update_with`]).
pub type Made = BTreeMap<NodeId, Box<dyn Processor>>;

/// What an edit took out of a runner: the replaced and removed nodes (their processors and last
/// values) and prebuilt processors it did not need. Dropping it frees them, so a real-time host
/// hands it back to the editing thread instead of freeing on its clock.
pub struct Retired {
    slots: Vec<Slot>,
    spare: Vec<Box<dyn Processor>>,
}

impl Retired {
    /// How many nodes and spare processors it holds.
    pub fn len(&self) -> usize {
        self.slots.len() + self.spare.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl std::fmt::Debug for Retired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Retired").field("len", &self.len()).finish()
    }
}

/// The seed a node's processor is built with in a runner seeded `seed`.
fn node_seed(id: NodeId, seed: u64) -> u64 {
    id.0.wrapping_add(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15))
}

/// Builds the processors an edit to `doc` adds to a runner whose nodes are `running` (from
/// [`Runner::running`]) and whose seed is `seed`: every node that is new or changed its type.
/// Building can be slow (tables, buffers, models), so a real-time host does it on the editing
/// thread and hands the result to [`Runner::update_with`] on its clock.
pub fn prebuild(doc: &Document, running: &BTreeMap<NodeId, String>, seed: u64) -> Made {
    let t = doc.transport.sanitized();
    let (sr, fr) = (f64::from(t.sample_rate), t.frame_rate);
    let flat = doc.graph.flattened();
    let mut made = Made::new();
    for node in flat.nodes.values().copied() {
        if running.get(&node.id).is_some_and(|k| *k == node.kind) {
            continue;
        }
        if let Some(d) = weavecraft_nodes::def(&node.kind) {
            made.insert(node.id, d.make(&Setup { sample_rate: sr, frame_rate: fr, seed: node_seed(node.id, seed) }));
        }
    }
    made
}

impl Runner {
    /// A runner for `doc`, with blocks of `block` frames (held to 16..=4096).
    pub fn new(doc: &Document, block: usize) -> Runner {
        Runner::with_seed(doc, block, 0)
    }

    /// A runner whose random nodes (noise, footsteps, rain) draw from `seed`: the same seed gives
    /// the same sound, another gives a take that differs. Seed 0 is what [`Runner::new`] uses.
    pub fn with_seed(doc: &Document, block: usize, seed: u64) -> Runner {
        let mut r = Runner {
            transport: doc.transport.sanitized(),
            block: block.clamp(16, 4096),
            slots: Vec::new(),
            index: BTreeMap::new(),
            plans: BTreeMap::new(),
            queues: Vec::new(),
            pos: 0,
            next: BTreeMap::new(),
            capture: Vec::new(),
            capturing: true,
            probe: None,
            probed: Vec::new(),
            last_block: Vec::new(),
            bus: Vec::new(),
            bus_channels: 0,
            frame: None,
            frames: 0,
            dropped: 0,
            warnings: Vec::new(),
            problems: BTreeMap::new(),
            seed,
            probes: BTreeMap::new(),
            monitor: Monitor::default(),
            live: Vec::new(),
            video: vec![Value::None; weavecraft_nodes::live::MAX_LIVE_VIDEO],
            hands: vec![Value::None; weavecraft_nodes::hands::LIVE_HANDS],
            level: 0.0,
            bands: Bands::default(),
            channels: BTreeMap::new(),
            fades: BTreeMap::new(),
            lazy: false,
            views: BTreeSet::new(),
            idle: BTreeSet::new(),
            reused: 0,
            midi_pending: Vec::new(),
            midi_in: Value::None,
            midi_out_open: Value::None,
            midi_sent: Vec::new(),
            midi_dropped: 0,
            last_controller: None,
            midi_cc: vec![None; 17 * 128],
            tempo: tempo::Tempo::default(),
            doc_bpm: 120.0,
        };
        r.update(doc);
        r
    }

    /// Recompiles after an edit. Nodes that kept their id and type keep their state (an
    /// oscillator keeps its phase, a feedback node its last frame), so a running graph can be
    /// edited without a jump.
    pub fn update(&mut self, doc: &Document) {
        drop(self.update_with(doc, &mut Made::new()));
    }

    /// [`Runner::update`] with processors already built for the new nodes ([`prebuild`]), so a
    /// real-time host builds them on the editing thread and only swaps the plan on its clock.
    /// Returns what the edit retired (the replaced nodes and their last values, and prebuilt
    /// processors it did not need), for the caller to free off the clock thread.
    pub fn update_with(&mut self, doc: &Document, made: &mut Made) -> Retired {
        self.transport = doc.transport.sanitized();
        self.doc_bpm = self.transport.bpm;
        if let Some(bpm) = self.tempo.bpm {
            self.transport.bpm = bpm;
        }
        self.lazy = doc.extras.lazy;
        let old_cook: BTreeMap<NodeId, Cook> = self.slots.iter().map(|s| (s.id, s.cook)).collect();
        let mut old: BTreeMap<NodeId, Slot> = self.slots.drain(..).map(|s| (s.id, s)).collect();
        self.index.clear();
        self.queues.clear();
        self.warnings.clear();
        self.problems.clear();
        let (sr, fr) = (f64::from(self.transport.sample_rate), self.transport.frame_rate);
        // Subgraphs run as the nodes inside them: the flat graph joins the wires through their
        // ports. Built here, on the editing side, never on the audio thread.
        let flat = doc.graph.flattened();
        let mut chain: Option<String> = None;
        for node in flat.nodes.values().copied() {
            let def = weavecraft_nodes::def(&node.kind);
            let kept = old.remove(&node.id).filter(|s| s.kind == node.kind);
            let (mut proc, outputs, ticks, last_texts) = match (kept, def) {
                (Some(s), Some(_)) => (s.proc, s.outputs, s.ticks, Some(s.texts)),
                (_, Some(d)) => (
                    Some(made.remove(&node.id).unwrap_or_else(|| d.make(&Setup { sample_rate: sr, frame_rate: fr, seed: node_seed(node.id, self.seed) }))),
                    vec![Value::None; d.outputs.len()],
                    0,
                    None,
                ),
                (_, None) => {
                    self.warnings.push(format!("{} ({}): unknown node type `{}`; it does nothing", node.name, node.id, node.kind));
                    self.problems.insert(node.id, Problem { error: true, text: format!("unknown node type `{}`; it does nothing", node.kind) });
                    (None, vec![Value::None; node.outputs.len()], 0, None)
                }
            };
            // Texts reach the processor when it is new or when one of them changed.
            let mut texts = def.map(|d| d.resolve_texts(&node.texts)).unwrap_or_default();
            // the Footage Chain plays the document's chain, not a text of its own
            if node.kind == weavecraft_nodes::footage::KIND {
                texts = vec![chain.get_or_insert_with(|| weavecraft_nodes::footage::chain_text(&doc.extras.footage)).clone()];
            }
            if last_texts.as_ref() != Some(&texts)
                && let Some(p) = proc.as_mut()
            {
                p.set_texts(&texts);
            }
            let params = def.map(|d| d.resolve(&node.params)).unwrap_or_default();
            let n_in = def.map_or(node.inputs.len(), |d| d.inputs.len());
            // the definition's clock wins over what a file says
            let clock = def.map_or(node.clock, |d| d.clock);
            self.index.insert(node.id, self.slots.len());
            let cook = old_cook.get(&node.id).copied().unwrap_or_default();
            self.slots.push(Slot {
                id: node.id,
                kind: node.kind.clone(),
                clock,
                proc,
                params,
                texts,
                inputs: vec![Src::None; n_in],
                outputs,
                ticks,
                cook,
                live: match node.kind.as_str() {
                    weavecraft_nodes::live::AUDIO_INPUT => Live::Audio,
                    weavecraft_nodes::live::CAMERA_INPUT => Live::Video,
                    weavecraft_nodes::hands::HANDS_INPUT | weavecraft_nodes::hands::HAND_ZONE => Live::Hands,
                    weavecraft_nodes::midi_io::MIDI_INPUT => Live::MidiIn,
                    weavecraft_nodes::midi_io::MIDI_OUTPUT => Live::MidiOut,
                    _ => Live::No,
                },
                proc_problem: false,
                links: Vec::new(),
                fades: Vec::new(),
                steady: def.is_some_and(|d| d.steady),
                seen: None,
            });
        }
        // A channel whose value changed starts its glide now; the others keep gliding.
        let now = self.time();
        let mut channels = BTreeMap::new();
        for c in &doc.extras.channels {
            let began = match self.channels.get(&c.name) {
                Some((old, began)) if old == c => *began,
                _ => now,
            };
            channels.insert(c.name.clone(), (c.clone(), began));
        }
        self.channels = channels;
        self.fade(doc, now);
        self.link(doc);
        self.wire(&flat);
        self.plan();
        let alive: BTreeSet<NodeId> = self.slots.iter().map(|s| s.id).collect();
        self.probes.retain(|(id, _), _| alive.contains(id));
        for c in [Clock::Control, Clock::Physics, Clock::Render] {
            self.next.entry(c).or_insert(self.pos as f64);
        }
        Retired { slots: old.into_values().collect(), spare: std::mem::take(made).into_values().collect() }
    }

    /// Each running node's id and type: what [`prebuild`] needs to know which nodes an edit
    /// adds.
    pub fn running(&self) -> BTreeMap<NodeId, String> {
        self.slots.iter().filter(|s| s.proc.is_some()).map(|s| (s.id, s.kind.clone())).collect()
    }

    /// Puts the document's parameter fades on their slots. A fade that was already running keeps
    /// its start time; one whose parameter was set to something else since ends (it jumps).
    fn fade(&mut self, doc: &Document, now: f64) {
        let mut kept = BTreeMap::new();
        for f in &doc.extras.fades {
            let Some(&k) = self.index.get(&f.node) else { continue };
            let Some(slot) = self.slots.get(k) else { continue };
            let Some(def) = weavecraft_nodes::def(&slot.kind) else { continue };
            let Some(param) = def.params.iter().position(|p| p.key == f.key) else { continue };
            let Some(&to) = slot.params.get(param) else { continue };
            let began = match self.fades.get(&(f.node, f.key.clone())) {
                Some(&(serial, from, secs, old_to, began)) if serial == f.serial && from == f.from && secs == f.seconds => {
                    if old_to != to {
                        continue;
                    }
                    began
                }
                _ => now,
            };
            if now - began >= f.seconds {
                continue;
            }
            kept.insert((f.node, f.key.clone()), (f.serial, f.from, f.seconds, to, began));
            if let Some(slot) = self.slots.get_mut(k) {
                slot.fades.push((param, f.from, to, began, f.seconds));
            }
        }
        // a finished fade is remembered, so the same fade in the document does not run again
        for (key, v) in std::mem::take(&mut self.fades) {
            kept.entry(key).or_insert(v);
        }
        kept.retain(|(node, key), _| doc.extras.fades.iter().any(|f| f.node == *node && f.key == *key));
        self.fades = kept;
    }

    /// Compiles the document's parameter links onto their slots; a link that cannot run marks
    /// its node and leaves the parameter at its own value.
    fn link(&mut self, doc: &Document) {
        for l in &doc.extras.links {
            let Some(&k) = self.index.get(&l.node) else { continue };
            let Some(slot) = self.slots.get(k) else { continue };
            let Some(def) = weavecraft_nodes::def(&slot.kind) else { continue };
            let Some((param, pdef)) = def.params.iter().enumerate().find(|(_, p)| p.key == l.key) else { continue };
            let base = slot.params.get(param).copied().unwrap_or(pdef.default);
            let index = &self.index;
            let channels = &self.channels;
            let source = match links::compile(&l.source, |n| index.get(&n).copied(), |c| channels.contains_key(c)) {
                Ok(s) => s,
                Err(text) => {
                    self.problems.insert(l.node, Problem { error: false, text });
                    links::Source::Off
                }
            };
            if let Some(slot) = self.slots.get_mut(k) {
                slot.links.push(links::LinkRun { param, def: pdef, base, source, depth: l.depth, replace: l.replace });
            }
        }
    }

    /// Works out a slot's linked parameters for this tick.
    fn modulate(&mut self, k: usize, cx: &Cx) {
        let n = self.slots.get(k).map_or(0, |s| s.links.len());
        for li in 0..n {
            let Some(l) = self.slots.get(k).and_then(|s| s.links.get(li)) else { continue };
            let node = match &l.source {
                links::Source::Node(s, p) => self.slots.get(*s).and_then(|s| s.outputs.get(*p)).and_then(Value::control),
                links::Source::Channel(name) => self.channels.get(name).map(|(c, began)| match c.midi {
                    // a channel bound to a controller reads it once it has moved
                    Some([ch, n]) => {
                        self.midi_cc.get(usize::from(ch.min(16)) * 128 + usize::from(n.min(127))).copied().flatten().unwrap_or_else(|| c.at(cx.time - began))
                    }
                    None => c.at(cx.time - began),
                }),
                links::Source::Band(b) => self.bands.level.get(*b).copied(),
                links::Source::Midi(channel, number) => self.midi_cc.get(usize::from(*channel) * 128 + usize::from(*number)).copied().flatten(),
                _ => None,
            };
            let (param, v) = (l.param, l.value(cx, self.level, node));
            if let Some(p) = self.slots.get_mut(k).and_then(|s| s.params.get_mut(param)) {
                *p = v;
            }
        }
    }

    /// The value a linked parameter ran with on its node's last tick, or its own value when it
    /// is not linked; `None` for an unknown node or key.
    pub fn param(&self, id: NodeId, key: &str) -> Option<f64> {
        let slot = self.index.get(&id).and_then(|k| self.slots.get(*k))?;
        let at = weavecraft_nodes::def(&slot.kind)?.params.iter().position(|p| p.key == key)?;
        slot.params.get(at).copied()
    }

    fn wire(&mut self, flat: &weavecraft_graph::Flat<'_>) {
        for e in &flat.edges {
            let (Some(&from), Some(&to)) = (self.index.get(&e.from.node), self.index.get(&e.to.node)) else { continue };
            let (fp, tp) = (usize::from(e.from.port), usize::from(e.to.port));
            let (Some(src), Some(dst)) = (self.slots.get(from), self.slots.get(to)) else { continue };
            if fp >= src.outputs.len() || tp >= dst.inputs.len() {
                continue;
            }
            let kind = flat.nodes.get(&e.from.node).and_then(|n| n.outputs.get(fp)).map(|p| p.kind);
            let crosses = src.clock != dst.clock;
            let wire = match kind {
                Some(k @ (DataKind::Events | DataKind::Midi)) if crosses => {
                    self.queues.push(Queue { from: (from, fp), items: VecDeque::new(), inbox: Value::None, midi: k == DataKind::Midi });
                    Src::Queue(self.queues.len() - 1)
                }
                _ => Src::Direct(from, fp),
            };
            if let Some(slot) = self.slots.get_mut(to).and_then(|s| s.inputs.get_mut(tp)) {
                *slot = wire;
            }
        }
    }

    /// One plan per clock, in the topological order of that clock's own wires.
    /// The slots lazy evaluation runs: every node with no outputs (a sink: an output, a sender),
    /// every node a window shows, and everything that feeds them by wire, queue or link.
    fn needed(&self) -> BTreeSet<usize> {
        let mut need: BTreeSet<usize> = BTreeSet::new();
        let mut todo: Vec<usize> = self
            .slots
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                s.outputs.is_empty() || self.views.contains(&s.id) || self.probes.keys().any(|(id, _)| *id == s.id) || self.probe == Some(Some(s.id))
            })
            .map(|(k, _)| k)
            .collect();
        while let Some(k) = todo.pop() {
            if !need.insert(k) {
                continue;
            }
            let Some(slot) = self.slots.get(k) else { continue };
            for src in &slot.inputs {
                match *src {
                    Src::Direct(from, _) => todo.push(from),
                    Src::Queue(q) => todo.extend(self.queues.get(q).map(|q| q.from.0)),
                    Src::None => {}
                }
            }
            for l in &slot.links {
                if let links::Source::Node(from, _) = l.source {
                    todo.push(from);
                }
            }
        }
        need
    }

    fn plan(&mut self) {
        self.plans.clear();
        let need = if self.lazy { Some(self.needed()) } else { None };
        self.idle = match &need {
            Some(n) => self.slots.iter().enumerate().filter(|(k, _)| !n.contains(k)).map(|(_, s)| s.id).collect(),
            None => BTreeSet::new(),
        };
        for clock in Clock::ALL {
            let members: Vec<usize> =
                self.slots.iter().enumerate().filter(|(k, s)| s.clock == clock && need.as_ref().is_none_or(|n| n.contains(k))).map(|(k, _)| k).collect();
            if members.is_empty() {
                continue;
            }
            let (order, stuck) = topo(&self.slots, &members);
            if stuck > 0 {
                for k in members.iter().filter(|k| !order.contains(*k)) {
                    if let Some(s) = self.slots.get(*k) {
                        self.problems
                            .insert(s.id, Problem { error: true, text: "is in a loop and was skipped; break the loop with a node on another clock".into() });
                    }
                }
                self.warnings.push(format!("{stuck} {} nodes are in a loop and were skipped; break the loop with a node on another clock", clock.label()));
            }
            self.plans.insert(clock, order);
        }
    }

    /// Sets one parameter of a running node without recompiling (a knob being turned). The
    /// value is held to the parameter's range; unknown nodes and keys are ignored.
    pub fn set_param_live(&mut self, id: NodeId, key: &str, value: f64) {
        let Some(slot) = self.index.get(&id).and_then(|k| self.slots.get_mut(*k)) else { return };
        let Some(def) = weavecraft_nodes::def(&slot.kind) else { return };
        let Some((at, p)) = def.params.iter().enumerate().find(|(_, p)| p.key == key) else { return };
        let value = p.clamp(Some(value));
        if let Some(v) = slot.params.get_mut(at) {
            *v = value;
        }
        // A linked parameter's knob moves the value the link works from.
        if let Some(l) = slot.links.iter_mut().find(|l| l.param == at) {
            l.base = value;
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.transport.sample_rate
    }

    pub fn block(&self) -> usize {
        self.block
    }

    /// Seconds since the start.
    pub fn time(&self) -> f64 {
        self.pos as f64 / f64::from(self.transport.sample_rate)
    }

    /// Why parts of the graph do not run (unknown types, loops).
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// What is wrong with each node, by id: unknown types, loops, models not running, and nodes
    /// that produced a NaN or infinity (until the next edit).
    pub fn problems(&self) -> &BTreeMap<NodeId, Problem> {
        &self.problems
    }

    /// What one node's processing costs.
    pub fn cook(&self, id: NodeId) -> Option<Cook> {
        self.index.get(&id).and_then(|k| self.slots.get(*k)).map(|s| s.cook)
    }

    /// Every node's cost, the most expensive (by average) first.
    pub fn cook_table(&self) -> Vec<(NodeId, Cook)> {
        let mut v: Vec<(NodeId, Cook)> = self.slots.iter().filter(|s| s.cook.calls > 0).map(|s| (s.id, s.cook)).collect();
        v.sort_by(|a, b| b.1.avg_us.total_cmp(&a.1.avg_us).then(a.0.cmp(&b.0)));
        v
    }

    /// Forgets the measured costs and the monitor's history.
    pub fn reset_cook(&mut self) {
        for s in &mut self.slots {
            s.cook = Cook::default();
        }
        self.monitor = Monitor { budget_us: self.monitor.budget_us, ..Monitor::default() };
    }

    /// How the engine keeps up with the sound it makes.
    pub fn monitor(&self) -> &Monitor {
        &self.monitor
    }

    /// Starts keeping the last [`PROBE_LEN`] values of one node output (at most [`MAX_PROBES`]
    /// at once). Returns whether it is watched.
    pub fn watch(&mut self, id: NodeId, port: usize) -> bool {
        if !self.index.contains_key(&id) {
            return false;
        }
        if self.probes.len() >= MAX_PROBES && !self.probes.contains_key(&(id, port)) {
            return false;
        }
        let new = !self.probes.contains_key(&(id, port));
        self.probes.entry((id, port)).or_default();
        if new && self.lazy {
            self.plan();
        }
        true
    }

    pub fn unwatch(&mut self, id: NodeId, port: usize) {
        if self.probes.remove(&(id, port)).is_some() && self.lazy {
            self.plan();
        }
    }

    pub fn is_watched(&self, id: NodeId, port: usize) -> bool {
        self.probes.contains_key(&(id, port))
    }

    /// The kept values of a watched output, oldest first (see `Value::scalar`).
    pub fn probe(&self, id: NodeId, port: usize) -> Vec<f32> {
        self.probes.get(&(id, port)).map(|q| q.iter().copied().collect()).unwrap_or_default()
    }

    /// The last frame a texture output showed.
    pub fn frame(&self) -> Option<&Arc<Image>> {
        self.frame.as_ref()
    }

    /// Tells lazy evaluation which nodes a window shows; they run with what feeds them.
    pub fn set_views(&mut self, ids: impl IntoIterator<Item = NodeId>) {
        let views: BTreeSet<NodeId> = ids.into_iter().collect();
        if views != self.views {
            self.views = views;
            if self.lazy {
                self.plan();
            }
        }
    }

    /// Whether lazy evaluation leaves this node out (nothing seen needs it).
    pub fn is_idle(&self, id: NodeId) -> bool {
        self.idle.contains(&id)
    }

    /// How many nodes lazy evaluation leaves out, and how many ticks steady nodes kept their last
    /// result.
    pub fn lazy_stats(&self) -> (usize, u64) {
        (self.idle.len(), self.reused)
    }

    /// Frames the render clock has produced.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// The last block every audio output played, summed.
    pub fn last_block(&self) -> &[f32] {
        &self.last_block
    }

    /// Mixes each block onto `channels` output channels as the Audio Out nodes route them (at
    /// most 64; 0 stops). Allocates once here, never in [`Runner::step`].
    pub fn set_output_channels(&mut self, channels: usize) {
        self.bus_channels = channels.min(64);
        self.bus = vec![0.0; self.block * self.bus_channels];
    }

    /// The last block on each output channel, interleaved frame by frame.
    pub fn last_bus(&self) -> &[f32] {
        &self.bus
    }

    /// The current value on a node's output, for viewers and agents.
    pub fn output(&self, id: NodeId, port: usize) -> Option<&Value> {
        self.index.get(&id).and_then(|k| self.slots.get(*k)).and_then(|s| s.outputs.get(port))
    }

    /// How many times a node has run.
    pub fn ticks(&self, id: NodeId) -> u64 {
        self.index.get(&id).and_then(|k| self.slots.get(*k)).map_or(0, |s| s.ticks)
    }

    /// Events and notes dropped by full cross-clock queues.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Keep (or stop keeping) the audio played, for [`Runner::take_audio`]. A live view that
    /// plays nothing turns it off so memory stays flat.
    pub fn set_capture(&mut self, on: bool) {
        self.capturing = on;
        if !on {
            self.capture.clear();
        }
    }

    /// Starts (or with `None` stops) keeping the audio a viewer watches: `Some(Some(id))` is the
    /// first output of node `id` when it carries audio, `Some(None)` the mix of every audio
    /// output. Read it with [`Runner::take_probe`]; at most [`MAX_CAPTURE`] samples are kept.
    pub fn set_probe(&mut self, probe: Option<Option<NodeId>>) {
        self.probe = probe;
        if probe.is_none() {
            self.probed.clear();
        }
    }

    /// The probed audio since the last call (nothing when no probe is set).
    pub fn take_probe(&mut self) -> Vec<f32> {
        std::mem::take(&mut self.probed)
    }

    /// The audio played since the last call.
    pub fn take_audio(&mut self) -> Vec<f32> {
        std::mem::take(&mut self.capture)
    }

    /// Hands the next block of live input to the live input nodes: `interleaved` frames of
    /// `channels` channels (held to the node limit). Fewer frames than a block are padded with
    /// silence, more are cut; non-finite samples become silence. The block stays until replaced,
    /// so a caller with no new input passes silence (or calls [`Runner::clear_live_input`]).
    pub fn set_live_input(&mut self, interleaved: &[f32], channels: usize) {
        let channels = channels.min(weavecraft_nodes::live::MAX_LIVE_CHANNELS);
        if channels == 0 {
            self.live.clear();
            return;
        }
        self.live.resize(channels, Value::None);
        for (c, v) in self.live.iter_mut().enumerate() {
            if !matches!(v, Value::Audio(_)) {
                *v = Value::Audio(Vec::new());
            }
            let Value::Audio(buf) = v else { continue };
            buf.clear();
            buf.resize(self.block, 0.0);
            for (d, s) in buf.iter_mut().zip(interleaved.iter().skip(c).step_by(channels)) {
                *d = if s.is_finite() { s.clamp(-64.0, 64.0) } else { 0.0 };
            }
        }
    }

    /// Hands a new frame of live video source `source` (0-based, below
    /// [`weavecraft_nodes::live::MAX_LIVE_VIDEO`]) to the camera nodes reading it; `None` clears
    /// the source. Cheap: the frame is shared, not copied.
    pub fn set_live_video(&mut self, source: usize, frame: Option<Arc<Image>>) {
        if let Some(v) = self.video.get_mut(source) {
            *v = frame.map_or(Value::None, Value::Texture);
        }
    }

    /// Hands the tracked hands to the AI Hands and Hand Zone nodes: the left hand, then the
    /// right, each packed by `weavecraft_nodes::hands::live_value` (anything else reads as no
    /// hand). They stay until replaced, so a host whose tracker stopped passes none.
    pub fn set_live_hands(&mut self, hands: &[Value]) {
        for (k, slot) in self.hands.iter_mut().enumerate() {
            *slot = hands.get(k).cloned().unwrap_or(Value::None);
        }
    }

    /// Removes the live input: live input nodes go silent.
    pub fn clear_live_input(&mut self) {
        self.live.clear();
    }

    /// Says which MIDI ports the host has open. Without an input the MIDI In nodes are silent
    /// and say why (and let go of held notes); without an output the MIDI Out nodes send nothing
    /// and say why.
    pub fn set_midi_ports(&mut self, input: bool, output: bool) {
        if !input {
            self.midi_pending.clear();
            self.midi_in = Value::None;
        } else if !matches!(self.midi_in, Value::Events(_)) {
            self.midi_in = Value::Events(Vec::new());
        }
        self.midi_out_open = if output { Value::Control(1.0) } else { Value::None };
        if !output {
            self.midi_sent.clear();
        }
    }

    /// Hands the runner MIDI that arrived from the input port; the MIDI In nodes get it all in
    /// the next block. Ignored while no input port is open; beyond [`MAX_MIDI`] waiting messages
    /// the newest are dropped and counted.
    pub fn push_midi(&mut self, msgs: &[MidiMsg]) {
        if !matches!(self.midi_in, Value::Events(_)) {
            return;
        }
        self.tempo.hear(msgs);
        for m in msgs {
            if let Some(Message::Controller { channel, number, value }) = m.message() {
                self.last_controller = Some((channel, number, value));
                let v = Some(f64::from(value) / 127.0);
                for at in [usize::from(number), (usize::from(channel) + 1) * 128 + usize::from(number)] {
                    if let Some(slot) = self.midi_cc.get_mut(at) {
                        *slot = v;
                    }
                }
            }
            if self.midi_pending.len() < MAX_MIDI {
                self.midi_pending.push(*m);
            } else {
                self.midi_dropped += 1;
            }
        }
    }

    /// Moves what the MIDI Out nodes sent since the last call to `out`, oldest first, for the
    /// host to send to the output port.
    pub fn take_midi_out(&mut self, out: &mut Vec<MidiMsg>) {
        out.append(&mut self.midi_sent);
    }

    /// MIDI messages dropped because too many arrived (or were sent) between two blocks.
    pub fn midi_dropped(&self) -> u64 {
        self.midi_dropped
    }

    /// The last controller message that arrived, as (channel 0..=15, number, value), for
    /// learning a link from the next knob the performer turns.
    pub fn last_controller(&self) -> Option<(u8, u8, u8)> {
        self.last_controller
    }

    /// Moves the waiting MIDI into this block's value for the MIDI In nodes, stamped with the
    /// block's start.
    fn deliver_midi(&mut self, at: f64) {
        if let Value::Events(events) = &mut self.midi_in {
            events.clear();
            events.extend(self.midi_pending.drain(..).map(|m| Event { at, value: m.to_value() }));
        }
    }

    /// Runs one audio block and every control, physics and render tick inside it.
    pub fn step(&mut self) {
        let started = Instant::now();
        self.step_inner();
        let us = started.elapsed().as_secs_f32() * 1.0e6;
        self.monitor.budget_us = self.block as f32 / self.transport.sample_rate.max(1) as f32 * 1.0e6;
        if us > self.monitor.budget_us {
            self.monitor.overruns += 1;
        }
        self.monitor.history.push_back(us);
        while self.monitor.history.len() > MONITOR_LEN {
            self.monitor.history.pop_front();
        }
        self.sample_probes();
    }

    fn sample_probes(&mut self) {
        if self.probes.is_empty() {
            return;
        }
        let keys: Vec<(NodeId, usize)> = self.probes.keys().copied().collect();
        for (id, port) in keys {
            let v = self.output(id, port).and_then(Value::scalar).unwrap_or(0.0) as f32;
            if let Some(q) = self.probes.get_mut(&(id, port)) {
                q.push_back(v);
                while q.len() > PROBE_LEN {
                    q.pop_front();
                }
            }
        }
    }

    fn step_inner(&mut self) {
        let sr = f64::from(self.transport.sample_rate);
        let start = self.pos as f64;
        let end = start + self.block as f64;
        self.deliver_midi(start / sr);
        self.run_clock(Clock::Event, start / sr, self.block as f64 / sr, 0);
        for clock in [Clock::Control, Clock::Physics] {
            let hz = clock.nominal_hz(self.transport.sample_rate, self.transport.frame_rate).unwrap_or(1000.0);
            let period = (sr / hz).max(1.0);
            let mut at = self.next.get(&clock).copied().unwrap_or(start);
            let mut guard = 0;
            while at < end && guard < 100_000 {
                self.run_clock(clock, at / sr, 1.0 / hz, 0);
                at += period;
                guard += 1;
            }
            self.next.insert(clock, at);
        }
        self.run_clock(Clock::Audio, start / sr, self.block as f64 / sr, self.block);
        self.collect_audio();
        let period = (sr / self.transport.frame_rate).max(1.0);
        let mut at = self.next.get(&Clock::Render).copied().unwrap_or(start);
        let mut guard = 0;
        while at < end && guard < 1000 {
            // AI nodes never block: they submit jobs and pick up finished frames, once per
            // displayed frame and before the render clock so a result shows the frame it lands.
            self.run_clock(Clock::Ai, at / sr, 1.0 / self.transport.frame_rate, 0);
            self.run_clock(Clock::Render, at / sr, 1.0 / self.transport.frame_rate, 0);
            self.collect_frame();
            self.frames += 1;
            at += period;
            guard += 1;
        }
        self.next.insert(Clock::Render, at);
        self.send_clock(start / sr, end / sr);
        self.pos += self.block as u64;
        if std::mem::take(&mut self.tempo.start) {
            self.set_beat(0.0);
        }
        if let Some(bpm) = self.tempo.block_end(self.block as f64 / sr) {
            self.retime(Some(bpm));
        }
    }

    /// Queues the MIDI clock ticks that fall in this block, while sending clock with a port open.
    fn send_clock(&mut self, from: f64, to: f64) {
        let bpm = self.transport.bpm;
        let n = self.tempo.ticks_to_send(from * bpm / 60.0, to * bpm / 60.0);
        if n == 0 || self.midi_out_open.control().is_none() {
            return;
        }
        let Some(m) = tempo::clock_msg() else { return };
        for _ in 0..n {
            if self.midi_sent.len() < MAX_MIDI {
                self.midi_sent.push(m);
            } else {
                self.midi_dropped += 1;
            }
        }
    }

    /// The tempo in force: a followed or live one, else the document's.
    pub fn bpm(&self) -> f64 {
        self.transport.bpm
    }

    /// The beat the nodes read now (`time × bpm / 60`).
    pub fn beat(&self) -> f64 {
        self.time() * self.transport.bpm / 60.0
    }

    /// Whether the tempo in force is a followed or live one rather than the document's.
    pub fn tempo_is_live(&self) -> bool {
        self.tempo.bpm.is_some()
    }

    pub fn tempo_settings(&self) -> tempo::TempoSettings {
        self.tempo.settings
    }

    /// Chooses whether the runner follows MIDI clock in and sends MIDI clock out. Turning the
    /// follower off goes back to the document's tempo.
    pub fn set_tempo_settings(&mut self, settings: tempo::TempoSettings) {
        if self.tempo.settings.follow_clock && !settings.follow_clock {
            self.tempo.forget();
            self.retime(None);
        }
        self.tempo.settings = settings;
    }

    /// Runs at `bpm` from now on (`None`: the document's tempo again), keeping the beat where it
    /// is: the runner's time moves so that `time × bpm / 60` does not jump.
    pub fn retime(&mut self, bpm: Option<f64>) {
        let live = bpm.and_then(tempo::clean_bpm);
        let new = live.unwrap_or(self.doc_bpm);
        let beat = self.beat();
        self.tempo.bpm = live;
        if (new - self.transport.bpm).abs() > f64::EPSILON {
            self.transport.bpm = new;
            self.set_beat(beat);
        }
    }

    /// Moves the runner's time so the beat reads `beat` (a shared beat timeline, a MIDI Start).
    pub fn set_beat(&mut self, beat: f64) {
        if !beat.is_finite() {
            return;
        }
        let bpm = self.transport.bpm.max(tempo::MIN_BPM);
        self.move_to((beat * 60.0 / bpm).max(0.0));
    }

    /// Moves the runner's time to `seconds` without running anything in between; the fixed-rate
    /// clocks keep their place relative to the audio clock.
    pub fn move_to(&mut self, seconds: f64) {
        if !seconds.is_finite() {
            return;
        }
        let sr = f64::from(self.transport.sample_rate);
        let new = (seconds.clamp(0.0, 1.0e7) * sr).round() as u64;
        let delta = new as f64 - self.pos as f64;
        for v in self.next.values_mut() {
            *v = (*v + delta).max(0.0);
        }
        self.pos = new;
    }

    /// Runs whole blocks until at least `seconds` more have passed (at most an hour per call).
    pub fn run_for(&mut self, seconds: f64) {
        let sr = f64::from(self.transport.sample_rate);
        let secs = if seconds.is_finite() { seconds.clamp(0.0, 3600.0) } else { 0.0 };
        let blocks = (secs * sr / self.block as f64).ceil() as u64;
        for _ in 0..blocks {
            self.step();
        }
    }

    fn run_clock(&mut self, clock: Clock, time: f64, dt: f64, frames: usize) {
        // The plan is lent out while its nodes tick and put back after, so a block never copies
        // it (the audio clock must not allocate).
        let Some(plan) = self.plans.get_mut(&clock).map(std::mem::take) else { return };
        let cx = Cx { sample_rate: f64::from(self.transport.sample_rate), frame_rate: self.transport.frame_rate, bpm: self.transport.bpm, time, dt, frames };
        for k in &plan {
            self.tick(*k, &cx);
        }
        if let Some(slot) = self.plans.get_mut(&clock) {
            *slot = plan;
        }
    }

    fn tick(&mut self, k: usize, cx: &Cx) {
        if let Some(slot) = self.slots.get_mut(k)
            && !slot.fades.is_empty()
        {
            let Slot { fades, params, .. } = slot;
            for &(param, from, to, began, seconds) in fades.iter() {
                if let Some(p) = params.get_mut(param) {
                    *p = weavecraft_graph::cues::fade_at(from, to, seconds, cx.time - began);
                }
            }
        }
        self.modulate(k, cx);
        let Some(slot) = self.slots.get_mut(k) else { return };
        let Some(mut proc) = slot.proc.take() else { return };
        let mut outputs = std::mem::take(&mut slot.outputs);
        let mut cost = 0.0f32;
        let (mut reused, mut seen) = (false, None);
        let queued: Vec<usize> = slot.inputs.iter().filter_map(|i| if let Src::Queue(q) = i { Some(*q) } else { None }).collect();
        for q in &queued {
            if let Some(queue) = self.queues.get_mut(*q) {
                queue.deliver();
            }
        }
        if let Some(slot) = self.slots.get(k) {
            let (slots, queues) = (&self.slots, &self.queues);
            let live: &[Value] = match slot.live {
                Live::Audio => &self.live,
                Live::Video => &self.video,
                Live::Hands => &self.hands,
                Live::MidiIn => std::slice::from_ref(&self.midi_in),
                Live::MidiOut => std::slice::from_ref(&self.midi_out_open),
                Live::No => &[],
            };
            let resolve = |src: &Src| -> &Value {
                match *src {
                    Src::None => &NONE,
                    Src::Direct(s, p) => slots.get(s).and_then(|s| s.outputs.get(p)).unwrap_or(&NONE),
                    Src::Queue(q) => queues.get(q).map_or(&NONE, |q| &q.inbox),
                }
            };
            let n = slot.inputs.len() + live.len();
            // The inputs are gathered on the stack, so a tick never allocates (the audio clock
            // must not); only a node with more inputs than that takes the heap.
            let mut buf: [&Value; STACK_INPUTS] = [&NONE; STACK_INPUTS];
            let heap: Vec<&Value>;
            let inputs: &[&Value] = if n <= STACK_INPUTS {
                for (d, v) in buf.iter_mut().zip(slot.inputs.iter().map(resolve).chain(live.iter())) {
                    *d = v;
                }
                buf.get(..n).unwrap_or(&[])
            } else {
                heap = slot.inputs.iter().map(resolve).chain(live.iter()).collect();
                &heap
            };
            // a steady node whose inputs and parameters are what it last ran on keeps its result
            let same = self.lazy
                && slot.steady
                && slot.seen.as_ref().is_some_and(|(vals, params)| {
                    *params == slot.params && vals.len() == inputs.len() && vals.iter().zip(inputs).all(|(a, b)| same_value(a, b))
                });
            if same {
                reused = true;
            } else {
                let t = Instant::now();
                proc.process(cx, &slot.params, inputs, &mut outputs);
                cost = t.elapsed().as_secs_f32() * 1.0e6;
                if self.lazy && slot.steady {
                    seen = Some((inputs.iter().map(|v| (*v).clone()).collect(), slot.params.clone()));
                }
            }
        }
        if reused {
            self.reused += 1;
        }
        let said = proc.problem();
        // what a MIDI Out node sent waits for the host
        if self.slots.get(k).is_some_and(|s| s.live == Live::MidiOut)
            && let Some(v) = proc.tap()
        {
            for m in v.events().iter().filter_map(|e| MidiMsg::from_value(e.value)) {
                if self.midi_sent.len() < MAX_MIDI {
                    self.midi_sent.push(m);
                } else {
                    self.midi_dropped += 1;
                }
            }
        }
        // hand this node's events to the queues it feeds
        for q in self.queues.iter_mut().filter(|q| q.from.0 == k) {
            let Some(v) = outputs.get(q.from.1) else { continue };
            q.items.extend(v.events().iter().map(|e| Item::Event(*e)));
            q.items.extend(v.notes().iter().map(|n| Item::Note(*n)));
            while q.items.len() > QUEUE_CAP {
                q.items.pop_front();
                self.dropped += 1;
            }
        }
        for q in &queued {
            if let Some(queue) = self.queues.get_mut(*q) {
                queue.inbox = Value::None;
            }
        }
        let bad = outputs.iter().any(Value::is_non_finite);
        if let Some(slot) = self.slots.get_mut(k) {
            slot.proc = Some(proc);
            slot.outputs = outputs;
            slot.ticks += 1;
            if seen.is_some() {
                slot.seen = seen;
            }
            slot.cook.add(cost);
            if bad {
                let id = slot.id;
                self.problems.entry(id).or_insert_with(|| Problem { error: true, text: "produced a value that is not a number".into() });
            }
            match said {
                Some(text) => {
                    self.problems.insert(slot.id, Problem { error: true, text });
                    slot.proc_problem = true;
                }
                None if slot.proc_problem => {
                    self.problems.remove(&slot.id);
                    slot.proc_problem = false;
                }
                None => {}
            }
        }
    }

    /// Sums each audio output's block onto the channels it is routed to.
    fn mix_bus(&mut self) {
        let ch = self.bus_channels;
        if ch == 0 {
            return;
        }
        self.bus.fill(0.0);
        for k in self.plans.get(&Clock::Audio).map(Vec::as_slice).unwrap_or(&[]) {
            let Some(p) = self.slots.get(*k).and_then(|s| s.proc.as_ref()) else { continue };
            let route = p.route();
            // a multichannel output: channel n on device channel n, from the route's first
            if let Some(m) = p.tap().and_then(Value::multi) {
                let base = match route {
                    weavecraft_nodes::Route::All => 0,
                    weavecraft_nodes::Route::One(c) | weavecraft_nodes::Route::Pair(c) => usize::from(c),
                };
                for j in 0..m.channels {
                    let c = base + j;
                    if c >= ch {
                        break;
                    }
                    for (f, s) in m.channel(j).iter().enumerate().take(self.block) {
                        if let Some(d) = self.bus.get_mut(f * ch + c) {
                            *d += if s.is_finite() { *s } else { 0.0 };
                        }
                    }
                }
                continue;
            }
            let Some(a) = p.tap().and_then(Value::audio) else { continue };
            for c in (0..ch).filter(|c| route.plays_on(*c, ch)) {
                for (f, s) in a.iter().enumerate().take(self.block) {
                    if let Some(d) = self.bus.get_mut(f * ch + c) {
                        *d += if s.is_finite() { *s } else { 0.0 };
                    }
                }
            }
        }
        for s in self.bus.iter_mut() {
            *s = s.clamp(-1.0, 1.0);
        }
    }

    fn collect_audio(&mut self) {
        self.last_block.clear();
        self.last_block.resize(self.block, 0.0);
        for k in self.plans.get(&Clock::Audio).map(Vec::as_slice).unwrap_or(&[]) {
            let Some(tap) = self.slots.get(*k).and_then(|s| s.proc.as_ref()).and_then(|p| p.tap()) else { continue };
            // the mono mix hears every channel of a multichannel output
            for c in 0..tap.channels() {
                let Some(a) = tap.channel(c) else { continue };
                for (d, s) in self.last_block.iter_mut().zip(a) {
                    *d += s;
                }
            }
        }
        for s in self.last_block.iter_mut() {
            *s = s.clamp(-1.0, 1.0);
        }
        self.mix_bus();
        // The output level parameter links read: RMS scaled so a full-scale sine reads 1,
        // smoothed over about a tenth of a second.
        let n = self.last_block.len().max(1) as f64;
        let rms = (self.last_block.iter().map(|s| f64::from(*s) * f64::from(*s)).sum::<f64>() / n).sqrt();
        let k = 1.0 - (-(self.block as f64) / f64::from(self.transport.sample_rate.max(1)) / 0.1).exp();
        self.level += ((rms * std::f64::consts::SQRT_2).min(1.0) - self.level) * k;
        self.bands.run(&self.last_block, f64::from(self.transport.sample_rate.max(1)), k);
        if let Some(watch) = self.probe {
            let room = MAX_CAPTURE.saturating_sub(self.probed.len());
            match watch {
                None => self.probed.extend(self.last_block.iter().take(room)),
                Some(id) => {
                    let block = self.index.get(&id).and_then(|k| self.slots.get(*k)).and_then(|s| s.outputs.first()).and_then(Value::audio);
                    if let Some(a) = block {
                        self.probed.extend(a.iter().take(room).map(|s| if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 }));
                    }
                }
            }
        }
        if self.capturing {
            let room = MAX_CAPTURE.saturating_sub(self.capture.len());
            self.capture.extend(self.last_block.iter().take(room));
        }
    }

    fn collect_frame(&mut self) {
        let plan = self.plans.get(&Clock::Render).map(Vec::as_slice).unwrap_or(&[]);
        let shown = plan.iter().find_map(|k| self.slots.get(*k).and_then(|s| s.proc.as_ref()).and_then(|p| p.tap()).and_then(Value::texture).cloned());
        if shown.is_some() {
            self.frame = shown;
        }
    }
}

/// Whether two input values are the same for a steady node: the same shared picture, geometry or
/// text (one allocation, so it cannot have changed), or the same number; streams of audio, events
/// and notes are never the same, so a node fed one always runs.
fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::None, Value::None) => true,
        (Value::Control(x), Value::Control(y)) => x.to_bits() == y.to_bits(),
        (Value::Texture(x), Value::Texture(y)) => Arc::ptr_eq(x, y),
        (Value::Geometry(x), Value::Geometry(y)) => Arc::ptr_eq(x, y),
        (Value::Splat(x), Value::Splat(y)) => Arc::ptr_eq(x, y),
        (Value::Track(x), Value::Track(y)) => Arc::ptr_eq(x, y),
        (Value::Spectrum(x), Value::Spectrum(y)) => Arc::ptr_eq(x, y),
        (Value::Data(x), Value::Data(y)) => Arc::ptr_eq(x, y),
        _ => false,
    }
}

/// Octave-band levels of the output, for audio-band links: a band-pass filter per band (RBJ
/// cookbook, constant 0 dB peak gain, one octave wide) and an RMS level smoothed like the output
/// level. Fixed size; nothing allocates.
#[derive(Clone, Debug, Default)]
struct Bands {
    /// The sample rate the coefficients are for.
    rate: f64,
    /// Per band: b0, b2 (b1 is 0), a1, a2.
    coef: [[f64; 4]; weavecraft_graph::BANDS],
    /// Per band: x1, x2, y1, y2.
    state: [[f64; 4]; weavecraft_graph::BANDS],
    level: [f64; weavecraft_graph::BANDS],
}

impl Bands {
    fn tune(&mut self, rate: f64) {
        self.rate = rate;
        for (c, hz) in self.coef.iter_mut().zip(weavecraft_graph::BAND_HZ) {
            let w = std::f64::consts::TAU * (hz / rate).min(0.49);
            // one octave: alpha = sin w * sinh(ln 2 / 2 * bw * w / sin w)
            let alpha = w.sin() * ((std::f64::consts::LN_2 / 2.0) * w / w.sin()).sinh();
            let a0 = 1.0 + alpha;
            *c = [alpha / a0, -alpha / a0, -2.0 * w.cos() / a0, (1.0 - alpha) / a0];
        }
        self.state = Default::default();
    }

    /// Runs one block through every band; `k` is the smoothing step of the output level.
    fn run(&mut self, block: &[f32], rate: f64, k: f64) {
        if (self.rate - rate).abs() > 0.5 {
            self.tune(rate);
        }
        let n = block.len().max(1) as f64;
        for ((c, st), level) in self.coef.iter().zip(self.state.iter_mut()).zip(self.level.iter_mut()) {
            let [b0, b2, a1, a2] = *c;
            let [mut x1, mut x2, mut y1, mut y2] = *st;
            let mut sum = 0.0;
            for &x in block {
                let x = f64::from(x);
                let y = b0 * x + b2 * x2 - a1 * y1 - a2 * y2;
                (x2, x1, y2, y1) = (x1, x, y1, y);
                sum += y * y;
            }
            let fix = |v: f64| if v.is_finite() { v } else { 0.0 };
            *st = [fix(x1), fix(x2), fix(y1), fix(y2)];
            let rms = fix((sum / n).sqrt());
            *level += ((rms * std::f64::consts::SQRT_2).min(1.0) - *level) * k;
        }
    }
}

/// Orders `members` so each comes after the members feeding it directly; returns the order and
/// how many members are stuck in a loop (left out).
fn topo(slots: &[Slot], members: &[usize]) -> (Vec<usize>, usize) {
    let set: BTreeSet<usize> = members.iter().copied().collect();
    let feeds = |k: usize| -> Vec<usize> {
        slots
            .get(k)
            .map(|s| {
                s.inputs
                    .iter()
                    .filter_map(|i| match i {
                        Src::Direct(from, _) if set.contains(from) => Some(*from),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut indeg: BTreeMap<usize, usize> = members.iter().map(|&k| (k, feeds(k).len())).collect();
    let mut users: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for &k in members {
        for f in feeds(k) {
            users.entry(f).or_default().push(k);
        }
    }
    let mut ready: VecDeque<usize> = members.iter().copied().filter(|k| indeg.get(k) == Some(&0)).collect();
    let mut order = Vec::with_capacity(members.len());
    while let Some(k) = ready.pop_front() {
        order.push(k);
        for u in users.get(&k).map(Vec::as_slice).unwrap_or(&[]) {
            let Some(d) = indeg.get_mut(u) else { continue };
            *d = d.saturating_sub(1);
            if *d == 0 {
                ready.push_back(*u);
            }
        }
    }
    let stuck = members.len() - order.len();
    (order, stuck)
}

/// Renders `doc` offline for `seconds`.
pub fn render(doc: &Document, seconds: f64) -> Rendered {
    render_seeded(doc, seconds, 0)
}

/// Renders `doc` offline for `seconds` with its random nodes seeded by `seed`.
pub fn render_seeded(doc: &Document, seconds: f64, seed: u64) -> Rendered {
    let mut r = Runner::with_seed(doc, DEFAULT_BLOCK, seed);
    r.run_for(seconds);
    Rendered { sample_rate: r.sample_rate(), audio: r.take_audio(), frame: r.frame.clone(), frames: r.frames, warnings: r.warnings.clone(), dropped: r.dropped }
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_graph::{Edge, Socket};
    use weavecraft_nodes::demos::{TEMPLATES, template};

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|s| s * s).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    fn add(doc: &mut Document, kind: &str, params: &[(&str, f64)]) -> NodeId {
        let mut spec = weavecraft_nodes::spec(kind, [0.0, 0.0]).unwrap();
        for (k, v) in params {
            spec.params.insert((*k).into(), *v);
        }
        doc.graph.add_node(spec).unwrap()
    }

    fn wire(doc: &mut Document, a: NodeId, ap: u16, b: NodeId, bp: u16) {
        doc.graph.connect(Edge { from: Socket { node: a, port: ap }, to: Socket { node: b, port: bp } }).unwrap();
    }

    #[test]
    fn subgraphs_sound_the_same_across_clocks_and_keep_a_running_nodes_state() {
        let mut d = Document::new("t");
        let lfo = add(&mut d, "control.lfo", &[("rate", 3.0), ("depth", 200.0), ("offset", 400.0)]);
        let osc = add(&mut d, "audio.osc", &[("amp", 0.5)]);
        let out = add(&mut d, "audio.out", &[("volume", 1.0)]);
        wire(&mut d, lfo, 0, osc, 0);
        wire(&mut d, osc, 0, out, 0);
        let flat = render(&d, 0.5);
        let mut nested = d.clone();
        // the control-clock LFO and the audio oscillator in one subgraph, that inside another
        let inner = nested.graph.collapse(&[lfo, osc], "Voice").unwrap();
        nested.graph.collapse(&[inner], "Rack").unwrap();
        let deep = render(&nested, 0.5);
        assert!(deep.warnings.is_empty(), "{:?}", deep.warnings);
        assert_eq!(deep.audio, flat.audio, "a subgraph runs as the nodes inside it");
        // editing a running graph into a subgraph carries on without a jump
        let mut r = Runner::new(&d, 128);
        r.run_for(0.25);
        let before = r.take_audio();
        r.update(&nested);
        r.run_for(0.25);
        let after = r.take_audio();
        let mut straight = Runner::new(&d, 128);
        straight.run_for(0.5);
        let whole = straight.take_audio();
        let joined = [before, after].concat();
        let n = joined.len().min(whole.len());
        assert!(n > 20_000);
        assert_eq!(joined[..n], whole[..n], "the oscillator kept its phase through the collapse");
    }

    #[test]
    fn the_footage_chain_node_follows_the_documents_chain() {
        use weavecraft_graph::{ChainEntry, FootageClip};
        let mut d = Document::new("t");
        let clip = |name: &str, frames| FootageClip { name: name.into(), path: format!("/missing/{name}"), frames, ..FootageClip::default() };
        d.extras.footage.clips = vec![clip("A", 10), clip("B", 4)];
        d.extras.footage.chain = vec![ChainEntry { clip: "A".into(), start: 0, end: 9, continues: false }];
        let n = add(&mut d, weavecraft_nodes::footage::KIND, &[]);
        let mut r = Runner::new(&d, 128);
        r.run_for(0.1);
        let length = |r: &Runner| r.output(n, 6).and_then(Value::control);
        assert_eq!(length(&r), Some(10.0));
        // an edit to the chain reaches the running node
        d.extras.footage.chain.push(ChainEntry { clip: "B".into(), start: 1, end: 2, continues: false });
        r.update(&d);
        r.run_for(0.1);
        assert_eq!(length(&r), Some(12.0));
        assert!(r.problems().get(&n).is_some(), "footage that cannot be read marks the node");
    }

    #[test]
    fn an_oscillator_plays_for_exactly_the_time_asked() {
        let mut d = Document::new("t");
        let osc = add(&mut d, "audio.osc", &[("amp", 0.5)]);
        let out = add(&mut d, "audio.out", &[("volume", 1.0)]);
        wire(&mut d, osc, 0, out, 0);
        let r = render(&d, 1.0);
        assert_eq!(r.audio.len(), 48_000);
        assert!((rms(&r.audio) - 0.5 / 2f32.sqrt()).abs() < 0.01);
    }

    #[test]
    fn a_probe_keeps_one_nodes_audio_and_the_mix_on_request() {
        let mut d = Document::new("t");
        let osc = add(&mut d, "audio.osc", &[("amp", 0.5)]);
        let out = add(&mut d, "audio.out", &[("volume", 1.0)]);
        wire(&mut d, osc, 0, out, 0);
        let mut r = Runner::new(&d, 128);
        r.set_probe(Some(Some(osc)));
        r.run_for(0.5);
        let node = r.take_probe();
        assert!((24_000..24_000 + 128).contains(&node.len()), "{}", node.len());
        assert!(rms(&node) > 0.3);
        assert!(r.take_probe().is_empty(), "taking empties it");
        r.set_probe(Some(None));
        r.run_for(0.25);
        let mixed = r.take_probe().len();
        assert!((12_000..12_000 + 128).contains(&mixed), "{mixed}");
        r.set_probe(None);
        r.run_for(0.25);
        assert!(r.take_probe().is_empty(), "no probe, nothing kept");
    }

    #[test]
    fn ai_nodes_tick_per_frame_and_report_what_is_missing() {
        // No engine for the depth model is registered in this test process: the node runs on
        // the AI clock, says why it has no result, and outputs nothing rather than a fallback.
        let mut d = Document::new("t");
        let solid = add(&mut d, "texture.solid", &[("width", 32.0), ("height", 16.0)]);
        let depth = add(&mut d, "ai.depth", &[]);
        wire(&mut d, solid, 0, depth, 0);
        let mut r = Runner::new(&d, 128);
        assert!(r.warnings().is_empty(), "{:?}", r.warnings());
        r.run_for(1.0);
        assert_eq!(r.ticks(depth), 60);
        let problems = r.problems();
        assert_eq!(problems.len(), 1, "{problems:?}");
        let p = problems.get(&depth).expect("the depth node is marked");
        assert!(p.error && p.text.contains("AI Depth"), "{}", p.text);
    }

    #[test]
    fn clocks_tick_at_their_rates() {
        let mut d = Document::new("t");
        let lfo = add(&mut d, "control.lfo", &[]);
        let ball = add(&mut d, "physics.bounce", &[]);
        let solid = add(&mut d, "texture.solid", &[]);
        let osc = add(&mut d, "audio.osc", &[]);
        let mut r = Runner::new(&d, 128);
        r.run_for(1.0);
        // one second is 375 blocks of 128 frames at 48 kHz
        assert_eq!(r.ticks(osc), 375);
        assert_eq!(r.ticks(lfo), 1000);
        assert_eq!(r.ticks(ball), 120);
        assert_eq!(r.ticks(solid), 60);
    }

    #[test]
    fn every_trigger_crosses_from_control_to_audio() {
        let mut d = Document::new("t");
        let metro = add(&mut d, "events.metro", &[("beats", 0.25)]); // eight a second at 120 BPM
        let hit = add(&mut d, "foley.impact", &[("material", 3.0)]);
        let out = add(&mut d, "audio.out", &[]);
        wire(&mut d, metro, 0, hit, 0);
        wire(&mut d, hit, 0, out, 0);
        let r = render(&d, 1.0);
        let mut onsets = 0;
        let mut prev = 0.0f32;
        for b in r.audio.chunks(128) {
            let peak = b.iter().fold(0.0f32, |m, s| m.max(s.abs()));
            if peak > 0.02 && peak > prev * 3.0 {
                onsets += 1;
            }
            prev = peak;
        }
        assert_eq!(onsets, 8, "every trigger sounds once");
        assert_eq!(r.dropped, 0);
    }

    #[test]
    fn live_input_flows_through_a_chain_and_stops_when_cleared() {
        let mut d = Document::new("t");
        let live = add(&mut d, weavecraft_nodes::live::AUDIO_INPUT, &[("channel", 2.0)]);
        let gain = add(&mut d, "audio.gain", &[]);
        let out = add(&mut d, "audio.out", &[("volume", 1.0)]);
        wire(&mut d, live, 0, gain, 0);
        wire(&mut d, gain, 0, out, 0);
        let mut r = Runner::new(&d, 128);
        r.step();
        assert!(r.last_block().iter().all(|s| *s == 0.0), "no device: silence");
        // channel 1 silent, channel 2 at 0.25
        let block: Vec<f32> = (0..256).map(|i| if i % 2 == 1 { 0.25 } else { 0.0 }).collect();
        r.set_live_input(&block, 2);
        r.step();
        assert!(r.last_block().iter().all(|s| *s > 0.0), "the second channel reaches the output");
        r.set_live_input(&[f32::NAN; 7], 1);
        r.step();
        assert!(r.last_block().iter().all(|s| s.is_finite()));
        r.clear_live_input();
        r.step();
        assert!(r.last_block().iter().all(|s| *s == 0.0));
    }

    #[test]
    fn a_keyboard_on_the_midi_input_plays_the_poly_synth_and_a_lost_port_lets_go() {
        use weavecraft_nodes::midi_io::MIDI_INPUT;
        let mut d = Document::new("t");
        let input = add(&mut d, MIDI_INPUT, &[]);
        let synth = add(&mut d, "midi.synth", &[("release", 0.01)]);
        let out = add(&mut d, "audio.out", &[("volume", 1.0)]);
        wire(&mut d, input, 0, synth, 0);
        wire(&mut d, synth, 0, out, 0);
        let mut r = Runner::new(&d, 128);
        r.push_midi(&[MidiMsg::note_on(0, 69, 120)]);
        r.run_for(0.05);
        assert!(r.last_block().iter().all(|s| *s == 0.0), "no port: silence");
        assert!(r.problems().get(&input).is_some_and(|p| p.text.contains("Devices pane")), "and the node says why");
        r.set_midi_ports(true, false);
        r.push_midi(&[MidiMsg::note_on(0, 69, 120), MidiMsg::controller(3, 74, 99)]);
        r.run_for(0.05);
        assert!(rms(r.last_block()) > 0.01, "the key sounds");
        assert!(r.problems().get(&input).is_none());
        assert_eq!(r.last_controller(), Some((3, 74, 99)), "the knob turned is remembered for learning");
        r.set_midi_ports(false, false);
        r.run_for(0.2);
        assert!(rms(r.last_block()) < 1.0e-4, "the port went away: the held note was let go");
    }

    #[test]
    fn notes_wired_into_midi_out_reach_the_host_only_while_a_port_is_open() {
        use weavecraft_nodes::midi_io::{MIDI_INPUT, MIDI_OUTPUT};
        let mut d = Document::new("t");
        let input = add(&mut d, MIDI_INPUT, &[]);
        let output = add(&mut d, MIDI_OUTPUT, &[("channel", 10.0)]);
        wire(&mut d, input, 0, output, 0);
        let mut r = Runner::new(&d, 128);
        r.set_midi_ports(true, false);
        r.push_midi(&[MidiMsg::note_on(0, 36, 100)]);
        r.step();
        let mut sent = Vec::new();
        r.take_midi_out(&mut sent);
        assert!(sent.is_empty(), "no output port: nothing to send");
        assert!(r.problems().contains_key(&output));
        r.set_midi_ports(true, true);
        r.push_midi(&[MidiMsg::note_on(0, 36, 100), MidiMsg::note_off(0, 36, 0)]);
        r.step();
        r.take_midi_out(&mut sent);
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].message(), Some(Message::NoteOn { channel: 9, key: 36, velocity: 100 }), "on the node's channel");
        assert!(r.problems().get(&output).is_none());
        // A flood is bounded and counted, never unbounded memory.
        let flood = vec![MidiMsg::note_on(0, 1, 1); MAX_MIDI * 2];
        r.push_midi(&flood);
        assert!(r.midi_dropped() >= MAX_MIDI as u64);
        r.step();
        sent.clear();
        r.take_midi_out(&mut sent);
        assert!(sent.len() <= MAX_MIDI);
    }

    #[test]
    fn a_live_camera_frame_reaches_the_render_output() {
        let mut d = Document::new("t");
        let cam = add(&mut d, weavecraft_nodes::live::CAMERA_INPUT, &[("source", 3.0)]);
        let out = add(&mut d, "texture.out", &[]);
        wire(&mut d, cam, 0, out, 0);
        let mut r = Runner::new(&d, 128);
        r.run_for(0.05);
        assert!(r.frame().is_none(), "no camera: nothing shown");
        r.set_live_video(2, Some(Arc::new(Image::filled(8, 4, [0.5, 0.25, 0.1, 1.0]))));
        r.set_live_video(99, None);
        r.run_for(0.05);
        assert_eq!(r.frame().map(|f| (f.width, f.height)), Some((8, 4)), "source 3 is shown");
    }

    #[test]
    fn tracked_hands_reach_the_hand_nodes_and_a_hand_entering_a_zone_fires() {
        let mut d = Document::new("t");
        let hands = add(&mut d, weavecraft_nodes::hands::HANDS_INPUT, &[]);
        let zone = add(&mut d, weavecraft_nodes::hands::HAND_ZONE, &[("x", 0.5), ("y", 0.5), ("rx", 0.1), ("ry", 0.1)]);
        let mut r = Runner::new(&d, 128);
        r.run_for(0.05);
        assert_eq!(r.output(hands, 1).and_then(|v| v.scalar()), Some(0.0), "no tracker: no hands");
        assert_eq!(r.output(zone, 1).and_then(|v| v.scalar()), Some(0.0));
        r.set_live_hands(&[Value::None, weavecraft_nodes::hands::live_hand_at([0.52, 0.5], 1.0)]);
        r.run_for(0.05);
        assert_eq!(r.output(hands, 1).and_then(|v| v.scalar()), Some(1.0));
        assert_eq!(r.output(hands, 5).and_then(|v| v.scalar()), Some(1.0), "the right hand's pinch");
        assert_eq!(r.output(zone, 1).and_then(|v| v.scalar()), Some(1.0), "the palm is in the region");
        r.set_live_hands(&[]);
        r.run_for(0.05);
        assert_eq!(r.output(zone, 1).and_then(|v| v.scalar()), Some(0.0), "the hand is gone");
    }

    #[test]
    fn a_loop_is_reported_not_run_forever() {
        let mut d = Document::new("t");
        let a = add(&mut d, "control.math", &[]);
        let b = add(&mut d, "control.math", &[]);
        wire(&mut d, a, 0, b, 0);
        wire(&mut d, b, 0, a, 0);
        let mut r = Runner::new(&d, 128);
        r.run_for(0.1);
        assert!(r.warnings().iter().any(|w| w.contains("loop")));
        assert_eq!(r.ticks(a), 0);
    }

    #[test]
    fn unknown_types_do_not_crash() {
        let mut d = Document::new("t");
        let mut spec = weavecraft_nodes::spec("audio.osc", [0.0, 0.0]).unwrap();
        spec.kind = "future.thing".into();
        let x = d.graph.add_node(spec).unwrap();
        let out = add(&mut d, "audio.out", &[]);
        wire(&mut d, x, 0, out, 0);
        let r = render(&d, 0.05);
        assert!(r.warnings.iter().any(|w| w.contains("future.thing")));
        assert!(r.audio.iter().all(|s| *s == 0.0));
    }

    fn link(node: NodeId, key: &str, source: weavecraft_graph::LinkSource, depth: f64, replace: bool) -> weavecraft_graph::Link {
        weavecraft_graph::Link { node, key: key.into(), source, depth, replace }
    }

    #[test]
    fn linked_parameters_follow_their_sources_while_the_graph_runs() {
        use weavecraft_graph::{LinkSource, Wave};
        let mut d = Document::new("t");
        let osc = add(&mut d, "audio.osc", &[("freq", 440.0), ("amp", 0.5)]);
        let out = add(&mut d, "audio.out", &[("volume", 1.0)]);
        wire(&mut d, osc, 0, out, 0);
        let value = add(&mut d, "control.value", &[("value", 0.25)]);
        let lfo = add(&mut d, "control.lfo", &[("rate", 1.0)]);
        d.extras.links = vec![
            // the oscillator's pitch swings 100 Hz either way, once per beat
            link(osc, "freq", LinkSource::Beat { wave: Wave::Sine, cycles: 1.0 }, 100.0, false),
            // the output volume is exported from another node
            link(out, "volume", LinkSource::Node { node: value, port: 0 }, 1.0, true),
            // the LFO's rate is an expression of the beat
            link(lfo, "rate", LinkSource::Expr { expr: "1 + floor(beat)".into() }, 1.0, true),
        ];
        let mut r = Runner::new(&d, 128);
        let mut freqs = Vec::new();
        for _ in 0..40 {
            r.run_for(0.0125);
            freqs.push(r.param(osc, "freq").unwrap());
        }
        let (lo, hi) = freqs.iter().fold((f64::MAX, f64::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
        assert!(lo < 400.0 && hi > 480.0 && lo >= 340.0 - 1e-6 && hi <= 540.0 + 1e-6, "{lo} {hi}");
        assert_eq!(r.param(out, "volume"), Some(0.25));
        assert!(r.param(lfo, "rate").unwrap() >= 1.0);
        r.run_for(1.0);
        assert!(r.param(lfo, "rate").unwrap() >= 2.0, "the expression follows the beat");
        // Turning a linked knob moves the value the link works from.
        r.set_param_live(osc, "freq", 1000.0);
        r.step();
        assert!(r.param(osc, "freq").unwrap() > 850.0);
        assert!(r.problems().is_empty(), "{:?}", r.problems());
    }

    #[test]
    fn a_link_that_cannot_run_marks_its_node_and_keeps_the_value() {
        use weavecraft_graph::LinkSource;
        let mut d = Document::new("t");
        let osc = add(&mut d, "audio.osc", &[("freq", 440.0)]);
        let gain = add(&mut d, "audio.gain", &[("gain", 1.0)]);
        d.extras.links = vec![
            link(osc, "freq", LinkSource::Expr { expr: "beat +* 2".into() }, 1.0, true),
            link(gain, "gain", LinkSource::Node { node: NodeId(999), port: 0 }, 1.0, true),
            link(gain, "nope", LinkSource::Level, 1.0, true),
        ];
        let mut r = Runner::new(&d, 128);
        r.run_for(0.1);
        assert_eq!(r.param(osc, "freq"), Some(440.0));
        assert_eq!(r.param(gain, "gain"), Some(1.0));
        assert!(r.problems().contains_key(&osc) && r.problems().contains_key(&gain));
    }

    #[test]
    fn a_level_link_follows_what_the_document_plays() {
        use weavecraft_graph::LinkSource;
        let mut d = Document::new("t");
        let osc = add(&mut d, "audio.osc", &[("amp", 1.0)]);
        let out = add(&mut d, "audio.out", &[("volume", 1.0)]);
        wire(&mut d, osc, 0, out, 0);
        let v = add(&mut d, "control.value", &[("value", 0.0)]);
        d.extras.links = vec![link(v, "value", LinkSource::Level, 10.0, false)];
        let mut r = Runner::new(&d, 128);
        r.run_for(0.5);
        assert!(r.param(v, "value").unwrap() > 5.0, "a loud output lifts the value");
    }

    #[test]
    fn a_fade_glides_once_survives_other_edits_and_ends_when_the_value_is_set() {
        use weavecraft_graph::Fade;
        let mut d = Document::new("t");
        let v = add(&mut d, "control.value", &[("value", 1.0)]);
        d.extras.fades = vec![Fade { node: v, key: "value".into(), from: 0.0, seconds: 1.0, serial: 1 }];
        let mut r = Runner::new(&d, 128);
        r.run_for(0.5);
        let mid = r.param(v, "value").unwrap();
        assert!(mid > 0.2 && mid < 0.8, "half way: {mid}");
        d.title = "edited".into();
        r.update(&d);
        r.run_for(0.2);
        let later = r.param(v, "value").unwrap();
        assert!(later > mid && later < 1.0, "an edit elsewhere does not restart it: {later}");
        r.run_for(0.5);
        assert_eq!(r.param(v, "value"), Some(1.0));
        r.update(&d);
        r.run_for(0.01);
        assert_eq!(r.param(v, "value"), Some(1.0), "a finished fade does not run again");
        // the same values recalled again later are a new fade
        d.extras.fades[0].serial = 2;
        r.update(&d);
        r.run_for(0.1);
        assert!(r.param(v, "value").unwrap() < 0.5);
        // set to something else, it jumps there
        d.graph.set_param(v, "value", Some(0.3)).unwrap();
        r.update(&d);
        r.run_for(0.01);
        assert_eq!(r.param(v, "value"), Some(0.3));
    }

    #[test]
    fn lazy_evaluation_runs_only_what_is_seen_and_reuses_steady_results() {
        let mut d = Document::new("t");
        let solid = add(&mut d, "texture.solid", &[("r", 0.8)]);
        let levels = add(&mut d, "texture.levels", &[]);
        let out = add(&mut d, "texture.out", &[]);
        wire(&mut d, solid, 0, levels, 0);
        wire(&mut d, levels, 0, out, 0);
        let stray = add(&mut d, "texture.noise", &[]);
        let mut r = Runner::new(&d, 256);
        r.run_for(0.1);
        assert!(!r.is_idle(stray) && r.ticks(stray) > 0, "off: every node runs");
        d.extras.lazy = true;
        r.update(&d);
        let before = r.ticks(stray);
        r.run_for(0.2);
        assert!(r.is_idle(stray) && r.ticks(stray) == before, "the noise feeds nothing seen");
        assert!(r.frame().is_some(), "the output still shows");
        let (idle, reused) = r.lazy_stats();
        assert_eq!(idle, 1);
        assert!(reused > 0, "the steady chain kept its result while nothing changed");
        // a window showing the noise brings it back
        r.set_views([stray]);
        r.run_for(0.05);
        assert!(!r.is_idle(stray) && r.ticks(stray) > before);
        // a changed parameter runs the steady node again
        let shown = r.frame().cloned();
        d.graph.set_param(solid, "r", Some(0.1)).unwrap();
        r.update(&d);
        r.run_for(0.05);
        assert!(r.frame().is_some_and(|f| shown.as_ref().is_none_or(|s| !Arc::ptr_eq(f, s))), "a new picture after the change");
    }

    #[test]
    fn a_band_link_hears_its_own_octave_and_not_the_others() {
        use weavecraft_graph::LinkSource;
        let mut d = Document::new("t");
        let osc = add(&mut d, "audio.osc", &[("amp", 1.0), ("freq", 1000.0)]);
        let out = add(&mut d, "audio.out", &[("volume", 1.0)]);
        wire(&mut d, osc, 0, out, 0);
        let near = add(&mut d, "control.value", &[("value", 0.0)]);
        let far = add(&mut d, "control.value", &[("value", 0.0)]);
        d.extras.links = vec![link(near, "value", LinkSource::Band { band: 4 }, 1.0, true), link(far, "value", LinkSource::Band { band: 0 }, 1.0, true)];
        let mut r = Runner::new(&d, 128);
        r.run_for(0.5);
        let (n, f) = (r.param(near, "value").unwrap(), r.param(far, "value").unwrap());
        assert!(n > 0.3 && n > f * 5.0, "a 1 kHz tone fills the 1 kHz band ({n}) far more than the 63 Hz one ({f})");
    }

    #[test]
    fn a_channel_bound_to_a_controller_reads_it_once_it_moves() {
        use weavecraft_graph::{Channel, LinkSource};
        let mut d = Document::new("t");
        let v = add(&mut d, "control.value", &[("value", 0.0)]);
        d.extras.links = vec![link(v, "value", LinkSource::Channel { channel: "Energy".into() }, 1.0, true)];
        d.extras.channels = vec![Channel { name: "Energy".into(), value: 0.25, from: 0.25, glide: 0.0, midi: Some([0, 20]) }];
        let mut r = Runner::new(&d, 128);
        r.set_midi_ports(true, false);
        r.run_for(0.01);
        assert!((r.param(v, "value").unwrap() - 0.25).abs() < 1e-9, "no knob turned yet: the channel's own value");
        r.push_midi(&[MidiMsg::controller(3, 20, 127)]);
        r.run_for(0.01);
        assert!(r.param(v, "value").unwrap() > 0.9, "the knob turned fully up");
    }

    #[test]
    fn a_midi_controller_link_follows_its_knob_across_the_range_on_its_channel_only() {
        use weavecraft_graph::LinkSource;
        let mut d = Document::new("t");
        let osc = add(&mut d, "audio.osc", &[("freq", 440.0)]);
        d.extras.links = vec![link(osc, "freq", LinkSource::MidiController { channel: 2, number: 74 }, 1.0, true)];
        let mut r = Runner::new(&d, 128);
        r.set_midi_ports(true, false);
        r.run_for(0.01);
        assert_eq!(r.param(osc, "freq"), Some(440.0), "no knob turned yet: its own value");
        r.push_midi(&[MidiMsg::controller(0, 74, 127)]);
        r.run_for(0.01);
        assert_eq!(r.param(osc, "freq"), Some(440.0), "the same knob on another channel");
        r.push_midi(&[MidiMsg::controller(1, 74, 127)]);
        r.run_for(0.01);
        assert!(r.param(osc, "freq").unwrap() > 19_000.0, "turned fully up: the top of the range");
        r.push_midi(&[MidiMsg::controller(1, 74, 0)]);
        r.run_for(0.01);
        assert!(r.param(osc, "freq").unwrap() < 2.0, "turned fully down: the bottom");
    }

    #[test]
    fn a_channel_link_glides_to_a_new_value_and_other_edits_do_not_restart_it() {
        use weavecraft_graph::{Channel, LinkSource};
        let mut d = Document::new("t");
        let v = add(&mut d, "control.value", &[("value", 0.0)]);
        d.extras.links = vec![link(v, "value", LinkSource::Channel { channel: "Energy".into() }, 1.0, true)];
        d.extras.channels = vec![Channel { name: "Energy".into(), value: 0.8, from: 0.8, glide: 0.0, midi: None }];
        let mut r = Runner::new(&d, 128);
        r.run_for(0.1);
        assert!((r.param(v, "value").unwrap() - 0.8).abs() < 1e-9);
        d.extras.channels = vec![Channel { name: "Energy".into(), value: 0.0, from: 0.8, glide: 1.0, midi: None }];
        r.update(&d);
        r.run_for(0.5);
        let mid = r.param(v, "value").unwrap();
        assert!(mid > 0.3 && mid < 0.5, "half way through the glide: {mid}");
        // an edit elsewhere recompiles the graph; the glide carries on from where it was
        d.title = "edited".into();
        r.update(&d);
        r.run_for(0.25);
        let later = r.param(v, "value").unwrap();
        assert!(later < mid - 0.1, "{later} after {mid}");
        r.run_for(0.5);
        assert!(r.param(v, "value").unwrap().abs() < 1e-9);
        // a link to a channel the document lacks marks its node and leaves the value alone
        d.extras.channels.clear();
        r.update(&d);
        assert!(r.problems().contains_key(&v));
    }

    #[test]
    fn editing_keeps_a_running_nodes_state() {
        let mut d = Document::new("t");
        let lag = add(&mut d, "control.smooth", &[("time", 10.0)]);
        let v = add(&mut d, "control.value", &[("value", 1.0)]);
        wire(&mut d, v, 0, lag, 0);
        let mut r = Runner::new(&d, 128);
        r.run_for(0.5);
        let before = r.output(lag, 0).and_then(Value::control).unwrap();
        add(&mut d, "audio.noise", &[]); // an unrelated edit
        r.update(&d);
        r.step();
        let after = r.output(lag, 0).and_then(Value::control).unwrap();
        assert!(after >= before && after - before < 0.01, "{before} {after}");
        r.set_param_live(v, "value", 1.0e9);
        r.step();
        assert!(r.output(v, 0).and_then(Value::control).unwrap() <= 1.0e6);
    }

    #[test]
    fn a_prebuilt_edit_keeps_state_and_hands_back_what_it_replaced() {
        let mut d = Document::new("t");
        let lag = add(&mut d, "control.smooth", &[("time", 10.0)]);
        let v = add(&mut d, "control.value", &[("value", 1.0)]);
        wire(&mut d, v, 0, lag, 0);
        let gone = add(&mut d, "audio.noise", &[]);
        let mut r = Runner::new(&d, 128);
        r.run_for(0.5);
        let before = r.output(lag, 0).and_then(Value::control).unwrap();
        d.graph.remove_node(gone).unwrap();
        let osc = add(&mut d, "audio.osc", &[]);
        let mut made = prebuild(&d, &r.running(), 0);
        assert!(made.contains_key(&osc) && !made.contains_key(&lag), "only the new node is built ahead");
        let retired = r.update_with(&d, &mut made);
        assert!(made.is_empty(), "the runner took the prebuilt processor");
        assert_eq!(retired.len(), 1, "the removed node comes back to be freed");
        r.step();
        let after = r.output(lag, 0).and_then(Value::control).unwrap();
        assert!(after >= before && after - before < 0.01, "{before} {after}");
        assert!(r.output(osc, 0).and_then(Value::audio).is_some_and(|a| a.iter().any(|s| *s != 0.0)));
    }

    #[test]
    fn a_tempo_change_keeps_the_beat_where_it_was() {
        let d = Document::new("t");
        let mut r = Runner::new(&d, 128);
        r.run_for(3.0);
        let beat = r.beat();
        r.retime(Some(150.0));
        assert!((r.beat() - beat).abs() < 0.01, "{} {beat}", r.beat());
        assert!((r.bpm() - 150.0).abs() < 1e-9 && r.tempo_is_live());
        r.retime(None);
        assert!((r.bpm() - d.transport.bpm).abs() < 1e-9 && !r.tempo_is_live());
        r.set_beat(16.0);
        assert!((r.beat() - 16.0).abs() < 0.01);
    }

    #[test]
    fn midi_clock_in_sets_the_tempo_and_clock_out_follows_it() {
        let d = Document::new("t");
        let mut r = Runner::new(&d, 480); // 10 ms blocks
        r.set_midi_ports(true, true);
        r.set_tempo_settings(tempo::TempoSettings { follow_clock: true, send_clock: true });
        let clock = tempo::clock_msg().unwrap();
        let mut sent = 0.0f64;
        let mut out = Vec::new();
        for b in 1..=150 {
            let due = (f64::from(b) * 0.01 * 100.0 / 60.0 * 24.0).floor();
            r.push_midi(&vec![clock; (due - sent) as usize]);
            sent = due;
            r.step();
            out.clear();
            r.take_midi_out(&mut out);
        }
        assert!((r.bpm() - 100.0).abs() < 2.0, "{}", r.bpm());
        // one block at 100 bpm is 0.4 ticks; over 50 blocks the clock sent matches the tempo
        let mut n = 0;
        for _ in 0..50 {
            r.step();
            out.clear();
            r.take_midi_out(&mut out);
            n += out.iter().filter(|m| m.status() == 0xF8).count();
        }
        assert!((18..=22).contains(&n), "{n}");
        r.set_tempo_settings(tempo::TempoSettings::default());
        assert!(!r.tempo_is_live());
    }

    #[test]
    fn the_solve_template_solves_its_camera_while_it_plays() {
        let d = template("solve").unwrap();
        let solve = d.graph.nodes().find(|n| n.kind == "track.solve").map(|n| n.id).unwrap();
        let mut r = Runner::new(&d, 512);
        r.run_for(1.7);
        // the solve runs in the background; the graph keeps playing meanwhile
        let mut err = -1.0;
        for _ in 0..1500 {
            r.step();
            err = r.output(solve, weavecraft_nodes::track_solve::OUT_ERROR).and_then(Value::control).unwrap_or(-1.0);
            if err >= 0.0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!((0.0..1.5).contains(&err), "error {err}: {:?}", r.output(solve, weavecraft_nodes::track_solve::OUT_COLMAP));
        let fov = r.output(solve, 9).and_then(Value::control).unwrap_or(0.0);
        // the render's 50° vertical field of view is 79.3° across a 16:9 frame
        assert!((fov - 79.3).abs() < 4.0, "fov {fov}");
    }

    #[test]
    fn every_template_runs_end_to_end() {
        for t in TEMPLATES {
            let d = template(t.id).unwrap();
            let r = render(&d, 2.0);
            assert!(r.warnings.is_empty(), "{}: {:?}", t.id, r.warnings);
            assert!(rms(&r.audio) > 0.001, "{} is silent", t.id);
            assert!(r.audio.iter().all(|s| s.is_finite()));
            let frame = r.frame.unwrap_or_else(|| panic!("{} shows nothing", t.id));
            assert!(frame.px.iter().any(|p| p[0] + p[1] + p[2] > 0.3), "{} shows black", t.id);
            assert_eq!(r.frames, 120, "{}", t.id);
        }
    }
    #[test]
    fn every_node_has_a_cook_time_and_the_monitor_follows_the_blocks() {
        let d = template("synth").unwrap();
        let mut r = Runner::new(&d, 128);
        r.run_for(0.5);
        let table = r.cook_table();
        assert!(!table.is_empty());
        assert!(table.windows(2).all(|w| w[0].1.avg_us >= w[1].1.avg_us), "the dearest node is first");
        assert!(table.iter().all(|(_, c)| c.calls > 0 && c.max_us >= c.last_us.min(c.max_us)));
        let m = r.monitor();
        assert_eq!(m.history.len(), (0.5f64 * 48_000.0 / 128.0).ceil() as usize);
        assert!((m.budget_us - 128.0 / 48_000.0 * 1.0e6).abs() < 0.01);
        assert!(m.load() >= 0.0);
        r.reset_cook();
        assert!(r.cook_table().is_empty() && r.monitor().history.is_empty());
        assert!(r.monitor().budget_us > 0.0, "the budget survives a reset");
    }

    #[test]
    fn cook_times_survive_an_edit() {
        let mut d = Document::new("t");
        let osc = add(&mut d, "audio.osc", &[]);
        let mut r = Runner::new(&d, 128);
        r.run_for(0.1);
        let calls = r.cook(osc).unwrap().calls;
        add(&mut d, "audio.noise", &[]);
        r.update(&d);
        assert_eq!(r.cook(osc).unwrap().calls, calls);
    }

    #[test]
    fn a_watched_output_keeps_its_recent_values() {
        let mut d = Document::new("t");
        let v = add(&mut d, "control.value", &[("value", 0.25)]);
        let mut r = Runner::new(&d, 128);
        assert!(r.watch(v, 0));
        assert!(!r.watch(NodeId(99), 0), "a node that is not there cannot be watched");
        r.run_for(0.05);
        let p = r.probe(v, 0);
        assert_eq!(p.len(), (0.05f64 * 48_000.0 / 128.0).ceil() as usize);
        assert!(p.iter().all(|x| (*x - 0.25).abs() < 1.0e-6));
        r.run_for(10.0);
        assert_eq!(r.probe(v, 0).len(), PROBE_LEN, "bounded");
        r.unwatch(v, 0);
        assert!(r.probe(v, 0).is_empty());
        for k in 0..(MAX_PROBES + 10) {
            r.watch(v, k);
        }
        assert!(r.probes.len() <= MAX_PROBES);
    }

    #[test]
    fn a_probe_is_dropped_with_its_node() {
        let mut d = Document::new("t");
        let v = add(&mut d, "control.value", &[]);
        let mut r = Runner::new(&d, 128);
        r.watch(v, 0);
        d.graph.remove_node(v).unwrap();
        r.update(&d);
        assert!(!r.is_watched(v, 0));
    }

    #[test]
    fn problems_name_unknown_types_and_loops() {
        let mut d = Document::new("t");
        let mut spec = weavecraft_nodes::spec("control.value", [0.0, 0.0]).unwrap();
        spec.kind = "future.thing".into();
        let ghost = d.graph.add_node(spec).unwrap();
        let a = add(&mut d, "control.math", &[]);
        let b = add(&mut d, "control.math", &[]);
        wire(&mut d, a, 0, b, 0);
        wire(&mut d, b, 0, a, 0);
        let fine = add(&mut d, "control.value", &[]);
        let r = Runner::new(&d, 128);
        assert!(r.problems().get(&ghost).is_some_and(|p| p.error));
        assert!(r.problems().get(&a).is_some_and(|p| p.error && p.text.contains("loop")));
        assert!(r.problems().contains_key(&b));
        assert!(!r.problems().contains_key(&fine));
    }

    #[test]
    fn a_guarded_division_is_not_marked() {
        let mut d = Document::new("t");
        let v = add(&mut d, "control.value", &[]);
        let div = add(&mut d, "control.math", &[("op", 3.0), ("a", 0.0), ("b", 0.0)]);
        wire(&mut d, v, 0, div, 0);
        let mut r = Runner::new(&d, 128);
        r.run_for(0.01);
        // 0 / 0 is guarded by the node, so nothing is marked and the output stays finite
        assert!(r.output(div, 0).and_then(Value::control).is_some_and(f64::is_finite));
        assert!(!r.problems().contains_key(&div));
    }

    #[test]
    fn a_seed_makes_another_take_and_the_same_seed_the_same_take() {
        let mut d = Document::new("t");
        let rain = add(&mut d, "foley.rain", &[]);
        let out = add(&mut d, "audio.out", &[]);
        wire(&mut d, rain, 0, out, 0);
        let a = render_seeded(&d, 0.3, 7);
        assert_eq!(a.audio, render_seeded(&d, 0.3, 7).audio);
        assert_ne!(a.audio, render_seeded(&d, 0.3, 8).audio);
        assert_eq!(render(&d, 0.3).audio, render_seeded(&d, 0.3, 0).audio, "seed 0 is the plain render");
    }
}
