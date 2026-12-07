//! The app's commands in one table: each has a name, an icon from the suite's set, a shortcut and
//! an enabled state, so the menus, the toolbar, the context menus, the command search and the
//! shortcut list all show and run the same thing ([`WeaveApp::act`]).
//!
//! Document changes still go through the engine's commands; an action is the user's side of one
//! (or of a view change, which is not an undo step).

use egui::{Key, KeyboardShortcut, Modifiers};
use weavecraft_engine::Command;

use crate::app::WeaveApp;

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
    ToggleLight,
    ResetPanels,
    ToggleAppMode,
    StepBlock,
    OutputWindow,
    OutputFullscreen,
}

/// Where an action's shortcut is listened for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Anywhere in the window.
    Window,
    /// In the node editor, while no text field has the keyboard.
    Graph,
}

impl Action {
    /// Every action. Shortcuts are tried in this order, so one that adds Shift to another's
    /// comes first (Redo before Undo, Rewind before Play, Frame Selected before Fit View).
    pub const ALL: [Action; 57] = [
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
        Action::Palette,
        Action::AddNode,
        Action::NodeSearch,
        Action::Shortcuts,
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
        Action::ToggleLight,
        Action::ResetPanels,
        Action::ToggleAppMode,
        Action::StepBlock,
        Action::OutputWindow,
        Action::OutputFullscreen,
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
            Action::ToggleLight => "Light Mode",
            Action::ResetPanels => "Reset Panels",
            Action::ToggleAppMode => "Control App View",
            Action::StepBlock => "Step One Block",
            Action::OutputWindow => "Show Output Window",
            Action::OutputFullscreen => "Full Screen Output",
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
            Action::FrameSelected => "Brings the selected node to the middle of the view",
            Action::CycleWires => "Show all wires, only the selected node's, or none",
            Action::ToggleBackdrop => "Shows the live output behind the graph",
            Action::ToggleSnap => "A moved node lands on the grid",
            Action::ResetPanels => "This workspace's panels back in their first places",
            Action::OutputWindow => "The live output in a window of its own, for a second display",
            Action::OutputFullscreen => "The output window fills the chosen display; Escape in it leaves full screen",
            Action::StepBlock => "Runs the stopped engine for one audio block, then checks the watchpoints",
            Action::ToggleAppMode => "Shows only the Perform controls and the output; saved with the document, so it opens that way",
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
            Action::Undo => "undo",
            Action::Rewind => "step_back",
            Action::PlayStop if app.playing => "pause",
            Action::PlayStop => "play",
            Action::Palette => "search",
            Action::AddNode => "square_plus",
            Action::NodeSearch => "search",
            Action::Shortcuts => "keyboard",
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
            Action::Duplicate => "copy",
            Action::Delete => "trash",
            Action::DisconnectNode => "unlink",
            Action::FrameSelected => "target",
            Action::FitView => "maximize_2",
            Action::ZoomIn => "zoom_in",
            Action::ZoomOut => "zoom_out",
            Action::ZoomReset => return None,
            Action::CycleWires => "route_curved",
            Action::ToggleMinimap => "navigation",
            Action::ToggleBackdrop => "image",
            Action::ToggleSnap => "snap",
            Action::ToggleLight if app.light => "moon",
            Action::ToggleLight => "sun",
            Action::ResetPanels => "panels_top_left",
            Action::ToggleAppMode => "app_window",
            Action::StepBlock => "step_forward",
            Action::OutputWindow => "monitor",
            Action::OutputFullscreen => "maximize_2",
        })
    }

    pub fn scope(self) -> Scope {
        match self {
            Action::AddNode
            | Action::NodeSearch
            | Action::Delete
            | Action::FrameSelected
            | Action::FitView
            | Action::ZoomIn
            | Action::ZoomOut
            | Action::ZoomReset
            | Action::CycleWires
            | Action::ToggleMinimap
            | Action::ToggleBackdrop
            | Action::ToggleSnap => Scope::Graph,
            a if a.edits_selection() => Scope::Graph,
            _ => Scope::Window,
        }
    }

    pub fn shortcut(self) -> Option<KeyboardShortcut> {
        let cmd = Modifiers::COMMAND;
        let shift = Modifiers::SHIFT;
        let none = Modifiers::NONE;
        let alt = Modifiers::ALT;
        let (mods, key) = match self {
            Action::Open => (cmd, Key::O),
            Action::SaveAs => (cmd | shift, Key::S),
            Action::Save => (cmd, Key::S),
            Action::Redo => (cmd | shift, Key::Z),
            Action::Undo => (cmd, Key::Z),
            Action::Rewind => (cmd | shift, Key::Enter),
            Action::PlayStop => (cmd, Key::Enter),
            Action::Palette => (cmd, Key::K),
            Action::AddNode => (shift, Key::A),
            Action::NodeSearch => (none, Key::Tab),
            Action::Shortcuts => (none, Key::F1),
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
            Action::Duplicate => (cmd, Key::D),
            Action::Delete => (none, Key::Delete),
            Action::FrameSelected => (shift, Key::F),
            Action::FitView => (none, Key::F),
            Action::ZoomIn => (none, Key::Plus),
            Action::ZoomOut => (none, Key::Minus),
            Action::ZoomReset => (none, Key::Num0),
            Action::CycleWires => (none, Key::W),
            Action::ToggleMinimap => (none, Key::M),
            Action::ToggleBackdrop => (none, Key::B),
            Action::ToggleSnap => (none, Key::G),
            Action::ToggleAppMode => (none, Key::F11),
            Action::StepBlock => (none, Key::F8),
            // New has none: it replaces the document, and nothing asks first yet.
            Action::OutputWindow | Action::OutputFullscreen => return None,
            Action::New | Action::Render | Action::Package | Action::CheckModels | Action::DisconnectNode | Action::ToggleLight | Action::ResetPanels => {
                return None;
            }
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
        match self {
            Action::Undo => app.can_undo(),
            Action::Redo => app.can_redo(),
            Action::Duplicate | Action::Delete | Action::FrameSelected => app.selected.is_some(),
            // Tab moves the keyboard through the window unless the pointer is over the editor
            // and nothing has the keyboard
            Action::NodeSearch => app.ui.node_search.ready(),
            Action::StepBlock => !app.playing,
            a if a.edits_selection() => crate::graph_edit::enabled(app, a),
            Action::DisconnectNode => app.selected.is_some_and(|s| app.session.document().graph.edges().iter().any(|e| e.from.node == s || e.to.node == s)),
            _ => true,
        }
    }

    /// For an action that switches something: whether it is on.
    pub fn checked(self, app: &WeaveApp) -> Option<bool> {
        match self {
            Action::ToggleBackdrop => Some(app.graph.backdrop),
            Action::ToggleSnap => Some(app.graph.snap),
            Action::ToggleLight => Some(app.light),
            Action::ToggleAppMode => Some(app.session.document().extras.app_mode),
            Action::OutputWindow => Some(app.ui.output_window.open),
            Action::OutputFullscreen => Some(app.ui.output_window.fullscreen),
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

impl WeaveApp {
    /// Runs an action. One that cannot run now (nothing selected, nothing to undo) says so in
    /// the status bar and changes nothing.
    pub fn act(&mut self, ctx: &egui::Context, a: Action) {
        if !a.enabled(self) {
            self.status = tlf!("{action} is not available now", action = tl!(a.name(self)));
            return;
        }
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
            Action::NodeSearch => crate::node_search::open_at_pointer(self, ctx),
            Action::Shortcuts => self.ui.shortcuts_open = !self.ui.shortcuts_open,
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
            Action::ToggleLight => self.set_light(ctx, !self.light),
            Action::ResetPanels => {
                self.docks.reset(self.workspace);
                self.status = tl!("Panels reset").to_string();
            }
            Action::StepBlock => crate::debugger::step(self),
            Action::OutputWindow => self.ui.output_window.open = !self.ui.output_window.open,
            Action::OutputFullscreen => {
                let w = &mut self.ui.output_window;
                w.fullscreen = !w.fullscreen;
                w.open |= w.fullscreen;
            }
            Action::ToggleAppMode => {
                let on = !self.session.document().extras.app_mode;
                self.apply(Command::SetAppMode { on });
            }
        }
    }

    /// Takes every wire off the selected node (one undo step per wire).
    fn disconnect_selected(&mut self) {
        let Some(id) = self.selected else { return };
        let edges: Vec<_> = self.session.document().graph.edges().iter().filter(|e| e.from.node == id || e.to.node == id).copied().collect();
        let count = edges.len();
        for edge in edges {
            self.apply(Command::Disconnect { edge });
        }
        self.status = tlf!("Disconnected {count} wires", count = count);
    }

    /// Runs the shortcuts that work anywhere in the window. The node editor listens for its own
    /// ([`Scope::Graph`]) while no text field has the keyboard.
    pub fn window_shortcuts(&mut self, ctx: &egui::Context) {
        for a in Action::ALL {
            if a.scope() != Scope::Window {
                continue;
            }
            let Some(s) = a.shortcut() else { continue };
            if ctx.input_mut(|i| i.consume_shortcut(&s)) {
                self.act(ctx, a);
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
        for a in Action::ALL {
            if a.scope() != Scope::Graph || !(all || matches!(a, Action::FitView | Action::Delete)) {
                continue;
            }
            // Escape is read by the editor itself (`graph_view::escape`): it must stay for the
            // node search and the other closers, and the focus ring may hold it this pass
            if a == Action::SelectNone {
                continue;
            }
            let Some(s) = a.shortcut() else { continue };
            let hit = ctx.input_mut(|i| i.consume_shortcut(&s)) || (a == Action::ZoomIn && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Equals)));
            if hit && a.enabled(self) {
                self.act(ctx, a);
            }
        }
    }
}

/// The list of shortcuts, in a window (Help ▸ Keyboard Shortcuts, F1).
pub fn shortcuts_window(app: &mut WeaveApp, ctx: &egui::Context) {
    if !app.ui.shortcuts_open {
        return;
    }
    let pal = app.theme.palette(app.light);
    let mut open = true;
    egui::Window::new(tl!("Keyboard Shortcuts")).id(egui::Id::unique("weavecraft-shortcuts")).open(&mut open).collapsible(false).resizable(false).show(
        ctx,
        |ui| {
            egui::ScrollArea::vertical().max_height(460.0).show(ui, |ui| {
                egui::Grid::new("weavecraft-shortcut-grid").num_columns(2).spacing([28.0, 4.0]).striped(true).show(ui, |ui| {
                    for a in Action::ALL {
                        let keys = a.shortcut_text(ui.ctx());
                        if keys.is_empty() {
                            continue;
                        }
                        ui.label(tl!(a.name(app)));
                        ui.label(egui::RichText::new(keys).monospace().color(pal.weak));
                        ui.end_row();
                    }
                    for (name, keys) in [
                        ("Play or stop, with nothing focused", "Space"),
                        ("Workspaces", "Ctrl+1 … Ctrl+5"),
                        ("Context menu of the focused item", "Menu, Shift+F10"),
                        ("Pan the graph", "Alt+drag, or middle drag"),
                        ("Select nodes in a box", "Drag the background; Shift adds, Ctrl toggles"),
                        ("Resize a node or a group", "Drag its edge or corner"),
                        ("Zoom the graph", "Scroll"),
                        ("Wire two ports", "Drag, or click an output then an input"),
                        ("Drop a half-made wire, close a search", "Escape"),
                    ] {
                        ui.label(tl!(name));
                        ui.label(egui::RichText::new(tl!(keys)).monospace().color(pal.weak));
                        ui.end_row();
                    }
                });
            });
        },
    );
    if !open {
        app.ui.shortcuts_open = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_engine::Applied;

    #[test]
    fn every_icon_named_is_in_the_suite_set_and_no_two_actions_share_keys() {
        let mut app = WeaveApp::with_context(&egui::Context::default(), crate::Cli::default());
        for on in [false, true] {
            app.playing = on;
            app.light = on;
            for a in Action::ALL {
                if let Some(name) = a.icon_name(&app) {
                    assert!(craft_ui::primitives::has_icon(&craft_behavior::IconId::new(name)), "{a:?}: no suite icon {name:?}");
                }
            }
        }
        for (i, a) in Action::ALL.iter().enumerate() {
            for b in Action::ALL.iter().skip(i + 1) {
                if let (Some(x), Some(y)) = (a.shortcut(), b.shortcut()) {
                    assert!(x != y, "{a:?} and {b:?} share {x:?}");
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
