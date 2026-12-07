//! Command Search: one small window that finds anything by name and runs it from the keyboard.
//! It lists the app's actions, the node types (picking one adds it to the graph), the templates,
//! the workspaces and the panels. Opened for adding a node (Shift+A in the node editor, a
//! double click on its background, or its context menu) it lists node types only and drops the
//! new node where the pointer was.
//!
//! Type to filter, Up and Down to move, Enter to run, Escape to close.

use egui::{Align2, Context, Key};
use weavecraft_core::Workspace;

use crate::actions::Action;
use crate::app::WeaveApp;
use crate::dock::Pane;

/// The most rows listed.
const MAX_ROWS: usize = 60;

/// What the search lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Actions, node types, templates, workspaces and panels.
    All,
    /// Node types only.
    Nodes,
}

/// What the search window remembers.
#[derive(Debug, Default)]
pub struct Palette {
    mode: Option<Mode>,
    pub query: String,
    /// The highlighted row.
    index: usize,
    /// Where a picked node lands, in editor units; the next free place when `None`.
    at: Option<[f32; 2]>,
    /// Give the search field the keyboard on the next frame.
    focus: bool,
}

impl Palette {
    pub fn open(&mut self, mode: Mode, at: Option<[f32; 2]>) {
        self.mode = Some(mode);
        self.query.clear();
        self.index = 0;
        self.at = at;
        self.focus = true;
    }

    pub fn close(&mut self) {
        self.mode = None;
        self.at = None;
    }

    pub fn mode(&self) -> Option<Mode> {
        self.mode
    }
}

/// What picking a row does.
#[derive(Clone, Debug, PartialEq)]
pub enum Pick {
    Run(Action),
    Node(String),
    Template(&'static str),
    Workspace(Workspace),
    Panel(Pane),
}

/// One row: its name, a few words on what it is, and what it does.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub label: String,
    pub detail: String,
    pub pick: Pick,
}

/// The rows that match `needle` (lower case), names that start with it first.
pub fn items(app: &WeaveApp, mode: Mode, needle: &str) -> Vec<Item> {
    let mut all: Vec<Item> = Vec::new();
    if mode == Mode::All {
        for &a in Action::ALL {
            // another workspace's tools, or those of a panel that is not shown, are not offered
            let here = match a.scope() {
                crate::actions::Scope::Workspace(w) => w == app.workspace,
                crate::actions::Scope::Panel(p) => app.docks.shows(app.workspace, p),
                _ => true,
            };
            if a == Action::Palette || !here || !a.enabled(app) {
                continue;
            }
            all.push(Item { label: tl!(a.name(app)).to_string(), detail: tl!("Command").to_string(), pick: Pick::Run(a) });
        }
    }
    for d in weavecraft_nodes::registry() {
        let label = if mode == Mode::All { tlf!("Add {node}", node = tl!(d.label.as_str())) } else { tl!(d.label.as_str()).to_string() };
        all.push(Item { label, detail: tlf!("{family} node", family = tl!(d.family.label())), pick: Pick::Node(d.kind.clone()) });
    }
    if mode == Mode::All {
        for t in weavecraft_nodes::demos::TEMPLATES {
            all.push(Item { label: tlf!("New from {template}", template = tl!(t.title)), detail: tl!("Template").to_string(), pick: Pick::Template(t.id) });
        }
        for ws in Workspace::ALL {
            all.push(Item {
                label: tlf!("{workspace} workspace", workspace = tl!(ws.label())),
                detail: tl!("Workspace").to_string(),
                pick: Pick::Workspace(ws),
            });
        }
        for p in Pane::ALL {
            all.push(Item { label: tlf!("Show {panel}", panel = p.label()), detail: tl!("Panel").to_string(), pick: Pick::Panel(p) });
        }
    }
    let mut found: Vec<(bool, Item)> = all
        .into_iter()
        .filter_map(|it| {
            let name = it.label.to_lowercase();
            if needle.is_empty() || name.contains(needle) || it.detail.to_lowercase().contains(needle) { Some((!name.starts_with(needle), it)) } else { None }
        })
        .collect();
    // a stable sort: names that start with what was typed come first, the rest keep their order
    found.sort_by_key(|(late, _)| *late);
    found.into_iter().take(MAX_ROWS).map(|(_, it)| it).collect()
}

impl WeaveApp {
    /// Does what a picked row stands for.
    pub fn run_pick(&mut self, ctx: &Context, pick: Pick, at: Option<[f32; 2]>) {
        match pick {
            Pick::Run(a) => self.act(ctx, a),
            Pick::Node(kind) => self.add_node_at(&kind, at),
            Pick::Template(id) => self.guarded(ctx, crate::state::Pending::Template(id.to_string())),
            Pick::Workspace(ws) => self.switch_workspace(ws),
            Pick::Panel(p) => self.show_pane(p),
        }
    }
}

/// The search window, while it is open.
pub fn show(app: &mut WeaveApp, ctx: &Context) {
    let Some(mode) = app.ui.palette.mode else { return };
    let pal = app.theme.palette(app.light);
    let needle = app.ui.palette.query.trim().to_lowercase();
    let rows = items(app, mode, &needle);
    let (down, up, enter, escape) =
        ctx.input(|i| (i.key_pressed(Key::ArrowDown), i.key_pressed(Key::ArrowUp), i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
    let last = rows.len().saturating_sub(1);
    let mut index = app.ui.palette.index.min(last);
    if down {
        index = if index >= last { 0 } else { index + 1 };
    }
    if up {
        index = if index == 0 { last } else { index - 1 };
    }
    let moved = down || up;
    let mut picked: Option<usize> = (enter && !rows.is_empty()).then_some(index);
    let title = if mode == Mode::Nodes { tl!("Add Node") } else { tl!("Command Search") };
    let hint = if mode == Mode::Nodes { tl!("Node name or category") } else { tl!("Command, node, template or panel") };
    let window = egui::Window::new(title)
        .id(egui::Id::unique("weavecraft-command-search"))
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_TOP, [0.0, 84.0])
        .show(ctx, |ui| {
            ui.set_width(440.0);
            let name = ui.label(egui::RichText::new(title).strong()).id;
            let edit = ui.add(egui::TextEdit::singleline(&mut app.ui.palette.query).hint_text(hint).desired_width(f32::INFINITY)).labelled_by(name);
            if app.ui.palette.focus {
                edit.request_focus();
                app.ui.palette.focus = false;
            }
            if edit.changed() {
                index = 0;
            }
            ui.add_space(4.0);
            if rows.is_empty() {
                ui.label(egui::RichText::new(tl!("Nothing matches")).color(pal.weak));
            }
            egui::ScrollArea::vertical().max_height(330.0).auto_shrink([false, true]).show(ui, |ui| {
                for (i, it) in rows.iter().enumerate() {
                    let text = format!("{}   ·   {}", it.label, it.detail);
                    let row = ui
                        .horizontal(|ui| {
                            let kind = if let Pick::Node(kind) = &it.pick { weavecraft_nodes::def(kind) } else { None };
                            if let Some(d) = kind {
                                crate::node_search::icon(ui, d);
                            }
                            let row = ui.selectable_label(i == index, text);
                            match kind {
                                Some(d) => crate::node_search::drag_source(row, &d.kind),
                                None => row,
                            }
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
            ui.label(egui::RichText::new(tl!("Up and Down to move · Enter to run · Escape to close")).small().color(pal.weak));
        });
    app.ui.palette.index = index;
    // a press outside the window closes it
    let outside =
        window.as_ref().is_some_and(|w| ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !w.response.rect.contains(p))));
    if let Some(i) = picked
        && let Some(it) = rows.get(i)
    {
        let at = app.ui.palette.at;
        app.ui.palette.close();
        app.run_pick(ctx, it.pick.clone(), at);
    } else if escape || outside {
        app.ui.palette.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Cli;

    fn app() -> WeaveApp {
        WeaveApp::with_context(&Context::default(), Cli::default())
    }

    #[test]
    fn names_that_start_with_what_was_typed_come_first() {
        let app = app();
        let rows = items(&app, Mode::Nodes, "no");
        assert!(rows.len() >= 2, "{rows:?}");
        let first_late = rows.iter().position(|r| !r.label.to_lowercase().starts_with("no")).unwrap_or(rows.len());
        assert!(first_late >= 1, "a name starting with the text leads: {:?}", rows.first());
        assert!(rows.iter().skip(first_late).all(|r| !r.label.to_lowercase().starts_with("no")));
    }

    #[test]
    fn the_node_search_lists_only_nodes_and_everything_lists_more() {
        let app = app();
        assert!(items(&app, Mode::Nodes, "").iter().all(|r| matches!(r.pick, Pick::Node(_))));
        let all = items(&app, Mode::All, "workspace");
        assert!(all.iter().any(|r| matches!(r.pick, Pick::Workspace(_))));
        assert!(items(&app, Mode::All, "zzzz-nothing").is_empty());
    }

    #[test]
    fn a_picked_node_lands_where_it_was_asked_for() {
        let ctx = Context::default();
        let mut app = app();
        app.run_pick(&ctx, Pick::Node("control.lfo".into()), Some([321.0, 123.0]));
        let n = app.session.document().graph.nodes().next().unwrap();
        assert_eq!(n.kind, "control.lfo");
        assert!((n.pos[0] - 321.0).abs() < 13.0 && (n.pos[1] - 123.0).abs() < 13.0, "{:?}", n.pos);
        assert_eq!(app.selected, Some(n.id));
    }
}
