//! Radial menus: a ring of the tools of the panel that has the keys, around the pointer.
//!
//! Q opens it (`actions.rs`), and so does a middle click; the focus lands on the first slice. Hold Q, point at a slice and let go to
//! run it; or tap Q and pick with the pointer, the arrow keys and Enter, or a slice's number.
//! Escape steps back out of a ring inside the ring, then closes it. In the node editor the ring
//! holds the node families (each opens the node search for that family) and the editing
//! commands; in each workspace, its main tools.
//!
//! Every slice is an action from the table, so it runs exactly what its menu entry and shortcut
//! run, and one that cannot run now says so in the status bar.

use egui::{Context, Key, Pos2, Rect, Sense, Ui, pos2, vec2};
use weavecraft_core::Workspace;

use crate::actions::Action;
use crate::app::WeaveApp;
use crate::dock::Pane;

/// From the centre to the middle of a slice, in points.
const RADIUS: f32 = 118.0;
/// A slice's size.
const SLICE: egui::Vec2 = egui::vec2(150.0, 30.0);
/// How far the pointer must move from the centre before it points at a slice.
const DEAD_ZONE: f32 = 28.0;
/// How long Q must be held for its release to run the slice pointed at, in seconds.
const HOLD: f64 = 0.25;

/// Which ring is up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ring {
    /// The tools of the panel or workspace that has the keys.
    Main,
    /// The node families, each opening the node search for that family.
    Families,
}

/// What a slice does.
#[derive(Clone, Debug, PartialEq)]
pub enum Pick {
    Run(Action),
    /// The node search, filtered to this family (its English label).
    Family(&'static str),
    /// Another ring.
    Open(Ring),
}

/// One slice: its English label, whether it can run now, and what it does.
#[derive(Clone, Debug)]
pub struct Slice {
    pub label: &'static str,
    pub enabled: bool,
    pub pick: Pick,
}

/// How the ring was opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Held {
    /// Q is still down: letting go of it runs the slice pointed at.
    Key,
    /// Opened by a tap or a click: it stays up until a pick, Escape or a click outside.
    No,
}

#[derive(Debug)]
struct Open {
    centre: Pos2,
    ring: Ring,
    hot: Option<usize>,
    held: Held,
    since: f64,
    /// The pointer moved onto `hot` (so a release of Q runs it).
    pointed: bool,
    /// Move the keyboard focus to `hot` on the next pass.
    focus: bool,
    /// The editor point a node type picked from this ring lands on, when the opener named one.
    place: Option<[f32; 2]>,
}

/// The radial menu's state.
#[derive(Debug, Default)]
pub struct Radial {
    open: Option<Open>,
}

impl Radial {
    #[cfg(test)]
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    #[cfg(test)]
    pub fn ring(&self) -> Option<Ring> {
        self.open.as_ref().map(|o| o.ring)
    }

    pub fn close(&mut self) {
        self.open = None;
    }
}

fn run(a: Action, app: &WeaveApp) -> Slice {
    Slice { label: a.name(app), enabled: a.enabled(app), pick: Pick::Run(a) }
}

/// The node editor's ring. (Alignment and group commands join it as slices once they are
/// actions.)
fn graph_ring(app: &WeaveApp) -> Vec<Slice> {
    let mut s = vec![Slice { label: "Add Node", enabled: true, pick: Pick::Open(Ring::Families) }];
    for a in [Action::AddNode, Action::Duplicate, Action::Delete, Action::DisconnectNode, Action::FrameSelected, Action::FitView, Action::CycleWires] {
        s.push(run(a, app));
    }
    // with two or more nodes selected, the arrange tools and grouping; with one, grouping
    if app.selection().len() > 1 {
        for a in [Action::AlignLeft, Action::AlignTop, Action::DistributeH, Action::GroupSelection] {
            s.push(run(a, app));
        }
    } else {
        s.push(run(Action::GroupSelection, app));
    }
    s
}

/// The slices of `ring` for the panel and workspace that have the keys.
pub fn slices(app: &WeaveApp, ring: Ring) -> Vec<Slice> {
    if ring == Ring::Families {
        return weavecraft_nodes::Family::ALL.iter().map(|f| Slice { label: f.label(), enabled: true, pick: Pick::Family(f.label()) }).collect();
    }
    if app.key_pane() == Pane::Graph {
        return graph_ring(app);
    }
    let actions: &[Action] = match app.workspace {
        Workspace::Live => return graph_ring(app),
        Workspace::Spectral => &[
            Action::SpectralPlayRecording,
            Action::SpectralPlaySelection,
            Action::SpectralSimilar,
            Action::SpectralDeselect,
            Action::SpectralApply,
            Action::SpectralUndoEdit,
        ],
        Workspace::Track => {
            &[Action::TrackFit, Action::TrackOverlay, Action::TrackNumbers, Action::TrackTrails, Action::TrackSolveNode, Action::TrackExportCameras]
        }
        Workspace::Foley => &[Action::FoleyRender, Action::PlayStop, Action::Rewind, Action::Palette],
        Workspace::Splat => &[
            Action::SplatOrbitTool,
            Action::SplatSelectTool,
            Action::SplatMeasureTool,
            Action::SplatNoteTool,
            Action::SplatFrame,
            Action::SplatSelectAll,
            Action::SplatHide,
            Action::SplatDelete,
        ],
    };
    let mut s: Vec<Slice> = actions.iter().map(|a| run(*a, app)).collect();
    if app.workspace == Workspace::Foley {
        s.insert(1, Slice { label: "Add Node", enabled: true, pick: Pick::Open(Ring::Families) });
    }
    s
}

/// The ring's title.
fn title(app: &WeaveApp, ring: Ring) -> String {
    match ring {
        Ring::Families => tl!("Add Node").to_string(),
        Ring::Main if app.key_pane() == Pane::Graph || app.workspace == Workspace::Live => tl!("Node editor").to_string(),
        Ring::Main => tlf!("{workspace} tools", workspace = tl!(app.workspace.label())),
    }
}

/// Opens the main ring around the pointer (the middle of the window when there is none).
pub fn open_at_pointer(app: &mut WeaveApp, ctx: &Context) {
    let screen = ctx.content_rect();
    let at = ctx.input(|i| i.pointer.latest_pos()).unwrap_or_else(|| screen.center());
    let held = if ctx.input(|i| i.key_down(Key::Q)) { Held::Key } else { Held::No };
    open_ring(app, ctx, at, held);
}

/// Opens `ring` at `at`, without the Q key: it stays up until a pick, Escape or a press outside
/// (Hands mode's pull apart). A node type picked through it lands on the editor point `place`.
pub fn open_at(app: &mut WeaveApp, ctx: &Context, at: Pos2, ring: Ring, place: Option<[f32; 2]>) {
    open_ring(app, ctx, at, Held::No);
    if let Some(o) = app.ui.radial.open.as_mut() {
        o.ring = ring;
        o.place = place;
    }
    app.status = tlf!("{menu}: arrows or a number to pick, Escape to close", menu = title(app, ring));
}

fn open_ring(app: &mut WeaveApp, ctx: &Context, at: Pos2, held: Held) {
    let screen = ctx.content_rect();
    let margin = vec2(RADIUS + SLICE.x * 0.5 + 8.0, RADIUS + SLICE.y * 0.5 + 8.0);
    let inner = screen.shrink2(margin);
    let centre = if inner.is_positive() { inner.clamp(at) } else { screen.center() };
    app.ui.palette.close();
    let since = ctx.input(|i| i.time);
    // like any menu, it opens with the focus on its first entry
    app.ui.radial.open = Some(Open { centre, ring: Ring::Main, hot: Some(0), held, since, pointed: false, focus: true, place: None });
    app.status = tlf!("{menu}: arrows or a number to pick, Escape to close", menu = title(app, Ring::Main));
}

/// Where slice `i` of `n` sits: the first at the top, then clockwise.
fn slice_centre(centre: Pos2, i: usize, n: usize) -> Pos2 {
    let step = std::f32::consts::TAU / n.max(1) as f32;
    let a = -std::f32::consts::FRAC_PI_2 + step * i as f32;
    centre + vec2(a.cos(), a.sin()) * RADIUS
}

/// The slice in the direction of `p` from the centre, past the dead zone.
fn slice_at(centre: Pos2, p: Pos2, n: usize) -> Option<usize> {
    let d = p - centre;
    if n == 0 || d.length() < DEAD_ZONE {
        return None;
    }
    let step = std::f32::consts::TAU / n as f32;
    let a = (d.y.atan2(d.x) + std::f32::consts::FRAC_PI_2).rem_euclid(std::f32::consts::TAU);
    Some(((a / step).round() as usize) % n)
}

/// Runs what a slice does.
fn pick(app: &mut WeaveApp, ctx: &Context, s: Slice) {
    match s.pick {
        Pick::Open(ring) => {
            if let Some(o) = app.ui.radial.open.as_mut() {
                o.ring = ring;
                o.hot = Some(0);
                o.pointed = false;
                o.focus = true;
            }
        }
        Pick::Run(a) => {
            app.ui.radial.close();
            app.act(ctx, a);
        }
        Pick::Family(label) => {
            let place = app.ui.radial.open.as_ref().and_then(|o| o.place);
            app.ui.radial.close();
            app.ui.palette.open(crate::palette::Mode::Nodes, place);
            app.ui.palette.query = tl!(label).to_string();
        }
    }
}

/// The ring's keys and the hold of Q; call before the shortcuts. Returns whether the ring is up
/// (it then takes the keys, so nothing else hears them). A middle click opens it.
pub fn keys(app: &mut WeaveApp, ctx: &Context) -> bool {
    let Some(o) = app.ui.radial.open.as_ref() else {
        let middle = ctx.input(|i| if i.pointer.button_clicked(egui::PointerButton::Middle) { i.pointer.interact_pos() } else { None });
        if let Some(at) = middle
            && !ctx.egui_wants_keyboard_input()
        {
            open_ring(app, ctx, at, Held::No);
            return true;
        }
        return false;
    };
    let (ring, centre, held, since, mut hot, mut pointed) = (o.ring, o.centre, o.held, o.since, o.hot, o.pointed);
    let all = slices(app, ring);
    let n = all.len();
    let digits = [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9, Key::Num0];
    let (next, prev, enter, escape, q, digit, now, q_down, pointer, moved) = ctx.input_mut(|i| {
        let take = |i: &mut egui::InputState, k: Key| i.consume_key(egui::Modifiers::NONE, k) | i.consume_key(egui::Modifiers::SHIFT, k);
        let next = take(i, Key::ArrowRight) | take(i, Key::ArrowDown);
        let prev = take(i, Key::ArrowLeft) | take(i, Key::ArrowUp);
        let enter = take(i, Key::Enter) | take(i, Key::Space);
        let escape = take(i, Key::Escape);
        let q = take(i, Key::Q);
        let digit = digits.iter().position(|d| take(i, *d));
        (next, prev, enter, escape, q, digit, i.time, i.key_down(Key::Q), i.pointer.latest_pos(), i.pointer.delta() != egui::Vec2::ZERO)
    });
    let mut focus = false;
    if moved && let Some(i) = pointer.and_then(|p| slice_at(centre, p, n)) {
        hot = Some(i);
        pointed = true;
    }
    if (next || prev) && n > 0 {
        let cur = hot.unwrap_or(if next { n - 1 } else { 0 });
        hot = Some(if next { (cur + 1) % n } else { (cur + n - 1) % n });
        pointed = false;
        focus = true;
    }
    let mut held_now = held;
    let chosen = if let Some(d) = digit {
        (d < n).then_some(d)
    } else if enter {
        hot
    } else if held == Held::Key && !q_down {
        // letting go of Q: after a hold it runs the slice pointed at; after a tap the ring stays
        held_now = Held::No;
        if now - since >= HOLD && pointed { hot } else { None }
    } else {
        None
    };
    if let Some(o) = app.ui.radial.open.as_mut() {
        o.hot = hot;
        o.pointed = pointed;
        o.focus |= focus;
        o.held = held_now;
    }
    if let Some(s) = chosen.and_then(|i| all.get(i).cloned()) {
        pick(app, ctx, s);
    } else if escape || (q && held == Held::No) {
        match (ring, app.ui.radial.open.as_mut()) {
            (Ring::Main, _) | (_, None) => app.ui.radial.close(),
            (_, Some(o)) => {
                o.ring = Ring::Main;
                o.hot = Some(0);
                o.focus = true;
            }
        }
    }
    true
}

/// Draws the ring while it is up; a click on a slice runs it, a press outside closes it.
pub fn show(app: &mut WeaveApp, ctx: &Context) {
    let Some(o) = app.ui.radial.open.as_ref() else { return };
    let (centre, ring, hot, focus) = (o.centre, o.ring, o.hot, o.focus);
    let all = slices(app, ring);
    let heading = title(app, ring);
    let pal = app.theme.palette(app.light);
    let size = vec2(2.0 * RADIUS + SLICE.x + 16.0, 2.0 * RADIUS + SLICE.y + 16.0);
    let area = Rect::from_center_size(centre, size);
    let mut clicked = None;
    egui::Area::new(egui::Id::unique("weavecraft-radial")).order(egui::Order::Foreground).fixed_pos(area.min).show(ctx, |ui: &mut Ui| {
        let (rect, menu) = ui.allocate_exact_size(size, Sense::hover());
        menu.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Menu, true, heading.clone()));
        let painter = ui.painter_at(rect);
        painter.circle(centre, RADIUS * 0.42, pal.chrome, egui::Stroke::new(1.0, pal.line));
        painter.circle_stroke(centre, RADIUS, egui::Stroke::new(1.0, pal.line));
        painter.text(centre, egui::Align2::CENTER_CENTER, &heading, egui::FontId::proportional(13.0), pal.text);
        for (i, s) in all.iter().enumerate() {
            let r = Rect::from_center_size(slice_centre(centre, i, all.len()), SLICE);
            let id = egui::Id::unique("weavecraft-radial-slice").with((ring == Ring::Families, i));
            let resp = ui.interact(r, id, Sense::click());
            let label = tl!(s.label).to_string();
            let number = match i {
                0..=8 => (i + 1).to_string(),
                9 => "0".to_string(),
                _ => String::new(),
            };
            let on = hot == Some(i);
            let name = if number.is_empty() { label.clone() } else { tlf!("{label}, key {number}", label = label, number = number) };
            let enabled = s.enabled;
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::MenuItem, enabled, on, name.clone()));
            if on && focus {
                resp.request_focus();
            }
            let lit = on || resp.hovered();
            let fill = if lit { pal.accent } else { pal.raised };
            let ink = if lit {
                pal.canvas
            } else if enabled {
                pal.text
            } else {
                pal.weak
            };
            let edge = if resp.has_focus() { pal.focus } else { pal.line };
            painter.rect(r, 6.0, fill, egui::Stroke::new(1.0, edge), egui::StrokeKind::Inside);
            if !number.is_empty() {
                painter.text(pos2(r.left() + 10.0, r.center().y), egui::Align2::LEFT_CENTER, &number, egui::FontId::monospace(11.0), ink);
            }
            let text = if matches!(s.pick, Pick::Open(_)) { format!("{label} ›") } else { label };
            painter.text(pos2(r.left() + 26.0, r.center().y), egui::Align2::LEFT_CENTER, text, egui::FontId::proportional(13.0), ink);
            if resp.clicked() {
                clicked = Some(i);
            }
        }
    });
    if let Some(o) = app.ui.radial.open.as_mut() {
        o.focus = false;
    }
    if let Some(s) = clicked.and_then(|i| all.get(i).cloned()) {
        pick(app, ctx, s);
        return;
    }
    // a press well outside the ring closes it
    let outside = ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| (p - centre).length() > RADIUS + SLICE.x * 0.6));
    if outside {
        app.ui.radial.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointing_picks_the_slice_in_that_direction_and_the_middle_picks_none() {
        let c = pos2(400.0, 300.0);
        for n in [3, 6, 8, 14] {
            for i in 0..n {
                let p = slice_centre(c, i, n);
                assert_eq!(slice_at(c, p, n), Some(i), "{n} slices, slice {i}");
            }
            assert_eq!(slice_at(c, c + vec2(3.0, -2.0), n), None, "inside the dead zone");
        }
    }

    #[test]
    fn every_ring_has_slices_and_its_actions_have_shortcuts() {
        let ctx = Context::default();
        for ws in Workspace::ALL {
            let app = WeaveApp::with_context(&ctx, crate::Cli { workspace: Some(ws), ..crate::Cli::default() });
            for ring in [Ring::Main, Ring::Families] {
                let s = slices(&app, ring);
                assert!(s.len() >= 3, "{ws:?} {ring:?}");
                for slice in s {
                    if let Pick::Run(a) = slice.pick {
                        assert!(a.shortcut().is_some(), "{a:?}");
                    }
                }
            }
        }
    }
}
