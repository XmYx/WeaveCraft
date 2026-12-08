//! Ready-made documents that show each workspace's nodes working together, for File ▸ New from
//! Template, `weavecraft-cli new --template` and the scheduler's end-to-end tests.

use weavecraft_core::Workspace;
use weavecraft_graph::{Document, Edge, GraphError, NodeId, Socket};

/// One template: its id, title, workspace and what it shows.
#[derive(Clone, Copy, Debug)]
pub struct Template {
    pub id: &'static str,
    pub title: &'static str,
    pub workspace: Workspace,
    pub about: &'static str,
}

pub const TEMPLATES: &[Template] = &[
    Template {
        id: "synth",
        title: "Step Synth",
        workspace: Workspace::Live,
        about: "A sequencer plays the poly synth through a swept filter and an echo; a scope shows the sound.",
    },
    Template {
        id: "visuals",
        title: "Audio-Reactive Visuals",
        workspace: Workspace::Live,
        about: "A drone's loudness sizes a circle over moving noise, with feedback trails.",
    },
    Template {
        id: "foley",
        title: "Bouncing Ball",
        workspace: Workspace::Foley,
        about: "A physics ball's contacts strike a metal impact model through a reverb; the picture follows the ball.",
    },
    Template {
        id: "splat",
        title: "Splat Orbit",
        workspace: Workspace::Splat,
        about: "A splat cloud turns, is cleaned of floaters and is rendered, over a wind bed.",
    },
    Template {
        id: "track",
        title: "Tracked Pitch",
        workspace: Workspace::Track,
        about: "A point tracker follows a moving circle, and its position plays an oscillator.",
    },
    Template {
        id: "solve",
        title: "Camera Solve",
        workspace: Workspace::Track,
        about: "A bumpy sheet of points turns in front of the camera; Auto Track follows it and the Camera Solve recovers the camera and draws the solve over the picture.",
    },
    Template {
        id: "spectral",
        title: "Spectral Clean-up",
        workspace: Workspace::Spectral,
        about: "A noisy tone is cleaned by the spectral gate; its pitch and spectrum are shown.",
    },
];

/// Builds documents by node type and port name.
struct Builder {
    doc: Document,
}

impl Builder {
    fn new(title: &str, ws: Workspace) -> Builder {
        let mut doc = Document::new(title);
        doc.workspace = ws;
        Builder { doc }
    }

    /// Adds a node of `kind` at column `col`, row `row`, with some parameters set.
    fn add(&mut self, kind: &str, col: f32, row: f32, params: &[(&str, f64)]) -> Result<NodeId, GraphError> {
        // five columns to a band, so a template fits a graph panel without scrolling
        let band = (col / 5.0).floor();
        let x = (col - band * 5.0) * 200.0;
        let y = (row + band * 3.0) * 130.0;
        let mut spec = crate::spec(kind, [x, y]).ok_or(GraphError::Invalid("node type"))?;
        for (k, v) in params {
            spec.params.insert((*k).to_string(), *v);
        }
        self.doc.graph.add_node(spec)
    }

    fn port(&self, id: NodeId, name: &str, input: bool) -> Result<u16, GraphError> {
        let node = self.doc.graph.node(id).ok_or(GraphError::NoNode(id))?;
        let ports = if input { &node.inputs } else { &node.outputs };
        let at = ports.iter().position(|p| p.name == name).ok_or(GraphError::Invalid("port name"))?;
        u16::try_from(at).map_err(|_| GraphError::Invalid("port index"))
    }

    /// Wires `from`'s output `out` to `to`'s input `inp`.
    fn wire(&mut self, from: NodeId, out: &str, to: NodeId, inp: &str) -> Result<(), GraphError> {
        let e = Edge { from: Socket { node: from, port: self.port(from, out, false)? }, to: Socket { node: to, port: self.port(to, inp, true)? } };
        self.doc.graph.connect(e)
    }
}

/// The template document `id`, or `None` for an unknown id.
pub fn template(id: &str) -> Option<Document> {
    let t = TEMPLATES.iter().find(|t| t.id == id)?;
    build(t).ok()
}

fn build(t: &Template) -> Result<Document, GraphError> {
    let mut b = Builder::new(t.title, t.workspace);
    match t.id {
        "synth" => {
            let clock = b.add("events.metro", 0.0, 0.0, &[("beats", 0.5)])?;
            let seq = b.add("events.sequencer", 1.0, 0.0, &[])?;
            let notes = b.add("midi.notes", 2.0, 0.0, &[("length", 0.18)])?;
            let synth = b.add("midi.synth", 3.0, 0.0, &[])?;
            let lfo = b.add("control.lfo", 2.0, 1.0, &[("rate", 0.15), ("depth", 1500.0), ("offset", 2000.0)])?;
            let filter = b.add("audio.filter", 4.0, 0.0, &[("q", 3.0)])?;
            let echo = b.add("audio.delay", 5.0, 0.0, &[("time", 0.375)])?;
            let out = b.add("audio.out", 6.0, 0.0, &[])?;
            let scope = b.add("texture.scope", 6.0, 1.0, &[])?;
            let view = b.add("texture.out", 7.0, 1.0, &[])?;
            b.wire(clock, "trigger", seq, "trigger")?;
            b.wire(seq, "note", notes, "note")?;
            b.wire(seq, "trigger", notes, "trigger")?;
            b.wire(notes, "midi", synth, "midi")?;
            b.wire(synth, "out", filter, "in")?;
            b.wire(lfo, "value", filter, "cutoff")?;
            b.wire(filter, "out", echo, "in")?;
            b.wire(echo, "out", out, "in")?;
            b.wire(echo, "out", scope, "audio")?;
            b.wire(scope, "out", view, "in")?;
            // the template's Perform panel: the hands-on controls of the patch
            let control = |node: NodeId, key: &str, label: &str| weavecraft_graph::PerformControl {
                source: weavecraft_graph::PerformSource::Param { node, key: key.to_string() },
                label: label.to_string(),
                style: weavecraft_graph::extras::PerformStyle::Fader,
                y: None,
            };
            b.doc.extras.perform = vec![
                control(filter, "q", "Resonance"),
                control(echo, "feedback", "Echo Feedback"),
                control(echo, "mix", "Echo Mix"),
                control(clock, "beats", "Step Length"),
            ];
        }
        "visuals" => {
            let osc = b.add("audio.osc", 0.0, 0.0, &[("wave", 2.0), ("freq", 55.0), ("amp", 0.4)])?;
            let swell = b.add("control.lfo", 0.0, 1.0, &[("rate", 0.25), ("depth", 0.5), ("offset", 0.5)])?;
            let gain = b.add("audio.gain", 1.0, 0.0, &[])?;
            let out = b.add("audio.out", 2.0, 0.0, &[])?;
            let level = b.add("audio.level", 2.0, 1.0, &[])?;
            let map = b.add("control.map", 3.0, 1.0, &[("in_max", 0.3), ("out_min", 0.08), ("out_max", 0.4)])?;
            let noise = b.add("texture.noise", 3.0, 2.0, &[])?;
            let tint = b.add("texture.levels", 4.0, 2.0, &[("hue", 120.0), ("saturation", 2.0), ("contrast", 1.4)])?;
            let dot = b.add("texture.shape", 4.0, 1.0, &[])?;
            let blend = b.add("texture.blend", 5.0, 1.0, &[])?;
            let trails = b.add("texture.feedback", 6.0, 1.0, &[])?;
            let view = b.add("texture.out", 7.0, 1.0, &[])?;
            b.wire(osc, "out", gain, "in")?;
            b.wire(swell, "value", gain, "gain")?;
            b.wire(gain, "out", out, "in")?;
            b.wire(gain, "out", level, "in")?;
            b.wire(level, "rms", map, "in")?;
            b.wire(map, "out", dot, "radius")?;
            b.wire(noise, "out", tint, "in")?;
            b.wire(tint, "out", blend, "a")?;
            b.wire(dot, "out", blend, "b")?;
            b.wire(blend, "out", trails, "in")?;
            b.wire(trails, "out", view, "in")?;
        }
        "foley" => {
            let ball = b.add("physics.bounce", 0.0, 0.0, &[])?;
            let hit = b.add("foley.impact", 1.0, 0.0, &[("material", 1.0), ("pitch", 520.0)])?;
            let verb = b.add("fx.reverb", 2.0, 0.0, &[])?;
            let out = b.add("audio.out", 3.0, 0.0, &[])?;
            let y = b.add("control.map", 1.0, 1.0, &[("in_max", 1.5), ("out_min", 0.85), ("out_max", 0.15)])?;
            let bg = b.add("texture.gradient", 1.0, 2.0, &[("shape", 1.0)])?;
            let dot = b.add("texture.shape", 2.0, 1.0, &[("radius", 0.08), ("r", 0.8), ("g", 0.85), ("b", 0.9)])?;
            let blend = b.add("texture.blend", 3.0, 1.0, &[])?;
            let view = b.add("texture.out", 4.0, 1.0, &[])?;
            b.wire(ball, "contact", hit, "trigger")?;
            b.wire(hit, "out", verb, "in")?;
            b.wire(verb, "out", out, "in")?;
            b.wire(ball, "height", y, "in")?;
            b.wire(y, "out", dot, "y")?;
            b.wire(bg, "out", blend, "a")?;
            b.wire(dot, "out", blend, "b")?;
            b.wire(blend, "out", view, "in")?;
        }
        "splat" => {
            let cloud = b.add("splat.blob", 0.0, 0.0, &[("count", 4000.0)])?;
            let spin = b.add("control.lfo", 0.0, 1.0, &[("wave", 2.0), ("rate", 0.05), ("depth", 180.0), ("offset", 180.0)])?;
            let turn = b.add("splat.transform", 1.0, 0.0, &[])?;
            let clean = b.add("splat.clean", 2.0, 0.0, &[])?;
            let render = b.add("splat.render", 3.0, 0.0, &[])?;
            let view = b.add("texture.out", 4.0, 0.0, &[])?;
            let wind = b.add("foley.wind", 3.0, 1.0, &[("strength", 0.35)])?;
            let out = b.add("audio.out", 4.0, 1.0, &[])?;
            b.wire(cloud, "splats", turn, "splats")?;
            b.wire(spin, "value", turn, "spin")?;
            b.wire(turn, "splats", clean, "splats")?;
            b.wire(clean, "splats", render, "splats")?;
            b.wire(render, "out", view, "in")?;
            b.wire(wind, "out", out, "in")?;
        }
        "track" => {
            let lx = b.add("control.lfo", 0.0, 0.0, &[("rate", 0.25), ("depth", 0.25), ("offset", 0.5)])?;
            let ly = b.add("control.lfo", 0.0, 1.0, &[("rate", 0.4), ("depth", 0.2), ("offset", 0.5)])?;
            let bg = b.add("texture.noise", 1.0, 2.0, &[("scale", 12.0), ("speed", 0.0)])?;
            let dim = b.add("texture.levels", 2.0, 2.0, &[("contrast", 0.4), ("brightness", -0.2)])?;
            let dot = b.add("texture.shape", 1.0, 0.0, &[("radius", 0.06), ("soft", 0.005), ("r", 1.0), ("g", 1.0), ("b", 1.0)])?;
            let blend = b.add("texture.blend", 3.0, 1.0, &[])?;
            let follow = b.add("track.follow", 4.0, 0.0, &[("search", 24.0), ("patch", 15.0)])?;
            let overlay = b.add("track.overlay", 5.0, 1.0, &[])?;
            let view = b.add("texture.out", 6.0, 1.0, &[])?;
            let pitch = b.add("control.map", 5.0, 0.0, &[("out_min", 200.0), ("out_max", 800.0)])?;
            let osc = b.add("audio.osc", 6.0, 0.0, &[("wave", 3.0), ("amp", 0.25)])?;
            let out = b.add("audio.out", 7.0, 0.0, &[])?;
            b.wire(lx, "value", dot, "x")?;
            b.wire(ly, "value", dot, "y")?;
            b.wire(bg, "out", dim, "in")?;
            b.wire(dim, "out", blend, "a")?;
            b.wire(dot, "out", blend, "b")?;
            b.wire(blend, "out", follow, "in")?;
            b.wire(blend, "out", overlay, "in")?;
            b.wire(follow, "tracks", overlay, "tracks")?;
            b.wire(overlay, "out", view, "in")?;
            b.wire(follow, "x", pitch, "in")?;
            b.wire(pitch, "out", osc, "freq")?;
            b.wire(osc, "out", out, "in")?;
        }
        "solve" => {
            let sheet = b.add("geometry.grid", 0.0, 0.0, &[("cols", 14.0), ("rows", 10.0), ("size", 3.0)])?;
            let face = b.add("geometry.transform", 1.0, 0.0, &[("rx", 90.0), ("tz", 1.5)])?;
            let bumps = b.add("geometry.noise", 2.0, 0.0, &[("amount", 0.6), ("scale", 1.5), ("speed", 0.0)])?;
            let swing = b.add("control.lfo", 2.0, 1.0, &[("rate", 0.5), ("depth", 20.0), ("offset", 0.0)])?;
            let turn = b.add("geometry.transform", 3.0, 0.0, &[])?;
            let render = b.add("geometry.render", 4.0, 0.0, &[("distance", 4.0), ("fov", 50.0), ("size", 3.0)])?;
            let auto = b.add("track.auto", 5.0, 0.0, &[("count", 120.0), ("spacing", 8.0), ("budget", 0.0)])?;
            let solve = b.add("track.solve", 6.0, 0.0, &[("frames", 90.0), ("fov", 79.0)])?;
            let view = b.add("texture.out", 7.0, 0.0, &[])?;
            let pitch = b.add("control.map", 6.0, 1.0, &[("in_min", 0.0), ("in_max", 120.0), ("out_min", 180.0), ("out_max", 360.0)])?;
            let osc = b.add("audio.osc", 7.0, 1.0, &[("wave", 0.0), ("amp", 0.1)])?;
            let out = b.add("audio.out", 8.0, 1.0, &[])?;
            b.wire(sheet, "points", face, "points")?;
            b.wire(face, "points", bumps, "points")?;
            b.wire(bumps, "points", turn, "points")?;
            b.wire(swing, "value", turn, "spin")?;
            b.wire(turn, "points", render, "points")?;
            b.wire(render, "out", auto, "in")?;
            b.wire(auto, "tracks", solve, "tracks")?;
            b.wire(render, "out", solve, "in")?;
            b.wire(solve, "overlay", view, "in")?;
            b.wire(auto, "count", pitch, "in")?;
            b.wire(pitch, "out", osc, "freq")?;
            b.wire(osc, "out", out, "in")?;
        }
        "spectral" => {
            let tone = b.add("audio.osc", 0.0, 0.0, &[("wave", 2.0), ("freq", 220.0), ("amp", 0.3)])?;
            let hiss = b.add("audio.noise", 0.0, 1.0, &[("amp", 0.02)])?;
            let mix = b.add("audio.mix", 1.0, 0.0, &[])?;
            let gate = b.add("spectral.gate", 2.0, 0.0, &[("threshold", -40.0), ("reduction", -40.0)])?;
            let out = b.add("audio.out", 3.0, 0.0, &[])?;
            let pitch = b.add("spectral.pitch", 2.0, 1.0, &[])?;
            let text = b.add("data.text", 3.0, 1.0, &[("digits", 1.0)])?;
            let analyse = b.add("spectral.analyze", 3.0, 2.0, &[])?;
            let bars = b.add("texture.spectrum", 4.0, 2.0, &[])?;
            let view = b.add("texture.out", 5.0, 2.0, &[])?;
            b.wire(tone, "out", mix, "a")?;
            b.wire(hiss, "out", mix, "b")?;
            b.wire(mix, "out", gate, "in")?;
            b.wire(gate, "out", out, "in")?;
            b.wire(mix, "out", pitch, "in")?;
            b.wire(pitch, "freq", text, "value")?;
            b.wire(gate, "out", analyse, "in")?;
            b.wire(analyse, "spectrum", bars, "spectrum")?;
            b.wire(bars, "out", view, "in")?;
        }
        _ => return Err(GraphError::Invalid("template")),
    }
    Ok(b.doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_template_builds() {
        for t in TEMPLATES {
            let d = template(t.id).unwrap_or_else(|| panic!("{}", t.id));
            assert!(d.graph.node_count() >= 6, "{}", t.id);
            assert_eq!(d.workspace, t.workspace);
            // and survives the file checks
            assert!(d.sanitized().is_ok(), "{}", t.id);
        }
        assert!(template("nope").is_none());
    }
}
