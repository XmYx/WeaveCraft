//! A parameter's mode, on the parameter itself in the Inspector: a constant, an expression, an
//! export from another node's control output, bound both ways to another parameter, or linked
//! to a source that moves it while the graph runs (an LFO, the beat, an envelope, the output
//! level, an octave band of the sound, a named channel or a MIDI controller).
//!
//! The mode button opens a menu that picks one; the row under the slider edits the link's own
//! settings. Every change is an engine command (`set_link`, `remove_link`, `set_bind`,
//! `remove_bind`), one undo step each, the same commands `weavecraft-cli run` and the agent tools
//! take.

use egui::Ui;
use weavecraft_core::DataKind;
use weavecraft_engine::Command;
use weavecraft_graph::{BAND_HZ, Bind, Document, Link, LinkSource, NodeId, Wave};
use weavecraft_nodes::ParamDef;

use crate::app::WeaveApp;

/// What a parameter is now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Constant,
    Expression,
    Export,
    Bound,
    Linked,
}

impl Mode {
    pub fn label(self) -> String {
        match self {
            Mode::Constant => tl!("Constant"),
            Mode::Expression => tl!("Expression"),
            Mode::Export => tl!("Export"),
            Mode::Bound => tl!("Bound"),
            Mode::Linked => tl!("Linked"),
        }
        .to_string()
    }
}

fn touches(b: &Bind, id: NodeId, key: &str) -> bool {
    (b.node == id && b.key == key) || (b.to_node == id && b.to_key == key)
}

/// The mode of parameter `key` of node `id` in `doc`.
pub fn mode(doc: &Document, id: NodeId, key: &str) -> Mode {
    match doc.extras.link(id, key).map(|l| &l.source) {
        Some(LinkSource::Expr { .. }) => Mode::Expression,
        Some(LinkSource::Node { .. }) => Mode::Export,
        Some(_) => Mode::Linked,
        None if doc.extras.binds.iter().any(|b| touches(b, id, key)) => Mode::Bound,
        None => Mode::Constant,
    }
}

fn wave_label(w: Wave) -> String {
    match w {
        Wave::Sine => tl!("Sine"),
        Wave::Triangle => tl!("Triangle"),
        Wave::Saw => tl!("Saw"),
        Wave::Square => tl!("Square"),
    }
    .to_string()
}

/// The octave band's name, by its centre.
pub fn band_label(band: usize) -> String {
    match BAND_HZ.get(band) {
        Some(hz) if *hz >= 1000.0 => tlf!("Band around {hz} kHz", hz = hz / 1000.0),
        Some(hz) => tlf!("Band around {hz} Hz", hz = hz),
        None => String::new(),
    }
}

fn link(id: NodeId, key: &str, source: LinkSource, depth: f64, replace: bool) -> Command {
    Command::SetLink { link: Link { node: id, key: key.to_string(), source, depth, replace } }
}

/// A bind from `(id, p)` to `(to, q)` that maps one range onto the other.
pub fn range_bind(id: NodeId, p: &ParamDef, to: NodeId, q: &ParamDef) -> Bind {
    let span = p.max - p.min;
    let scale = if span.abs() > 1.0e-12 { (q.max - q.min) / span } else { 1.0 };
    Bind { node: id, key: p.key.clone(), to_node: to, to_key: q.key.clone(), scale, offset: q.min - p.min * scale }
}

/// The mode button for parameter `p` of node `id`: its menu pushes the commands that change the
/// mode, and `learn` asks for MIDI learn.
pub fn button(app: &WeaveApp, ui: &mut Ui, id: NodeId, p: &ParamDef, cmds: &mut Vec<Command>, learn: &mut Option<String>) {
    let doc = app.session.document();
    let now = mode(doc, id, &p.key);
    let key = p.key.as_str();
    let depth = (p.max - p.min) * 0.25;
    let label = tl!(p.label.as_str()).to_string();
    let r = ui.menu_button(now.label(), |ui| {
        if ui.add_enabled(now != Mode::Constant, egui::Button::new(tl!("Constant"))).on_hover_text(tl!("The parameter keeps its own value")).clicked() {
            if doc.extras.link(id, key).is_some() {
                cmds.push(Command::RemoveLink { node: id, key: key.to_string() });
            }
            for b in doc.extras.binds.iter().filter(|b| touches(b, id, key)) {
                cmds.push(Command::RemoveBind { node: b.node, key: b.key.clone(), to_node: b.to_node, to_key: b.to_key.clone() });
            }
            ui.close();
        }
        if ui.button(tl!("Expression")).on_hover_text(tl!("Work the value out from t, beat, bpm, level and base")).clicked() {
            cmds.push(link(id, key, LinkSource::Expr { expr: "base".into() }, 1.0, true));
            ui.close();
        }
        ui.menu_button(tl!("Follow"), |ui| {
            let items = [
                (tl!("LFO"), LinkSource::Lfo { wave: Wave::Sine, rate: 1.0 }),
                (tl!("The beat"), LinkSource::Beat { wave: Wave::Sine, cycles: 1.0 }),
                (tl!("An envelope on the beat"), LinkSource::Envelope { beats: 1.0, decay: 0.3 }),
                (tl!("The output level"), LinkSource::Level),
            ];
            for (name, source) in items {
                if ui.button(name).clicked() {
                    cmds.push(link(id, key, source, depth, false));
                    ui.close();
                }
            }
            ui.menu_button(tl!("An audio band"), |ui| {
                for b in 0..BAND_HZ.len() {
                    if ui.button(band_label(b)).clicked() {
                        cmds.push(link(id, key, LinkSource::Band { band: b as u8 }, depth, false));
                        ui.close();
                    }
                }
            });
            ui.menu_button(tl!("A channel"), |ui| {
                if doc.extras.channels.is_empty() {
                    ui.label(tl!("No channels yet: add one in the Channels panel."));
                }
                for c in &doc.extras.channels {
                    if ui.button(&c.name).clicked() {
                        cmds.push(link(id, key, LinkSource::Channel { channel: c.name.clone() }, 1.0, true));
                        ui.close();
                    }
                }
            });
            if ui.button(tl!("A MIDI controller")).on_hover_text(tl!("Turn a knob or fader on the MIDI input next; the parameter follows it")).clicked() {
                *learn = Some(key.to_string());
                ui.close();
            }
        });
        ui.menu_button(tl!("Export from"), |ui| {
            let mut any = false;
            for n in doc.graph.all_nodes().into_iter().filter(|n| n.id != id) {
                for (port, out) in n.outputs.iter().enumerate().filter(|(_, o)| o.kind == DataKind::Control) {
                    any = true;
                    if ui.button(format!("{} · {}", n.name, tl!(out.name.as_str()))).clicked() {
                        let port = u16::try_from(port).unwrap_or(u16::MAX);
                        cmds.push(link(id, key, LinkSource::Node { node: n.id, port }, 1.0, true));
                        ui.close();
                    }
                }
            }
            if !any {
                ui.label(tl!("No other node has a control output."));
            }
        });
        ui.menu_button(tl!("Bind to"), |ui| {
            let mut any = false;
            for n in doc.graph.all_nodes() {
                let Some(d) = weavecraft_nodes::def(&n.kind) else { continue };
                let others: Vec<&ParamDef> = d.params.iter().filter(|q| q.choices.is_empty() && !(n.id == id && q.key == p.key)).collect();
                if others.is_empty() {
                    continue;
                }
                any = true;
                ui.menu_button(&n.name, |ui| {
                    for q in others {
                        if ui.button(tl!(q.label.as_str())).on_hover_text(tl!("Moving either one moves the other, range onto range")).clicked() {
                            cmds.push(Command::SetBind { bind: range_bind(id, p, n.id, q) });
                            ui.close();
                        }
                    }
                });
            }
            if !any {
                ui.label(tl!("No other parameter to bind to."));
            }
        });
    });
    r.response.on_hover_text(tlf!("{param}: how its value is made", param = label));
}

fn drag(ui: &mut Ui, v: &mut f64, speed: f64, prefix: String) -> bool {
    let r = ui.add(egui::DragValue::new(v).speed(speed).prefix(prefix));
    r.drag_stopped() || (r.changed() && !r.dragged())
}

/// The row under a linked or bound parameter's slider: the link's own settings, or the
/// parameters it is bound to. Nothing for a constant.
pub fn details(app: &WeaveApp, ui: &mut Ui, id: NodeId, p: &ParamDef, cmds: &mut Vec<Command>) {
    let doc = app.session.document();
    let key = p.key.as_str();
    let pal = app.theme.palette(app.light);
    if let Some(l) = doc.extras.link(id, key).cloned() {
        ui.horizontal_wrapped(|ui| {
            ui.add_space(12.0);
            let mut next = l.clone();
            let mut commit = false;
            match &mut next.source {
                LinkSource::Lfo { wave, rate } => {
                    commit |= wave_combo(ui, (id, key), wave);
                    commit |= drag(ui, rate, 0.01, format!("{} ", tl!("Hz")));
                }
                LinkSource::Beat { wave, cycles } => {
                    commit |= wave_combo(ui, (id, key), wave);
                    commit |= drag(ui, cycles, 0.01, format!("{} ", tl!("per beat")));
                }
                LinkSource::Envelope { beats, decay } => {
                    commit |= drag(ui, beats, 0.05, format!("{} ", tl!("every beats")));
                    commit |= drag(ui, decay, 0.01, format!("{} ", tl!("decay s")));
                }
                LinkSource::Band { band } => {
                    let mut b = usize::from(*band);
                    egui::ComboBox::new(("link-band", id.0, key), tl!("Band")).selected_text(band_label(b)).show_ui(ui, |ui| {
                        for k in 0..BAND_HZ.len() {
                            if ui.selectable_value(&mut b, k, band_label(k)).clicked() {
                                commit = true;
                            }
                        }
                    });
                    *band = u8::try_from(b.min(BAND_HZ.len() - 1)).unwrap_or(0);
                }
                LinkSource::Expr { expr } => {
                    // the text lives in egui's memory while it is typed; leaving the field is one step
                    let mem = ui.make_persistent_id(("link-expr", id.0, key));
                    let mut buf = ui.data_mut(|d| d.get_temp::<String>(mem)).unwrap_or_else(|| expr.clone());
                    let name = ui.label(tl!("Expression")).id;
                    let r = ui.add(egui::TextEdit::singleline(&mut buf).code_editor().desired_width(180.0)).labelled_by(name);
                    if r.lost_focus() {
                        ui.data_mut(|d| d.remove::<String>(mem));
                        if buf != *expr {
                            *expr = buf;
                            commit = true;
                        }
                    } else if r.has_focus() || r.changed() {
                        ui.data_mut(|d| d.insert_temp(mem, buf));
                    }
                }
                LinkSource::Level => {
                    ui.label(egui::RichText::new(tl!("Follows the output level")).color(pal.weak));
                }
                LinkSource::Channel { channel } => {
                    ui.label(egui::RichText::new(tlf!("Follows channel {name}", name = channel)).color(pal.weak));
                }
                LinkSource::MidiController { channel, number } => {
                    let text = if *channel == 0 {
                        tlf!("Follows MIDI controller {number}", number = number)
                    } else {
                        tlf!("Follows MIDI controller {number} on channel {channel}", number = number, channel = channel)
                    };
                    ui.label(egui::RichText::new(text).color(pal.weak));
                }
                LinkSource::Node { node, port } => {
                    let from = doc.graph.node(*node).map_or_else(|| tl!("a node that is gone").to_string(), |n| n.name.clone());
                    ui.label(egui::RichText::new(tlf!("From {node}, output {port}", node = from, port = u32::from(*port) + 1)).color(pal.weak));
                }
            }
            let fixed = matches!(l.source, LinkSource::Expr { .. } | LinkSource::Node { .. } | LinkSource::Channel { .. } | LinkSource::MidiController { .. });
            if !fixed {
                let mut replace = next.replace;
                let c =
                    ui.checkbox(&mut replace, tl!("Replace")).on_hover_text(tl!("Set the parameter across its range instead of moving it from its own value"));
                if c.changed() {
                    next.replace = replace;
                    commit = true;
                }
                if !next.replace {
                    commit |= drag(ui, &mut next.depth, (p.max - p.min).abs().max(1.0e-6) / 200.0, format!("{} ", tl!("depth")));
                }
            }
            if commit && next != l {
                cmds.push(Command::SetLink { link: next });
            }
        });
    }
    for b in doc.extras.binds.iter().filter(|b| touches(b, id, key)) {
        let (other, other_key) = if b.node == id && b.key == key { (b.to_node, b.to_key.as_str()) } else { (b.node, b.key.as_str()) };
        let name = doc.graph.node(other).map_or_else(|| tl!("a node that is gone").to_string(), |n| n.name.clone());
        let label = doc
            .graph
            .node(other)
            .and_then(|n| weavecraft_nodes::def(&n.kind))
            .and_then(|d| d.params.iter().find(|q| q.key == other_key))
            .map_or_else(|| other_key.to_string(), |q| tl!(q.label.as_str()).to_string());
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(egui::RichText::new(tlf!("Bound to {node} · {param}", node = name, param = label)).color(pal.weak));
            if ui.small_button(tl!("Unbind")).clicked() {
                cmds.push(Command::RemoveBind { node: b.node, key: b.key.clone(), to_node: b.to_node, to_key: b.to_key.clone() });
            }
        });
    }
}

fn wave_combo(ui: &mut Ui, salt: (NodeId, &str), wave: &mut Wave) -> bool {
    let mut changed = false;
    egui::ComboBox::new(("link-wave", salt.0.0, salt.1), tl!("Wave")).selected_text(wave_label(*wave)).show_ui(ui, |ui| {
        for w in [Wave::Sine, Wave::Triangle, Wave::Saw, Wave::Square] {
            if ui.selectable_value(wave, w, wave_label(w)).clicked() {
                changed = true;
            }
        }
    });
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_bind_puts_the_ends_of_one_range_on_the_other() {
        let def = |key: &str, min: f64, max: f64| ParamDef { key: key.into(), label: key.into(), default: min, min, max, choices: vec![], log: false };
        let (p, q) = (def("a", 0.0, 1.0), def("b", 20.0, 220.0));
        let x = weavecraft_graph::Extras { binds: vec![range_bind(NodeId(1), &p, NodeId(2), &q)], ..Default::default() };
        let at = |v: f64| x.bound(NodeId(1), "a", v).first().map(|t| t.2).unwrap();
        assert!((at(0.0) - 20.0).abs() < 1e-9 && (at(1.0) - 220.0).abs() < 1e-9, "the ends meet the ends");
        let flat = range_bind(NodeId(1), &def("c", 3.0, 3.0), NodeId(2), &q);
        assert!(flat.scale.is_finite() && flat.offset.is_finite(), "an empty range does not divide by zero");
    }
}
