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

use weavecraft_core::{Clock, DataKind};
use weavecraft_graph::{Document, NodeId, Transport};
use weavecraft_nodes::value::MAX_EVENTS;
use weavecraft_nodes::{Cx, Event, Image, NONE, Note, Processor, Setup, Value};

/// Audio frames per block unless the caller asks for another size.
pub const DEFAULT_BLOCK: usize = 128;
/// The longest stretch of captured audio a runner keeps (ten minutes at 48 kHz).
pub const MAX_CAPTURE: usize = 48_000 * 600;
/// Items one cross-clock queue holds.
const QUEUE_CAP: usize = MAX_EVENTS;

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

struct Slot {
    id: NodeId,
    kind: String,
    clock: Clock,
    proc: Option<Box<dyn Processor>>,
    params: Vec<f64>,
    inputs: Vec<Src>,
    outputs: Vec<Value>,
    /// Ticks this slot ran, for the inspector.
    ticks: u64,
}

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
    frame: Option<Arc<Image>>,
    frames: u64,
    dropped: u64,
    warnings: Vec<String>,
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

impl Runner {
    /// A runner for `doc`, with blocks of `block` frames (held to 16..=4096).
    pub fn new(doc: &Document, block: usize) -> Runner {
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
            frame: None,
            frames: 0,
            dropped: 0,
            warnings: Vec::new(),
        };
        r.update(doc);
        r
    }

    /// Recompiles after an edit. Nodes that kept their id and type keep their state (an
    /// oscillator keeps its phase, a feedback node its last frame), so a running graph can be
    /// edited without a jump.
    pub fn update(&mut self, doc: &Document) {
        self.transport = doc.transport.sanitized();
        let mut old: BTreeMap<NodeId, Slot> = self.slots.drain(..).map(|s| (s.id, s)).collect();
        self.index.clear();
        self.queues.clear();
        self.warnings.clear();
        let (sr, fr) = (f64::from(self.transport.sample_rate), self.transport.frame_rate);
        for node in doc.graph.nodes() {
            let def = weavecraft_nodes::def(&node.kind);
            let kept = old.remove(&node.id).filter(|s| s.kind == node.kind);
            let (proc, outputs, ticks) = match (kept, def) {
                (Some(s), Some(_)) => (s.proc, s.outputs, s.ticks),
                (_, Some(d)) => (Some(d.make(&Setup { sample_rate: sr, frame_rate: fr, seed: node.id.0 })), vec![Value::None; d.outputs.len()], 0),
                (_, None) => {
                    self.warnings.push(format!("{} ({}): unknown node type `{}`; it does nothing", node.name, node.id, node.kind));
                    (None, vec![Value::None; node.outputs.len()], 0)
                }
            };
            let params = def.map(|d| d.resolve(&node.params)).unwrap_or_default();
            let n_in = def.map_or(node.inputs.len(), |d| d.inputs.len());
            // the definition's clock wins over what a file says
            let clock = def.map_or(node.clock, |d| d.clock);
            self.index.insert(node.id, self.slots.len());
            self.slots.push(Slot { id: node.id, kind: node.kind.clone(), clock, proc, params, inputs: vec![Src::None; n_in], outputs, ticks });
        }
        self.wire(doc);
        self.plan();
        for c in [Clock::Control, Clock::Physics, Clock::Render] {
            self.next.entry(c).or_insert(self.pos as f64);
        }
    }

    fn wire(&mut self, doc: &Document) {
        for e in doc.graph.edges() {
            let (Some(&from), Some(&to)) = (self.index.get(&e.from.node), self.index.get(&e.to.node)) else { continue };
            let (fp, tp) = (usize::from(e.from.port), usize::from(e.to.port));
            let (Some(src), Some(dst)) = (self.slots.get(from), self.slots.get(to)) else { continue };
            if fp >= src.outputs.len() || tp >= dst.inputs.len() {
                continue;
            }
            let kind = doc.graph.node(e.from.node).and_then(|n| n.outputs.get(fp)).map(|p| p.kind);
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
    fn plan(&mut self) {
        self.plans.clear();
        for clock in Clock::ALL {
            let members: Vec<usize> = self.slots.iter().enumerate().filter(|(_, s)| s.clock == clock).map(|(k, _)| k).collect();
            if members.is_empty() {
                continue;
            }
            if clock == Clock::Ai {
                self.warnings.push("AI nodes wait for the model runtime (roadmap phase 3)".into());
                continue;
            }
            let (order, stuck) = topo(&self.slots, &members);
            if stuck > 0 {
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
        if let Some(v) = slot.params.get_mut(at) {
            *v = p.clamp(Some(value));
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

    /// The last frame a texture output showed.
    pub fn frame(&self) -> Option<&Arc<Image>> {
        self.frame.as_ref()
    }

    /// Frames the render clock has produced.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// The last block every audio output played, summed.
    pub fn last_block(&self) -> &[f32] {
        &self.last_block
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

    /// Runs one audio block and every control, physics and render tick inside it.
    pub fn step(&mut self) {
        let sr = f64::from(self.transport.sample_rate);
        let start = self.pos as f64;
        let end = start + self.block as f64;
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
            self.run_clock(Clock::Render, at / sr, 1.0 / self.transport.frame_rate, 0);
            self.collect_frame();
            self.frames += 1;
            at += period;
            guard += 1;
        }
        self.next.insert(Clock::Render, at);
        self.pos += self.block as u64;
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
        let Some(plan) = self.plans.get(&clock).cloned() else { return };
        let cx = Cx { sample_rate: f64::from(self.transport.sample_rate), frame_rate: self.transport.frame_rate, bpm: self.transport.bpm, time, dt, frames };
        for k in plan {
            self.tick(k, &cx);
        }
    }

    fn tick(&mut self, k: usize, cx: &Cx) {
        let Some(slot) = self.slots.get_mut(k) else { return };
        let Some(mut proc) = slot.proc.take() else { return };
        let mut outputs = std::mem::take(&mut slot.outputs);
        let queued: Vec<usize> = slot.inputs.iter().filter_map(|i| if let Src::Queue(q) = i { Some(*q) } else { None }).collect();
        for q in &queued {
            if let Some(queue) = self.queues.get_mut(*q) {
                queue.deliver();
            }
        }
        if let Some(slot) = self.slots.get(k) {
            let (slots, queues) = (&self.slots, &self.queues);
            let inputs: Vec<&Value> = slot
                .inputs
                .iter()
                .map(|src| match *src {
                    Src::None => &NONE,
                    Src::Direct(s, p) => slots.get(s).and_then(|s| s.outputs.get(p)).unwrap_or(&NONE),
                    Src::Queue(q) => queues.get(q).map_or(&NONE, |q| &q.inbox),
                })
                .collect();
            proc.process(cx, &slot.params, &inputs, &mut outputs);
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
        if let Some(slot) = self.slots.get_mut(k) {
            slot.proc = Some(proc);
            slot.outputs = outputs;
            slot.ticks += 1;
        }
    }

    fn collect_audio(&mut self) {
        self.last_block.clear();
        self.last_block.resize(self.block, 0.0);
        for k in self.plans.get(&Clock::Audio).map(Vec::as_slice).unwrap_or(&[]) {
            let Some(a) = self.slots.get(*k).and_then(|s| s.proc.as_ref()).and_then(|p| p.tap()).and_then(Value::audio) else { continue };
            for (d, s) in self.last_block.iter_mut().zip(a) {
                *d += s;
            }
        }
        for s in self.last_block.iter_mut() {
            *s = s.clamp(-1.0, 1.0);
        }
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
    let mut r = Runner::new(doc, DEFAULT_BLOCK);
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
}
