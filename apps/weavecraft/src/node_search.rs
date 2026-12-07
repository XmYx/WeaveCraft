//! The node search at the pointer, and node icons.
//!
//! Tab over the node editor (while no control has the keyboard) opens a small search box where
//! the pointer is. Typing finds node types by name, family, type id and the words of their
//! description, letters in order even when they are not side by side ("lfo", "txblr"); Up and
//! Down move, Enter places the highlighted type at the pointer, Escape or a click elsewhere
//! closes the box.
//!
//! A wire dragged from an output or an input and let go on empty canvas opens the same box,
//! listing only the types with a port that fits the wire, facing the right way. The picked node
//! lands where the wire was let go and is wired up in the same undo step
//! ([`Command::AddWired`]).
//!
//! Any node type listed in the Browser, Command Search or the node search can also be dragged
//! onto the editor: a ghost follows the pointer, and letting go adds the node there (one undo
//! step), wired to the output it is let go on when one of its inputs fits.
//!
//! Every node type wears an icon of the suite's set ([`weavecraft_nodes::icons`]); this module
//! draws it in node headers, the node library and the searches.

use craft_ui::contract::Show as _;
use egui::{Color32, Context, Key, Pos2, Rect, Stroke, Ui, Vec2, vec2};
use weavecraft_core::DataKind;
use weavecraft_engine::{Applied, Command, NewWire};
use weavecraft_graph::{Edge, NodeId, Socket};
use weavecraft_nodes::NodeDef;

use crate::app::WeaveApp;

/// The most rows listed.
const MAX_ROWS: usize = 50;
/// The width of the search box.
const WIDTH: f32 = 320.0;

/// A wire let go on empty canvas: the port it hangs from and the kind of data on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Loose {
    /// From an output: the new node takes it on one of its inputs.
    Output(Socket, DataKind),
    /// From an input: the new node feeds it from one of its outputs.
    Input(Socket, DataKind),
}

/// What the node search remembers.
#[derive(Debug, Default)]
pub struct NodeSearch {
    open: bool,
    pub query: String,
    /// The highlighted row.
    index: usize,
    /// Where the box shows, in window points.
    screen: [f32; 2],
    /// Where a picked node lands, in editor units.
    at: [f32; 2],
    /// The wire the picked node is wired to.
    wire: Option<Loose>,
    /// Give the search field the keyboard on the next frame.
    focus: bool,
    /// Tab may open the search: the pointer was over the editor last frame and nothing had the
    /// keyboard.
    ready: bool,
    /// The pointer where the box was last closed: Tab waits until it moves, so a keyboard user
    /// who closed the box tabs on through the window instead of opening it again.
    closed_at: Option<Pos2>,
    /// The top left corner of the editor's canvas.
    canvas: Option<Pos2>,
    /// A wire being dragged from an input: the input, its kind and where it is drawn.
    from_input: Option<(Socket, DataKind, Pos2)>,
    /// Tab was pressed while the search was ready; the editor opens it this frame.
    tab: bool,
}

impl NodeSearch {
    /// Whether the search box is showing.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Whether Tab would open the search now.
    pub fn ready(&self) -> bool {
        self.ready
    }

    /// The wire the search was opened for, if any.
    #[cfg(test)]
    pub fn wire(&self) -> Option<Loose> {
        self.wire
    }

    /// Called with each frame's raw input, before the frame: while Tab would open the search, a
    /// bare Tab press is taken out here (the UI framework otherwise takes every Tab for moving the
    /// keyboard before the editor sees it) and opens the search when the editor draws.
    pub fn take_tab(&mut self, raw: &mut egui::RawInput) {
        if !self.ready || self.open {
            return;
        }
        let before = raw.events.len();
        raw.events.retain(|e| !matches!(e, egui::Event::Key { key: Key::Tab, pressed: true, modifiers, .. } if modifiers.is_none()));
        self.tab |= raw.events.len() != before;
    }

    fn close(&mut self, pointer: Option<Pos2>) {
        self.open = false;
        self.wire = None;
        self.closed_at = pointer;
    }
}

/// One node type that matches, and the port of it the loose wire goes to.
#[derive(Clone, Copy, Debug)]
pub struct Found {
    pub def: &'static NodeDef,
    pub port: Option<u16>,
    score: i32,
}

/// How well `needle` (one lower-case word) matches `hay`: higher is better, `None` when it does
/// not. A run of the word inside `hay` beats letters spread out, and a run at the start of `hay`
/// or of one of its words beats one in the middle; spread-out letters score by how close they sit.
pub fn fuzzy(needle: &str, hay: &str) -> Option<i32> {
    if needle.is_empty() {
        return Some(0);
    }
    let hay = hay.to_lowercase();
    let len = i32::try_from(hay.chars().count()).unwrap_or(i32::MAX);
    if let Some(at) = hay.find(needle) {
        let word_start = hay[..at].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
        let place = if at == 0 {
            300
        } else if word_start {
            200
        } else {
            100
        };
        return Some(1000 + place - len.min(200) / 4);
    }
    let chars: Vec<char> = hay.chars().collect();
    let (mut score, mut from, mut last) = (0i32, 0usize, None::<usize>);
    for c in needle.chars() {
        let i = from + chars.get(from..)?.iter().position(|h| *h == c)?;
        let word_start = i == 0 || chars.get(i - 1).is_some_and(|p| !p.is_alphanumeric());
        score += 10;
        if word_start {
            score += 20;
        }
        match last {
            Some(l) if l + 1 == i => score += 15,
            Some(l) => score -= i32::try_from(i - l).unwrap_or(i32::MAX).min(8),
            None => score -= i32::try_from(i).unwrap_or(i32::MAX).min(8),
        }
        last = Some(i);
        from = i + 1;
    }
    Some(score)
}

/// The port of `def` a loose wire goes to: an input the wire's data feeds, or an output that
/// feeds the wire's input. A port of the very kind is preferred over one that takes anything.
pub fn port_for(def: &NodeDef, wire: Loose) -> Option<u16> {
    let (ports, kind, upstream) = match wire {
        Loose::Output(_, kind) => (&def.inputs, kind, false),
        Loose::Input(_, kind) => (&def.outputs, kind, true),
    };
    let fits = |k: DataKind| if upstream { k.feeds(kind) } else { kind.feeds(k) };
    let exact = ports.iter().position(|(_, k)| *k == kind);
    let any = || ports.iter().position(|(_, k)| fits(*k));
    exact.or_else(any).and_then(|i| u16::try_from(i).ok())
}

/// The node types that match what was typed (any case; every word must match the name, the
/// family, the type id or the description), best first, and for a loose wire only those with a
/// port that fits it.
pub fn find(query: &str, wire: Option<Loose>) -> Vec<Found> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let mut found: Vec<Found> = weavecraft_nodes::registry()
        .iter()
        .filter_map(|def| {
            let port = match wire {
                Some(w) => Some(port_for(def, w)?),
                None => None,
            };
            let label = tl!(def.label.as_str()).to_string();
            let family = tl!(def.family.label()).to_string();
            let about = def.about.to_lowercase();
            let mut score = 0;
            for w in &words {
                let best = [
                    fuzzy(w, &label),
                    fuzzy(w, &def.label).map(|s| s - 5),
                    fuzzy(w, &def.kind).map(|s| s - 60),
                    fuzzy(w, &family).map(|s| s - 100),
                    // the description only counts whole runs: spread-out letters match any sentence
                    about.contains(w.as_str()).then_some(400),
                ]
                .into_iter()
                .flatten()
                .max()?;
                score += best;
            }
            Some(Found { def, port, score })
        })
        .collect();
    // stable: equal scores keep the registry's order
    found.sort_by_key(|f| std::cmp::Reverse(f.score));
    found.truncate(MAX_ROWS);
    found
}

/// The suite icon of node type `def`, at the size of a control's icons.
pub fn icon(ui: &mut Ui, def: &NodeDef) {
    craft_ui::display::Icon::new(crate::toolbar::icon(def.icon)).show(ui);
}

/// Draws the icon of node `id` at the start of its header `head` (clipped to `clip`) and returns
/// how far right of the header's left edge the node's name starts.
pub fn header_icon(app: &WeaveApp, ui: &mut Ui, clip: Rect, id: NodeId, head: Rect, z: f32) -> f32 {
    let Some(def) = app.session.document().graph.node(id).and_then(|n| weavecraft_nodes::def(&n.kind)) else { return 8.0 * z };
    let side = 16.0;
    let r = Rect::from_min_size(head.left_center() + vec2(6.0 * z, -side * 0.5), Vec2::splat(side));
    if !clip.intersects(r) {
        return 8.0 * z;
    }
    // a child that takes no room in the editor's layout
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r).layout(egui::Layout::left_to_right(egui::Align::Center)));
    child.set_clip_rect(clip.intersect(r));
    icon(&mut child, def);
    6.0 * z + side + 4.0 * z
}

/// Called by the node editor each frame, after its keys: opens the search on Tab when the last
/// frame left it ready, remembers where the canvas is and whether Tab may open the search next
/// frame.
pub fn track_canvas(app: &mut WeaveApp, ctx: &Context, canvas: Rect, over: bool) {
    // Tab was taken from the raw input before the frame ([`NodeSearch::take_tab`])
    if std::mem::take(&mut app.ui.node_search.tab) {
        // Tab on one selected subgraph opens it instead
        if crate::actions::Action::EnterSubgraph.enabled(app) && app.selection().len() == 1 {
            app.enter_subgraph();
        } else {
            open_at_pointer(app, ctx);
        }
    }
    let pointer = ctx.pointer_hover_pos();
    let s = &mut app.ui.node_search;
    s.canvas = Some(canvas.min);
    if s.closed_at.is_some() && pointer != s.closed_at {
        s.closed_at = None;
    }
    // the editor's own hover test can miss under the dock's layers; the canvas box is the test
    let over = over || pointer.is_some_and(|p| canvas.contains(p));
    s.ready = over && !s.open && s.closed_at.is_none() && !ctx.egui_wants_keyboard_input() && ctx.memory(|m| m.focused()).is_none();
}

/// Opens the search at the pointer (the Find Node at Pointer action).
pub fn open_at_pointer(app: &mut WeaveApp, ctx: &Context) {
    let min = app.ui.node_search.canvas.unwrap_or(Pos2::ZERO);
    let pointer = ctx.pointer_hover_pos().or_else(|| ctx.pointer_latest_pos());
    let (screen, at) = match pointer {
        Some(p) => (p, app.graph.editor_point(min, p)),
        None => (min + app.graph.size * 0.5, app.graph.centre()),
    };
    open_at(app, screen, at, None);
}

/// Opens the search with its box at the window point `screen`; the pick lands at the editor
/// point `at`, wired to `wire` when there is one.
pub fn open_at(app: &mut WeaveApp, screen: Pos2, at: [f32; 2], wire: Option<Loose>) {
    app.ui.palette.close();
    let s = &mut app.ui.node_search;
    s.open = true;
    s.query.clear();
    s.index = 0;
    s.screen = [screen.x, screen.y];
    s.at = at;
    s.wire = wire;
    s.focus = true;
}

/// Starts a wire from the input `to` (of `kind`, drawn at `at`).
pub fn start_from_input(app: &mut WeaveApp, to: Socket, kind: DataKind, at: Pos2) {
    app.graph.pending = None;
    app.ui.node_search.from_input = Some((to, kind, at));
}

/// An output as the editor drew it, for wires dragged from an input.
#[derive(Clone, Copy, Debug)]
pub struct OutPort {
    pub socket: Socket,
    pub at: Pos2,
    pub kind: DataKind,
}

/// A node type being dragged from a list (the Browser, Command Search, the node search) onto
/// the editor: its kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeDrag(pub String);

/// Makes `row`, a list row standing for node type `kind`, something that can be dragged onto
/// the editor. A click still does what it did.
pub fn drag_source(row: egui::Response, kind: &str) -> egui::Response {
    let row = row.interact(egui::Sense::drag());
    row.dnd_set_drag_payload(NodeDrag(kind.to_string()));
    row
}

/// While a node type is dragged over the editor: its ghost at the pointer, and the output it
/// would be wired to ringed. When it is let go on the canvas the node is added there (wired to
/// that output in the same step) and selected.
fn dropped_type(app: &mut WeaveApp, ctx: &Context, painter: &egui::Painter, drawn: &Drawn<'_>) {
    let Some(drag) = egui::DragAndDrop::payload::<NodeDrag>(ctx) else { return };
    let Some(def) = weavecraft_nodes::def(&drag.0) else { return };
    let Some(p) = ctx.pointer_latest_pos().filter(|p| drawn.canvas.contains(*p)) else { return };
    let pal = app.theme.palette(app.light);
    let z = app.graph.zoom.max(0.7);
    // the output under the pointer that a port of the dragged type fits
    let target = drawn.outs.iter().filter(|o| o.at.distance(p) <= 12.0 * z).find_map(|o| {
        let wire = Loose::Output(o.socket, o.kind);
        port_for(def, wire).map(|port| (o, wire, port))
    });
    if let Some((o, _, _)) = target {
        painter.circle_stroke(o.at, 9.0 * z, Stroke::new(2.0, pal.accent));
    }
    let zoom = app.graph.zoom;
    let ghost = Rect::from_min_size(p + vec2(16.0, -16.0) * zoom, vec2(crate::graph_view::NODE_W, 40.0) * zoom);
    painter.rect_filled(ghost, 6.0 * zoom, pal.raised.gamma_multiply(0.7));
    painter.rect_stroke(ghost, 6.0 * zoom, Stroke::new(1.5, pal.accent), egui::StrokeKind::Inside);
    let font = egui::FontId::proportional(13.0 * zoom.clamp(0.6, 1.5));
    painter.text(ghost.left_top() + vec2(8.0, 6.0) * zoom, egui::Align2::LEFT_TOP, tl!(def.label.as_str()), font, pal.text);
    if !drawn.released {
        return;
    }
    egui::DragAndDrop::clear_payload(ctx);
    let at = app.graph.editor_point(drawn.canvas.min, p);
    app.ui.node_search.close(Some(p));
    app.ui.palette.close();
    match target {
        Some((_, wire, port)) => app.place_found(def, Some(port), at, Some(wire)),
        None => app.place_found(def, None, at, None),
    }
}

/// What the editor drew this frame, for [`wires`].
pub struct Drawn<'a> {
    /// The editor's canvas.
    pub canvas: Rect,
    /// The drawn nodes' boxes.
    pub nodes: &'a [Rect],
    pub outs: &'a [OutPort],
    /// The primary button was let go this frame.
    pub released: bool,
    /// An output wire that was let go this frame and not taken by an input, with its kind.
    pub loose: Option<(Socket, DataKind)>,
}

/// The editor's wire gestures this module owns, once a frame after the nodes are drawn: the wire
/// dragged from an input (drawn to the pointer, dropped on an output to wire it), and a loose
/// wire let go on empty canvas, which opens the search for it.
pub fn wires(app: &mut WeaveApp, ctx: &Context, painter: &egui::Painter, drawn: &Drawn<'_>, cmds: &mut Vec<Command>) {
    dropped_type(app, ctx, painter, drawn);
    let pal = app.theme.palette(app.light);
    let z = app.graph.zoom.max(0.7);
    let pointer = ctx.pointer_latest_pos();
    let canvas = drawn.canvas;
    let empty = |p: Pos2| canvas.contains(p) && !drawn.nodes.iter().any(|r| r.expand(8.0 * z).contains(p));
    if let Some((to, kind, at)) = app.ui.node_search.from_input {
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            app.ui.node_search.from_input = None;
            return;
        }
        let fits = |o: &OutPort| o.kind.feeds(kind) && o.socket.node != to.node;
        for o in drawn.outs.iter().filter(|o| fits(o)) {
            painter.circle_stroke(o.at, 7.0 * z, Stroke::new(1.5, pal.accent));
        }
        if let Some(p) = pointer {
            wire(painter, p, at, pal.accent);
        }
        if drawn.released {
            app.ui.node_search.from_input = None;
            let Some(p) = pointer else { return };
            if let Some(o) = drawn.outs.iter().find(|o| o.at.distance(p) <= 12.0 * z) {
                if fits(o) {
                    if let Some(old) = app.shown_graph().edges().iter().find(|e| e.to == to).copied() {
                        cmds.push(Command::Disconnect { edge: old });
                    }
                    cmds.push(Command::Connect { edge: Edge { from: o.socket, to } });
                } else {
                    app.status = tl!("That output does not fit this input").to_string();
                }
            } else if empty(p) {
                let at = app.graph.editor_point(canvas.min, p);
                open_at(app, p, at, Some(Loose::Input(to, kind)));
            }
        }
    }
    if let (Some((from, kind)), Some(p)) = (drawn.loose, pointer)
        && empty(p)
    {
        let at = app.graph.editor_point(canvas.min, p);
        open_at(app, p, at, Some(Loose::Output(from, kind)));
    }
}

/// A wire as the editor draws it, from an output side `a` to an input side `b`.
fn wire(painter: &egui::Painter, a: Pos2, b: Pos2, color: Color32) {
    let bend = ((b.x - a.x).abs() * 0.5).clamp(30.0, 160.0);
    painter.add(egui::epaint::CubicBezierShape::from_points_stroke(
        [a, a + vec2(bend, 0.0), b - vec2(bend, 0.0), b],
        false,
        Color32::TRANSPARENT,
        Stroke::new(2.0, color),
    ));
}

/// The name of the port a loose wire hangs from, for the search's title.
fn port_name(app: &WeaveApp, wire: Loose) -> String {
    let g = &app.session.document().graph;
    let (socket, input) = match wire {
        Loose::Output(s, _) => (s, false),
        Loose::Input(s, _) => (s, true),
    };
    g.node(socket.node)
        .and_then(|n| {
            let ports = if input { &n.inputs } else { &n.outputs };
            ports.get(usize::from(socket.port)).map(|p| format!("{} {}", n.name, tl!(p.name.as_str())))
        })
        .unwrap_or_default()
}

impl WeaveApp {
    /// Adds node type `def` at the editor point `at`, wired to `wire` through its `port` in the
    /// same undo step, and selects it.
    pub fn place_found(&mut self, def: &NodeDef, port: Option<u16>, at: [f32; 2], wire: Option<Loose>) {
        // the new node's port lands by the pointer: an upstream node sits to its left
        let corner = match wire {
            Some(Loose::Input(..)) => [at[0] - crate::graph_view::NODE_W - 16.0, at[1] - 33.0],
            _ => [at[0] + 16.0, at[1] - 33.0],
        };
        let spec = def.spec(self.graph.snapped(corner));
        let cmd = match (wire, port) {
            (Some(Loose::Output(from, _)), Some(port)) => Command::AddWired { node: spec, wire: NewWire::FromOutput { from, port }, parent: self.graph.scope },
            (Some(Loose::Input(to, _)), Some(port)) => Command::AddWired { node: spec, wire: NewWire::ToInput { to, port }, parent: self.graph.scope },
            _ => self.add_here(spec),
        };
        if let Some(Applied::Node(id)) = self.apply(cmd) {
            self.selected = Some(id);
        }
    }
}

/// The search box, while it is open.
pub fn show(app: &mut WeaveApp, ctx: &Context) {
    if !app.ui.node_search.open {
        return;
    }
    let pal = app.theme.palette(app.light);
    let wire = app.ui.node_search.wire;
    let rows = find(&app.ui.node_search.query, wire);
    let (down, up, enter, escape) =
        ctx.input(|i| (i.key_pressed(Key::ArrowDown), i.key_pressed(Key::ArrowUp), i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
    let last = rows.len().saturating_sub(1);
    let mut index = app.ui.node_search.index.min(last);
    if down {
        index = if index >= last { 0 } else { index + 1 };
    }
    if up {
        index = if index == 0 { last } else { index - 1 };
    }
    let moved = down || up;
    let mut picked: Option<usize> = (enter && !rows.is_empty()).then_some(index);
    let title = match wire {
        None => tl!("Find Node").to_string(),
        Some(w @ Loose::Output(..)) => tlf!("Nodes that take {port}", port = port_name(app, w)),
        Some(w @ Loose::Input(..)) => tlf!("Nodes that feed {port}", port = port_name(app, w)),
    };
    let [x, y] = app.ui.node_search.screen;
    let area = egui::Area::new(egui::Id::unique("weavecraft-node-search")).order(egui::Order::Foreground).fixed_pos(egui::pos2(x, y)).constrain(true).show(
        ctx,
        |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(WIDTH);
                let name = ui.label(egui::RichText::new(&title).strong()).id;
                let edit = ui
                    .add(egui::TextEdit::singleline(&mut app.ui.node_search.query).hint_text(tl!("Name, family or what it does")).desired_width(f32::INFINITY))
                    .labelled_by(name);
                // the field keeps the keyboard while the arrows move the highlight
                if app.ui.node_search.focus || moved {
                    edit.request_focus();
                    app.ui.node_search.focus = false;
                }
                if edit.changed() {
                    index = 0;
                }
                ui.add_space(4.0);
                if rows.is_empty() {
                    let none = if wire.is_some() { tl!("No node type fits this wire") } else { tl!("Nothing matches") };
                    ui.label(egui::RichText::new(none).color(pal.weak));
                }
                egui::ScrollArea::vertical().max_height(300.0).auto_shrink([false, true]).show(ui, |ui| {
                    for (i, f) in rows.iter().enumerate() {
                        let row = ui
                            .horizontal(|ui| {
                                icon(ui, f.def);
                                let text = format!("{}   ·   {}", tl!(f.def.label.as_str()), tl!(f.def.family.label()));
                                drag_source(ui.selectable_label(i == index, text), &f.def.kind).on_hover_text(tl!(f.def.about))
                            })
                            .inner;
                        if row.clicked() {
                            picked = Some(i);
                        }
                        if i == index && moved {
                            row.scroll_to_me(None);
                        }
                    }
                });
                ui.add_space(2.0);
                ui.label(egui::RichText::new(tl!("Up and Down to move · Enter to place · Escape to close")).small().color(pal.weak));
            });
        },
    );
    app.ui.node_search.index = index;
    let outside = ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !area.response.rect.contains(p)));
    let pointer = ctx.pointer_hover_pos();
    if let Some(i) = picked
        && let Some(f) = rows.get(i)
    {
        let at = app.ui.node_search.at;
        app.ui.node_search.close(pointer);
        app.place_found(f.def, f.port, at, wire);
    } else if escape || outside {
        app.ui.node_search.close(pointer);
        app.status = tl!("Node search closed").to_string();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_nodes::{def, registry};

    #[test]
    fn letters_in_order_match_and_runs_beat_spread_letters() {
        assert!(fuzzy("lfo", "LFO").is_some());
        assert!(fuzzy("osc", "Oscillator") > fuzzy("osc", "Audio Oscillator Bank"), "a run at the start wins");
        assert!(fuzzy("osc", "Oscillator") > fuzzy("oslr", "Oscillator"), "a run beats spread-out letters");
        assert!(fuzzy("olt", "Oscillator").is_some(), "letters need not be side by side");
        assert!(fuzzy("tlo", "Oscillator").is_none(), "but they must be in order");
    }

    #[test]
    fn the_search_ranks_the_named_type_first_and_finds_by_family_and_words() {
        let top = find("oscil", None);
        assert_eq!(top.first().map(|f| f.def.kind.as_str()), Some("audio.osc"));
        assert!(find("splat", None).iter().any(|f| f.def.kind == "splat.render"), "by family");
        assert!(find("zzzqqq", None).is_empty());
        assert!(find("", None).len() >= 2, "nothing typed lists types");
    }

    #[test]
    fn a_loose_wire_lists_only_types_with_a_port_facing_it() {
        let out = Loose::Output(Socket { node: NodeId(0), port: 0 }, DataKind::Audio);
        let rows = find("", Some(out));
        assert!(!rows.is_empty());
        for f in &rows {
            let p = f.port.and_then(|p| f.def.inputs.get(usize::from(p))).map(|(_, k)| *k);
            assert!(p.is_some_and(|k| DataKind::Audio.feeds(k)), "{} has no input that takes audio", f.def.kind);
        }
        assert!(find("audio out", Some(out)).iter().any(|f| f.def.kind == "audio.out"));
        let inp = Loose::Input(Socket { node: NodeId(0), port: 0 }, DataKind::Texture);
        let rows = find("", Some(inp));
        assert!(!rows.is_empty());
        for f in &rows {
            let p = f.port.and_then(|p| f.def.outputs.get(usize::from(p))).map(|(_, k)| *k);
            assert!(p.is_some_and(|k| k.feeds(DataKind::Texture)), "{} has no output that feeds a texture", f.def.kind);
        }
        assert!(!find("texture out", Some(inp)).iter().any(|f| f.def.kind == "texture.out"), "an output node feeds nothing");
    }

    #[test]
    fn every_registered_node_type_has_an_icon_of_the_suite_set() {
        for d in registry() {
            assert!(!d.icon.is_empty(), "{} has no icon", d.kind);
            assert!(craft_ui::primitives::has_icon(&craft_behavior::IconId::new(d.icon)), "{}: no suite icon {:?}", d.kind, d.icon);
        }
        // families are told apart at a glance: not every type wears the same icon
        assert_ne!(def("audio.osc").map(|d| d.icon), def("texture.out").map(|d| d.icon));
    }
}
