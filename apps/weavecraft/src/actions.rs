//! The app's commands in one table: each has a name, an icon from the suite's set, a shortcut, a
//! scope and an enabled state, so the menus, the toolbar, the context menus, Command Search, the
//! radial menus and the shortcut overlay all show and run the same thing ([`WeaveApp::act`]).
//!
//! Document changes still go through the engine's commands; an action is the user's side of one
//! (or of a view change, which is not an undo step).
//!
//! ## Scopes
//!
//! A shortcut listens in one [`Scope`]: everywhere ([`Scope::Window`]), in one workspace
//! ([`Scope::Workspace`]), in the node editor ([`Scope::Graph`]) or in one other panel
//! ([`Scope::Panel`]). The panel that has the keys is the one the pointer last moved into or that
//! last took the keyboard focus; F6 and Shift+F6 move the keys from panel to panel. Where two
//! scopes could hear the same key the panel's wins, then the workspace's, then the window's; the
//! tests below keep any two bindings that can be live at once apart.
//!
//! ## Adding a row
//!
//! Add the variant, put it in [`Action::ALL`], and give it a name, a scope and a shortcut (every
//! action has one; the clash test says when a key is taken in its scope). An icon, a line of
//! help, `enabled` and `checked` are optional. Then make `act` run it.

use egui::{Key, KeyboardShortcut, Modifiers};
use weavecraft_core::Workspace;
use weavecraft_engine::Command;

use crate::app::WeaveApp;
use crate::dock::Pane;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    New,
    Open,
    SaveAs,
    Save,
    Render,
    Package,
    CheckModels,
    Redo,
    Undo,
    Rewind,
    PlayStop,
    Palette,
    AddNode,
    NodeSearch,
    Shortcuts,
    Radial,
    SelectAll,
    SelectNone,
    Copy,
    Cut,
    Paste,
    Wider,
    Narrower,
    Taller,
    Shorter,
    AlignLeft,
    AlignRight,
    AlignTop,
    AlignBottom,
    DistributeH,
    DistributeV,
    AlignCentresH,
    AlignCentresV,
    MatchWidthSmallest,
    MatchWidthLargest,
    MatchHeightSmallest,
    MatchHeightLargest,
    FitContent,
    Ungroup,
    GroupSelection,
    CollapseSubgraph,
    ExpandSubgraph,
    EnterSubgraph,
    LeaveSubgraph,
    Duplicate,
    Delete,
    DisconnectNode,
    FrameSelected,
    FitView,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    CycleWires,
    ToggleMinimap,
    ToggleBackdrop,
    ToggleSnap,
    ToggleFlow,
    ToggleViewers,
    ToggleLight,
    ResetPanels,
    NextPanel,
    PrevPanel,
    ToggleAppMode,
    StepBlock,
    CueGo,
    CueBack,
    Record,
    OutputWindow,
    OutputFullscreen,
    Outputs,
    ToggleHands,
    ShowLock,
    WorkspaceLive,
    WorkspaceSpectral,
    WorkspaceTrack,
    WorkspaceFoley,
    WorkspaceSplat,
    SpectralPlayRecording,
    SpectralPlaySelection,
    SpectralSimilar,
    SpectralDeselect,
    SpectralApply,
    SpectralUndoEdit,
    TrackFit,
    TrackOverlay,
    TrackNumbers,
    TrackTrails,
    TrackSolveNode,
    TrackExportCameras,
    FoleyRender,
    SplatOrbitTool,
    SplatSelectTool,
    SplatMeasureTool,
    SplatNoteTool,
    SplatFrame,
    SplatSelectAll,
    SplatSelectNone,
    SplatInvert,
    SplatHide,
    SplatLock,
    SplatDelete,
}

/// Where an action's shortcut is listened for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Anywhere in the window.
    Window,
    /// While this workspace is up, and no text field has the keyboard.
    Workspace(Workspace),
    /// In the node editor, while no text field has the keyboard (the editor runs these itself).
    Graph,
    /// While this panel has the keys (see the module help), and no text field has the keyboard.
    /// The node editor is [`Scope::Graph`], never `Panel(Pane::Graph)`.
    Panel(Pane),
}

impl Scope {
    /// The group's heading in the shortcut overlay.
    pub fn label(self) -> String {
        match self {
            Scope::Window => tl!("Everywhere").to_string(),
            Scope::Workspace(ws) => tlf!("{workspace} workspace", workspace = tl!(ws.label())),
            Scope::Graph => tl!("Node editor").to_string(),
            Scope::Panel(p) => tlf!("{panel} panel", panel = p.label()),
        }
    }

    /// Whether this scope's keys listen with `ws` up and the keys on `pane`.
    pub fn live(self, ws: Workspace, pane: Pane) -> bool {
        match self {
            Scope::Window => true,
            Scope::Workspace(w) => w == ws,
            // The editor listens where it has the keys, and where it is the workspace's main view
            // unless the panel with the keys has keys of its own (which then win).
            Scope::Graph => pane == Pane::Graph || (crate::dock::main_view(ws) == Pane::Graph && !has_panel_keys(pane)),
            Scope::Panel(p) => p == pane,
        }
    }
}

/// Whether `pane` has shortcuts of its own.
pub fn has_panel_keys(pane: Pane) -> bool {
    Action::ALL.iter().any(|a| a.scope() == Scope::Panel(pane)) || extras().iter().any(|e| e.scope == Scope::Panel(pane) && !e.binds.is_empty())
}

impl Action {
    /// Every action, in the order menus and the overlay list them.
    pub const ALL: &[Action] = &[
        Action::New,
        Action::Open,
        Action::SaveAs,
        Action::Save,
        Action::Render,
        Action::Package,
        Action::CheckModels,
        Action::Redo,
        Action::Undo,
        Action::Rewind,
        Action::PlayStop,
        // before Command Search: its keys add Shift to that one's
        Action::ShowLock,
        Action::ToggleHands,
        Action::Palette,
        Action::AddNode,
        Action::NodeSearch,
        Action::Shortcuts,
        Action::Radial,
        Action::SelectAll,
        Action::SelectNone,
        Action::Copy,
        Action::Cut,
        Action::Paste,
        Action::Wider,
        Action::Narrower,
        Action::Taller,
        Action::Shorter,
        Action::AlignLeft,
        Action::AlignRight,
        Action::AlignTop,
        Action::AlignBottom,
        Action::DistributeH,
        Action::DistributeV,
        Action::AlignCentresH,
        Action::AlignCentresV,
        Action::MatchWidthSmallest,
        Action::MatchWidthLargest,
        Action::MatchHeightSmallest,
        Action::MatchHeightLargest,
        Action::FitContent,
        Action::Ungroup,
        Action::GroupSelection,
        Action::CollapseSubgraph,
        Action::ExpandSubgraph,
        Action::EnterSubgraph,
        Action::LeaveSubgraph,
        Action::Duplicate,
        Action::Delete,
        Action::DisconnectNode,
        Action::FrameSelected,
        Action::FitView,
        Action::ZoomIn,
        Action::ZoomOut,
        Action::ZoomReset,
        Action::CycleWires,
        Action::ToggleMinimap,
        Action::ToggleBackdrop,
        Action::ToggleSnap,
        Action::ToggleFlow,
        Action::ToggleViewers,
        Action::ToggleLight,
        Action::ResetPanels,
        Action::NextPanel,
        Action::PrevPanel,
        Action::ToggleAppMode,
        Action::StepBlock,
        Action::CueGo,
        Action::CueBack,
        Action::Record,
        Action::OutputWindow,
        Action::OutputFullscreen,
        Action::Outputs,
        Action::WorkspaceLive,
        Action::WorkspaceSpectral,
        Action::WorkspaceTrack,
        Action::WorkspaceFoley,
        Action::WorkspaceSplat,
        Action::SpectralPlayRecording,
        Action::SpectralPlaySelection,
        Action::SpectralSimilar,
        Action::SpectralDeselect,
        Action::SpectralApply,
        Action::SpectralUndoEdit,
        Action::TrackFit,
        Action::TrackOverlay,
        Action::TrackNumbers,
        Action::TrackTrails,
        Action::TrackSolveNode,
        Action::TrackExportCameras,
        Action::FoleyRender,
        Action::SplatOrbitTool,
        Action::SplatSelectTool,
        Action::SplatMeasureTool,
        Action::SplatNoteTool,
        Action::SplatFrame,
        Action::SplatSelectAll,
        Action::SplatSelectNone,
        Action::SplatInvert,
        Action::SplatHide,
        Action::SplatLock,
        Action::SplatDelete,
    ];

    /// The English name (the caller translates it).
    pub fn name(self, app: &WeaveApp) -> &'static str {
        match self {
            Action::New => "New",
            Action::Open => "Open File…",
            Action::SaveAs => "Save As…",
            Action::Save => "Save",
            Action::Render => "Render to Files…",
            Action::Package => "Package Project…",
            Action::CheckModels => "Check Models…",
            Action::Redo => "Redo",
            Action::Undo => "Undo",
            Action::Rewind => "Rewind",
            Action::PlayStop if app.playing => "Stop",
            Action::PlayStop => "Play",
            Action::Palette => "Command Search…",
            Action::AddNode => "Add Node…",
            Action::NodeSearch => "Find Node at Pointer",
            Action::Shortcuts => "Keyboard Shortcuts",
            Action::Radial => "Radial Menu",
            Action::SelectAll => "Select All Nodes",
            Action::SelectNone => "Select None",
            Action::Copy => "Copy Nodes",
            Action::Cut => "Cut Nodes",
            Action::Paste => "Paste Nodes",
            Action::Wider => "Make Wider",
            Action::Narrower => "Make Narrower",
            Action::Taller => "Make Taller",
            Action::Shorter => "Make Shorter",
            Action::AlignLeft => "Align Left Edges",
            Action::AlignRight => "Align Right Edges",
            Action::AlignTop => "Align Top Edges",
            Action::AlignBottom => "Align Bottom Edges",
            Action::DistributeH => "Distribute Horizontally",
            Action::DistributeV => "Distribute Vertically",
            Action::AlignCentresH => "Align Horizontal Centres",
            Action::AlignCentresV => "Align Vertical Centres",
            Action::MatchWidthSmallest => "Match Smallest Width",
            Action::MatchWidthLargest => "Match Largest Width",
            Action::MatchHeightSmallest => "Match Smallest Height",
            Action::MatchHeightLargest => "Match Largest Height",
            Action::FitContent => "Fit to Content",
            Action::Ungroup => "Ungroup",
            Action::GroupSelection => "Group Selection",
            Action::CollapseSubgraph => "Collapse to Subgraph",
            Action::ExpandSubgraph => "Expand Subgraph",
            Action::EnterSubgraph => "Open Subgraph",
            Action::LeaveSubgraph => "Leave Subgraph",
            Action::Duplicate => "Duplicate Node",
            Action::Delete => "Delete Node",
            Action::DisconnectNode => "Disconnect All Wires",
            Action::FrameSelected => "Frame Selected",
            Action::FitView => "Fit View",
            Action::ZoomIn => "Zoom In",
            Action::ZoomOut => "Zoom Out",
            Action::ZoomReset => "Actual Size",
            Action::CycleWires => app.graph.wires.label(),
            Action::ToggleMinimap if app.graph.minimap => "Hide Minimap",
            Action::ToggleMinimap => "Show Minimap",
            Action::ToggleBackdrop => "Output Backdrop",
            Action::ToggleSnap => "Snap to Grid",
            Action::ToggleFlow => "Show Flow",
            Action::ToggleViewers => "Node Viewers",
            Action::ToggleLight => "Light Mode",
            Action::ResetPanels => "Reset Panels",
            Action::NextPanel => "Keys to Next Panel",
            Action::PrevPanel => "Keys to Previous Panel",
            Action::ToggleAppMode => "Control App View",
            Action::StepBlock => "Step One Block",
            Action::CueGo => "Go to Next Cue",
            Action::CueBack => "Back One Cue",
            Action::Record => "Record Live Picture",
            Action::OutputWindow => "Show Output Window",
            Action::OutputFullscreen => "Full Screen Output",
            Action::Outputs => "Outputs and Mapping",
            Action::ToggleHands => "Hands",
            Action::ShowLock => "Show Lock",
            Action::WorkspaceLive => "Live Workspace",
            Action::WorkspaceSpectral => "Spectral Workspace",
            Action::WorkspaceTrack => "Track Workspace",
            Action::WorkspaceFoley => "Foley Workspace",
            Action::WorkspaceSplat => "Splat Workspace",
            Action::SpectralPlayRecording => "Play Recording",
            Action::SpectralPlaySelection => "Play Selection",
            Action::SpectralSimilar => "Select Similar",
            Action::SpectralDeselect => "Deselect",
            Action::SpectralApply => "Apply Module",
            Action::SpectralUndoEdit => "Undo Spectral Edit",
            Action::TrackFit => "Fit Footage",
            Action::TrackOverlay => "Show tracks",
            Action::TrackNumbers => "Track Numbers",
            Action::TrackTrails => "Track Trails",
            Action::TrackSolveNode => "Select Camera Solve",
            Action::TrackExportCameras => "Export cameras",
            Action::FoleyRender => "Render Variations",
            Action::SplatOrbitTool => "Orbit Tool",
            Action::SplatSelectTool => "Select Tool",
            Action::SplatMeasureTool => "Measure Tool",
            Action::SplatNoteTool => "Note Tool",
            Action::SplatFrame => "Frame All",
            Action::SplatSelectAll => "Select All",
            Action::SplatSelectNone => "Select None",
            Action::SplatInvert => "Invert Selection",
            Action::SplatHide => "Hide Selection",
            Action::SplatLock => "Lock Selection",
            Action::SplatDelete => "Delete Selection",
        }
    }

    /// One line on what it does, for tooltips; empty when the name says it all.
    pub fn about(self) -> &'static str {
        match self {
            Action::Open => "A .weave file, a render that carries its graph, or a package",
            Action::SaveAs => "Saves the document to a file you name, which becomes its file",
            Action::Rewind => "Starts the engine over from time zero",
            Action::Palette => "Find any command, node type, template or panel by name",
            Action::AddNode => "Search the node library and add a node where the pointer is",
            Action::NodeSearch => "Over the node editor: a search box at the pointer that places the node type you pick there",
            Action::Shortcuts => "Lists the keys of the panel and workspace you are in; type to search",
            Action::Radial => "A ring of the tools of the panel that has the keys: hold and point, or tap and pick with the arrows or a number",
            Action::DisconnectNode => "Takes every wire off the selected node",
            Action::SelectNone => "Clears the node selection, or drops a half-made wire",
            Action::Copy => "Copies the selected nodes and the wires between them",
            Action::Cut => "Copies the selected nodes, then deletes them",
            Action::Paste => "Adds the copied nodes where the pointer is",
            Action::Wider | Action::Narrower | Action::Taller | Action::Shorter => "Resizes the selected nodes by one grid step",
            Action::AlignLeft | Action::AlignRight | Action::AlignTop | Action::AlignBottom => "Lines the selected nodes up on the outermost one's edge",
            Action::AlignCentresH => "Puts the selected nodes' centres on one vertical line",
            Action::AlignCentresV => "Puts the selected nodes' centres on one horizontal line",
            Action::DistributeH | Action::DistributeV => "Spaces the selected nodes evenly between the outermost two",
            Action::MatchWidthSmallest | Action::MatchWidthLargest | Action::MatchHeightSmallest | Action::MatchHeightLargest => {
                "Gives every selected node the same size, never smaller than its ports need"
            }
            Action::FitContent => "Sizes each selected node to its name and ports",
            Action::GroupSelection => "Puts a titled, coloured frame around the selected nodes; moving it moves them",
            Action::Ungroup => "Takes the selected group's frame away; its nodes stay",
            Action::CollapseSubgraph => "Moves the selected nodes into one subgraph node; the wires that crossed the selection go through its ports",
            Action::ExpandSubgraph => "Puts the selected subgraph's nodes back in its place, with their wires",
            Action::EnterSubgraph => "Shows the inside of the selected subgraph (also a double click, or Tab with the pointer over it)",
            Action::LeaveSubgraph => "Goes back out to the graph that holds this subgraph (also Escape with nothing selected)",
            Action::FrameSelected => "Brings the selected node to the middle of the view",
            Action::CycleWires => "Show all wires, only the selected node's, or none",
            Action::ToggleBackdrop => "Shows the live output behind the graph",
            Action::ToggleSnap => "A moved node lands on the grid",
            Action::ToggleFlow => "Wires show the values and events moving along them while the engine runs",
            Action::ToggleViewers => "Every node shows its first output live under it",
            Action::ResetPanels => "This workspace's panels back in their first places",
            Action::NextPanel | Action::PrevPanel => "Moves the panel shortcuts to another panel of this workspace",
            Action::Record => "Records the live picture to a movie or numbered pictures; press again to stop",
            Action::OutputWindow => "The live output in a window of its own, for a second display",
            Action::OutputFullscreen => "The output window fills the chosen display; Escape in it leaves full screen",
            Action::Outputs => "Several output windows, each on its own display, with warps, soft edges and masks for projectors",
            Action::StepBlock => "Runs the stopped engine for one audio block, then checks the watchpoints",
            Action::CueGo => "Recalls the next cue in the list over its fade time",
            Action::CueBack => "Recalls the cue before the current one",
            Action::ToggleAppMode => "Shows only the Perform controls and the output; saved with the document, so it opens that way",
            Action::ToggleHands => "Play and edit with bare hands in front of the camera picked in the Devices pane; the keyboard and the mouse keep working",
            Action::ShowLock => "While Hands is on: only gestures that play the patch are live, and editing by hand needs the clutch",
            Action::SpectralSimilar => "Find the events that look like this one",
            Action::SpectralApply => "Replace the selection with the result",
            Action::TrackSolveNode => "Selects the node, so the inspector shows its parameters",
            Action::TrackExportCameras => "Writes the solved cameras and points as a COLMAP text model next to the document, for training splats.",
            Action::FoleyRender => "Renders the batch of variations into the folder set in the Variations panel",
            _ => "",
        }
    }

    /// The suite icon's name, when one fits.
    pub fn icon_name(self, app: &WeaveApp) -> Option<&'static str> {
        Some(match self {
            Action::New => "new_file",
            Action::Open => "folder_open",
            Action::SaveAs | Action::Save => "save",
            Action::Render => "file",
            Action::Package => "folder",
            Action::CheckModels => "sparkles",
            Action::Redo => "redo",
            Action::Undo | Action::SpectralUndoEdit => "undo",
            Action::Rewind => "step_back",
            Action::PlayStop if app.playing => "pause",
            Action::PlayStop | Action::SpectralPlayRecording | Action::SpectralPlaySelection => "play",
            Action::Palette => "search",
            Action::AddNode => "square_plus",
            Action::NodeSearch => "search",
            Action::Shortcuts => "keyboard",
            Action::Radial => "compass",
            Action::SelectAll => "marquee_rect",
            Action::SelectNone => "close",
            Action::Copy => "copy",
            Action::Cut => "scissors",
            Action::Paste => return None,
            Action::Wider | Action::Narrower | Action::Taller | Action::Shorter => "scaling",
            Action::AlignLeft => "align_edge_left",
            Action::AlignRight => "align_edge_right",
            Action::AlignTop => "align_edge_top",
            Action::AlignBottom => "align_edge_bottom",
            Action::AlignCentresH => "align_edge_hcenter",
            Action::AlignCentresV => "align_edge_vcenter",
            Action::DistributeH => "distribute_horizontal",
            Action::DistributeV => "distribute_vertical",
            Action::MatchWidthSmallest | Action::MatchWidthLargest => "scale_horizontal",
            Action::MatchHeightSmallest | Action::MatchHeightLargest => "scale_vertical",
            Action::FitContent => "crop",
            Action::GroupSelection => "rect_dashed",
            Action::Ungroup => "squares_subtract",
            Action::CollapseSubgraph => "new_folder",
            Action::ExpandSubgraph => "split",
            Action::EnterSubgraph => "arrow_down",
            Action::LeaveSubgraph => "arrow_up",
            Action::Duplicate => "copy",
            Action::Delete | Action::SplatDelete => "trash",
            Action::DisconnectNode => "unlink",
            Action::FrameSelected | Action::TrackSolveNode => "target",
            Action::FitView | Action::SplatFrame => "maximize_2",
            Action::ZoomIn => "zoom_in",
            Action::ZoomOut => "zoom_out",
            Action::ZoomReset => return None,
            Action::CycleWires => "route_curved",
            Action::ToggleMinimap => "navigation",
            Action::ToggleBackdrop => "image",
            Action::ToggleSnap => "snap",
            Action::ToggleFlow => "chart_line",
            Action::ToggleViewers => "eye",
            Action::ToggleLight if app.light => "moon",
            Action::ToggleLight => "sun",
            Action::ResetPanels => "panels_top_left",
            Action::NextPanel => "panel_right",
            Action::PrevPanel => "panel_left",
            Action::ToggleAppMode => "app_window",
            Action::StepBlock => "step_forward",
            Action::CueGo => "play",
            Action::CueBack => "step_back",
            Action::Record => "circle_filled",
            Action::OutputWindow => "monitor",
            Action::OutputFullscreen => "maximize_2",
            Action::Outputs => "layers",
            Action::ToggleHands => "hand",
            Action::ShowLock if app.hands.reader.show_lock => "lock",
            Action::ShowLock => "lock_open",
            Action::WorkspaceLive => "radio",
            Action::WorkspaceSpectral => "chart_line",
            Action::WorkspaceTrack => "scan",
            Action::WorkspaceFoley => "volume",
            Action::WorkspaceSplat => "sparkles",
            Action::SpectralSimilar => "wand",
            Action::SpectralDeselect | Action::SplatSelectNone => "x_circle",
            Action::SpectralApply => "check",
            Action::TrackFit => "frame_placeholder",
            Action::TrackOverlay => "eye",
            Action::TrackNumbers => "list_numbered",
            Action::TrackTrails => "spline",
            Action::TrackExportCameras => "save",
            Action::FoleyRender => "layers",
            Action::SplatOrbitTool => "compass",
            Action::SplatSelectTool | Action::SplatSelectAll => "marquee_rect",
            Action::SplatMeasureTool => "ruler",
            Action::SplatNoteTool => "note",
            Action::SplatInvert => "swap_horizontal",
            Action::SplatHide => "eye_off",
            Action::SplatLock => "lock",
        })
    }

    pub fn scope(self) -> Scope {
        use Workspace::{Foley, Spectral, Splat, Track};
        match self {
            Action::AddNode
            | Action::NodeSearch
            | Action::Delete
            | Action::DisconnectNode
            | Action::FrameSelected
            | Action::FitView
            | Action::ZoomIn
            | Action::ZoomOut
            | Action::ZoomReset
            | Action::CycleWires
            | Action::ToggleMinimap
            | Action::ToggleBackdrop
            | Action::ToggleSnap
            | Action::ToggleFlow
            | Action::CollapseSubgraph
            | Action::ExpandSubgraph
            | Action::EnterSubgraph
            | Action::LeaveSubgraph => Scope::Graph,
            Action::ToggleViewers => Scope::Graph,
            Action::SpectralPlayRecording
            | Action::SpectralPlaySelection
            | Action::SpectralSimilar
            | Action::SpectralDeselect
            | Action::SpectralApply
            | Action::SpectralUndoEdit => Scope::Workspace(Spectral),
            Action::TrackFit | Action::TrackOverlay | Action::TrackNumbers | Action::TrackTrails | Action::TrackSolveNode | Action::TrackExportCameras => {
                Scope::Workspace(Track)
            }
            Action::FoleyRender => Scope::Workspace(Foley),
            Action::SplatOrbitTool | Action::SplatSelectTool | Action::SplatMeasureTool | Action::SplatNoteTool => Scope::Workspace(Splat),
            Action::SplatFrame
            | Action::SplatSelectAll
            | Action::SplatSelectNone
            | Action::SplatInvert
            | Action::SplatHide
            | Action::SplatLock
            | Action::SplatDelete => Scope::Panel(Pane::SplatView),
            Action::CueGo | Action::CueBack => Scope::Panel(Pane::Cues),
            a if a.edits_selection() => Scope::Graph,
            _ => Scope::Window,
        }
    }

    /// The key the user gave it in the shortcut editor, else its own.
    pub fn shortcut(self) -> Option<KeyboardShortcut> {
        crate::keys::get(self).or_else(|| self.default_shortcut())
    }

    /// The action's own key, before the shortcut editor.
    pub fn default_shortcut(self) -> Option<KeyboardShortcut> {
        let cmd = Modifiers::COMMAND;
        let shift = Modifiers::SHIFT;
        let alt = Modifiers::ALT;
        let none = Modifiers::NONE;
        let (mods, key) = match self {
            Action::New => (cmd, Key::N),
            Action::Open => (cmd, Key::O),
            Action::SaveAs => (cmd | shift, Key::S),
            Action::Save => (cmd, Key::S),
            Action::Render => (cmd | shift, Key::R),
            Action::Package => (cmd | shift, Key::P),
            Action::CheckModels => (cmd | shift, Key::M),
            Action::Redo => (cmd | shift, Key::Z),
            Action::Undo => (cmd, Key::Z),
            Action::Rewind => (cmd | shift, Key::Enter),
            Action::PlayStop => (cmd, Key::Enter),
            Action::Palette => (cmd, Key::K),
            Action::AddNode => (shift, Key::A),
            Action::NodeSearch => (none, Key::Tab),
            Action::Shortcuts => (none, Key::F1),
            Action::Radial => (none, Key::Q),
            Action::SelectAll => (cmd, Key::A),
            Action::SelectNone => (none, Key::Escape),
            Action::Copy => (cmd, Key::C),
            Action::Cut => (cmd, Key::X),
            Action::Paste => (cmd, Key::V),
            Action::Wider => (alt | shift, Key::ArrowRight),
            Action::Narrower => (alt | shift, Key::ArrowLeft),
            Action::Taller => (alt | shift, Key::ArrowDown),
            Action::Shorter => (alt | shift, Key::ArrowUp),
            Action::AlignLeft => (alt, Key::ArrowLeft),
            Action::AlignRight => (alt, Key::ArrowRight),
            Action::AlignTop => (alt, Key::ArrowUp),
            Action::AlignBottom => (alt, Key::ArrowDown),
            Action::DistributeH => (alt | shift, Key::H),
            Action::DistributeV => (alt | shift, Key::V),
            Action::AlignCentresH => (alt, Key::H),
            Action::AlignCentresV => (alt, Key::V),
            Action::MatchWidthSmallest => (alt | shift, Key::W),
            Action::MatchWidthLargest => (alt, Key::W),
            Action::MatchHeightSmallest => (alt | shift, Key::E),
            Action::MatchHeightLargest => (alt, Key::E),
            Action::FitContent => (alt, Key::C),
            Action::Ungroup => (cmd | shift, Key::G),
            Action::GroupSelection => (cmd, Key::G),
            Action::CollapseSubgraph => (cmd, Key::E),
            Action::ExpandSubgraph => (cmd | shift, Key::E),
            Action::EnterSubgraph => (cmd, Key::ArrowDown),
            Action::LeaveSubgraph => (cmd, Key::ArrowUp),
            Action::Duplicate => (cmd, Key::D),
            Action::Delete => (none, Key::Delete),
            Action::DisconnectNode => (shift, Key::X),
            Action::FrameSelected => (shift, Key::F),
            Action::FitView => (none, Key::F),
            Action::ZoomIn => (none, Key::Plus),
            Action::ZoomOut => (none, Key::Minus),
            Action::ZoomReset => (none, Key::Num0),
            Action::CycleWires => (none, Key::W),
            Action::ToggleMinimap => (none, Key::M),
            Action::ToggleBackdrop => (none, Key::B),
            Action::ToggleSnap => (none, Key::G),
            Action::ToggleFlow => (shift, Key::W),
            Action::ToggleViewers => (none, Key::V),
            Action::ToggleLight => (cmd | shift, Key::L),
            Action::ResetPanels => (cmd | shift, Key::Num0),
            Action::NextPanel => (none, Key::F6),
            Action::PrevPanel => (shift, Key::F6),
            Action::ToggleAppMode => (none, Key::F11),
            Action::ToggleHands => (cmd | shift, Key::H),
            Action::ShowLock => (cmd | shift, Key::K),
            Action::StepBlock => (none, Key::F8),
            Action::CueGo => (none, Key::G),
            Action::CueBack => (none, Key::B),
            Action::Record => (none, Key::F9),
            Action::OutputWindow => (cmd | shift, Key::O),
            Action::OutputFullscreen => (cmd | shift, Key::F),
            Action::Outputs => (cmd | shift, Key::U),
            Action::WorkspaceLive => (cmd, Key::Num1),
            Action::WorkspaceSpectral => (cmd, Key::Num2),
            Action::WorkspaceTrack => (cmd, Key::Num3),
            Action::WorkspaceFoley => (cmd, Key::Num4),
            Action::WorkspaceSplat => (cmd, Key::Num5),
            Action::SpectralPlayRecording => (alt, Key::P),
            Action::SpectralPlaySelection => (alt | shift, Key::P),
            Action::SpectralSimilar => (alt, Key::S),
            Action::SpectralDeselect => (alt, Key::D),
            Action::SpectralApply => (alt, Key::Enter),
            Action::SpectralUndoEdit => (alt, Key::Z),
            Action::TrackFit => (alt, Key::F),
            Action::TrackOverlay => (alt, Key::O),
            Action::TrackNumbers => (alt, Key::N),
            Action::TrackTrails => (alt, Key::T),
            Action::TrackSolveNode => (alt, Key::L),
            Action::TrackExportCameras => (alt, Key::X),
            Action::FoleyRender => (alt, Key::R),
            Action::SplatOrbitTool => (alt, Key::O),
            Action::SplatSelectTool => (alt, Key::S),
            Action::SplatMeasureTool => (alt, Key::M),
            Action::SplatNoteTool => (alt, Key::N),
            Action::SplatFrame => (none, Key::F),
            Action::SplatSelectAll => (none, Key::A),
            Action::SplatSelectNone => (none, Key::D),
            Action::SplatInvert => (none, Key::I),
            Action::SplatHide => (none, Key::H),
            Action::SplatLock => (none, Key::L),
            Action::SplatDelete => (none, Key::Delete),
        };
        Some(KeyboardShortcut::new(mods, key))
    }

    /// One of the node editor's selection, clipboard, arrange and group actions
    /// ([`crate::graph_edit`]).
    pub fn edits_selection(self) -> bool {
        matches!(
            self,
            Action::SelectAll
                | Action::SelectNone
                | Action::Copy
                | Action::Cut
                | Action::Paste
                | Action::Wider
                | Action::Narrower
                | Action::Taller
                | Action::Shorter
                | Action::AlignLeft
                | Action::AlignRight
                | Action::AlignTop
                | Action::AlignBottom
                | Action::DistributeH
                | Action::DistributeV
                | Action::AlignCentresH
                | Action::AlignCentresV
                | Action::MatchWidthSmallest
                | Action::MatchWidthLargest
                | Action::MatchHeightSmallest
                | Action::MatchHeightLargest
                | Action::FitContent
                | Action::Ungroup
                | Action::GroupSelection
        )
    }

    /// The shortcut as text ("Ctrl+S"), or nothing.
    pub fn shortcut_text(self, ctx: &egui::Context) -> String {
        self.shortcut().map(|s| ctx.format_shortcut(&s)).unwrap_or_default()
    }

    pub fn enabled(self, app: &WeaveApp) -> bool {
        let spectral = &app.spectral;
        match self {
            Action::Undo => app.can_undo(),
            Action::Redo => app.can_redo(),
            Action::Duplicate | Action::Delete | Action::FrameSelected => app.selected.is_some(),
            // Tab moves the keyboard through the window unless the pointer is over the editor
            // and nothing has the keyboard
            Action::NodeSearch => app.ui.node_search.ready(),
            Action::CollapseSubgraph | Action::ExpandSubgraph | Action::EnterSubgraph | Action::LeaveSubgraph => crate::subgraph_ui::enabled(app, self),
            Action::StepBlock => !app.playing,
            Action::CueGo => crate::cue_list::next(app).is_some(),
            Action::CueBack => crate::cue_list::previous(app).is_some(),
            Action::ShowLock => app.hands.on,
            a if a.edits_selection() => crate::graph_edit::enabled(app, a),
            Action::DisconnectNode => app.selected.is_some_and(|s| app.shown_graph().edges().iter().any(|e| e.from.node == s || e.to.node == s)),
            Action::SpectralPlayRecording => !spectral.clip().is_empty(),
            Action::SpectralPlaySelection => !spectral.clip().is_empty() && spectral.selection.is_some(),
            Action::SpectralSimilar | Action::SpectralDeselect | Action::SpectralApply => spectral.selection.is_some(),
            Action::SpectralUndoEdit => spectral.can_undo_edit(),
            Action::TrackSolveNode => crate::footage::Solve::of(app).node.is_some(),
            Action::TrackExportCameras => crate::footage::Solve::of(app).ready(),
            Action::FoleyRender => app.ui.variations.job.is_none(),
            Action::SplatFrame | Action::SplatSelectAll | Action::SplatSelectNone | Action::SplatInvert => app.splat.has_scene(),
            Action::SplatHide | Action::SplatLock | Action::SplatDelete => crate::splat_view::selected(app) > 0,
            _ => true,
        }
    }

    /// For an action that switches something: whether it is on.
    pub fn checked(self, app: &WeaveApp) -> Option<bool> {
        use crate::splat_view::Tool;
        match self {
            Action::ToggleBackdrop => Some(app.graph.backdrop),
            Action::ToggleSnap => Some(app.graph.snap),
            Action::ToggleFlow => Some(app.ui.debug.flow),
            Action::ToggleViewers => Some(app.graph.viewers),
            Action::ToggleLight => Some(app.light),
            Action::ToggleAppMode => Some(app.session.document().extras.app_mode),
            Action::Record => Some(app.ui.render.recorder.is_some()),
            Action::OutputWindow => Some(crate::output_window::first_open(app)),
            Action::OutputFullscreen => Some(crate::output_window::first_fullscreen(app)),
            Action::Outputs => Some(app.ui.output_window.panel),
            Action::ToggleHands => Some(app.hands.on),
            Action::ShowLock => Some(app.hands.reader.show_lock),
            Action::TrackOverlay => Some(app.footage_overlay),
            Action::TrackNumbers => Some(app.ui.track.ids),
            Action::TrackTrails => Some(app.ui.track.trails),
            Action::SplatOrbitTool => Some(app.splat.tool == Tool::Orbit),
            Action::SplatSelectTool => Some(app.splat.tool == Tool::Select),
            Action::SplatMeasureTool => Some(app.splat.tool == Tool::Measure),
            Action::SplatNoteTool => Some(app.splat.tool == Tool::Note),
            _ => None,
        }
    }

    /// The name with the shortcut, and what it does: the tooltip of a button that shows only
    /// the icon.
    pub fn tip(self, app: &WeaveApp, ctx: &egui::Context) -> String {
        let name = tl!(self.name(app));
        let keys = self.shortcut_text(ctx);
        let head = if keys.is_empty() { name.to_string() } else { format!("{name} ({keys})") };
        match self.about() {
            "" => head,
            about => format!("{head}\n{}", tl!(about)),
        }
    }
}

/// A key that is not an action of its own (a family of keys, or one a focused control reads),
/// listed in the overlay and kept clear of the actions' keys.
pub struct Extra {
    pub scope: Scope,
    /// The English description.
    pub name: &'static str,
    /// The keys as English text.
    pub keys: &'static str,
    /// The bindings it takes.
    pub binds: Vec<KeyboardShortcut>,
}

/// The keys that are not in the action table.
pub fn extras() -> Vec<Extra> {
    let digits = [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9];
    let k = KeyboardShortcut::new;
    let none = Modifiers::NONE;
    let shift = Modifiers::SHIFT;
    vec![
        Extra { scope: Scope::Window, name: "Play or stop, with nothing focused", keys: "Space", binds: vec![k(none, Key::Space)] },
        // the same key, held, while Hands is awake in Show lock: no binding of its own
        Extra { scope: Scope::Window, name: "The clutch, while Hands is awake in Show lock", keys: "Space (held)", binds: Vec::new() },
        Extra { scope: Scope::Window, name: "Context menu of the focused item", keys: "Menu, Shift+F10", binds: vec![k(none, Key::Menu), k(shift, Key::F10)] },
        // Escape is read by whatever is open (a search, a menu, this list, the radial menu), so it
        // takes no binding here; the editor binds it itself.
        Extra { scope: Scope::Window, name: "Close a search, a menu or this list", keys: "Escape", binds: Vec::new() },
        Extra {
            scope: Scope::Window,
            name: "In a radial menu: move, pick, pick by number, back",
            keys: "Arrows, Enter, 1 … 9, Escape",
            // read only while the ring is up, which takes every key first
            binds: Vec::new(),
        },
        Extra { scope: Scope::Window, name: "Radial menu at the pointer", keys: "Shift+right click", binds: Vec::new() },
        Extra { scope: Scope::Graph, name: "Pan the graph", keys: "Alt+drag, or middle drag", binds: Vec::new() },
        Extra { scope: Scope::Graph, name: "Select nodes in a box", keys: "Drag the background; Shift adds, Ctrl toggles", binds: Vec::new() },
        Extra { scope: Scope::Graph, name: "Resize a node or a group", keys: "Drag its edge or corner", binds: Vec::new() },
        Extra { scope: Scope::Graph, name: "Zoom the graph", keys: "Scroll", binds: Vec::new() },
        Extra { scope: Scope::Graph, name: "Wire two ports", keys: "Drag, or click an output then an input", binds: Vec::new() },
        Extra {
            scope: Scope::Workspace(Workspace::Spectral),
            name: "Load preset 1 to 9 (with Shift, also apply it)",
            keys: "Alt+1 … Alt+9",
            binds: digits.iter().flat_map(|d| [k(Modifiers::ALT, *d), k(Modifiers::ALT | shift, *d)]).collect(),
        },
        Extra {
            scope: Scope::Panel(Pane::Notes),
            name: "Previous or next note; pitch up or down (with Shift, finer)",
            keys: "Arrows",
            binds: [Key::ArrowLeft, Key::ArrowRight, Key::ArrowUp, Key::ArrowDown].iter().flat_map(|a| [k(none, *a), k(shift, *a)]).collect(),
        },
        Extra {
            scope: Scope::Panel(Pane::Notes),
            name: "Split, join, reject, partial up (with Shift, down)",
            keys: "S, J, R, O",
            binds: vec![k(none, Key::S), k(none, Key::J), k(none, Key::R), k(none, Key::O), k(shift, Key::O)],
        },
    ]
}

/// Which panel has the keys: the one the pointer last moved into, or that last took the
/// keyboard focus, or that F6 moved them to.
#[derive(Debug, Default)]
pub struct KeyTarget {
    /// The panel, and the workspace it was picked in.
    pane: Option<(Workspace, Pane)>,
    /// The focused widget when it was last looked at, so only a change of focus moves the keys.
    focus: Option<egui::Id>,
}

/// Notes a panel body that has just drawn: a pointer that moves inside it, or a focus that
/// lands inside it, gives it the keys. The dock calls this after each body.
pub fn note_panel(app: &mut WeaveApp, pane: Pane, ui: &egui::Ui) {
    let rect = ui.max_rect();
    let ctx = ui.ctx();
    let moved_in =
        ctx.input(|i| (i.pointer.delta() != egui::Vec2::ZERO || i.pointer.any_pressed()) && i.pointer.latest_pos().is_some_and(|p| rect.contains(p)));
    let focus = ctx.memory(|m| m.focused());
    let focus_in = focus.is_some() && focus != app.ui.keys.focus && focus.and_then(|id| ctx.read_response(id)).is_some_and(|r| rect.contains(r.rect.center()));
    if moved_in || focus_in {
        app.ui.keys.pane = Some((app.workspace, pane));
    }
    if focus_in {
        app.ui.keys.focus = focus;
    }
}

/// Takes a press of exactly this binding (egui's own match ignores extra Shift and Alt, which
/// would let F answer Alt+F). A key most layouts type with Shift (+) still answers without it.
fn consume_exact(i: &mut egui::InputState, s: &KeyboardShortcut) -> bool {
    let shifted = matches!(s.logical_key, Key::Plus | Key::Questionmark | Key::Colon | Key::Pipe);
    let mut hit = false;
    i.events.retain(|e| {
        let m = matches!(e, egui::Event::Key { key, modifiers, pressed: true, .. }
            if *key == s.logical_key
                && (modifiers.matches_exact(s.modifiers) || (shifted && !s.modifiers.shift && modifiers.matches_exact(s.modifiers | Modifiers::SHIFT))));
        hit |= m;
        !m
    });
    hit
}

/// Whether a binding would type a character into a text field (no Ctrl, Cmd or Alt, and not a
/// function key).
fn types_text(s: &KeyboardShortcut) -> bool {
    let fkey = matches!(
        s.logical_key,
        Key::F1 | Key::F2 | Key::F3 | Key::F4 | Key::F5 | Key::F6 | Key::F7 | Key::F8 | Key::F9 | Key::F10 | Key::F11 | Key::F12 | Key::Escape
    );
    !(s.modifiers.command || s.modifiers.ctrl || s.modifiers.alt || s.modifiers.mac_cmd || fkey)
}

impl WeaveApp {
    /// The panel that has the keys: the one picked in this workspace while it is still shown,
    /// else the workspace's main view.
    pub fn key_pane(&self) -> Pane {
        match self.ui.keys.pane {
            Some((ws, p)) if ws == self.workspace && self.docks.shows(ws, p) => p,
            _ => crate::dock::main_view(self.workspace),
        }
    }

    /// Moves the keys to the next (or previous) panel shown in this workspace and says which.
    fn cycle_panel(&mut self, forward: bool) {
        let shown: Vec<Pane> = Pane::ALL.into_iter().filter(|p| self.docks.shows(self.workspace, *p)).collect();
        if shown.is_empty() {
            return;
        }
        let now = shown.iter().position(|p| *p == self.key_pane()).unwrap_or(0);
        let next = if forward { (now + 1) % shown.len() } else { (now + shown.len() - 1) % shown.len() };
        let Some(pane) = shown.get(next).copied() else { return };
        self.ui.keys.pane = Some((self.workspace, pane));
        self.status = tlf!("Keys go to the {panel} panel", panel = pane.label());
    }

    /// Runs an action. One that cannot run now (nothing selected, nothing to undo) says so in
    /// the status bar and changes nothing.
    pub fn act(&mut self, ctx: &egui::Context, a: Action) {
        if !a.enabled(self) {
            self.status = tlf!("{action} is not available now", action = tl!(a.name(self)));
            return;
        }
        use crate::splat_view::Tool;
        match a {
            Action::New => self.guarded(ctx, crate::state::Pending::New),
            Action::Open => self.ui.dialog = crate::state::Dialog::Open,
            Action::SaveAs => self.ask_save_as(),
            Action::Save => self.save(),
            Action::Render => self.ui.dialog = crate::state::Dialog::Render,
            Action::Package => self.ui.dialog = crate::state::Dialog::Package,
            Action::CheckModels => self.ui.dialog = crate::state::Dialog::Models,
            Action::Redo => self.redo(),
            Action::Undo => self.undo(),
            Action::Rewind => {
                self.rewind();
                self.status = tl!("Rewound").to_string();
            }
            Action::PlayStop => self.set_playing(!self.playing),
            Action::Palette => self.ui.palette.open(crate::palette::Mode::All, None),
            Action::AddNode => {
                let at = self.graph.menu_at.take();
                self.ui.palette.open(crate::palette::Mode::Nodes, at);
            }
            // Tab on a selected subgraph opens it; anywhere else it finds a node type
            Action::NodeSearch if Action::EnterSubgraph.enabled(self) && self.selection().len() == 1 => self.enter_subgraph(),
            Action::NodeSearch => crate::node_search::open_at_pointer(self, ctx),
            Action::CollapseSubgraph => self.collapse_selected(),
            Action::ExpandSubgraph => self.expand_selected(),
            Action::EnterSubgraph => self.enter_subgraph(),
            Action::LeaveSubgraph => self.leave_subgraph(),
            Action::Shortcuts => crate::shortcut_overlay::toggle(self),
            Action::Radial => crate::radial::open_at_pointer(self, ctx),
            Action::Duplicate => self.duplicate_selected(),
            Action::Delete => self.delete_selected(),
            Action::SelectAll
            | Action::SelectNone
            | Action::Copy
            | Action::Cut
            | Action::Paste
            | Action::Wider
            | Action::Narrower
            | Action::Taller
            | Action::Shorter
            | Action::AlignLeft
            | Action::AlignRight
            | Action::AlignTop
            | Action::AlignBottom
            | Action::DistributeH
            | Action::DistributeV
            | Action::AlignCentresH
            | Action::AlignCentresV
            | Action::MatchWidthSmallest
            | Action::MatchWidthLargest
            | Action::MatchHeightSmallest
            | Action::MatchHeightLargest
            | Action::FitContent
            | Action::Ungroup
            | Action::GroupSelection => self.graph_edit(ctx, a),
            Action::DisconnectNode => self.disconnect_selected(),
            Action::FrameSelected => self.graph.frame_selected = true,
            Action::FitView => self.graph.fit = true,
            Action::ZoomIn => self.graph.zoom_by(1.25),
            Action::ZoomOut => self.graph.zoom_by(0.8),
            Action::ZoomReset => self.graph.zoom_by(1.0 / self.graph.zoom.max(0.01)),
            Action::CycleWires => self.graph.wires = self.graph.wires.next(),
            Action::ToggleMinimap => self.graph.minimap = !self.graph.minimap,
            Action::ToggleBackdrop => self.graph.backdrop = !self.graph.backdrop,
            Action::ToggleSnap => self.graph.snap = !self.graph.snap,
            Action::ToggleFlow => self.ui.debug.flow = !self.ui.debug.flow,
            Action::ToggleViewers => self.graph.viewers = !self.graph.viewers,
            Action::ToggleLight => self.set_light(ctx, !self.light),
            Action::ResetPanels => {
                self.docks.reset(self.workspace);
                self.status = tl!("Panels reset").to_string();
            }
            Action::NextPanel => self.cycle_panel(true),
            Action::PrevPanel => self.cycle_panel(false),
            Action::StepBlock => crate::debugger::step(self),
            Action::CueGo => crate::cue_list::go_next(self),
            Action::CueBack => crate::cue_list::go_back(self),
            Action::Record => crate::dialogs::toggle_record(self),
            Action::OutputWindow => crate::output_window::toggle_first(self),
            Action::OutputFullscreen => crate::output_window::toggle_first_fullscreen(self),
            Action::Outputs => self.ui.output_window.panel = !self.ui.output_window.panel,
            Action::ToggleAppMode => {
                let on = !self.session.document().extras.app_mode;
                self.apply(Command::SetAppMode { on });
            }
            Action::ToggleHands => self.set_hands(!self.hands.on),
            Action::ShowLock => self.set_show_lock(!self.hands.reader.show_lock),
            Action::WorkspaceLive => self.switch_workspace(Workspace::Live),
            Action::WorkspaceSpectral => self.switch_workspace(Workspace::Spectral),
            Action::WorkspaceTrack => self.switch_workspace(Workspace::Track),
            Action::WorkspaceFoley => self.switch_workspace(Workspace::Foley),
            Action::WorkspaceSplat => self.switch_workspace(Workspace::Splat),
            Action::SpectralPlayRecording => crate::spectral_ui::toggle(self, crate::spectral::Sound::Recording),
            Action::SpectralPlaySelection => crate::spectral_ui::toggle(self, crate::spectral::Sound::Selection),
            Action::SpectralSimilar => {
                let n = self.spectral.select_similar();
                self.status = tlf!("{count} similar events found", count = n);
            }
            Action::SpectralDeselect => {
                self.spectral.selection = None;
                self.spectral.similar.clear();
            }
            Action::SpectralApply => crate::spectral_ui::apply_module(self),
            Action::SpectralUndoEdit => {
                if self.spectral.undo_edit() {
                    self.status = tl!("Edit undone").to_string();
                }
            }
            Action::TrackFit => self.ui.track.reset_view(),
            Action::TrackOverlay => self.footage_overlay = !self.footage_overlay,
            Action::TrackNumbers => self.ui.track.ids = !self.ui.track.ids,
            Action::TrackTrails => self.ui.track.trails = !self.ui.track.trails,
            Action::TrackSolveNode => self.selected = crate::footage::Solve::of(self).node,
            Action::TrackExportCameras => {
                if let Some(m) = crate::footage::Solve::of(self).model {
                    self.status = crate::footage::export_model(self, &m);
                }
            }
            Action::FoleyRender => crate::foley_panels::start_batch(self),
            Action::SplatOrbitTool => self.splat.tool = Tool::Orbit,
            Action::SplatSelectTool => self.splat.tool = Tool::Select,
            Action::SplatMeasureTool => self.splat.tool = Tool::Measure,
            Action::SplatNoteTool => self.splat.tool = Tool::Note,
            Action::SplatFrame => self.splat.frame(),
            Action::SplatSelectAll => crate::splat_view::select_all_objects(self, weavecraft_splat::Shape::All),
            Action::SplatSelectNone => crate::splat_view::clear(self),
            Action::SplatInvert => crate::splat_view::select_all_objects(self, weavecraft_splat::Shape::Invert),
            Action::SplatHide => crate::splat_view::hide_selected(self),
            Action::SplatLock => crate::splat_view::lock_selected(self),
            Action::SplatDelete => crate::splat_view::delete_selected(self),
        }
    }

    /// Takes every wire off the selected node (one undo step per wire).
    fn disconnect_selected(&mut self) {
        let Some(id) = self.selected else { return };
        let edges: Vec<_> = self.shown_graph().edges().iter().filter(|e| e.from.node == id || e.to.node == id).copied().collect();
        let count = edges.len();
        for edge in edges {
            self.apply(Command::Disconnect { edge });
        }
        self.status = tlf!("Disconnected {count} wires", count = count);
    }

    /// Runs the shortcuts of the panel that has the keys, then the workspace's, then the
    /// window's. The node editor runs its own ([`Scope::Graph`]) as it draws.
    pub fn window_shortcuts(&mut self, ctx: &egui::Context) {
        let typing = ctx.egui_wants_keyboard_input();
        let (ws, pane) = (self.workspace, self.key_pane());
        for scope in [Scope::Panel(pane), Scope::Workspace(ws), Scope::Window] {
            for &a in Action::ALL {
                if a.scope() != scope {
                    continue;
                }
                let Some(s) = a.shortcut() else { continue };
                if typing && (scope != Scope::Window || types_text(&s)) {
                    continue;
                }
                if ctx.input_mut(|i| consume_exact(i, &s)) {
                    self.act(ctx, a);
                }
            }
        }
        // Space plays and stops while nothing has the keyboard focus (a focused button keeps it).
        let free = !ctx.egui_wants_keyboard_input() && ctx.memory(|m| m.focused()).is_none();
        if free && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Space)) {
            self.act(ctx, Action::PlayStop);
        }
    }

    /// Runs the node editor's shortcuts; call while the editor may have the keys. `all` is off
    /// where another view shares the window with the editor: then only Fit View and Delete
    /// listen, as they always have.
    pub fn graph_shortcuts(&mut self, ctx: &egui::Context, all: bool) {
        for &a in Action::ALL {
            if a.scope() != Scope::Graph || !(all || matches!(a, Action::FitView | Action::Delete)) {
                continue;
            }
            // Escape is read by the editor itself (`graph_view::escape`): it must stay for the
            // node search and the other closers, and the focus ring may hold it this pass
            if a == Action::SelectNone {
                continue;
            }
            let Some(s) = a.shortcut() else { continue };
            let hit = ctx.input_mut(|i| consume_exact(i, &s)) || (a == Action::ZoomIn && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Equals)));
            if hit && a.enabled(self) {
                self.act(ctx, a);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_engine::Applied;

    /// Every binding live with `ws` up and the keys on `pane`: the actions' and the extras'.
    fn live(ws: Workspace, pane: Pane) -> Vec<(String, KeyboardShortcut)> {
        let mut out: Vec<(String, KeyboardShortcut)> = Vec::new();
        for &a in Action::ALL {
            if let Some(s) = a.shortcut()
                && a.scope().live(ws, pane)
            {
                out.push((format!("{a:?}"), s));
            }
        }
        for e in extras() {
            if e.scope.live(ws, pane) {
                out.extend(e.binds.iter().map(|s| (e.name.to_string(), *s)));
            }
        }
        out
    }

    #[test]
    fn no_two_bindings_clash_in_any_workspace_and_panel() {
        for ws in Workspace::ALL {
            for pane in Pane::ALL {
                let binds = live(ws, pane);
                for (i, (a, x)) in binds.iter().enumerate() {
                    for (b, y) in binds.iter().skip(i + 1) {
                        assert!(x != y, "{ws:?} with the keys on {pane:?}: {a} and {b} share {x:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn every_action_has_a_shortcut_and_is_listed_once() {
        for &a in Action::ALL {
            assert!(a.shortcut().is_some(), "{a:?} has no shortcut");
            assert_ne!(a.scope(), Scope::Panel(Pane::Graph), "{a:?}: the editor's keys are Scope::Graph");
        }
        let mut seen = std::collections::HashSet::new();
        assert!(Action::ALL.iter().all(|a| seen.insert(*a)), "an action is listed twice");
    }

    #[test]
    fn a_bare_key_does_not_answer_the_same_key_with_alt() {
        let ctx = egui::Context::default();
        let mut app = WeaveApp::with_context(&ctx, crate::Cli { workspace: Some(Workspace::Track), ..crate::Cli::default() });
        let press = |mods: Modifiers| {
            let mut input = egui::RawInput::default();
            input.events.push(egui::Event::Key { key: Key::T, physical_key: None, pressed: true, repeat: false, modifiers: mods });
            input
        };
        let before = app.ui.track.trails;
        ctx.run_ui(press(Modifiers::ALT), |ui| app.window_shortcuts(ui.ctx())).textures_delta.clear();
        assert_ne!(app.ui.track.trails, before, "Alt+T switches the trails");
        let after = app.ui.track.trails;
        ctx.run_ui(press(Modifiers::NONE), |ui| app.window_shortcuts(ui.ctx())).textures_delta.clear();
        assert_eq!(app.ui.track.trails, after, "T alone is not Alt+T");
    }

    #[test]
    fn every_icon_named_is_in_the_suite_set() {
        let mut app = WeaveApp::with_context(&egui::Context::default(), crate::Cli::default());
        for on in [false, true] {
            app.playing = on;
            app.light = on;
            for &a in Action::ALL {
                if let Some(name) = a.icon_name(&app) {
                    assert!(craft_ui::primitives::has_icon(&craft_behavior::IconId::new(name)), "{a:?}: no suite icon {name:?}");
                }
            }
        }
    }

    #[test]
    fn an_action_that_cannot_run_changes_nothing_and_says_so() {
        let ctx = egui::Context::default();
        let mut app = WeaveApp::with_context(&ctx, crate::Cli::default());
        assert!(!Action::Duplicate.enabled(&app));
        app.act(&ctx, Action::Duplicate);
        assert!(app.session.document().graph.is_empty());
        assert!(app.status.contains("not available"), "{}", app.status);
    }

    #[test]
    fn duplicate_copies_parameters_and_texts_and_selects_the_copy() {
        let ctx = egui::Context::default();
        let mut app = WeaveApp::with_context(&ctx, crate::Cli::default());
        let spec = weavecraft_nodes::spec("data.note", [10.0, 10.0]).unwrap();
        let Some(Applied::Node(id)) = app.apply(Command::AddNode { node: spec }) else { panic!("no node") };
        app.apply(Command::SetText { id, key: "text".into(), value: Some("hello".into()) });
        app.selected = Some(id);
        app.act(&ctx, Action::Duplicate);
        let copy = app.selected.unwrap();
        assert_ne!(copy, id, "the copy is selected");
        let g = &app.session.document().graph;
        assert_eq!(g.node_count(), 2);
        assert_eq!(g.node(copy).unwrap().texts.get("text").map(String::as_str), Some("hello"));
        assert!(g.node(copy).unwrap().pos[0] > g.node(id).unwrap().pos[0], "beside the original, not on it");
    }

    #[test]
    fn disconnect_takes_every_wire_off_the_selected_node() {
        let ctx = egui::Context::default();
        let mut app = WeaveApp::with_context(&ctx, crate::Cli { template: Some("synth".into()), ..crate::Cli::default() });
        let (node, wires) = {
            let g = &app.session.document().graph;
            let e = g.edges().first().copied().unwrap();
            (e.to.node, g.edges().iter().filter(|x| x.from.node == e.to.node || x.to.node == e.to.node).count())
        };
        app.selected = Some(node);
        let before = app.session.document().graph.edges().len();
        app.act(&ctx, Action::DisconnectNode);
        assert_eq!(app.session.document().graph.edges().len(), before - wires);
        assert!(!Action::DisconnectNode.enabled(&app), "nothing left to take off");
    }
}
