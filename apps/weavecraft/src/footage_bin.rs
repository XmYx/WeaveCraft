//! The Track workspace's footage bin, the chain editor and the chain strip.
//!
//! **The bin** (a column beside the footage, opened from the footage strip) lists the shot's
//! footage: a field and **Add to Bin** read a folder of numbered pictures, a `####` name or a
//! movie, and each clip shows a thumbnail, its frames, rate, size and camera, with buttons to
//! move it up or down, put it in the chain or take it out of the bin.
//!
//! **The chain** below it plays clips one after the other: each entry has its own in and out
//! frame (a clip may be used more than once), says whether it continues the shot before it
//! (trackers carry on) or starts a new one (trackers start over), and can be moved, copied or
//! taken out. What would stop the solve (a clip of another size on the same camera) is listed in
//! words. **Use Chain** puts a Footage Chain node in the graph and wires it to the output, the
//! trackers and the camera solve.
//!
//! **The chain strip** under the footage spans the whole chain, clip by clip, with the run's
//! place in it. While the graph is stopped, clicking or dragging it (or the arrow keys, Home,
//! End, Page Up and Page Down once it has the keyboard) shows that frame of the chain.
//!
//! Every change to the bin or the chain is one engine command, so one undo step.

use std::collections::BTreeMap;

use egui::{Color32, Rect, Sense, Stroke, TextureHandle, Ui, pos2, vec2};
use weavecraft_engine::{Applied, Command};
use weavecraft_graph::footage::MAX_CAMERAS;
use weavecraft_graph::{ChainEntry, Edge, Footage, NodeId, Socket};
use weavecraft_nodes::footage as chain_node;

use crate::app::WeaveApp;

/// The widest thumbnail kept, in pixels.
const THUMB: u32 = 96;

/// What the bin remembers between frames.
#[derive(Default)]
pub struct BinUi {
    /// The bin column is shown.
    pub open: bool,
    /// The Add to Bin field.
    pub path: String,
    /// Thumbnails by clip path; `None` when the first frame could not be read.
    thumbs: BTreeMap<String, Option<TextureHandle>>,
    /// The chain frame shown while the graph is stopped.
    pub scrub: Option<u64>,
    /// The picture of that frame.
    scrub_tex: Option<(u64, TextureHandle, egui::Vec2)>,
}

/// A small copy of `img` for a thumbnail, at most [`THUMB`] wide.
fn small(img: &weavecraft_nodes::Image) -> egui::ColorImage {
    let step = img.width.div_ceil(THUMB).max(1) as usize;
    let (w, h) = ((img.width as usize / step).max(1), (img.height as usize / step).max(1));
    let rgba = img.to_rgba8();
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let i = ((y * step) * img.width as usize + x * step) * 4;
            out.extend_from_slice(rgba.get(i..i + 4).unwrap_or(&[0, 0, 0, 255]));
        }
    }
    egui::ColorImage::from_rgba_unmultiplied([w, h], &out)
}

/// One frame number field shown counting from 1, committed when the drag ends or the field
/// loses the keyboard (so one edit is one undo step). Returns the new 0-based frame.
fn frame_field(ui: &mut Ui, salt: (&str, usize), label: &str, value: u32, frames: u32) -> Option<u32> {
    let mem = ui.make_persistent_id(salt);
    let mut v = ui.data(|d| d.get_temp::<u32>(mem)).unwrap_or(value.saturating_add(1));
    let name = ui.label(label).id;
    let r = ui.add(egui::DragValue::new(&mut v).range(1..=frames.max(1)).speed(0.25)).labelled_by(name);
    if r.drag_stopped() || r.lost_focus() {
        ui.data_mut(|d| d.remove::<u32>(mem));
        let v = v.saturating_sub(1);
        return (v != value).then_some(v);
    }
    if r.dragged() || r.has_focus() || r.changed() {
        ui.data_mut(|d| d.insert_temp(mem, v));
    }
    None
}

impl WeaveApp {
    /// Reads the footage at `spec` and adds it to the bin under a name of its own (one undo
    /// step). Footage that cannot be read changes nothing and says why.
    pub fn add_footage(&mut self, spec: &str) -> bool {
        let spec = spec.trim();
        if spec.is_empty() {
            self.status = tl!("Type the path of the footage").to_string();
            return false;
        }
        let mut clip = match chain_node::probe(spec) {
            Ok(c) => c,
            Err(e) => {
                self.status = tlf!("Footage not added: {error}", error = e);
                return false;
            }
        };
        clip.name = self.session.document().extras.footage.unique_name(&clip.name);
        let (name, frames) = (clip.name.clone(), clip.frames);
        if self.apply(Command::AddFootage { clip }).is_none() {
            return false;
        }
        self.status = tlf!("Added {name} to the bin: {frames} frames", name = name, frames = frames);
        true
    }

    /// Replaces the chain (one undo step).
    pub fn set_chain(&mut self, chain: Vec<ChainEntry>) {
        self.apply(Command::SetFootageChain { chain });
    }

    /// Puts the whole of bin clip `name` at the end of the chain.
    pub fn chain_append(&mut self, name: &str) {
        let mut chain = self.session.document().extras.footage.chain.clone();
        chain.push(ChainEntry { clip: name.to_string(), start: 0, end: u32::MAX, continues: false });
        self.set_chain(chain);
    }

    /// The graph's Footage Chain node, if there is one.
    pub fn chain_node(&self) -> Option<NodeId> {
        self.session.document().graph.nodes().find(|n| n.kind == chain_node::KIND).map(|n| n.id)
    }

    /// Plays the chain in the graph: a Footage Chain node (added when there is none) at the first
    /// clip's rate, wired to the Texture Out and every tracker's picture input that is free or
    /// fed by a single-footage node, to each Auto Track's `cut` and to the Camera Solve's
    /// `camera`; the solve's shot length becomes the chain's. Each change is one undo step.
    pub fn use_chain(&mut self) {
        let footage = self.session.document().extras.footage.clone();
        let segments = footage.segments();
        let Some(first) = segments.first() else {
            self.status = tl!("Put clips in the chain first").to_string();
            return;
        };
        let length = footage.len();
        let source = match self.chain_node() {
            Some(id) => id,
            None => {
                let pos = self.graph.next_pos(self.session.document().graph.node_count());
                let Some(node) = weavecraft_nodes::spec(chain_node::KIND, pos) else { return };
                let Some(Applied::Node(id)) = self.apply(Command::AddNode { node }) else { return };
                id
            }
        };
        let fps = first.fps;
        if self.session.document().graph.node(source).and_then(|n| n.params.get("fps")).is_none_or(|v| (v - fps).abs() > 1e-9) {
            self.apply(Command::SetParam { id: source, key: "fps".into(), value: Some(fps) });
        }
        if !self.session.document().graph.nodes().any(|n| n.kind == "texture.out") {
            let pos = self.graph.next_pos(self.session.document().graph.node_count());
            if let Some(node) = weavecraft_nodes::spec("texture.out", pos) {
                self.apply(Command::AddNode { node });
            }
        }
        // (input to feed, output it takes, the wire it replaces)
        let mut wires: Vec<(Socket, u16, Option<Edge>)> = Vec::new();
        let mut solve: Option<NodeId> = None;
        {
            let g = &self.session.document().graph;
            let feeding = |node: NodeId, port: usize| g.edges().iter().find(|e| e.to.node == node && usize::from(e.to.port) == port).copied();
            let single = |e: &Edge| g.node(e.from.node).is_some_and(|n| n.kind == "texture.sequence" || n.kind == "texture.movie");
            for n in g.nodes().filter(|n| n.id != source) {
                let tracker = weavecraft_nodes::def(&n.kind).is_some_and(|d| d.family == weavecraft_nodes::Family::Track);
                let mut want: Vec<(usize, u16)> = Vec::new();
                if (n.kind == "texture.out" || tracker)
                    && let Some(p) = n.inputs.iter().position(|p| p.kind == weavecraft_core::DataKind::Texture)
                {
                    want.push((p, chain_node::OUT));
                }
                if n.kind == "track.auto"
                    && let Some(p) = n.inputs.iter().position(|p| p.name == "cut")
                {
                    want.push((p, chain_node::CUT));
                }
                if n.kind == "track.solve" {
                    solve = Some(n.id);
                    if let Some(p) = n.inputs.iter().position(|p| p.name == "camera") {
                        want.push((p, chain_node::CAMERA));
                    }
                }
                for (port, from) in want {
                    let Ok(to) = u16::try_from(port) else { continue };
                    match feeding(n.id, port) {
                        None => wires.push((Socket { node: n.id, port: to }, from, None)),
                        Some(e) if single(&e) && from == chain_node::OUT => wires.push((Socket { node: n.id, port: to }, from, Some(e))),
                        Some(_) => {}
                    }
                }
            }
        }
        let mut wired = 0;
        for (to, from, old) in wires {
            if let Some(edge) = old {
                self.apply(Command::Disconnect { edge });
            }
            if self.apply(Command::Connect { edge: Edge { from: Socket { node: source, port: from }, to } }).is_some() {
                wired += 1;
            }
        }
        if let Some(id) = solve {
            let shot = (length as f64).clamp(4.0, 5000.0);
            if self.session.document().graph.node(id).and_then(|n| n.params.get("frames")).is_none_or(|v| (v - shot).abs() > 0.5) {
                self.apply(Command::SetParam { id, key: "frames".into(), value: Some(shot) });
            }
        }
        self.selected = Some(source);
        self.status = tlf!(
            "Footage chain in use: {frames} frames from {clips} clips, wired to {count} inputs. Press Play to run it.",
            frames = length,
            clips = segments.len(),
            count = wired
        );
    }

    /// Where the run is in the chain: the Footage Chain node's frame, if it shows one.
    pub fn chain_frame(&self) -> Option<u64> {
        let f = self.runner.output(self.chain_node()?, 1)?.control()?;
        (f.is_finite() && f >= 0.0).then_some(f as u64)
    }
}

/// The thumbnail of `path`, read on the first call that has time for it (one per frame).
fn thumb(app: &mut WeaveApp, ctx: &egui::Context, path: &str, kind: weavecraft_graph::ClipKind, budget: &mut bool) -> Option<TextureHandle> {
    if let Some(t) = app.ui.track.bin.thumbs.get(path) {
        return t.clone();
    }
    if !*budget {
        ctx.request_repaint();
        return None;
    }
    *budget = false;
    let tex = chain_node::frame(path, kind, 0).ok().map(|img| ctx.load_texture(format!("weavecraft-thumb-{path}"), small(&img), egui::TextureOptions::LINEAR));
    if app.ui.track.bin.thumbs.len() > weavecraft_graph::footage::MAX_CLIPS * 2 {
        app.ui.track.bin.thumbs.clear();
    }
    app.ui.track.bin.thumbs.insert(path.to_string(), tex.clone());
    tex
}

/// The bin and the chain editor.
pub fn bin(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let footage = app.session.document().extras.footage.clone();
    let mut cmds: Vec<Command> = Vec::new();
    let mut add = false;
    let mut append: Option<String> = None;
    let mut use_chain = false;
    ui.label(egui::RichText::new(tl!("Footage Bin")).strong().color(pal.text));
    ui.label(egui::RichText::new(tl!("Folders of numbered pictures, names with #### for the number, or .mov and .mp4 movies.")).color(pal.weak));
    ui.horizontal(|ui| {
        let l = ui.label(tl!("Footage")).id;
        let width = (ui.available_width() - 170.0).max(60.0);
        let field = ui.add(egui::TextEdit::singleline(&mut app.ui.track.bin.path).hint_text(tl!("Path to the footage")).desired_width(width)).labelled_by(l);
        crate::browse::button(ui, "bin-footage", crate::browse::Pick::Open, &mut app.ui.track.bin.path);
        let typed = !app.ui.track.bin.path.trim().is_empty();
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if ui.add_enabled(typed, egui::Button::new(tl!("Add to Bin"))).clicked() || (enter && typed) {
            add = true;
        }
    });
    let mut budget = true;
    egui::ScrollArea::vertical().id_salt("footage-bin").auto_shrink([false, false]).show(ui, |ui| {
        if footage.clips.is_empty() {
            ui.label(egui::RichText::new(tl!("The bin is empty. Add footage above.")).color(pal.weak));
        }
        let n = footage.clips.len();
        for (k, c) in footage.clips.iter().enumerate() {
            ui.push_id(("bin-clip", k), |ui| {
                ui.separator();
                ui.horizontal(|ui| {
                    let tex = thumb(app, ui.ctx(), &c.path, c.kind, &mut budget);
                    let size = vec2(64.0, 36.0);
                    match tex {
                        Some(t) => {
                            let ts = t.size_vec2();
                            let s = (size.x / ts.x.max(1.0)).min(size.y / ts.y.max(1.0));
                            ui.add(egui::Image::new((t.id(), ts * s)).alt_text(tlf!("First frame of {clip}", clip = c.name)));
                        }
                        None => {
                            let (r, _) = ui.allocate_exact_size(size, Sense::hover());
                            ui.painter().rect_filled(r, 3.0, pal.sunken);
                        }
                    }
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new(c.name.as_str()).strong().color(pal.text)).on_hover_text(c.path.as_str());
                        let fps = format!("{:.3}", c.fps).trim_end_matches('0').trim_end_matches('.').to_string();
                        let facts = tlf!("{frames} frames · {fps} fps · {w}×{h}", frames = c.frames, fps = fps, w = c.width, h = c.height);
                        ui.label(egui::RichText::new(facts).color(pal.weak));
                    });
                });
                ui.horizontal_wrapped(|ui| {
                    let l = ui.label(tl!("Camera")).id;
                    let mut cam = c.camera + 1;
                    let r = ui.add(egui::DragValue::new(&mut cam).range(1..=MAX_CAMERAS)).labelled_by(l);
                    if (r.drag_stopped() || r.lost_focus() || (r.changed() && !r.dragged())) && cam != c.camera + 1 {
                        cmds.push(Command::SetFootageCamera { name: c.name.clone(), camera: cam.saturating_sub(1) });
                    }
                    if ui.button(tl!("Add to Chain")).on_hover_text(tl!("Puts the whole clip at the end of the chain")).clicked() {
                        append = Some(c.name.clone());
                    }
                    if ui.add_enabled(k > 0, egui::Button::new(tl!("Move Up"))).clicked() {
                        cmds.push(Command::MoveFootage { from: k, to: k - 1 });
                    }
                    if ui.add_enabled(k + 1 < n, egui::Button::new(tl!("Move Down"))).clicked() {
                        cmds.push(Command::MoveFootage { from: k, to: k + 1 });
                    }
                    if ui.button(tl!("Remove from Bin")).on_hover_text(tl!("Takes the clip out of the bin and out of the chain")).clicked() {
                        cmds.push(Command::RemoveFootage { name: c.name.clone() });
                    }
                });
            });
        }
        ui.add_space(8.0);
        ui.label(egui::RichText::new(tl!("Chain")).strong().color(pal.text));
        let total = footage.len();
        ui.label(egui::RichText::new(tlf!("{entries} entries, {frames} frames", entries = footage.chain.len(), frames = total)).color(pal.weak));
        if let Some(c) = chain_editor(ui, &footage) {
            cmds.push(Command::SetFootageChain { chain: c });
        }
        for p in footage.problems() {
            // marked in words, not by colour alone
            ui.label(egui::RichText::new(tlf!("Problem: {problem}", problem = p)).color(pal.warn));
        }
        ui.add_space(4.0);
        let tip = tl!("Puts a Footage Chain node in the graph and wires it to the output, the trackers and the camera solve");
        if ui.add_enabled(!footage.chain.is_empty(), egui::Button::new(tl!("Use Chain"))).on_hover_text(tip).clicked() {
            use_chain = true;
        }
    });
    if add {
        let spec = app.ui.track.bin.path.clone();
        if app.add_footage(&spec) {
            app.ui.track.bin.path.clear();
        }
    }
    for c in cmds {
        app.apply(c);
    }
    if let Some(name) = append {
        app.chain_append(&name);
    }
    if use_chain {
        app.use_chain();
    }
}

/// What a chain entry's buttons ask for.
#[derive(Clone, Copy)]
enum EntryOp {
    Earlier,
    Later,
    Copy,
    Remove,
}

/// The chain's entries, each with its in and out frames, whether it continues the shot, and
/// buttons to move, copy or remove it. Returns the new chain when something changed.
fn chain_editor(ui: &mut Ui, footage: &Footage) -> Option<Vec<ChainEntry>> {
    let mut chain = footage.chain.clone();
    let mut changed = false;
    let n = chain.len();
    let mut op: Option<(usize, EntryOp)> = None;
    for (k, e) in footage.chain.iter().enumerate() {
        let frames = footage.clip(&e.clip).map_or(1, |c| c.frames.max(1));
        ui.push_id(("chain-entry", k), |ui| {
            ui.separator();
            ui.label(tlf!("{n}. {clip}", n = k + 1, clip = e.clip));
            ui.horizontal_wrapped(|ui| {
                let end = e.end.min(frames - 1);
                if let Some(v) = frame_field(ui, ("in", k), tl!("In"), e.start.min(frames - 1), frames)
                    && let Some(slot) = chain.get_mut(k)
                {
                    slot.start = v;
                    slot.end = slot.end.max(v).min(frames - 1);
                    changed = true;
                }
                if let Some(v) = frame_field(ui, ("out", k), tl!("Out"), end, frames)
                    && let Some(slot) = chain.get_mut(k)
                {
                    slot.end = v;
                    slot.start = slot.start.min(v);
                    changed = true;
                }
                let mut cont = e.continues;
                let tip = tl!("On: trackers carry on from the entry before (one take split into files). Off: a new shot, and trackers start over.");
                if ui.checkbox(&mut cont, tl!("Continues the shot")).on_hover_text(tip).changed()
                    && let Some(slot) = chain.get_mut(k)
                {
                    slot.continues = cont;
                    changed = true;
                }
            });
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(k > 0, egui::Button::new(tl!("Earlier"))).clicked() {
                    op = Some((k, EntryOp::Earlier));
                }
                if ui.add_enabled(k + 1 < n, egui::Button::new(tl!("Later"))).clicked() {
                    op = Some((k, EntryOp::Later));
                }
                if ui.button(tl!("Copy Entry")).on_hover_text(tl!("Uses the clip again, right after this entry")).clicked() {
                    op = Some((k, EntryOp::Copy));
                }
                if ui.button(tl!("Remove from Chain")).clicked() {
                    op = Some((k, EntryOp::Remove));
                }
            });
        });
    }
    if let Some((k, what)) = op {
        match what {
            EntryOp::Earlier if k > 0 => chain.swap(k, k - 1),
            EntryOp::Later if k + 1 < chain.len() => chain.swap(k, k + 1),
            EntryOp::Copy => {
                if let Some(e) = chain.get(k).cloned() {
                    chain.insert(k + 1, e);
                }
            }
            EntryOp::Remove if k < chain.len() => {
                chain.remove(k);
            }
            _ => {}
        }
        changed = true;
    }
    changed.then_some(chain)
}

/// The picture of the scrubbed chain frame, while the graph is stopped.
pub fn scrub_texture(app: &mut WeaveApp, ctx: &egui::Context) -> Option<(egui::TextureId, egui::Vec2)> {
    if app.playing {
        // a new run shows its own frames; stopping shows where it got to
        app.ui.track.bin.scrub = None;
        return None;
    }
    let frame = app.ui.track.bin.scrub?;
    if app.ui.track.bin.scrub_tex.as_ref().is_none_or(|(f, _, _)| *f != frame) {
        let segments = app.session.document().extras.footage.segments();
        let at = Footage::locate(&segments, frame)?;
        let s = segments.get(at.entry)?;
        match chain_node::frame(&s.path, s.kind, at.frame) {
            Ok(img) => {
                let size = vec2(img.width as f32, img.height as f32);
                let ci = egui::ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &img.to_rgba8());
                let tex = ctx.load_texture("weavecraft-chain-scrub", ci, egui::TextureOptions::LINEAR);
                app.ui.track.bin.scrub_tex = Some((frame, tex, size));
            }
            Err(e) => {
                app.status = tlf!("Could not show the frame: {error}", error = e);
                app.ui.track.bin.scrub = None;
                return None;
            }
        }
    }
    app.ui.track.bin.scrub_tex.as_ref().map(|(_, t, s)| (t.id(), *s))
}

/// The chain strip: every entry's span with its name, the cuts, the run's place and the
/// scrubbed frame. Click or drag to look at a frame (while stopped); with the keyboard, the
/// arrows step a frame, Page Up and Page Down jump a clip, Home and End go to the ends.
pub fn strip(app: &mut WeaveApp, ui: &mut Ui, rect: Rect) {
    let pal = app.theme.palette(app.light);
    let segments = app.session.document().extras.footage.segments();
    let total: u64 = segments.iter().map(|s| s.frames()).sum();
    if total == 0 {
        return;
    }
    let id = ui.make_persistent_id("footage-chain-strip");
    let resp = ui.interact(rect, id, Sense::click_and_drag());
    let run = app.chain_frame();
    let shown = if app.playing { run } else { app.ui.track.bin.scrub.or(run) };
    let x_of = |f: u64| rect.left() + (f as f32 / total as f32) * rect.width();
    let mut want: Option<u64> = None;
    if let Some(p) = resp.interact_pointer_pos()
        && (resp.clicked() || resp.dragged())
    {
        let u = ((p.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
        want = Some(((u * total as f32) as u64).min(total - 1));
    }
    if resp.has_focus() {
        // the left and right arrows step the strip instead of moving the keyboard on; Tab still leaves
        ui.memory_mut(|m| m.set_focus_lock_filter(id, egui::EventFilter { horizontal_arrows: true, ..Default::default() }));
        let now = shown.unwrap_or(0);
        let starts: Vec<u64> = segments.iter().map(|s| s.at).collect();
        ui.input_mut(|i| {
            let mut key = |k: egui::Key| i.consume_key(egui::Modifiers::NONE, k);
            if key(egui::Key::ArrowRight) {
                want = Some((now + 1).min(total - 1));
            }
            if key(egui::Key::ArrowLeft) {
                want = Some(now.saturating_sub(1));
            }
            if key(egui::Key::Home) {
                want = Some(0);
            }
            if key(egui::Key::End) {
                want = Some(total - 1);
            }
            if key(egui::Key::PageDown) {
                want = Some(starts.iter().copied().find(|s| *s > now).unwrap_or(total - 1));
            }
            if key(egui::Key::PageUp) {
                want = Some(starts.iter().copied().rev().find(|s| *s < now).unwrap_or(0));
            }
        });
    }
    if let Some(f) = want {
        if app.playing {
            app.status = tl!("Stop the graph to look through the chain; the trackers run it from the start.").to_string();
        } else if app.ui.track.bin.scrub != Some(f) {
            app.ui.track.bin.scrub = Some(f);
            let place = Footage::locate(&segments, f).and_then(|l| segments.get(l.entry).map(|s| (s.name.clone(), l.frame)));
            if let Some((name, k)) = place {
                // said in the status bar, since the picture changes away from the keyboard's place
                app.status = tlf!("Chain frame {frame}: {clip}, frame {k}", frame = f + 1, clip = name, k = k + 1);
            }
        }
    }
    let shown = if app.playing { run } else { app.ui.track.bin.scrub.or(run) };
    let place = shown.and_then(|f| Footage::locate(&segments, f).and_then(|l| segments.get(l.entry).map(|s| (f, s.name.clone(), l.frame))));
    let label = match &place {
        Some((f, name, k)) => tlf!("Chain strip: frame {frame} of {total}, {clip} frame {k}", frame = f + 1, total = total, clip = name, k = k + 1),
        None => tlf!("Chain strip: {total} frames", total = total),
    };
    resp.widget_info(|| egui::WidgetInfo::slider(true, shown.unwrap_or(0) as f64, label.clone()));
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, pal.sunken);
    let small = egui::TextStyle::Small.resolve(ui.style());
    for (k, s) in segments.iter().enumerate() {
        let r = Rect::from_min_max(pos2(x_of(s.at), rect.top() + 2.0), pos2(x_of(s.at + s.frames()), rect.bottom() - 2.0));
        let fill = crate::footage::layer_colour(&pal, s.camera as usize).gamma_multiply(if k % 2 == 0 { 0.35 } else { 0.25 });
        painter.rect_filled(r.shrink2(vec2(0.5, 0.0)), 2.0, fill);
        // a new shot is a solid line, a continued one a faint one
        let line = if s.cut { Stroke::new(2.0, pal.text) } else { Stroke::new(1.0, pal.weak) };
        painter.line_segment([pos2(r.left(), rect.top()), pos2(r.left(), rect.bottom())], line);
        if r.width() > 40.0 {
            let name = painter.layout(s.name.clone(), small.clone(), pal.text, r.width() - 6.0);
            painter.galley(pos2(r.left() + 4.0, r.center().y - name.size().y * 0.5), name, pal.text);
        }
    }
    if let Some(f) = run {
        let x = x_of(f);
        painter.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], Stroke::new(2.0, pal.accent));
    }
    if !app.playing
        && let Some(f) = app.ui.track.bin.scrub
    {
        let x = x_of(f);
        painter.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], Stroke::new(2.0, pal.text));
        painter.circle_filled(pos2(x, rect.top() + 3.0), 3.0, pal.text);
    }
    if resp.has_focus() {
        painter.rect_stroke(rect, 4.0, Stroke::new(2.0, pal.accent), egui::StrokeKind::Inside);
    }
    if let Some((f, name, k)) = place {
        let text = tlf!("{clip} · {k} · chain {frame}/{total}", clip = name, k = k + 1, frame = f + 1, total = total);
        let g = painter.layout_no_wrap(text, small, pal.text);
        let at = pos2(rect.right() - g.size().x - 6.0, rect.top() + 2.0);
        painter.rect_filled(Rect::from_min_size(at - vec2(3.0, 0.0), g.size() + vec2(6.0, 0.0)), 2.0, Color32::BLACK.gamma_multiply(0.6));
        painter.galley(at, g, pal.text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thumbnail_is_small_and_keeps_the_shape() {
        let img = weavecraft_nodes::Image::filled(400, 200, [0.5, 0.5, 0.5, 1.0]);
        let t = small(&img);
        assert!(t.size[0] <= THUMB as usize + 1 && t.size[0] > t.size[1]);
        let one = small(&weavecraft_nodes::Image::filled(1, 1, [0.0; 4]));
        assert_eq!(one.size, [1, 1]);
    }
}
