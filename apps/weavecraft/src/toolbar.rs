//! The pieces every bar and menu is built from: the suite's icon buttons for actions, tools and
//! switches, and menu rows that show an action's shortcut. An icon button's name is its
//! accessible name and the first line of its tooltip, so a bar reads the same to the eye, the
//! keyboard and a screen reader.

use craft_ui::buttons::IconButton;
use craft_ui::contract::{Props as _, Show as _};
use craft_ui::primitives::IconSpec;
use egui::Ui;

use crate::actions::Action;
use crate::app::WeaveApp;

/// The suite icon called `name` (the names are craft-ui's icon set; a test checks every one the
/// app uses).
pub fn icon(name: &'static str) -> IconSpec<'static> {
    IconSpec::svg(craft_behavior::IconId::new(name))
}

/// An icon-only button. `name` is its accessible name; `tip` its tooltip.
pub fn icon_button(ui: &mut Ui, salt: &'static str, glyph: &'static str, name: &str, tip: &str) -> bool {
    IconButton::new(icon(glyph)).label(name.to_string()).tooltip(tip.to_string()).id_salt(salt).show(ui).clicked()
}

/// An icon-only switch or tool: shown as on while `on`.
pub fn icon_toggle(ui: &mut Ui, salt: &'static str, glyph: &'static str, name: &str, tip: &str, on: bool) -> bool {
    IconButton::new(icon(glyph)).label(name.to_string()).tooltip(tip.to_string()).selected(on).id_salt(salt).show(ui).clicked()
}

/// An icon-only button that may be unusable now: `why` then replaces its tooltip.
pub fn icon_button_if(ui: &mut Ui, salt: &'static str, glyph: &'static str, name: &str, tip: &str, why: Option<&str>) -> bool {
    let b = IconButton::new(icon(glyph)).label(name.to_string()).id_salt(salt);
    match why {
        Some(why) => {
            b.tooltip(format!("{tip}\n{why}")).description(why.to_string()).enabled(false).show(ui);
            false
        }
        None => b.tooltip(tip.to_string()).show(ui).clicked(),
    }
}

/// The icon button of an action: its icon (or its name when it has none), its name and shortcut
/// in the tooltip, shown as on when it is a switch that is on, disabled when it cannot run.
/// Clicking it runs the action.
pub fn action_button(app: &mut WeaveApp, ui: &mut Ui, salt: &'static str, a: Action) {
    let ctx = ui.ctx().clone();
    let name = tl!(a.name(app)).to_string();
    let tip = a.tip(app, &ctx);
    let enabled = a.enabled(app);
    let clicked = match a.icon_name(app) {
        Some(glyph) => {
            let mut b = IconButton::new(icon(glyph)).label(name).tooltip(tip).enabled(enabled).id_salt(salt);
            if let Some(on) = a.checked(app) {
                b = b.selected(on);
            }
            b.show(ui).clicked()
        }
        None => ui.add_enabled(enabled, egui::Button::new(name).small()).on_hover_text(tip).clicked(),
    };
    if clicked {
        app.act(&ctx, a);
    }
}

/// A menu row for an action, with its shortcut at the end: a check box when the action is a
/// switch. Returns whether it was picked; the caller runs it.
pub fn entry(app: &WeaveApp, ui: &mut Ui, a: Action) -> bool {
    let name = tl!(a.name(app)).to_string();
    let keys = a.shortcut_text(ui.ctx());
    let enabled = a.enabled(app);
    match a.checked(app) {
        Some(mut on) => {
            let r = ui.add_enabled(enabled, egui::Checkbox::new(&mut on, name));
            let r = if keys.is_empty() { r } else { r.on_hover_text(keys) };
            r.changed()
        }
        None => {
            let mut b = egui::Button::new(name);
            if !keys.is_empty() {
                b = b.shortcut_text(keys);
            }
            let r = ui.add_enabled(enabled, b);
            let about = a.about();
            let r = if about.is_empty() { r } else { r.on_hover_text(tl!(about)) };
            r.clicked()
        }
    }
}

/// A menu row that runs its action and closes the menu.
pub fn menu_entry(app: &mut WeaveApp, ui: &mut Ui, a: Action) {
    if entry(app, ui, a) {
        let ctx = ui.ctx().clone();
        app.act(&ctx, a);
        ui.close();
    }
}

/// A thin rule between two groups of a bar.
pub fn rule(ui: &mut Ui) {
    ui.add(egui::Separator::default().spacing(6.0));
}

/// A bar: one row of buttons on `fill`, with a little room around them.
pub fn bar<R>(ui: &mut Ui, fill: egui::Color32, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(fill)
        .inner_margin(egui::Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                add(ui)
            })
            .inner
        })
        .inner
}

#[cfg(test)]
mod tests {
    use egui::Key;
    use egui_kittest::kittest::{NodeT, Queryable};

    use crate::Cli;
    use crate::actions::Action;
    use crate::app::WeaveApp;

    #[test]
    fn an_action_button_keeps_its_name_and_runs_by_keyboard() {
        let app = WeaveApp::with_context(&egui::Context::default(), Cli::default());
        let mut h = crate::framework::kittest().with_size(egui::vec2(400.0, 80.0)).with_accessibility_check(true).with_max_steps(8).build_ui_state(
            |ui, app: &mut WeaveApp| {
                ui.horizontal(|ui| {
                    super::action_button(app, ui, "test-backdrop", Action::ToggleBackdrop);
                    super::action_button(app, ui, "test-undo", Action::Undo);
                });
            },
            app,
        );
        h.run();
        assert!(!h.state().graph.backdrop);
        h.get_by_label("Output Backdrop").focus();
        h.run();
        h.key_press(Key::Space);
        h.run();
        assert!(h.state().graph.backdrop, "Space on the focused icon button runs its action");
        assert!(h.get_by_label("Undo").accesskit_node().is_disabled(), "nothing to undo: the button says so");
    }
}
