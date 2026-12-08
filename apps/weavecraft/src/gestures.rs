//! The hand gestures in one table, beside the action table: each has a name, the pose that makes
//! it, what it does, how protected it is and the action or engine command it ends in. A gesture
//! is another way to run a command the app already has, so the keyboard and the mouse keep
//! working and one undo step covers each edit.
//!
//! The table is what the shortcut list shows in its Hands column and what the reader
//! (`hands_reader.rs`) takes its hold times and tiers from; a test keeps every gesture tied to an
//! action or a command.

use crate::actions::Action;
use crate::app::WeaveApp;

/// The gestures.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Id {
    Wake,
    Sleep,
    ShowLock,
    Clutch,
    Aim,
    PinchTap,
    GrabMove,
    Wire,
    Snip,
    PullApart,
    PushTogether,
    CopyOff,
    ThrowAway,
    GrabTurn,
    Fader,
    SteerPad,
    Pen,
    StretchString,
    Grip,
    PartCurtain,
    Swipe,
    Wipe,
    PushPull,
    RewindCircle,
    Transport,
}

/// How protected a gesture is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    /// No document change, or only the view. Works in Show lock.
    Free,
    /// One undo step. Needs the clutch in Show lock.
    Edit,
    /// Destructive, or heard by the audience: a hold confirms it, and Show lock also asks for
    /// the clutch.
    Guarded,
}

impl Tier {
    pub fn label(self) -> &'static str {
        match self {
            Tier::Free => "Free",
            Tier::Edit => "Edit",
            Tier::Guarded => "Guarded",
        }
    }
}

/// What a gesture ends in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// A row of the action table.
    Act(Action),
    /// An engine command, by the name History shows for it.
    Cmd(&'static str),
    /// The view or the mode itself: nothing in the document changes.
    View(&'static str),
}

/// One gesture.
#[derive(Clone, Copy, Debug)]
pub struct Gesture {
    pub id: Id,
    /// The English name (the caller translates it).
    pub name: &'static str,
    /// The pose and motion that make it.
    pub pose: &'static str,
    /// What it does.
    pub does: &'static str,
    pub tier: Tier,
    /// It plays the patch (a Perform control, the Morph Pad): live in Show lock without the
    /// clutch, like the Free gestures.
    pub plays: bool,
    /// Seconds the pose is held before it acts; 0 for none.
    pub hold: f32,
    pub ends: &'static [End],
    /// Empty for a gesture the app reads now; else what it waits for.
    pub later: &'static str,
}

/// Seconds a hand may be lost before an unfinished drag or turn goes back to where it started.
pub const LOST_CANCELS: f64 = 0.3;
/// Seconds with no hand in the work box before Hands goes to sleep.
pub const SLEEP_AFTER: f64 = 3.0;
/// Seconds the back of the hand is shown to put Hands to sleep.
pub const BACK_SLEEPS: f64 = 1.0;
/// A hold empties when the cursor moves farther than this many points.
pub const HOLD_SLACK: f32 = 12.0;
/// Seconds the hand cursors fade after the mouse moved: the mouse wins.
pub const MOUSE_WINS: f64 = 1.0;
/// Seconds of hovering still that click, in the dwell profile.
pub const DWELL: f32 = 0.8;

pub const GESTURES: [Gesture; 25] = [
    Gesture {
        id: Id::Wake,
        name: "Wake",
        pose: "Open palm toward the camera, held still",
        does: "Hands wake and get cursors. The document does not change.",
        tier: Tier::Free,
        plays: false,
        hold: 0.6,
        ends: &[End::Act(Action::ToggleHands), End::View("hands awake")],
        later: "",
    },
    Gesture {
        id: Id::Sleep,
        name: "Sleep",
        pose: "Both hands down, or the back of the hand shown for a second",
        does: "The cursors fade. Tracking keeps running, but nothing acts.",
        tier: Tier::Free,
        plays: false,
        hold: 0.0,
        ends: &[End::Act(Action::ToggleHands), End::View("hands asleep")],
        later: "",
    },
    Gesture {
        id: Id::ShowLock,
        name: "Show lock",
        pose: "Both palms up toward the camera, held",
        does: "Switches between Edit and Show lock.",
        tier: Tier::Guarded,
        plays: false,
        hold: 1.5,
        ends: &[End::Act(Action::ShowLock)],
        later: "",
    },
    Gesture {
        id: Id::Clutch,
        name: "Clutch",
        pose: "The other hand's open palm, low at the side; or Space held; or a pedal",
        does: "Allows editing while it is held. Show lock asks for it before any edit.",
        tier: Tier::Free,
        plays: false,
        hold: 0.0,
        ends: &[End::View("clutch")],
        later: "",
    },
    Gesture {
        id: Id::Aim,
        name: "Aim",
        pose: "Index finger out",
        does: "Aims the hand cursor: near a port it snaps to it. A hand in any pose moves its cursor.",
        tier: Tier::Free,
        plays: false,
        hold: 0.0,
        ends: &[End::View("pointer")],
        later: "",
    },
    Gesture {
        id: Id::PinchTap,
        name: "Pinch tap",
        pose: "Thumb to index and apart",
        does: "Clicks what is under the cursor: selects a node, presses a button, picks a row.",
        tier: Tier::Free,
        plays: false,
        hold: 0.0,
        ends: &[End::View("click")],
        later: "",
    },
    Gesture {
        id: Id::GrabMove,
        name: "Grab and move",
        pose: "Pinch on a node, hold and drag",
        does: "Moves the node and drops it on release. A fist of the other hand sends it back.",
        tier: Tier::Edit,
        plays: false,
        hold: 0.0,
        ends: &[End::Cmd("Move Node")],
        later: "",
    },
    Gesture {
        id: Id::Wire,
        name: "Wire",
        pose: "Pinch an output port, drag to an input",
        does: "Connects the two. Let go on empty canvas for the list of nodes that fit.",
        tier: Tier::Edit,
        plays: false,
        hold: 0.0,
        ends: &[End::Cmd("Connect"), End::Cmd("Add Wired Node")],
        later: "",
    },
    Gesture {
        id: Id::Snip,
        name: "Snip",
        pose: "Two fingers in a V, closed across a wire",
        does: "Removes that wire.",
        tier: Tier::Edit,
        plays: false,
        hold: 0.0,
        ends: &[End::Cmd("Disconnect")],
        later: "",
    },
    Gesture {
        id: Id::PullApart,
        name: "Pull apart",
        pose: "Two pinches on empty canvas, pulled apart",
        does: "Opens the ring of node families between the hands; the node picked through it lands there.",
        tier: Tier::Edit,
        plays: false,
        hold: 0.0,
        ends: &[End::Act(Action::Radial), End::Act(Action::AddNode)],
        later: "",
    },
    Gesture {
        id: Id::PushTogether,
        name: "Push together",
        pose: "Two pinches pushed together",
        does: "Closes the search or the menu that is open.",
        tier: Tier::Free,
        plays: false,
        hold: 0.0,
        ends: &[End::View("Escape")],
        later: "",
    },
    Gesture {
        id: Id::CopyOff,
        name: "Copy off",
        pose: "Hold a node, pinch it with the other hand and pull",
        does: "Duplicates the node where the second hand lets go.",
        tier: Tier::Edit,
        plays: false,
        hold: 0.0,
        ends: &[End::Act(Action::Duplicate)],
        later: "",
    },
    Gesture {
        id: Id::ThrowAway,
        name: "Throw away",
        pose: "Hold a node over the bin at the bottom edge",
        does: "Deletes the node.",
        tier: Tier::Guarded,
        plays: false,
        hold: 0.8,
        ends: &[End::Act(Action::Delete)],
        later: "",
    },
    Gesture {
        id: Id::GrabTurn,
        name: "Grab and turn",
        pose: "Pinch a parameter in the Inspector, roll the wrist",
        does: "Turns the value like a knob; pull the hand away from the dial for finer steps.",
        tier: Tier::Edit,
        plays: false,
        hold: 0.0,
        ends: &[End::Cmd("Change Parameter")],
        later: "",
    },
    Gesture {
        id: Id::Fader,
        name: "Fader",
        pose: "Pinch a Perform control, move the hand",
        does: "The control follows the hand; letting go keeps the value.",
        tier: Tier::Edit,
        plays: true,
        hold: 0.0,
        ends: &[End::Cmd("Change Parameter"), End::Cmd("Move Macro")],
        later: "",
    },
    Gesture {
        id: Id::SteerPad,
        name: "Steer the pad",
        pose: "Pinch the Morph Pad's point, move the hand",
        does: "Moves the Morph Pad point and blends the snapshots.",
        tier: Tier::Edit,
        plays: true,
        hold: 0.0,
        ends: &[End::Cmd("Move Morph Point")],
        later: "",
    },
    Gesture {
        id: Id::Pen,
        name: "Pen",
        pose: "Index and middle fingers out together; fold the middle to lift",
        does: "Draws in the air. A closed loop becomes a Hand Zone region, a straight line a string.",
        tier: Tier::Edit,
        plays: false,
        hold: 0.8,
        ends: &[End::Cmd("Add Node")],
        later: "",
    },
    Gesture {
        id: Id::StretchString,
        name: "Stretch a string",
        pose: "Two pinches away from the graph, pulled apart, then let go",
        does: "Makes a Hand Zone string between the hands: the longer the string, the lower its note.",
        tier: Tier::Edit,
        plays: false,
        hold: 0.8,
        ends: &[End::Cmd("Add Node")],
        later: "",
    },
    Gesture {
        id: Id::Grip,
        name: "Grip the world",
        pose: "One or both fists, moved",
        does: "One fist pans the graph. Two fists pan, and spread or close to zoom.",
        tier: Tier::Free,
        plays: false,
        hold: 0.0,
        ends: &[End::View("pan"), End::Act(Action::ZoomIn), End::Act(Action::ZoomOut)],
        later: "",
    },
    Gesture {
        id: Id::PartCurtain,
        name: "Part the curtain",
        pose: "Both palms out, swept apart fast",
        does: "Fits the whole graph in view.",
        tier: Tier::Free,
        plays: false,
        hold: 0.0,
        ends: &[End::Act(Action::FitView)],
        later: "",
    },
    Gesture {
        id: Id::Swipe,
        name: "Swipe",
        pose: "Open hand, swept to one side",
        does: "Goes to the next or the previous bookmark.",
        tier: Tier::Free,
        plays: false,
        hold: 0.0,
        ends: &[End::View("bookmarks")],
        later: "",
    },
    Gesture {
        id: Id::Wipe,
        name: "Wipe",
        pose: "Flat hand swept back and forth",
        does: "Closes any search, menu or ghost. It never clears the graph.",
        tier: Tier::Free,
        plays: false,
        hold: 0.0,
        ends: &[End::View("Escape")],
        later: "",
    },
    Gesture {
        id: Id::PushPull,
        name: "Push and pull",
        pose: "A pinched node pushed away or drawn near",
        does: "Moves the node to a deeper or nearer layer.",
        tier: Tier::Edit,
        plays: false,
        hold: 0.0,
        ends: &[End::Cmd("Move Node")],
        later: "It needs the layered 3D view, which is not built yet.",
    },
    Gesture {
        id: Id::RewindCircle,
        name: "Rewind circle",
        pose: "Index finger circles anticlockwise; clockwise to redo",
        does: "Undoes or redoes one step.",
        tier: Tier::Edit,
        plays: false,
        hold: 0.0,
        ends: &[End::Act(Action::Undo), End::Act(Action::Redo)],
        later: "",
    },
    Gesture {
        id: Id::Transport,
        name: "Play, Stop, Rewind",
        pose: "Pinch and hold on the Play or Rewind chip",
        does: "Starts or stops the engine, or starts it over.",
        tier: Tier::Guarded,
        plays: false,
        hold: 1.0,
        ends: &[End::Act(Action::PlayStop), End::Act(Action::Rewind)],
        later: "",
    },
];

/// The row of a gesture.
pub fn gesture(id: Id) -> &'static Gesture {
    GESTURES.iter().find(|g| g.id == id).unwrap_or(&GESTURES[0])
}

/// Whether a gesture may act now: Free and playing gestures always, the others when Show lock
/// is off or the clutch is held.
pub fn allowed(id: Id, show_lock: bool, clutch: bool) -> bool {
    let g = gesture(id);
    g.later.is_empty() && (g.tier == Tier::Free || g.plays || !show_lock || clutch)
}

/// The gestures under the shortcut list: each with its pose, what it does and how protected it
/// is. One the app cannot read yet says what it waits for.
pub fn list(app: &WeaveApp, ui: &mut egui::Ui, weak: egui::Color32) {
    ui.add_space(8.0);
    ui.label(egui::RichText::new(tl!("Hand gestures")).strong());
    egui::Grid::new("weavecraft-gesture-grid").num_columns(3).spacing([18.0, 4.0]).striped(true).show(ui, |ui| {
        for g in &GESTURES {
            let ends: Vec<String> = g
                .ends
                .iter()
                .map(|e| match e {
                    End::Act(a) => tl!(a.name(app)).to_string(),
                    End::Cmd(label) => tl!(*label).to_string(),
                    End::View(what) => tl!(*what).to_string(),
                })
                .collect();
            ui.label(tl!(g.name)).on_hover_text(tlf!("Ends in: {commands}", commands = ends.join(", ")));
            let what = if g.later.is_empty() { format!("{}. {}", tl!(g.pose), tl!(g.does)) } else { format!("{}. {}", tl!(g.pose), tl!(g.later)) };
            ui.label(egui::RichText::new(what).color(weak));
            ui.label(egui::RichText::new(tl!(g.tier.label())).monospace().color(weak));
            ui.end_row();
        }
    });
}

/// The gestures that run an action, as English names, for the shortcut overlay's Hands column.
pub fn for_action(a: Action) -> Vec<&'static str> {
    GESTURES.iter().filter(|g| g.later.is_empty() && g.ends.contains(&End::Act(a))).map(|g| g.name).collect()
}

#[cfg(test)]
mod tests {
    use weavecraft_engine::Command;
    use weavecraft_graph::{Edge, NodeId, Socket};

    use super::*;

    #[test]
    fn every_gesture_ends_in_an_action_or_a_command_and_every_edit_in_one_of_those() {
        let s = Socket { node: NodeId(1), port: 0 };
        let spec = weavecraft_nodes::spec("control.value", [0.0, 0.0]).unwrap();
        let labels: Vec<&str> = [
            Command::MoveNode { id: NodeId(1), pos: [0.0, 0.0] },
            Command::Connect { edge: Edge { from: s, to: s } },
            Command::Disconnect { edge: Edge { from: s, to: s } },
            Command::AddNode { node: spec.clone() },
            Command::AddWired { node: spec, wire: weavecraft_engine::NewWire::FromOutput { from: s, port: 0 }, parent: None },
            Command::SetParam { id: NodeId(1), key: "value".into(), value: Some(0.0) },
            Command::SetMacroValue { name: "m".into(), value: 0.0 },
            Command::SetMorphPoint { x: 0.0, y: 0.0 },
        ]
        .iter()
        .map(Command::label)
        .collect();
        for g in &GESTURES {
            assert!(!g.ends.is_empty(), "{:?} ends in nothing", g.id);
            for e in g.ends {
                match e {
                    End::Act(a) => assert!(Action::ALL.contains(a), "{:?}: {a:?} is not in the action table", g.id),
                    End::Cmd(label) => assert!(labels.contains(label), "{:?}: no engine command is called {label:?}", g.id),
                    End::View(what) => assert!(!what.is_empty()),
                }
            }
            let changes = g.ends.iter().any(|e| !matches!(e, End::View(_)));
            if g.tier != Tier::Free {
                assert!(changes, "{:?} changes the document, so it must end in an action or a command", g.id);
            }
            assert!(g.hold == 0.0 || (0.5..=2.0).contains(&g.hold), "{:?}: a hold the hand can learn", g.id);
            assert!(g.tier != Tier::Guarded || g.hold > 0.0, "{:?} is guarded, so a hold confirms it", g.id);
        }
        for (i, a) in GESTURES.iter().enumerate() {
            assert!(GESTURES.iter().skip(i + 1).all(|b| b.id != a.id && b.name != a.name), "{:?} is listed twice", a.id);
        }
    }

    #[test]
    fn show_lock_lets_free_and_playing_gestures_through_and_asks_the_clutch_for_the_rest() {
        for g in &GESTURES {
            if !g.later.is_empty() {
                assert!(!allowed(g.id, false, true), "{:?} is not built", g.id);
                continue;
            }
            assert!(allowed(g.id, false, false), "{:?} in Edit", g.id);
            assert!(allowed(g.id, true, true), "{:?} with the clutch", g.id);
            assert_eq!(allowed(g.id, true, false), g.tier == Tier::Free || g.plays, "{:?} in Show lock", g.id);
        }
        assert!(!allowed(Id::GrabMove, true, false) && allowed(Id::Fader, true, false) && allowed(Id::Grip, true, false));
        assert_eq!(for_action(Action::Undo), vec!["Rewind circle"]);
        assert!(for_action(Action::Save).is_empty());
    }
}
