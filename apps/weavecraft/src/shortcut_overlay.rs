//! The shortcut overlay (F1): the keys of the context you are in, grouped by where they listen
//! (the panel that has the keys, the node editor, the workspace, everywhere) and searchable.
//! A switch lists every workspace's and panel's keys instead. F1 or Escape closes it.
//!
//! It is also the shortcut editor: **Change** beside an action waits for the next key pressed
//! (Escape cancels) and gives it to the action unless another binding that can listen at the same
//! time has it; **Reset** puts one back and **Reset All Keys** every one. The keys are kept in
//! the settings folder (`keys.rs`).

use egui::{Align2, Context, Key};

use crate::actions::{Action, Scope, extras, has_panel_keys};
use crate::app::WeaveApp;
use crate::dock::Pane;

/// What the overlay remembers while it is up.
#[derive(Debug, Default)]
pub struct OverlayUi {
    pub query: String,
    /// Every scope, not only the current context's.
    pub all: bool,
    /// Give the search field the keyboard on the next pass.
    focus: bool,
    /// The action waiting for its new key.
    pub capturing: Option<Action>,
}

/// One listed key.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// The translated description.
    pub name: String,
    pub keys: String,
    /// The hand gestures that run it, while Hands mode is on.
    pub hands: Option<String>,
    /// The action, when the key can be changed (the keys outside the table cannot).
    pub action: Option<Action>,
}

/// Opens the overlay with an empty search, or closes it.
pub fn toggle(app: &mut WeaveApp) {
    app.ui.shortcuts_open = !app.ui.shortcuts_open;
    if app.ui.shortcuts_open {
        app.ui.overlay.query.clear();
        app.ui.overlay.focus = true;
    }
}

/// The scopes listed, most specific first: the context's, or every one.
pub fn scopes(app: &WeaveApp, all: bool) -> Vec<Scope> {
    let (ws, pane) = (app.workspace, app.key_pane());
    let mut every = Vec::new();
    for p in Pane::ALL {
        if p != Pane::Graph && has_panel_keys(p) {
            every.push(Scope::Panel(p));
        }
    }
    every.push(Scope::Graph);
    every.extend(weavecraft_core::Workspace::ALL.into_iter().map(Scope::Workspace));
    every.push(Scope::Window);
    if all {
        // the context's own first, in the same order
        every.sort_by_key(|s| !s.live(ws, pane));
        every
    } else {
        every.into_iter().filter(|s| s.live(ws, pane)).collect()
    }
}

/// The rows of `scope` that match `needle` (lower case) by name or keys.
pub fn rows(app: &WeaveApp, ctx: &Context, scope: Scope, needle: &str) -> Vec<Row> {
    let mut out = Vec::new();
    for &a in Action::ALL {
        if a.scope() == scope {
            let by_hand: Vec<&str> = if app.hands.on { crate::gestures::for_action(a).into_iter().map(|g| tl!(g)).collect() } else { Vec::new() };
            let hands = (!by_hand.is_empty()).then(|| by_hand.join(", "));
            out.push(Row { name: tl!(a.name(app)).to_string(), keys: a.shortcut_text(ctx), hands, action: Some(a) });
        }
    }
    for e in extras() {
        if e.scope == scope {
            out.push(Row { name: tl!(e.name).to_string(), keys: tl!(e.keys).to_string(), hands: None, action: None });
        }
    }
    out.retain(|r| needle.is_empty() || r.name.to_lowercase().contains(needle) || r.keys.to_lowercase().contains(needle));
    out
}

/// While the editor waits for a key: takes the next key pressed (Escape cancels) and gives it to
/// the action. Returns whether it is waiting, so no other shortcut runs this frame.
pub fn capture(app: &mut WeaveApp, ctx: &Context) -> bool {
    let Some(a) = app.ui.overlay.capturing else { return false };
    if !app.ui.shortcuts_open {
        app.ui.overlay.capturing = None;
        return false;
    }
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
        app.ui.overlay.capturing = None;
        app.status = tl!("The key is unchanged").to_string();
        return true;
    }
    let Some(s) = ctx.input(crate::keys::pressed) else { return true };
    ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Key { pressed: true, .. })));
    app.ui.overlay.capturing = None;
    let keys = ctx.format_shortcut(&s);
    app.status = match crate::keys::set(a, s) {
        Ok(()) => tlf!("{action} is now {keys}", action = tl!(a.name(app)), keys = keys),
        Err(other) => tlf!("{keys} is taken by {other}; the key is unchanged", keys = keys, other = other),
    };
    true
}

/// The overlay, while it is up.
pub fn show(app: &mut WeaveApp, ctx: &Context) {
    if !app.ui.shortcuts_open {
        return;
    }
    if ctx.input(|i| i.key_pressed(Key::Escape)) {
        app.ui.shortcuts_open = false;
        return;
    }
    let pal = app.theme.palette(app.light);
    let needle = app.ui.overlay.query.trim().to_lowercase();
    let groups: Vec<(String, Vec<Row>)> =
        scopes(app, app.ui.overlay.all).into_iter().map(|s| (s.label(), rows(app, ctx, s, &needle))).filter(|(_, r)| !r.is_empty()).collect();
    let context = tlf!("Keys of the {workspace} workspace, with the {panel} panel", workspace = tl!(app.workspace.label()), panel = app.key_pane().label());
    let mut open = true;
    egui::Window::new(tl!("Keyboard Shortcuts"))
        .id(egui::Id::unique("weavecraft-shortcut-overlay"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_TOP, [0.0, 64.0])
        .show(ctx, |ui| {
            ui.set_width(560.0);
            ui.label(egui::RichText::new(context).color(pal.weak));
            ui.horizontal(|ui| {
                let l = ui.label(tl!("Search shortcuts")).id;
                let edit =
                    ui.add(egui::TextEdit::singleline(&mut app.ui.overlay.query).hint_text(tl!("A command or a key")).desired_width(260.0)).labelled_by(l);
                if app.ui.overlay.focus {
                    edit.request_focus();
                    app.ui.overlay.focus = false;
                }
                ui.checkbox(&mut app.ui.overlay.all, tl!("Every workspace and panel"));
                if ui.button(tl!("Reset All Keys")).on_hover_text(tl!("Every action back on its own key")).clicked() {
                    app.ui.overlay.capturing = None;
                    app.status = match crate::keys::reset(None) {
                        Ok(()) => tl!("Every key is back to its own").to_string(),
                        Err(e) => tlf!("The keys were reset but not saved: {error}", error = e),
                    };
                }
            });
            if let Some(a) = app.ui.overlay.capturing {
                ui.label(egui::RichText::new(tlf!("Press the new key for {action} (Escape cancels)", action = tl!(a.name(app)))).strong().color(pal.text));
            }
            ui.add_space(4.0);
            if groups.is_empty() {
                ui.label(egui::RichText::new(tl!("No shortcut matches")).color(pal.weak));
            }
            egui::ScrollArea::vertical().max_height(520.0).auto_shrink([false, true]).show(ui, |ui| {
                for (g, (heading, rows)) in groups.iter().enumerate() {
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new(heading).strong().color(pal.text));
                    // a third column, the gesture, only where a row has one
                    let by_hand = rows.iter().any(|r| r.hands.is_some());
                    egui::Grid::new(("weavecraft-shortcut-group", g)).num_columns(if by_hand { 4 } else { 3 }).spacing([28.0, 4.0]).striped(true).show(
                        ui,
                        |ui| {
                            for r in rows {
                                ui.label(&r.name);
                                ui.label(egui::RichText::new(&r.keys).monospace().color(pal.weak));
                                if by_hand {
                                    ui.label(egui::RichText::new(r.hands.as_deref().unwrap_or_default()).color(pal.weak));
                                }
                                match r.action {
                                    Some(a) => {
                                        ui.horizontal(|ui| {
                                            let waiting = app.ui.overlay.capturing == Some(a);
                                            let change = ui
                                                .add_enabled(!waiting, egui::Button::new(tl!("Change")))
                                                .on_hover_text(tlf!("Give {action} another key", action = r.name));
                                            if change.clicked() {
                                                app.ui.overlay.capturing = Some(a);
                                            }
                                            if crate::keys::changed(a)
                                                && ui.button(tl!("Reset")).on_hover_text(tlf!("Put {action} back on its own key", action = r.name)).clicked()
                                            {
                                                app.status = match crate::keys::reset(Some(a)) {
                                                    Ok(()) => tlf!("{action} is back on its own key", action = r.name),
                                                    Err(e) => tlf!("The key was reset but not saved: {error}", error = e),
                                                };
                                            }
                                        });
                                    }
                                    None => {
                                        ui.label("");
                                    }
                                }
                                ui.end_row();
                            }
                        },
                    );
                }
                if app.hands.on {
                    crate::gestures::list(app, ui, pal.weak);
                }
            });
            ui.add_space(2.0);
            ui.label(egui::RichText::new(tl!("F1 or Escape closes this list · F6 moves the keys to another panel")).small().color(pal.weak));
        });
    if !open {
        app.ui.shortcuts_open = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_core::Workspace;

    #[test]
    fn the_context_lists_its_own_keys_and_every_scope_lists_more() {
        let ctx = Context::default();
        let app = WeaveApp::with_context(&ctx, crate::Cli { workspace: Some(Workspace::Track), ..crate::Cli::default() });
        let here = scopes(&app, false);
        assert!(here.contains(&Scope::Workspace(Workspace::Track)) && here.contains(&Scope::Window));
        assert!(!here.contains(&Scope::Workspace(Workspace::Spectral)), "another workspace's keys are not listed");
        let every = scopes(&app, true);
        assert!(every.len() > here.len());
        assert_eq!(every.first(), here.first(), "the context's own come first");
    }

    #[test]
    fn a_search_narrows_by_name_or_key() {
        let ctx = Context::default();
        let app = WeaveApp::with_context(&ctx, crate::Cli::default());
        let all = rows(&app, &ctx, Scope::Window, "");
        let some = rows(&app, &ctx, Scope::Window, "save");
        assert!(!some.is_empty() && some.len() < all.len());
        assert!(rows(&app, &ctx, Scope::Window, "f11").iter().any(|r| r.keys.contains("F11")), "a key finds its row");
        assert!(rows(&app, &ctx, Scope::Window, "zzzz-nothing").is_empty());
    }
}
