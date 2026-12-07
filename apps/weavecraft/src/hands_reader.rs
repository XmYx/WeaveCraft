//! The gesture reader: tracked hands in, intents out.
//!
//! It knows the poses and motions of `gestures.rs` and what is under the cursor (the [`Scene`] the
//! panels noted last frame), and nothing about the document: [`Reader::step`] returns
//! [`Intent`]s, and `hands.rs` turns each into the action, the engine command or the pointer
//! event it stands for. That keeps the reader a plain state machine a test can drive with drawn
//! hands.
//!
//! The safety rules live here: hands asleep act on nothing; an edit in Show lock needs the
//! clutch; a guarded gesture needs its hold; a fist of the other hand, a hand lost for 300 ms or
//! a clutch let go drops an unfinished edit, as Escape does, and never commits it.

use egui::{Pos2, Rect, Vec2, pos2, vec2};
use weavecraft_graph::{Edge, HandsProfile, NodeId};
use weavecraft_vision::hands::{Shape, StrokeKind, Turn, Winding, read_stroke, stroke_length};

use crate::actions::Action;
use crate::gestures::{self, BACK_SLEEPS, DWELL, HOLD_SLACK, Id, LOST_CANCELS, SLEEP_AFTER};

/// One tracked hand as the reader takes it, already mapped to the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HandIn {
    pub id: u32,
    pub shape: Shape,
    pub pinching: bool,
    /// Seconds since it was last detected; 0 when seen in the newest frame.
    pub unseen: f64,
    /// Inside the work box.
    pub in_box: bool,
    /// The editing hand (else the helper).
    pub editing: bool,
    /// The hand's cursor on the screen.
    pub cursor: Pos2,
    /// The palm in the work box: 0..1 across and down.
    pub at: [f32; 2],
    /// The index fingertip in the camera view as shown (0..1 across, 0..1 up).
    pub tip: [f32; 2],
    /// The palm's speed in work-box widths and heights a second.
    pub speed: Vec2,
    /// The hand's turn in the picture plane as shown, in radians, clockwise positive.
    pub roll: f32,
    /// 1 palm to the camera, −1 the back of the hand.
    pub facing: f32,
}

/// A node as the editor drew it.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneNode {
    pub id: NodeId,
    pub rect: Rect,
    pub ins: Vec<Pos2>,
    pub outs: Vec<Pos2>,
}

/// A parameter row a hand can grab and turn.
#[derive(Clone, Debug, PartialEq)]
pub struct ParamRow {
    pub node: NodeId,
    pub key: String,
    pub rect: Rect,
}

/// The two chips of the Hands strip a pinch can hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chip {
    Play,
    Rewind,
}

/// What is on screen for a hand to reach, as the panels drew it last frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    /// The whole window.
    pub screen: Rect,
    /// The node editor's canvas, when it is shown.
    pub graph: Option<Rect>,
    pub nodes: Vec<SceneNode>,
    /// Each wire with its two ends on screen.
    pub wires: Vec<(Edge, Pos2, Pos2)>,
    /// The node the pointer is dragging.
    pub dragging: Option<NodeId>,
    pub params: Vec<ParamRow>,
    /// Surfaces that play the patch (Perform controls, the Morph Pad).
    pub play: Vec<Rect>,
    pub chips: Vec<(Chip, Rect)>,
    /// Where a held node is thrown away.
    pub bin: Option<Rect>,
}

impl Default for Scene {
    fn default() -> Self {
        Scene {
            screen: Rect::NOTHING,
            graph: None,
            nodes: Vec::new(),
            wires: Vec::new(),
            dragging: None,
            params: Vec::new(),
            play: Vec::new(),
            chips: Vec::new(),
            bin: None,
        }
    }
}

impl Scene {
    fn over_graph(&self, p: Pos2) -> bool {
        self.graph.is_some_and(|g| g.contains(p))
    }

    /// On the node editor's canvas with no node or port under it.
    pub fn empty_canvas(&self, p: Pos2) -> bool {
        self.over_graph(p) && !self.nodes.iter().any(|n| n.rect.expand(8.0).contains(p))
    }

    fn param_at(&self, p: Pos2) -> Option<&ParamRow> {
        self.params.iter().find(|r| r.rect.contains(p))
    }

    fn playable(&self, p: Pos2) -> bool {
        self.play.iter().any(|r| r.contains(p))
    }

    fn chip_at(&self, p: Pos2) -> Option<(Chip, Rect)> {
        self.chips.iter().copied().find(|(_, r)| r.expand(6.0).contains(p))
    }

    /// The port nearest to `p` within `reach` points: a hand target is larger than a mouse one.
    pub fn port_near(&self, p: Pos2, reach: f32) -> Option<Pos2> {
        if !self.over_graph(p) {
            return None;
        }
        self.nodes
            .iter()
            .flat_map(|n| n.ins.iter().chain(&n.outs))
            .map(|q| (q.distance(p), *q))
            .filter(|(d, _)| *d <= reach)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|x| x.1)
    }

    /// The wire nearest to `p` within `reach` points, measured along its curve.
    pub fn wire_near(&self, p: Pos2, reach: f32) -> Option<Edge> {
        let mut best: Option<(f32, Edge)> = None;
        for (edge, a, b) in &self.wires {
            let bend = ((b.x - a.x).abs() * 0.5).clamp(30.0, 160.0);
            let (c1, c2) = (*a + vec2(bend, 0.0), *b - vec2(bend, 0.0));
            for i in 0..=24 {
                let t = i as f32 / 24.0;
                let u = 1.0 - t;
                let q = pos2(
                    u * u * u * a.x + 3.0 * u * u * t * c1.x + 3.0 * u * t * t * c2.x + t * t * t * b.x,
                    u * u * u * a.y + 3.0 * u * u * t * c1.y + 3.0 * u * t * t * c2.y + t * t * t * b.y,
                );
                let d = q.distance(p);
                if d <= reach && best.is_none_or(|(bd, _)| d < bd) {
                    best = Some((d, *edge));
                }
            }
        }
        best.map(|x| x.1)
    }
}

/// A zone drawn in the air, in the camera view as shown (0..1 across, 0..1 up).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ZoneShape {
    Region { centre: [f32; 2], radius: [f32; 2] },
    String { a: [f32; 2], b: [f32; 2] },
}

/// What the reader asks the app to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Intent {
    Wake,
    Sleep,
    ToggleShowLock,
    /// The editing hand's pointer: moved, pressed, let go.
    Move(Pos2),
    Down(Pos2),
    Up(Pos2),
    /// A press and release in one: a tap.
    Click(Pos2),
    /// Drop the unfinished drag as Escape does, then let the pointer go.
    CancelDrag(Pos2),
    /// An edit was tried in Show lock without the clutch.
    Denied(Id),
    Pan(Vec2),
    Zoom {
        factor: f32,
        about: Pos2,
    },
    /// The grip was let go while moving: the view glides on at this many points a second.
    Glide(Vec2),
    Act(Action),
    /// The next (1) or the previous (−1) bookmark.
    Bookmark(i32),
    Escape,
    /// The node picker, at this point of the canvas.
    OpenPicker(Pos2),
    /// Cut the wire at this point.
    Snip(Pos2),
    Delete(NodeId),
    Duplicate {
        node: NodeId,
        at: Pos2,
    },
    TurnStart {
        node: NodeId,
        key: String,
    },
    /// The value so far, as a part of the parameter's range added to where it started.
    Turn {
        delta: f32,
    },
    TurnEnd {
        commit: bool,
    },
    /// A drawn zone was kept: add its node.
    Zone(ZoneShape),
}

/// How a hand's cursor is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorState {
    Hover,
    Pinch,
    Hold,
    Drag,
    /// An edit needs the clutch.
    Clutch,
    Lost,
    Cancel,
}

/// A hold in progress, for the ring.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ring {
    pub what: Id,
    pub at: Pos2,
    /// 0 to 1.
    pub progress: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Hold {
    since: Option<f64>,
    at: Pos2,
    fired: bool,
}

impl Hold {
    fn reset(&mut self) {
        *self = Hold::default();
    }

    /// Runs the hold: 0..1 while it fills, and whether it fired just now. Moving farther than
    /// `slack` starts it over; it fires once until it is reset.
    fn run(&mut self, at: Pos2, t: f64, need: f32, slack: f32) -> (f32, bool) {
        if self.since.is_none() || self.at.distance(at) > slack {
            self.since = Some(t);
            self.at = at;
            self.fired = false;
        }
        let p = ((t - self.since.unwrap_or(t)) as f32 / need.max(0.05)).clamp(0.0, 1.0);
        let fire = p >= 1.0 && !self.fired;
        self.fired |= fire;
        (p, fire)
    }
}

/// What the editing hand's pinch is doing.
#[derive(Clone, Debug, PartialEq)]
enum Grab {
    /// The pointer is down: the widgets under it are being dragged.
    Live {
        start: Pos2,
        playing: bool,
    },
    /// Show lock without the clutch: only a tap gets through.
    TapOnly {
        start: Pos2,
        t0: f64,
        moved: bool,
    },
    Turn {
        at: Pos2,
        roll: f32,
        delta: f32,
    },
    Chip {
        chip: Chip,
        rect: Rect,
    },
    /// Finished or cancelled: nothing more until the pinch opens.
    Spent,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum TwoWhere {
    Canvas,
    Stage,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Two {
    wide: f32,
    start: f32,
    whence: TwoWhere,
    acted: bool,
    ends: ([f32; 2], [f32; 2]),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Sweep {
    dir: f32,
    travel: f32,
    /// A finished stroke waiting to see whether the hand comes back (a wipe) or not (a swipe).
    pending: Option<(f32, f64)>,
}

/// The gesture reader.
#[derive(Clone, Debug, Default)]
pub struct Reader {
    pub awake: bool,
    pub show_lock: bool,
    /// The clutch is held now.
    pub clutch: bool,
    /// Holds in progress, for the rings.
    pub rings: Vec<Ring>,
    /// The stroke being drawn (camera view as shown), with the time of each point.
    pub trail: Vec<([f32; 2], f64)>,
    /// A drawn zone waiting to be kept, and how far its hold is.
    pub ghost: Option<(ZoneShape, f32)>,
    /// The dial of a turn in flight: where it is and its precision (1 down to 0.1).
    pub dial: Option<(Pos2, f32)>,
    /// Fists hold the view.
    pub gripping: bool,
    /// The node the second hand is copying off, and where the copy would land.
    pub copying: Option<(NodeId, Pos2)>,
    states: Vec<(u32, CursorState)>,
    shapes: Vec<(u32, Shape, Shape, f64)>,
    wake: Hold,
    lock: Hold,
    back: Hold,
    bin: Hold,
    chip: Hold,
    still: Hold,
    keep: Hold,
    dwell: Hold,
    dwell_armed: bool,
    empty_since: Option<f64>,
    grab: Option<Grab>,
    was_pinching: bool,
    two: Option<Two>,
    copy: Option<NodeId>,
    helper_pinching: bool,
    grip_last: Vec<(u32, [f32; 2])>,
    grip_speed: Vec2,
    pen_blocked: bool,
    drawing: bool,
    vee_at: Option<f64>,
    winding: Winding,
    sweep: Sweep,
    curtain: Option<f64>,
    denied: Option<f64>,
}

fn mid(a: Pos2, b: Pos2) -> Pos2 {
    pos2((a.x + b.x) * 0.5, (a.y + b.y) * 0.5)
}

impl Reader {
    /// How the cursor of hand `id` is drawn.
    pub fn cursor_state(&self, id: u32) -> CursorState {
        self.states.iter().find(|s| s.0 == id).map_or(CursorState::Hover, |s| s.1)
    }

    /// The shape a hand has held for a moment (a flicker between shapes is not a shape).
    fn stable(&mut self, h: &HandIn, t: f64) -> Shape {
        if let Some(s) = self.shapes.iter_mut().find(|s| s.0 == h.id) {
            if s.2 != h.shape {
                s.2 = h.shape;
                s.3 = t;
            }
            if s.1 != s.2 && t - s.3 >= 0.08 {
                s.1 = s.2;
            }
            return s.1;
        }
        self.shapes.push((h.id, h.shape, h.shape, t));
        h.shape
    }

    fn deny(&mut self, id: Id, t: f64, out: &mut Vec<Intent>) {
        // said once a second at most: a hand that keeps trying is not shouted at
        if self.denied.is_none_or(|d| t - d >= 1.0) {
            self.denied = Some(t);
            out.push(Intent::Denied(id));
        }
    }

    /// Drops everything in flight (the hands went to sleep, or the mode was switched off).
    pub fn drop_all(&mut self, at: Pos2, out: &mut Vec<Intent>) {
        match self.grab.take() {
            Some(Grab::Live { .. }) => out.push(Intent::CancelDrag(at)),
            Some(Grab::Turn { .. }) => out.push(Intent::TurnEnd { commit: false }),
            _ => {}
        }
        self.two = None;
        self.copy = None;
        self.copying = None;
        self.ghost = None;
        self.dial = None;
        self.trail.clear();
        self.drawing = false;
        self.gripping = false;
        self.grip_last.clear();
        self.rings.clear();
        for h in [&mut self.wake, &mut self.lock, &mut self.back, &mut self.bin, &mut self.chip, &mut self.still, &mut self.keep, &mut self.dwell] {
            h.reset();
        }
        self.winding.reset();
        self.sweep = Sweep::default();
    }

    /// One frame: the hands now, what is on screen, whether a clutch key or pedal is held.
    pub fn step(&mut self, t: f64, hands: &[HandIn], scene: &Scene, clutch_held: bool, profile: HandsProfile, reduce_motion: bool) -> Vec<Intent> {
        let mut out = Vec::new();
        self.rings.clear();
        self.states.clear();
        self.shapes.retain(|s| hands.iter().any(|h| h.id == s.0));
        let here: Vec<HandIn> = hands.iter().filter(|h| h.in_box).copied().collect();
        let seen: Vec<HandIn> = here.iter().filter(|h| h.unseen <= 0.0).copied().collect();
        for h in hands {
            let s = if h.unseen > 0.0 || !h.in_box { CursorState::Lost } else { CursorState::Hover };
            self.states.push((h.id, s));
        }
        let shape_of: Vec<(u32, Shape)> = seen.iter().map(|h| (h.id, self.stable(h, t))).collect();
        let shape = |h: &HandIn| shape_of.iter().find(|s| s.0 == h.id).map_or(h.shape, |s| s.1);
        let centre = scene.screen.center();

        // --- asleep: only the wake hold is read ---
        if !self.awake {
            let palm = seen.iter().find(|h| shape(h) == Shape::Open && h.facing > 0.3 && h.speed.length() < 0.35);
            match palm {
                Some(h) => {
                    let (p, fire) = self.wake.run(h.cursor, t, gestures::gesture(Id::Wake).hold, 40.0);
                    self.rings.push(Ring { what: Id::Wake, at: h.cursor, progress: p });
                    if fire {
                        self.awake = true;
                        self.empty_since = None;
                        self.wake.reset();
                        // the palm that woke the mode is not also the start of a swipe or a lock
                        self.sweep = Sweep::default();
                        self.was_pinching = false;
                        out.push(Intent::Wake);
                    }
                }
                None => self.wake.reset(),
            }
            return out;
        }

        // --- going to sleep: no hand in the box for a while, or the back of a hand shown ---
        if here.is_empty() {
            let since = *self.empty_since.get_or_insert(t);
            if t - since >= SLEEP_AFTER {
                self.awake = false;
                self.drop_all(centre, &mut out);
                out.push(Intent::Sleep);
                return out;
            }
        } else {
            self.empty_since = None;
        }
        match seen.iter().find(|h| h.facing < -0.4 && matches!(shape(h), Shape::Open | Shape::Relaxed) && !h.pinching) {
            Some(h) => {
                let (_, fire) = self.back.run(h.cursor, t, BACK_SLEEPS as f32, 80.0);
                if fire {
                    self.awake = false;
                    self.back.reset();
                    self.drop_all(h.cursor, &mut out);
                    out.push(Intent::Sleep);
                    return out;
                }
            }
            None => self.back.reset(),
        }

        let one_hand = profile != HandsProfile::TwoHands;
        let e = here.iter().find(|h| h.editing).or_else(|| if one_hand { here.first() } else { None }).copied();
        let helper = if one_hand { None } else { here.iter().find(|h| !h.editing).copied() };
        let e_seen = e.filter(|h| h.unseen <= 0.0);
        let h_seen = helper.filter(|h| h.unseen <= 0.0);
        let h_shape = h_seen.map(|h| shape(&h));
        let e_shape = e_seen.map(|h| shape(&h));

        // --- the clutch ---
        let palm_clutch = h_seen.is_some_and(|h| shape(&h) == Shape::Open && h.facing > 0.2 && h.at[1] > 0.45);
        self.clutch = clutch_held || palm_clutch;
        // the gesture table says what Show lock lets through
        let (locked, clutch) = (self.show_lock, self.clutch);
        let may = |id: Id| gestures::allowed(id, locked, clutch);
        if let Some(h) = helper
            && palm_clutch
            && self.show_lock
        {
            self.set_state(h.id, CursorState::Clutch);
        }

        // --- Show lock: both palms up, held ---
        let both_up = match (e_seen, h_seen) {
            (Some(a), Some(b)) => [a, b].iter().all(|h| shape(h) == Shape::Open && h.facing > 0.3 && h.at[1] < 0.6 && h.speed.length() < 0.35),
            _ => false,
        };
        if let (true, Some(a), Some(b)) = (both_up, e_seen, h_seen) {
            let at = mid(a.cursor, b.cursor);
            let (p, fire) = self.lock.run(at, t, gestures::gesture(Id::ShowLock).hold, 60.0);
            self.rings.push(Ring { what: Id::ShowLock, at, progress: p });
            if fire {
                self.show_lock = !self.show_lock;
                out.push(Intent::ToggleShowLock);
            }
            self.sweep = Sweep::default();
        } else {
            self.lock.reset();
        }

        // --- a fist of the other hand, a lost hand or a clutch let go drops an unfinished edit ---
        let fist_cancel = h_shape == Some(Shape::Fist);
        let lost = e.is_none_or(|h| h.unseen >= LOST_CANCELS);
        let at = e.map_or(centre, |h| h.cursor);
        let unclutched = !may(Id::GrabMove);
        let cancel = match &self.grab {
            Some(Grab::Live { playing, .. }) => fist_cancel || lost || (unclutched && !playing),
            Some(Grab::Turn { .. }) => fist_cancel || lost || unclutched,
            _ => false,
        };
        if cancel {
            match self.grab.replace(Grab::Spent) {
                Some(Grab::Live { .. }) => out.push(Intent::CancelDrag(at)),
                Some(Grab::Turn { .. }) => out.push(Intent::TurnEnd { commit: false }),
                _ => {}
            }
            self.dial = None;
            self.bin.reset();
            if let Some(h) = e {
                self.set_state(h.id, CursorState::Cancel);
            }
        }
        if self.ghost.is_some() && (fist_cancel || lost) {
            self.ghost = None;
            self.keep.reset();
        }
        if lost && self.drawing {
            self.drawing = false;
            self.trail.clear();
        }

        // --- fists grip the view ---
        let fists: Vec<HandIn> = seen.iter().filter(|h| shape(h) == Shape::Fist).copied().collect();
        let grabbing = matches!(self.grab, Some(Grab::Live { .. } | Grab::Turn { .. }));
        if !fists.is_empty() && !grabbing && self.ghost.is_none() {
            let size = scene.screen.size();
            let place = |a: [f32; 2]| scene.screen.min + vec2(a[0] * size.x, a[1] * size.y);
            let prev: Vec<Option<[f32; 2]>> = fists.iter().map(|h| self.grip_last.iter().find(|g| g.0 == h.id).map(|g| g.1)).collect();
            let moved: Vec<Vec2> = fists.iter().zip(&prev).filter_map(|(h, p)| p.map(|p| place(h.at) - place(p))).collect();
            if !moved.is_empty() {
                let pan = moved.iter().fold(Vec2::ZERO, |a, b| a + *b) / moved.len() as f32;
                if pan.length() > 0.0 {
                    out.push(Intent::Pan(pan));
                }
                self.grip_speed = fists.iter().fold(Vec2::ZERO, |a, h| a + vec2(h.speed.x * size.x, h.speed.y * size.y)) / fists.len() as f32;
            }
            if let ([a, b], [Some(pa), Some(pb)]) = (fists.as_slice(), prev.as_slice()) {
                let (now, before) = (place(a.at).distance(place(b.at)), place(*pa).distance(place(*pb)));
                if before > 40.0 && now > 40.0 && (now / before - 1.0).abs() > 1.0e-4 {
                    out.push(Intent::Zoom { factor: (now / before).clamp(0.8, 1.25), about: mid(place(a.at), place(b.at)) });
                }
            }
            self.grip_last = fists.iter().map(|h| (h.id, h.at)).collect();
            self.gripping = true;
            for h in &fists {
                self.set_state(h.id, CursorState::Drag);
            }
        } else if self.gripping {
            self.gripping = false;
            self.grip_last.clear();
            if !reduce_motion && self.grip_speed.length() > 120.0 {
                out.push(Intent::Glide(self.grip_speed));
            }
            self.grip_speed = Vec2::ZERO;
        }

        // --- two pinches: copy off a held node, pull apart, push together, stretch a string ---
        let helper_pinch = h_seen.is_some_and(|h| h.pinching);
        let editing_pinch = e_seen.is_some_and(|h| h.pinching);
        if let (Some(a), Some(b)) = (e_seen, h_seen) {
            let helper_closed = helper_pinch && !self.helper_pinching;
            if helper_closed
                && editing_pinch
                && let Some(n) = scene.dragging
                && scene.nodes.iter().any(|x| x.id == n && x.rect.expand(32.0).contains(b.cursor))
            {
                self.copy = Some(n);
            } else if helper_pinch && editing_pinch && self.two.is_none() && self.copy.is_none() {
                // the editing hand's own press, if it made one, is taken back
                if matches!(self.grab, Some(Grab::Live { .. })) {
                    out.push(Intent::CancelDrag(a.cursor));
                }
                self.grab = Some(Grab::Spent);
                let whence = if scene.empty_canvas(a.cursor) && scene.empty_canvas(b.cursor) {
                    TwoWhere::Canvas
                } else if !scene.over_graph(a.cursor) && !scene.over_graph(b.cursor) {
                    TwoWhere::Stage
                } else {
                    TwoWhere::Other
                };
                let d = a.cursor.distance(b.cursor);
                self.two = Some(Two { wide: d, start: d, whence, acted: false, ends: (a.tip, b.tip) });
            }
            if let Some(n) = self.copy {
                self.copying = Some((n, b.cursor));
                self.set_state(b.id, CursorState::Drag);
                if !editing_pinch || scene.dragging != Some(n) {
                    // the held node was let go first: no copy
                    self.copy = None;
                    self.copying = None;
                } else if !helper_pinch {
                    self.copy = None;
                    self.copying = None;
                    out.push(Intent::Duplicate { node: n, at: b.cursor });
                }
            }
            if let Some(mut two) = self.two {
                let d = a.cursor.distance(b.cursor);
                let centre = mid(a.cursor, b.cursor);
                if helper_pinch && editing_pinch {
                    two.wide = d;
                    two.ends = (a.tip, b.tip);
                    if !two.acted && two.whence == TwoWhere::Canvas && d > two.start * 1.25 && d - two.start > 80.0 {
                        two.acted = true;
                        if may(Id::PullApart) {
                            out.push(Intent::OpenPicker(centre));
                        } else {
                            self.deny(Id::PullApart, t, &mut out);
                        }
                    }
                    if !two.acted && d < two.start * 0.75 && two.start - d > 80.0 {
                        two.acted = true;
                        out.push(Intent::Escape);
                    }
                    self.two = Some(two);
                    self.set_state(a.id, CursorState::Drag);
                    self.set_state(b.id, CursorState::Drag);
                } else {
                    // let go: a string stretched away from the graph becomes a zone
                    if !two.acted && two.whence == TwoWhere::Stage && two.wide > two.start * 1.25 && two.wide > 120.0 {
                        if may(Id::StretchString) {
                            self.ghost = Some((ZoneShape::String { a: two.ends.0, b: two.ends.1 }, 0.0));
                            self.keep.reset();
                        } else {
                            self.deny(Id::StretchString, t, &mut out);
                        }
                    }
                    self.two = None;
                }
            }
        } else {
            self.two = None;
            self.copy = None;
            self.copying = None;
        }
        self.helper_pinching = helper_pinch;

        // --- both open palms swept apart: fit the view ---
        if let (Some(a), Some(b)) = (e_seen, h_seen)
            && !both_up
            && e_shape == Some(Shape::Open)
            && h_shape == Some(Shape::Open)
        {
            let (left, right) = if a.at[0] < b.at[0] { (a, b) } else { (b, a) };
            if left.speed.x < -1.4 && right.speed.x > 1.4 && self.curtain.is_none_or(|c| t - c > 1.0) {
                self.curtain = Some(t);
                self.sweep = Sweep::default();
                out.push(Intent::Act(Action::FitView));
            }
        }

        // --- the editing hand ---
        let Some(hand) = e else {
            self.was_pinching = false;
            return out;
        };
        if e_seen.is_none() {
            return out;
        }
        let two_handed = self.two.is_some();
        let s = e_shape.unwrap_or(hand.shape);
        let reach = if matches!(s, Shape::Point | Shape::Pinch) { 20.0 } else { 0.0 };
        let cursor = scene.port_near(hand.cursor, reach).unwrap_or(hand.cursor);
        if !self.gripping {
            out.push(Intent::Move(cursor));
        }
        let closed = hand.pinching && !self.was_pinching;
        let opened = !hand.pinching && self.was_pinching;
        self.was_pinching = hand.pinching;

        if closed && !two_handed && self.grab.is_none() && !self.gripping {
            self.grab = Some(if let Some((chip, rect)) = scene.chip_at(cursor) {
                if may(Id::Transport) {
                    self.chip.reset();
                    Grab::Chip { chip, rect }
                } else {
                    self.deny(Id::Transport, t, &mut out);
                    Grab::Spent
                }
            } else if let Some(row) = scene.param_at(cursor) {
                if may(Id::GrabTurn) {
                    out.push(Intent::TurnStart { node: row.node, key: row.key.clone() });
                    Grab::Turn { at: cursor, roll: hand.roll, delta: 0.0 }
                } else {
                    self.deny(Id::GrabTurn, t, &mut out);
                    Grab::Spent
                }
            } else if may(Id::GrabMove) || (scene.playable(cursor) && may(Id::Fader)) {
                out.push(Intent::Down(cursor));
                self.still.reset();
                Grab::Live { start: cursor, playing: scene.playable(cursor) && !may(Id::GrabMove) }
            } else {
                Grab::TapOnly { start: cursor, t0: t, moved: false }
            });
        }
        match self.grab.clone() {
            Some(Grab::Live { start, .. }) if hand.pinching => {
                self.set_state(hand.id, if cursor.distance(start) > HOLD_SLACK { CursorState::Drag } else { CursorState::Pinch });
                // a held node over the bin is thrown away after its hold
                match (scene.dragging, scene.bin) {
                    (Some(n), Some(bin)) if bin.contains(cursor) => {
                        let (p, fire) = self.bin.run(bin.center(), t, gestures::gesture(Id::ThrowAway).hold, f32::MAX);
                        self.rings.push(Ring { what: Id::ThrowAway, at: cursor, progress: p });
                        self.set_state(hand.id, CursorState::Hold);
                        if fire {
                            self.grab = Some(Grab::Spent);
                            self.bin.reset();
                            out.push(Intent::CancelDrag(cursor));
                            out.push(Intent::Delete(n));
                        }
                    }
                    _ => self.bin.reset(),
                }
                // one hand: a pinch held still on empty canvas opens the picker
                if one_hand && scene.empty_canvas(start) && matches!(self.grab, Some(Grab::Live { .. })) {
                    let (p, fire) = self.still.run(cursor, t, DWELL, HOLD_SLACK);
                    if p > 0.25 {
                        self.rings.push(Ring { what: Id::PullApart, at: cursor, progress: p });
                    }
                    if fire {
                        self.grab = Some(Grab::Spent);
                        out.push(Intent::CancelDrag(cursor));
                        out.push(Intent::OpenPicker(cursor));
                    }
                }
            }
            Some(Grab::TapOnly { start, t0, moved }) if hand.pinching => {
                let moved = moved || cursor.distance(start) > HOLD_SLACK;
                if moved {
                    self.set_state(hand.id, CursorState::Clutch);
                    self.deny(Id::GrabMove, t, &mut out);
                } else {
                    self.set_state(hand.id, CursorState::Pinch);
                }
                self.grab = Some(Grab::TapOnly { start, t0, moved });
            }
            Some(Grab::Turn { at, roll, delta }) if hand.pinching => {
                // a quarter turn of the wrist sweeps the whole range at full precision; pulling
                // the hand away from the dial makes the steps finer
                let away = cursor.distance(at);
                let precision = if away < 120.0 {
                    1.0
                } else if away < 240.0 {
                    0.5
                } else {
                    (0.25 - (away - 240.0) / 1600.0).clamp(0.1, 0.25)
                };
                let mut turned = hand.roll - roll;
                if turned > std::f32::consts::PI {
                    turned -= std::f32::consts::TAU;
                } else if turned < -std::f32::consts::PI {
                    turned += std::f32::consts::TAU;
                }
                let delta = delta + turned / std::f32::consts::FRAC_PI_2 * precision;
                self.grab = Some(Grab::Turn { at, roll: hand.roll, delta });
                self.dial = Some((at, precision));
                self.set_state(hand.id, CursorState::Drag);
                out.push(Intent::Turn { delta });
            }
            Some(Grab::Chip { chip, rect }) if hand.pinching => {
                if rect.expand(HOLD_SLACK).contains(cursor) {
                    let (p, fire) = self.chip.run(rect.center(), t, gestures::gesture(Id::Transport).hold, f32::MAX);
                    self.rings.push(Ring { what: Id::Transport, at: rect.center(), progress: p });
                    self.set_state(hand.id, CursorState::Hold);
                    if fire {
                        self.grab = Some(Grab::Spent);
                        out.push(Intent::Act(match chip {
                            Chip::Play => Action::PlayStop,
                            Chip::Rewind => Action::Rewind,
                        }));
                    }
                } else {
                    // moved off the chip before the ring filled: nothing happens
                    self.grab = Some(Grab::Spent);
                }
            }
            _ => {}
        }
        if opened {
            match self.grab.take() {
                Some(Grab::Live { .. }) => out.push(Intent::Up(cursor)),
                Some(Grab::TapOnly { start, t0, moved }) if !moved && t - t0 < 0.5 => out.push(Intent::Click(start)),
                Some(Grab::Turn { .. }) => {
                    self.dial = None;
                    out.push(Intent::TurnEnd { commit: true });
                }
                _ => {}
            }
            self.bin.reset();
            self.chip.reset();
        }
        if !hand.pinching {
            // nothing outlives its pinch
            self.grab = None;
        } else if self.grab.is_some() {
            self.dwell.reset();
        }
        let busy = self.grab.is_some() || two_handed || self.gripping || self.copy.is_some();

        // --- a V closed across a wire snips it; index and middle together draw ---
        if s == Shape::Vee && !busy {
            self.vee_at = Some(t);
        }
        if s != Shape::Pen {
            self.pen_blocked = false;
        }
        if s == Shape::Pen && !busy {
            if self.vee_at.is_some_and(|v| t - v < 0.6) && !self.drawing {
                self.vee_at = None;
                self.pen_blocked = true;
                if may(Id::Snip) {
                    out.push(Intent::Snip(cursor));
                } else {
                    self.deny(Id::Snip, t, &mut out);
                }
            } else if !self.pen_blocked && self.ghost.is_none() {
                if !may(Id::Pen) {
                    self.deny(Id::Pen, t, &mut out);
                } else {
                    if !self.drawing {
                        self.drawing = true;
                        self.trail.clear();
                    }
                    let far = self.trail.last().is_none_or(|(p, _)| (p[0] - hand.tip[0]).hypot(p[1] - hand.tip[1]) > 0.004);
                    if far && self.trail.len() < weavecraft_vision::hands::MAX_STROKE {
                        self.trail.push((hand.tip, t));
                    }
                    self.set_state(hand.id, CursorState::Drag);
                    // reaching the start again closes the loop at once
                    let pts: Vec<[f32; 2]> = self.trail.iter().map(|p| p.0).collect();
                    if let (Some(first), Some(last)) = (pts.first(), pts.last())
                        && stroke_length(&pts) > 0.3
                        && (first[0] - last[0]).hypot(first[1] - last[1]) < 0.03
                    {
                        self.finish_stroke();
                        self.pen_blocked = true;
                    }
                }
            }
        } else if self.drawing {
            self.finish_stroke();
        }

        // --- a drawn zone is kept after its hold; a wipe or a fist throws it away ---
        if let Some((zone, _)) = self.ghost {
            let (p, fire) = self.keep.run(Pos2::ZERO, t, gestures::gesture(Id::Pen).hold, f32::MAX);
            self.ghost = Some((zone, p));
            if fire {
                self.ghost = None;
                self.keep.reset();
                out.push(Intent::Zone(zone));
            }
        }

        // --- the index finger circling: undo, or redo the other way ---
        if s == Shape::Point && !busy {
            if let Some(turn) = self.winding.push([cursor.x, cursor.y], t, 4.0, 240.0) {
                if may(Id::RewindCircle) {
                    out.push(Intent::Act(match turn {
                        Turn::Anticlockwise => Action::Undo,
                        Turn::Clockwise => Action::Redo,
                    }));
                } else {
                    self.deny(Id::RewindCircle, t, &mut out);
                }
            }
        } else {
            self.winding.reset();
        }

        // --- an open hand swept to one side: a bookmark; swept back and forth: Escape ---
        // (the sweep that parted the curtain is not also a swipe)
        if s == Shape::Open && !busy && !both_up && hand.facing > 0.0 && self.curtain.is_none_or(|c| t - c > 0.8) {
            let v = hand.speed.x;
            let dt = 1.0 / 60.0;
            if v.abs() > 1.6 {
                if self.sweep.dir != 0.0 && v.signum() != self.sweep.dir {
                    self.end_stroke(t, &mut out);
                }
                self.sweep.dir = v.signum();
                self.sweep.travel += v.abs() * dt;
            } else if v.abs() < 0.5 {
                self.end_stroke(t, &mut out);
            }
        } else {
            self.sweep.dir = 0.0;
            self.sweep.travel = 0.0;
        }
        if let Some((dir, when)) = self.sweep.pending
            && t - when > 0.35
            && self.sweep.dir == 0.0
        {
            self.sweep.pending = None;
            out.push(Intent::Bookmark(if dir > 0.0 { 1 } else { -1 }));
        }

        // --- dwell: for hands that cannot pinch, holding still clicks ---
        if profile == HandsProfile::Dwell && !busy && matches!(s, Shape::Point | Shape::Relaxed) {
            let (p, fire) = self.dwell.run(cursor, t, DWELL, HOLD_SLACK);
            if p == 0.0 {
                self.dwell_armed = true;
            }
            if self.dwell_armed {
                if p > 0.2 {
                    self.rings.push(Ring { what: Id::PinchTap, at: cursor, progress: p });
                }
                if fire {
                    self.dwell_armed = false;
                    out.push(Intent::Click(cursor));
                }
            }
        } else {
            self.dwell.reset();
        }
        if hand.pinching && self.cursor_state(hand.id) == CursorState::Hover {
            self.set_state(hand.id, CursorState::Pinch);
        }
        out
    }

    fn set_state(&mut self, id: u32, state: CursorState) {
        if let Some(s) = self.states.iter_mut().find(|s| s.0 == id) {
            s.1 = state;
        }
    }

    /// The sweep stroke so far has ended: a second one the other way soon after is a wipe.
    fn end_stroke(&mut self, t: f64, out: &mut Vec<Intent>) {
        let (dir, travel) = (self.sweep.dir, self.sweep.travel);
        self.sweep.dir = 0.0;
        self.sweep.travel = 0.0;
        if dir == 0.0 || travel < 0.22 {
            return;
        }
        match self.sweep.pending {
            Some((before, when)) if before != dir && t - when < 0.6 => {
                self.sweep.pending = None;
                self.ghost = None;
                self.keep.reset();
                out.push(Intent::Escape);
            }
            _ => self.sweep.pending = Some((dir, t)),
        }
    }

    /// The pen was lifted: a loop becomes a region and a straight line a string, each as a ghost
    /// waiting for its hold; anything else is nothing.
    fn finish_stroke(&mut self) {
        self.drawing = false;
        let pts: Vec<[f32; 2]> = self.trail.iter().map(|p| p.0).collect();
        self.trail.clear();
        let Some(read) = read_stroke(&pts, 0.12) else { return };
        let zone = match read.kind {
            StrokeKind::Loop { centre, radius } => ZoneShape::Region { centre, radius },
            StrokeKind::Line { a, b } => ZoneShape::String { a, b },
            StrokeKind::Curve => return,
        };
        self.ghost = Some((zone, 0.0));
        self.keep.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hand(id: u32, editing: bool, shape: Shape, x: f32, y: f32) -> HandIn {
        HandIn {
            id,
            shape,
            pinching: shape == Shape::Pinch,
            unseen: 0.0,
            in_box: true,
            editing,
            cursor: pos2(x, y),
            at: [x / 1600.0, y / 1000.0],
            tip: [x / 1600.0, 1.0 - y / 1000.0],
            speed: Vec2::ZERO,
            roll: 0.0,
            facing: 1.0,
        }
    }

    fn scene() -> Scene {
        let node = |id: u64, x: f32, y: f32| SceneNode {
            id: NodeId(id),
            rect: Rect::from_min_size(pos2(x, y), vec2(170.0, 60.0)),
            ins: vec![pos2(x, y + 33.0)],
            outs: vec![pos2(x + 170.0, y + 33.0)],
        };
        let edge = Edge { from: weavecraft_graph::Socket { node: NodeId(1), port: 0 }, to: weavecraft_graph::Socket { node: NodeId(2), port: 0 } };
        Scene {
            screen: Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0)),
            graph: Some(Rect::from_min_size(pos2(200.0, 100.0), vec2(1000.0, 600.0))),
            nodes: vec![node(1, 300.0, 200.0), node(2, 700.0, 300.0)],
            wires: vec![(edge, pos2(470.0, 233.0), pos2(700.0, 333.0))],
            dragging: None,
            params: vec![ParamRow { node: NodeId(2), key: "gain".into(), rect: Rect::from_min_size(pos2(1300.0, 200.0), vec2(250.0, 24.0)) }],
            play: vec![Rect::from_min_size(pos2(200.0, 750.0), vec2(1000.0, 200.0))],
            chips: vec![(Chip::Play, Rect::from_min_size(pos2(700.0, 40.0), vec2(90.0, 30.0)))],
            bin: Some(Rect::from_min_size(pos2(600.0, 620.0), vec2(200.0, 80.0))),
        }
    }

    /// Runs frames of `hands` from `t0` for `secs` at 60 a second; returns every intent.
    fn run(r: &mut Reader, sc: &Scene, t0: f64, secs: f64, hands: &[HandIn]) -> Vec<Intent> {
        let mut all = Vec::new();
        let frames = (secs * 60.0).round() as usize;
        for i in 0..=frames {
            all.extend(r.step(t0 + i as f64 / 60.0, hands, sc, false, HandsProfile::TwoHands, false));
        }
        all
    }

    fn awake() -> Reader {
        Reader { awake: true, ..Reader::default() }
    }

    fn kinds(v: &[Intent]) -> Vec<&Intent> {
        v.iter().filter(|i| !matches!(i, Intent::Move(_))).collect()
    }

    #[test]
    fn asleep_nothing_acts_until_an_open_palm_is_held() {
        let sc = scene();
        let mut r = Reader::default();
        // a pinch on a node, a fist, a pen: nothing while asleep
        for shape in [Shape::Pinch, Shape::Fist, Shape::Pen, Shape::Point] {
            assert!(run(&mut r, &sc, 0.0, 0.5, &[hand(1, true, shape, 350.0, 230.0)]).is_empty(), "{shape:?} while asleep");
        }
        // an open palm fills the ring; taken away early, nothing
        let palm = hand(1, true, Shape::Open, 800.0, 500.0);
        assert!(run(&mut r, &sc, 1.0, 0.4, &[palm]).is_empty());
        assert!(r.rings.iter().any(|g| g.what == Id::Wake && g.progress > 0.5), "the ring shows the hold");
        assert!(run(&mut r, &sc, 1.5, 0.2, &[]).is_empty());
        assert!(!r.awake);
        // the back of the hand does not wake it
        assert!(run(&mut r, &sc, 2.0, 1.0, &[HandIn { facing: -1.0, ..palm }]).is_empty());
        let woke = run(&mut r, &sc, 4.0, 0.7, &[palm]);
        assert_eq!(kinds(&woke).first(), Some(&&Intent::Wake));
        assert!(r.awake);
        // and with no hand in the box for three seconds it sleeps again
        let slept = run(&mut r, &sc, 5.0, 3.2, &[]);
        assert_eq!(kinds(&slept), vec![&Intent::Sleep]);
        assert!(!r.awake);
    }

    #[test]
    fn a_pinch_presses_drags_and_lets_go_and_a_fist_of_the_other_hand_takes_it_back() {
        let sc = scene();
        let mut r = awake();
        let mut all = run(&mut r, &sc, 0.0, 0.1, &[hand(1, true, Shape::Point, 350.0, 230.0)]);
        all.extend(run(&mut r, &sc, 0.2, 0.1, &[hand(1, true, Shape::Pinch, 350.0, 230.0)]));
        all.extend(run(&mut r, &sc, 0.4, 0.1, &[hand(1, true, Shape::Pinch, 500.0, 400.0)]));
        assert_eq!(r.cursor_state(1), CursorState::Drag);
        all.extend(run(&mut r, &sc, 0.6, 0.1, &[hand(1, true, Shape::Open, 500.0, 400.0)]));
        assert_eq!(kinds(&all), vec![&Intent::Down(pos2(350.0, 230.0)), &Intent::Up(pos2(500.0, 400.0))]);
        // again, but the helper closes into a fist mid-drag: the drag is dropped, never committed
        let mut all = run(&mut r, &sc, 1.0, 0.1, &[hand(1, true, Shape::Pinch, 350.0, 230.0)]);
        all.extend(run(&mut r, &sc, 1.2, 0.2, &[hand(1, true, Shape::Pinch, 500.0, 400.0), hand(2, false, Shape::Fist, 1300.0, 800.0)]));
        all.extend(run(&mut r, &sc, 1.5, 0.1, &[hand(1, true, Shape::Open, 500.0, 400.0)]));
        let k = kinds(&all);
        assert!(k.contains(&&Intent::CancelDrag(pos2(500.0, 400.0))), "{k:?}");
        assert!(!k.iter().any(|i| matches!(i, Intent::Up(_))), "no release after a cancel: {k:?}");
        // and a hand lost for 300 ms does the same
        let mut all = run(&mut r, &sc, 2.0, 0.1, &[hand(1, true, Shape::Pinch, 350.0, 230.0)]);
        for i in 0..30 {
            let unseen = f64::from(i) / 60.0;
            all.extend(r.step(2.2 + unseen, &[HandIn { unseen, ..hand(1, true, Shape::Pinch, 350.0, 230.0) }], &sc, false, HandsProfile::TwoHands, false));
        }
        assert_eq!(kinds(&all).iter().filter(|i| matches!(i, Intent::CancelDrag(_))).count(), 1);
    }

    #[test]
    fn show_lock_needs_the_clutch_for_edits_but_not_for_taps_or_playing() {
        let sc = scene();
        let mut r = Reader { awake: true, show_lock: true, ..Reader::default() };
        // a drag on a node without the clutch: refused, with the lock cursor
        let mut all = run(&mut r, &sc, 0.0, 0.1, &[hand(1, true, Shape::Pinch, 350.0, 230.0)]);
        all.extend(run(&mut r, &sc, 0.2, 0.1, &[hand(1, true, Shape::Pinch, 500.0, 400.0)]));
        assert_eq!(r.cursor_state(1), CursorState::Clutch);
        all.extend(run(&mut r, &sc, 0.4, 0.1, &[hand(1, true, Shape::Open, 500.0, 400.0)]));
        assert_eq!(kinds(&all), vec![&Intent::Denied(Id::GrabMove)]);
        // a tap still selects
        let mut all = run(&mut r, &sc, 2.0, 0.1, &[hand(1, true, Shape::Pinch, 350.0, 230.0)]);
        all.extend(run(&mut r, &sc, 2.2, 0.1, &[hand(1, true, Shape::Open, 350.0, 230.0)]));
        assert_eq!(kinds(&all), vec![&Intent::Click(pos2(350.0, 230.0))]);
        // a Perform control plays without the clutch
        let mut all = run(&mut r, &sc, 3.0, 0.1, &[hand(1, true, Shape::Pinch, 400.0, 800.0)]);
        all.extend(run(&mut r, &sc, 3.2, 0.1, &[hand(1, true, Shape::Open, 600.0, 800.0)]));
        assert_eq!(kinds(&all), vec![&Intent::Down(pos2(400.0, 800.0)), &Intent::Up(pos2(600.0, 800.0))]);
        // with the helper's open palm low at the side, the node drag goes through; letting the
        // clutch go mid-drag drops it
        let clutch = hand(2, false, Shape::Open, 1400.0, 800.0);
        let mut all = run(&mut r, &sc, 4.0, 0.1, &[hand(1, true, Shape::Pinch, 350.0, 230.0), clutch]);
        assert!(r.clutch);
        all.extend(run(&mut r, &sc, 4.2, 0.1, &[hand(1, true, Shape::Pinch, 500.0, 400.0), clutch]));
        all.extend(run(&mut r, &sc, 4.4, 0.1, &[hand(1, true, Shape::Pinch, 500.0, 400.0)]));
        assert_eq!(kinds(&all), vec![&Intent::Down(pos2(350.0, 230.0)), &Intent::CancelDrag(pos2(500.0, 400.0))]);
        // the transport chip is guarded: the clutch and a hold
        run(&mut r, &sc, 5.0, 0.1, &[hand(1, true, Shape::Open, 740.0, 55.0)]);
        let mut all = run(&mut r, &sc, 6.0, 1.2, &[hand(1, true, Shape::Pinch, 740.0, 55.0)]);
        assert_eq!(kinds(&all), vec![&Intent::Denied(Id::Transport)]);
        all = run(&mut r, &sc, 8.0, 0.1, &[hand(1, true, Shape::Open, 740.0, 55.0), clutch]);
        all.extend(run(&mut r, &sc, 8.2, 0.5, &[hand(1, true, Shape::Pinch, 740.0, 55.0), clutch]));
        assert!(kinds(&all).is_empty(), "half a hold is nothing: {all:?}");
        all.extend(run(&mut r, &sc, 8.8, 0.7, &[hand(1, true, Shape::Pinch, 740.0, 55.0), clutch]));
        assert_eq!(kinds(&all), vec![&Intent::Act(Action::PlayStop)]);
    }

    #[test]
    fn both_palms_held_up_switch_show_lock_and_a_low_palm_is_only_the_clutch() {
        let sc = scene();
        let mut r = awake();
        let up = [hand(1, true, Shape::Open, 600.0, 300.0), hand(2, false, Shape::Open, 1000.0, 300.0)];
        assert!(kinds(&run(&mut r, &sc, 0.0, 1.0, &up)).is_empty(), "a second is not enough");
        assert_eq!(kinds(&run(&mut r, &sc, 1.1, 0.6, &up)), vec![&Intent::ToggleShowLock]);
        assert!(r.show_lock);
        // held on, it does not switch back by itself
        assert!(kinds(&run(&mut r, &sc, 1.8, 2.0, &up)).is_empty());
        // one palm low: the clutch, and no switch however long
        let low = [hand(1, true, Shape::Point, 600.0, 300.0), hand(2, false, Shape::Open, 1000.0, 800.0)];
        assert!(kinds(&run(&mut r, &sc, 5.0, 3.0, &low)).is_empty());
        assert!(r.clutch && r.show_lock);
    }

    #[test]
    fn fists_pan_and_zoom_the_view_and_never_press() {
        let sc = scene();
        let mut r = awake();
        let mut all = run(&mut r, &sc, 0.0, 0.2, &[hand(1, true, Shape::Fist, 600.0, 500.0)]);
        all.extend(run(&mut r, &sc, 0.3, 0.0, &[hand(1, true, Shape::Fist, 700.0, 520.0)]));
        let pans: Vec<Vec2> = all.iter().filter_map(|i| if let Intent::Pan(v) = i { Some(*v) } else { None }).collect();
        let total = pans.iter().fold(Vec2::ZERO, |a, b| a + *b);
        assert!((total.x - 100.0).abs() < 1.0 && (total.y - 20.0).abs() < 1.0, "{total:?}");
        assert!(!all.iter().any(|i| matches!(i, Intent::Down(_) | Intent::Click(_))), "a closed hand is never a click");
        // two fists spread: zoom in about their middle
        let mut r = awake();
        run(&mut r, &sc, 0.0, 0.2, &[hand(1, true, Shape::Fist, 700.0, 500.0), hand(2, false, Shape::Fist, 900.0, 500.0)]);
        let z = run(&mut r, &sc, 0.3, 0.0, &[hand(1, true, Shape::Fist, 650.0, 500.0), hand(2, false, Shape::Fist, 950.0, 500.0)]);
        let zoom = z.iter().find_map(|i| if let Intent::Zoom { factor, about } = i { Some((*factor, *about)) } else { None }).unwrap();
        assert!(zoom.0 > 1.0 && (zoom.1.x - 800.0).abs() < 1.0, "{zoom:?}");
    }

    #[test]
    fn two_pinches_pulled_apart_open_the_picker_on_empty_canvas_and_make_a_string_elsewhere() {
        let sc = scene();
        let mut r = awake();
        // on empty canvas of the editor
        let mut all = run(&mut r, &sc, 0.0, 0.1, &[hand(1, true, Shape::Pinch, 550.0, 500.0), hand(2, false, Shape::Pinch, 650.0, 500.0)]);
        all.extend(run(&mut r, &sc, 0.2, 0.1, &[hand(1, true, Shape::Pinch, 450.0, 500.0), hand(2, false, Shape::Pinch, 750.0, 500.0)]));
        let k = kinds(&all);
        assert!(k.contains(&&Intent::OpenPicker(pos2(600.0, 500.0))), "{k:?}");
        assert!(!k.iter().any(|i| matches!(i, Intent::Up(_))), "the first pinch's press was taken back, not let go: {k:?}");
        all = run(&mut r, &sc, 0.5, 0.1, &[hand(1, true, Shape::Open, 450.0, 500.0), hand(2, false, Shape::Open, 750.0, 500.0)]);
        assert!(kinds(&all).is_empty() && r.ghost.is_none());
        // starting on a node: not a pull apart
        let mut all = run(&mut r, &sc, 1.0, 0.1, &[hand(1, true, Shape::Pinch, 350.0, 230.0), hand(2, false, Shape::Pinch, 450.0, 230.0)]);
        all.extend(run(&mut r, &sc, 1.2, 0.1, &[hand(1, true, Shape::Pinch, 250.0, 230.0), hand(2, false, Shape::Pinch, 650.0, 230.0)]));
        assert!(!all.iter().any(|i| matches!(i, Intent::OpenPicker(_))));
        run(&mut r, &sc, 1.4, 0.1, &[hand(1, true, Shape::Open, 250.0, 230.0), hand(2, false, Shape::Open, 650.0, 230.0)]);
        // away from the graph: a string, kept after its hold
        let mut all = run(&mut r, &sc, 2.0, 0.1, &[hand(1, true, Shape::Pinch, 1300.0, 500.0), hand(2, false, Shape::Pinch, 1400.0, 500.0)]);
        all.extend(run(&mut r, &sc, 2.2, 0.1, &[hand(1, true, Shape::Pinch, 1250.0, 500.0), hand(2, false, Shape::Pinch, 1550.0, 500.0)]));
        all.extend(run(&mut r, &sc, 2.4, 0.3, &[hand(1, true, Shape::Open, 1250.0, 500.0), hand(2, false, Shape::Relaxed, 1550.0, 800.0)]));
        assert!(matches!(r.ghost, Some((ZoneShape::String { .. }, p)) if p > 0.0 && p < 1.0), "{:?}", r.ghost);
        all.extend(run(&mut r, &sc, 2.8, 0.7, &[hand(1, true, Shape::Relaxed, 1250.0, 500.0), hand(2, false, Shape::Relaxed, 1550.0, 800.0)]));
        assert!(all.iter().any(|i| matches!(i, Intent::Zone(ZoneShape::String { .. }))), "{:?}", kinds(&all));
        // pushed together: Escape
        let mut all = run(&mut r, &sc, 5.0, 0.1, &[hand(1, true, Shape::Pinch, 400.0, 500.0), hand(2, false, Shape::Pinch, 800.0, 500.0)]);
        all.extend(run(&mut r, &sc, 5.2, 0.1, &[hand(1, true, Shape::Pinch, 550.0, 500.0), hand(2, false, Shape::Pinch, 650.0, 500.0)]));
        assert!(kinds(&all).contains(&&Intent::Escape));
    }

    #[test]
    fn a_held_node_over_the_bin_is_deleted_after_its_hold_and_copied_off_by_the_other_hand() {
        let mut sc = scene();
        let mut r = awake();
        run(&mut r, &sc, 0.0, 0.1, &[hand(1, true, Shape::Pinch, 350.0, 230.0)]);
        sc.dragging = Some(NodeId(1));
        // over the bin, but off again before the ring fills: nothing
        let mut all = run(&mut r, &sc, 0.2, 0.5, &[hand(1, true, Shape::Pinch, 700.0, 660.0)]);
        assert!(r.rings.iter().any(|g| g.what == Id::ThrowAway));
        all.extend(run(&mut r, &sc, 0.8, 0.2, &[hand(1, true, Shape::Pinch, 700.0, 400.0)]));
        assert!(!all.iter().any(|i| matches!(i, Intent::Delete(_))));
        all = run(&mut r, &sc, 1.1, 1.0, &[hand(1, true, Shape::Pinch, 700.0, 660.0)]);
        assert_eq!(kinds(&all), vec![&Intent::CancelDrag(pos2(700.0, 660.0)), &Intent::Delete(NodeId(1))]);
        run(&mut r, &sc, 2.2, 0.1, &[hand(1, true, Shape::Open, 700.0, 660.0)]);
        // copy off: the helper pinches the held node and pulls
        let mut r = awake();
        sc.dragging = None;
        run(&mut r, &sc, 0.0, 0.1, &[hand(1, true, Shape::Pinch, 350.0, 230.0), hand(2, false, Shape::Open, 380.0, 240.0)]);
        sc.dragging = Some(NodeId(1));
        let mut all = run(&mut r, &sc, 0.2, 0.1, &[hand(1, true, Shape::Pinch, 350.0, 230.0), hand(2, false, Shape::Pinch, 380.0, 240.0)]);
        all.extend(run(&mut r, &sc, 0.4, 0.1, &[hand(1, true, Shape::Pinch, 350.0, 230.0), hand(2, false, Shape::Pinch, 900.0, 500.0)]));
        assert_eq!(r.copying, Some((NodeId(1), pos2(900.0, 500.0))));
        all.extend(run(&mut r, &sc, 0.6, 0.1, &[hand(1, true, Shape::Pinch, 350.0, 230.0), hand(2, false, Shape::Open, 900.0, 500.0)]));
        assert!(all.contains(&Intent::Duplicate { node: NodeId(1), at: pos2(900.0, 500.0) }), "{:?}", kinds(&all));
    }

    #[test]
    fn a_parameter_is_turned_by_the_wrist_finer_from_afar_and_set_on_release() {
        let sc = scene();
        let mut r = awake();
        let at = |roll: f32, x: f32| HandIn { roll, ..hand(1, true, Shape::Pinch, x, 212.0) };
        let mut all = run(&mut r, &sc, 0.0, 0.1, &[at(0.0, 1400.0)]);
        assert!(all.contains(&Intent::TurnStart { node: NodeId(2), key: "gain".into() }));
        all = run(&mut r, &sc, 0.2, 0.0, &[at(std::f32::consts::FRAC_PI_4, 1400.0)]);
        let d1 = all.iter().find_map(|i| if let Intent::Turn { delta } = i { Some(*delta) } else { None }).unwrap();
        assert!((d1 - 0.5).abs() < 0.01, "an eighth of a turn is half the range: {d1}");
        // the same turn again from far away adds less
        run(&mut r, &sc, 0.3, 0.0, &[at(std::f32::consts::FRAC_PI_4, 1000.0)]);
        all = run(&mut r, &sc, 0.4, 0.0, &[at(std::f32::consts::FRAC_PI_2, 1000.0)]);
        let d2 = all.iter().find_map(|i| if let Intent::Turn { delta } = i { Some(*delta) } else { None }).unwrap();
        assert!(d2 - d1 > 0.05 && d2 - d1 < 0.2, "finer steps away from the dial: {}", d2 - d1);
        assert!(r.dial.is_some_and(|d| d.1 < 0.5));
        all = run(&mut r, &sc, 0.5, 0.1, &[HandIn { roll: std::f32::consts::FRAC_PI_2, ..hand(1, true, Shape::Open, 1000.0, 212.0) }]);
        assert_eq!(kinds(&all), vec![&Intent::TurnEnd { commit: true }]);
        assert!(!all.iter().any(|i| matches!(i, Intent::Down(_))), "a turn never presses the slider under it");
    }

    #[test]
    fn a_closed_v_snips_a_pen_draws_a_zone_and_a_circle_undoes() {
        let sc = scene();
        let mut r = awake();
        // a V held, then closed: snip at the cursor, and the closed fingers do not start drawing
        run(&mut r, &sc, 0.0, 0.3, &[hand(1, true, Shape::Vee, 585.0, 283.0)]);
        let all = run(&mut r, &sc, 0.4, 0.3, &[hand(1, true, Shape::Pen, 585.0, 283.0)]);
        assert_eq!(kinds(&all), vec![&Intent::Snip(pos2(585.0, 283.0))]);
        assert!(r.trail.is_empty());
        assert!(sc.wire_near(pos2(585.0, 283.0), 24.0).is_some() && sc.wire_near(pos2(585.0, 500.0), 24.0).is_none());
        run(&mut r, &sc, 0.8, 0.2, &[hand(1, true, Shape::Open, 585.0, 283.0)]);
        // the pen draws a loop in the air; lifted, it is a ghost region, kept after its hold
        run(&mut r, &sc, 1.0, 0.15, &[hand(1, true, Shape::Pen, 1500.0, 500.0)]);
        let mut t = 1.2;
        let mut all = Vec::new();
        for i in 0..=56 {
            let a = i as f32 / 60.0 * std::f32::consts::TAU;
            let (x, y) = (1350.0 + 150.0 * a.cos(), 500.0 + 150.0 * a.sin());
            all.extend(r.step(t, &[hand(1, true, Shape::Pen, x, y)], &sc, false, HandsProfile::TwoHands, false));
            t += 1.0 / 60.0;
        }
        assert!(r.trail.len() > 30);
        all.extend(run(&mut r, &sc, t, 0.2, &[hand(1, true, Shape::Point, 1500.0, 480.0)]));
        let Some((ZoneShape::Region { centre, radius }, _)) = r.ghost else { panic!("no ghost: {:?}", r.ghost) };
        assert!((centre[0] - 1350.0 / 1600.0).abs() < 0.01 && (radius[0] - 150.0 / 1600.0).abs() < 0.01, "{centre:?} {radius:?}");
        all.extend(run(&mut r, &sc, t + 0.3, 0.8, &[hand(1, true, Shape::Relaxed, 1500.0, 480.0)]));
        assert!(all.iter().any(|i| matches!(i, Intent::Zone(ZoneShape::Region { .. }))));
        // the index finger circling anticlockwise on screen: undo
        let mut r = awake();
        let mut all = Vec::new();
        for i in 0..=70 {
            let a = -(i as f32) / 60.0 * std::f32::consts::TAU;
            all.extend(r.step(
                f64::from(i) / 60.0,
                &[hand(1, true, Shape::Point, 1350.0 + 90.0 * a.cos(), 500.0 + 90.0 * a.sin())],
                &sc,
                false,
                HandsProfile::TwoHands,
                false,
            ));
        }
        assert_eq!(kinds(&all), vec![&Intent::Act(Action::Undo)]);
    }

    #[test]
    fn a_swipe_goes_to_a_bookmark_a_wipe_escapes_and_parted_palms_fit_the_view() {
        let sc = scene();
        let moving = |vx: f32, x: f32| HandIn { speed: vec2(vx, 0.0), ..hand(1, true, Shape::Open, x, 500.0) };
        let mut r = awake();
        let mut all = run(&mut r, &sc, 0.0, 0.2, &[moving(2.5, 700.0)]);
        all.extend(run(&mut r, &sc, 0.3, 0.6, &[moving(0.0, 1100.0)]));
        assert_eq!(kinds(&all), vec![&Intent::Bookmark(1)]);
        // there and back: a wipe, and no bookmark
        let mut all = run(&mut r, &sc, 2.0, 0.2, &[moving(2.5, 700.0)]);
        all.extend(run(&mut r, &sc, 2.25, 0.2, &[moving(-2.5, 1100.0)]));
        all.extend(run(&mut r, &sc, 2.5, 0.8, &[moving(0.0, 700.0)]));
        assert_eq!(kinds(&all), vec![&Intent::Escape]);
        // both palms swept apart
        let two = [
            HandIn { speed: vec2(-2.0, 0.0), ..hand(1, true, Shape::Open, 600.0, 700.0) },
            HandIn { speed: vec2(2.0, 0.0), ..hand(2, false, Shape::Open, 1000.0, 800.0) },
        ];
        let all = run(&mut r, &sc, 5.0, 0.2, &two);
        assert_eq!(kinds(&all), vec![&Intent::Act(Action::FitView)]);
    }

    #[test]
    fn the_dwell_profile_clicks_by_holding_still_and_one_hand_opens_the_picker_by_a_held_pinch() {
        let sc = scene();
        let mut r = awake();
        let mut all = Vec::new();
        for i in 0..=80 {
            all.extend(r.step(f64::from(i) / 60.0, &[hand(1, true, Shape::Point, 350.0, 230.0)], &sc, false, HandsProfile::Dwell, false));
        }
        assert_eq!(kinds(&all), vec![&Intent::Click(pos2(350.0, 230.0))], "one click, not one per frame");
        let mut r = awake();
        let mut all = Vec::new();
        for i in 0..=70 {
            all.extend(r.step(f64::from(i) / 60.0, &[hand(7, false, Shape::Pinch, 600.0, 500.0)], &sc, false, HandsProfile::OneHand, false));
        }
        let k = kinds(&all);
        assert_eq!(k, vec![&Intent::Down(pos2(600.0, 500.0)), &Intent::CancelDrag(pos2(600.0, 500.0)), &Intent::OpenPicker(pos2(600.0, 500.0))], "{k:?}");
    }

    #[test]
    fn a_hand_near_a_port_snaps_to_it() {
        let sc = scene();
        assert_eq!(sc.port_near(pos2(478.0, 240.0), 20.0), Some(pos2(470.0, 233.0)));
        assert_eq!(sc.port_near(pos2(520.0, 280.0), 20.0), None);
        let mut r = awake();
        let all = run(&mut r, &sc, 0.0, 0.0, &[hand(1, true, Shape::Point, 478.0, 240.0)]);
        assert_eq!(all, vec![Intent::Move(pos2(470.0, 233.0))]);
    }
}
