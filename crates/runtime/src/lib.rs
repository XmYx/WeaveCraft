//! WeaveCraft's embeddable runtime: a game (or any program) loads a patch saved by WeaveCraft and
//! pulls its sound a buffer at a time from its own audio callback, turning the patch's
//! parameters from game code.
//!
//! ```no_run
//! let mut player = weavecraft_runtime::Player::open(std::path::Path::new("footsteps.weave"))?;
//! player.set("Impact", "size", 0.4)?;
//! let mut buffer = vec![0.0f32; 512];
//! player.render(&mut buffer); // mono samples at player.sample_rate()
//! # Ok::<(), weavecraft_runtime::Error>(())
//! ```
//!
//! The API is plain Rust. A C interface for engines written in other languages needs `unsafe`
//! code, which this workspace forbids, so it is not offered; a Rust host, or a host that links a
//! Rust shim of its own, uses this crate directly. Rendering runs the same scheduler as the app,
//! on the caller's thread: nodes that need a window, devices or models (live input, cameras, AI)
//! give silence or nothing here.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

pub mod host;

use std::collections::VecDeque;
use std::path::Path;

use weavecraft_graph::{Document, NodeId};
use weavecraft_sched::Runner;
pub use weavecraft_sched::variation::{Pick, Picker};
use weavecraft_sched::variation::{take_seed, vary};

/// Frames the scheduler renders per step.
pub const BLOCK: usize = 128;

/// Why a patch could not be loaded or changed.
#[derive(Debug, thiserror::Error, PartialEq)]
pub enum Error {
    #[error("the patch could not be read: {0}")]
    Load(String),
    #[error("the patch has no node named `{0}`")]
    NoNode(String),
    #[error("node `{node}` has no parameter `{key}`")]
    NoParam { node: String, key: String },
}

/// One parameter a host can set.
#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    pub node: String,
    pub key: String,
    pub min: f64,
    pub max: f64,
    pub value: f64,
}

/// A loaded patch, ready to render.
pub struct Player {
    doc: Document,
    runner: Runner,
    /// Rendered samples not yet handed out.
    pending: VecDeque<f32>,
}

impl std::fmt::Debug for Player {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Player").field("title", &self.doc.title).field("time", &self.runner.time()).finish_non_exhaustive()
    }
}

impl Player {
    /// A player for a document already in memory.
    pub fn new(doc: Document) -> Player {
        let mut runner = Runner::new(&doc, BLOCK);
        runner.set_capture(false);
        Player { doc, runner, pending: VecDeque::with_capacity(BLOCK * 2) }
    }

    /// A player whose random nodes draw from `seed` (another seed, another take).
    pub fn with_seed(doc: Document, seed: u64) -> Player {
        let mut runner = Runner::with_seed(&doc, BLOCK, seed);
        runner.set_capture(false);
        Player { doc, runner, pending: VecDeque::with_capacity(BLOCK * 2) }
    }

    /// Loads a `.weave` file.
    pub fn open(path: &Path) -> Result<Player, Error> {
        weavecraft_format::load(path).map(Player::new).map_err(|e| Error::Load(e.to_string()))
    }

    /// Loads a patch from the bytes of a `.weave` file (for a patch packed into a game's data).
    pub fn from_bytes(bytes: &[u8]) -> Result<Player, Error> {
        weavecraft_format::from_bytes(bytes).map(Player::new).map_err(|e| Error::Load(e.to_string()))
    }

    pub fn sample_rate(&self) -> u32 {
        self.runner.sample_rate()
    }

    /// Seconds rendered so far.
    pub fn time(&self) -> f64 {
        self.runner.time()
    }

    /// Fills `out` with the next mono samples (every audio output of the patch, summed).
    pub fn render(&mut self, out: &mut [f32]) {
        let mut at = 0;
        while at < out.len() {
            if self.pending.is_empty() {
                self.runner.step();
                self.pending.extend(self.runner.last_block().iter().map(|s| if s.is_finite() { *s } else { 0.0 }));
                if self.pending.is_empty() {
                    // a patch with no audio output plays silence
                    self.pending.extend(std::iter::repeat_n(0.0, BLOCK));
                }
            }
            let n = (out.len() - at).min(self.pending.len());
            for (o, s) in out.iter_mut().skip(at).take(n).zip(self.pending.drain(..n)) {
                *o = s;
            }
            at += n;
        }
    }

    fn node(&self, name: &str) -> Result<(NodeId, &'static weavecraft_nodes::NodeDef), Error> {
        let n = self.doc.graph.all_nodes().into_iter().find(|n| n.name == name).ok_or_else(|| Error::NoNode(name.into()))?;
        let def = weavecraft_nodes::def(&n.kind).ok_or_else(|| Error::NoNode(name.into()))?;
        Ok((n.id, def))
    }

    /// Sets parameter `key` of the node named `node` while it plays (held to its range).
    pub fn set(&mut self, node: &str, key: &str, value: f64) -> Result<(), Error> {
        let (id, def) = self.node(node)?;
        if !def.params.iter().any(|p| p.key == key) {
            return Err(Error::NoParam { node: node.into(), key: key.into() });
        }
        self.runner.set_param_live(id, key, value);
        Ok(())
    }

    /// Every parameter of every node, with its range and current value.
    pub fn params(&self) -> Vec<Param> {
        let mut out = Vec::new();
        for n in self.doc.graph.all_nodes() {
            let Some(def) = weavecraft_nodes::def(&n.kind) else { continue };
            for p in &def.params {
                let value = self.runner.param(n.id, &p.key).unwrap_or(p.default);
                out.push(Param { node: n.name.clone(), key: p.key.clone(), min: p.min, max: p.max, value });
            }
        }
        out
    }

    /// Starts the patch again from the beginning.
    pub fn restart(&mut self) {
        let mut runner = Runner::new(&self.doc, BLOCK);
        runner.set_capture(false);
        self.runner = runner;
        self.pending.clear();
    }
}

/// The most takes a [`Container`] chooses between.
pub const MAX_TAKES: usize = 256;

/// A random playback container: a patch that sounds a little different each time the game plays
/// it. Each [`play`](Container::play) picks a take (at random without repeating the last, in a
/// shuffled round, or in order), nudges the patch's Foley parameters by the take's seed and
/// `spread` the way the batch renderer does, and restarts it, so take `n` here is take `n` of a
/// batch rendered with the same seed and spread.
pub struct Container {
    doc: Document,
    picker: Picker,
    seed: u64,
    spread: f64,
    player: Option<Player>,
    take: Option<usize>,
}

impl std::fmt::Debug for Container {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Container").field("title", &self.doc.title).field("take", &self.take).finish_non_exhaustive()
    }
}

impl Container {
    /// A container over `takes` variations (1 to [`MAX_TAKES`]) of `doc`, `spread` 0 to 1.
    pub fn new(doc: Document, takes: usize, spread: f64, seed: u64, pick: Pick) -> Container {
        let spread = if spread.is_finite() { spread.clamp(0.0, 1.0) } else { 0.0 };
        Container { doc, picker: Picker::new(takes.clamp(1, MAX_TAKES), pick, seed), seed, spread, player: None, take: None }
    }

    /// Picks the next take and starts it from the beginning; returns its number (from 1).
    pub fn play(&mut self) -> usize {
        let take = self.picker.next_take();
        let seed = take_seed(self.seed, take);
        self.player = Some(Player::with_seed(vary(&self.doc, seed, self.spread), seed));
        self.take = Some(take);
        take
    }

    /// The take playing, if one was started.
    pub fn take(&self) -> Option<usize> {
        self.take
    }

    /// Fills `out` with the playing take's next samples, or silence before the first play.
    pub fn render(&mut self, out: &mut [f32]) {
        match self.player.as_mut() {
            Some(p) => p.render(out),
            None => out.fill(0.0),
        }
    }

    /// Sets a parameter on the playing take (see [`Player::set`]).
    pub fn set(&mut self, node: &str, key: &str, value: f64) -> Result<(), Error> {
        match self.player.as_mut() {
            Some(p) => p.set(node, key, value),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_nodes::demos::template;

    fn rms(x: &[f32]) -> f64 {
        (x.iter().map(|s| f64::from(*s) * f64::from(*s)).sum::<f64>() / x.len().max(1) as f64).sqrt()
    }

    #[test]
    fn a_patch_renders_in_any_buffer_size_and_matches_the_offline_render() {
        let doc = template("synth").unwrap();
        let reference = weavecraft_sched::render(&doc, 0.5).audio;
        let mut p = Player::from_bytes(&weavecraft_format::to_bytes(&doc).unwrap()).unwrap();
        let mut got = Vec::new();
        for size in [1usize, 97, 512, 33].iter().cycle() {
            if got.len() >= reference.len() {
                break;
            }
            let mut buf = vec![0.0; *size];
            p.render(&mut buf);
            got.extend(buf);
        }
        got.truncate(reference.len());
        assert!(rms(&got) > 1.0e-3, "the patch is heard");
        assert_eq!(got, reference, "odd buffer sizes give the same sound as the offline render");
    }

    #[test]
    fn game_code_turns_parameters_by_node_name() {
        let doc = template("synth").unwrap();
        let out = doc.graph.nodes().find(|n| n.kind == "audio.out").unwrap().name.clone();
        let mut p = Player::new(doc);
        // whole blocks, so no sound rendered before the change is still waiting to be handed out
        let mut buf = vec![0.0; BLOCK * 200];
        p.render(&mut buf);
        let loud = rms(&buf);
        p.set(&out, "volume", 0.0).unwrap();
        p.render(&mut buf);
        assert!(rms(&buf) < loud * 0.01, "volume 0 silences the patch");
        assert!(p.params().iter().any(|q| q.node == out && q.key == "volume" && q.value == 0.0));
        assert_eq!(p.set("Nothing", "volume", 1.0), Err(Error::NoNode("Nothing".into())));
        assert!(matches!(p.set(&out, "nope", 1.0), Err(Error::NoParam { .. })));
        p.restart();
        assert_eq!(p.time(), 0.0);
    }

    #[test]
    fn broken_patches_are_refused() {
        assert!(matches!(Player::from_bytes(b"not a patch"), Err(Error::Load(_))));
        assert!(Player::open(Path::new("/no/such/file.weave")).is_err());
    }

    #[test]
    fn a_container_plays_a_different_take_each_time_and_matches_the_batch() {
        let doc = template("foley").unwrap();
        let mut c = Container::new(doc.clone(), 4, 0.6, 11, Pick::Random);
        let mut silent = vec![1.0f32; 256];
        c.render(&mut silent);
        assert!(silent.iter().all(|s| *s == 0.0), "silent before the first play");
        let mut heard = Vec::new();
        let mut prev = 0;
        for _ in 0..4 {
            let take = c.play();
            assert!(take != prev && (1..=4).contains(&take));
            prev = take;
            let mut out = vec![0.0f32; 48_000];
            c.render(&mut out);
            heard.push((take, out));
        }
        // two different takes sound different; the same take sounds the same as the batch's
        let (a, b) = (&heard[0], &heard[1]);
        assert!(a.1.iter().zip(&b.1).any(|(x, y)| (x - y).abs() > 1e-4));
        let seed = take_seed(11, a.0);
        let batch = weavecraft_sched::render_seeded(&vary(&doc, seed, 0.6), 1.0, seed);
        let n = 4096.min(batch.audio.len());
        assert!(batch.audio[..n].iter().zip(&a.1[..n]).all(|(x, y)| (x - y).abs() < 1e-4), "take n is the batch's take n");
    }
}
