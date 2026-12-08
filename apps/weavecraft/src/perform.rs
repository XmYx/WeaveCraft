//! The Perform panel: large controls over the running graph. Each control moves one parameter or
//! one dashboard macro; the list is saved with the document (`AddPerformControl`,
//! `RemovePerformControl`, `MovePerformControl`), so the CLI and agents build the same panel.
//! Dragging a control is heard at once and letting go is one undo step; arrow keys, Page Up and
//! Down, Home and End move a focused control.
//!
//! A control is a fader unless its style says otherwise (right-click ▸ Style, saved through
//! `SetPerformControl`): a knob, a momentary button, a latching toggle or a two-way pad; they are
//! drawn in `perform_controls.rs`.
//!
//! The same controls, with the output picture, make the control-app view: a document marked with
//! `SetAppMode` opens showing only them (View ▸ Control App View, F11).

use egui::{Rect, Sense, Stroke, Ui, pos2, vec2};
use weavecraft_engine::Command;
use weavecraft_graph::extras::PerformStyle;
use weavecraft_graph::{NodeId, PerformControl, PerformSource};

use crate::app::WeaveApp;

#[path = "perform_controls.rs"]
mod styled;

#[cfg(test)]
#[path = "perform_ui_tests.rs"]
mod ui_tests;

/// What the Perform panel keeps between frames.
#[derive(Default)]
pub struct PerformUi {
    /// The control being dragged and where it is, 0..1.
    pub drag: Option<(usize, f64)>,
    /// The pad being dragged and where it is, 0..1 across and up.
    pad: Option<(usize, f64, f64)>,
    /// The momentary button held down.
    held: Option<usize>,
    /// The pictures of the control app's extra outputs: the output, the frame shown, its texture.
    thumbs: Vec<(weavecraft_graph::AppOutput, u64, egui::TextureHandle)>,
}

/// `v` as a place 0..1 between `min` and `max` (logarithmic when `log` and the range is
/// positive). Hostile numbers give 0.
pub fn to_unit(v: f64, min: f64, max: f64, log: bool) -> f64 {
    if !(v.is_finite() && min.is_finite() && max.is_finite()) || max <= min {
        return 0.0;
    }
    let u = if log && min > 0.0 { (v.max(min) / min).ln() / (max / min).ln() } else { (v - min) / (max - min) };
    if u.is_finite() { u.clamp(0.0, 1.0) } else { 0.0 }
}

/// The value at place `u` (0..1) between `min` and `max`; the inverse of [`to_unit`].
pub fn from_unit(u: f64, min: f64, max: f64, log: bool) -> f64 {
    let u = if u.is_finite() { u.clamp(0.0, 1.0) } else { 0.0 };
    if !(min.is_finite() && max.is_finite()) || max <= min {
        return if min.is_finite() { min } else { 0.0 };
    }
    let v = if log && min > 0.0 { min * (max / min).powf(u) } else { min + (max - min) * u };
    v.clamp(min, max)
}

/// What a control stands for now.
struct Shown {
    name: String,
    value: f64,
    min: f64,
    max: f64,
    log: bool,
}

fn shown(app: &WeaveApp, c: &PerformControl) -> Option<Shown> {
    shown_source(app, &c.source, &c.label)
}

/// What `source` stands for now, named `label` (its own name when empty).
fn shown_source(app: &WeaveApp, source: &PerformSource, label: &str) -> Option<Shown> {
    let doc = app.session.document();
    match source {
        PerformSource::Param { node, key } => {
            let n = doc.graph.node(*node)?;
            let p = weavecraft_nodes::def(&n.kind)?.params.iter().find(|p| &p.key == key)?;
            let name = if label.is_empty() { format!("{} {}", n.name, tl!(p.label.as_str())) } else { label.to_string() };
            let value = n.params.get(key).copied().unwrap_or(p.default);
            Some(Shown { name, value, min: p.min, max: p.max, log: p.log })
        }
        PerformSource::Macro { name } => {
            let m = doc.extras.macros.iter().find(|m| &m.name == name)?;
            let label = if label.is_empty() { m.name.clone() } else { label.to_string() };
            Some(Shown { name: label, value: m.value, min: 0.0, max: 1.0, log: false })
        }
    }
}

/// Moves a control's target while it is being dragged (heard, not yet an undo step).
fn live(app: &mut WeaveApp, source: &PerformSource, v: f64) {
    match source {
        PerformSource::Param { node, key } => app.param_live(*node, key, v),
        PerformSource::Macro { name } => {
            let values = app.session.document().extras.macros.iter().find(|m| &m.name == name).map(|m| m.values_at(v)).unwrap_or_default();
            for (id, key, value) in values {
                app.param_live(id, &key, value);
            }
        }
    }
}

/// The command that sets a control's target to `v`.
fn commit(source: &PerformSource, v: f64) -> Command {
    match source {
        PerformSource::Param { node, key } => Command::SetParam { id: *node, key: key.clone(), value: Some(v) },
        PerformSource::Macro { name } => Command::SetMacroValue { name: name.clone(), value: v },
    }
}

/// A short text for a value.
fn number(v: f64) -> String {
    if v.abs() >= 100.0 {
        format!("{v:.0}")
    } else if v.abs() >= 10.0 {
        format!("{v:.1}")
    } else {
        format!("{v:.3}")
    }
}

/// The panel: a strip to add controls and mark the document as a control app, then the controls.
pub fn show(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let mut cmds: Vec<Command> = Vec::new();
    crate::toolbar::bar(ui, pal.panel, |ui| {
        add_menu(app, ui, &mut cmds);
        crate::toolbar::rule(ui);
        crate::toolbar::action_button(app, ui, "perform-app-mode", crate::actions::Action::ToggleAppMode);
        if ui.button(tl!("Export Launcher")).on_hover_text(tl!("Write a launcher next to the saved document that opens it as a control app")).clicked() {
            app.status = match export_launcher(app) {
                Ok(p) => tlf!("Wrote the launcher {file}", file = p.display()),
                Err(e) => tlf!("Could not write the launcher: {error}", error = e),
            };
        }
    });
    ui.add_space(4.0);
    controls(app, ui, &mut cmds);
    for c in cmds {
        app.apply(c);
    }
}

/// The Add Control menu: the selected node's number parameters, then every macro.
fn add_menu(app: &WeaveApp, ui: &mut Ui, cmds: &mut Vec<Command>) {
    let doc = app.session.document();
    let have = |s: &PerformSource| doc.extras.perform.iter().any(|c| &c.source == s);
    let selected = app.selected.and_then(|id| doc.graph.node(id));
    egui::ComboBox::from_label(tl!("Add Control")).selected_text(tl!("Choose…")).show_ui(ui, |ui| {
        match selected.and_then(|n| weavecraft_nodes::def(&n.kind).map(|d| (n, d))) {
            Some((n, d)) => {
                for p in d.params.iter().filter(|p| p.choices.is_empty()) {
                    let source = PerformSource::Param { node: n.id, key: p.key.clone() };
                    if have(&source) {
                        continue;
                    }
                    if ui.selectable_label(false, format!("{} · {}", n.name, tl!(p.label.as_str()))).clicked() {
                        cmds.push(Command::AddPerformControl { control: control_for(source) });
                    }
                }
            }
            None => {
                ui.label(tl!("Select a node to add its parameters."));
            }
        }
        for m in &doc.extras.macros {
            let source = PerformSource::Macro { name: m.name.clone() };
            if !have(&source) && ui.selectable_label(false, tlf!("Macro {name}", name = m.name)).clicked() {
                cmds.push(Command::AddPerformControl { control: control_for(source) });
            }
        }
    });
}

/// The controls, each drawn in its style, as many to a row as fit.
pub fn controls(app: &mut WeaveApp, ui: &mut Ui, cmds: &mut Vec<Command>) {
    let pal = app.theme.palette(app.light);
    let list = app.session.document().extras.perform.clone();
    if list.is_empty() {
        ui.label(
            egui::RichText::new(tl!(
                "No controls yet. Select a node and pick its parameters under Add Control, or right-click a parameter in the Inspector and choose Add to Perform."
            ))
            .color(pal.weak),
        );
        return;
    }
    let count = list.len();
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        let width = ui.available_width();
        let cols = ((width / 240.0).floor() as usize).clamp(1, 6);
        let tile_w = ((width - 8.0 * (cols as f32 - 1.0)) / cols as f32).max(120.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for (i, c) in list.iter().enumerate() {
                match c.style {
                    PerformStyle::Fader => fader(app, ui, i, count, c, tile_w, cmds),
                    PerformStyle::Knob => styled::knob(app, ui, i, count, c, tile_w, cmds),
                    PerformStyle::Button => styled::button(app, ui, i, count, c, tile_w, cmds),
                    PerformStyle::Toggle => styled::toggle(app, ui, i, count, c, tile_w, cmds),
                    PerformStyle::Pad => styled::pad(app, ui, i, count, c, tile_w, cmds),
                }
            }
        });
    });
}

/// One large control.
fn fader(app: &mut WeaveApp, ui: &mut Ui, i: usize, count: usize, c: &PerformControl, w: f32, cmds: &mut Vec<Command>) {
    let pal = app.theme.palette(app.light);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 72.0), Sense::click_and_drag());
    app.hands.note_play(rect);
    let Some(s) = shown(app, c) else {
        missing(app, ui, i, rect, &resp, cmds);
        return;
    };
    let mut u = app.ui.perform.drag.filter(|(k, _)| *k == i).map_or_else(|| to_unit(s.value, s.min, s.max, s.log), |(_, u)| u);
    let bar = Rect::from_min_max(pos2(rect.left() + 10.0, rect.bottom() - 30.0), pos2(rect.right() - 10.0, rect.bottom() - 10.0));
    let mut dragged = false;
    if (resp.dragged() || resp.clicked())
        && let Some(p) = resp.interact_pointer_pos()
    {
        u = f64::from(((p.x - bar.left()) / bar.width().max(1.0)).clamp(0.0, 1.0));
        dragged = true;
        resp.request_focus();
    }
    if dragged {
        live(app, &c.source, from_unit(u, s.min, s.max, s.log));
        app.ui.perform.drag = Some((i, u));
    }
    if resp.drag_stopped() || (resp.clicked() && dragged) {
        app.ui.perform.drag = None;
        cmds.push(commit(&c.source, from_unit(u, s.min, s.max, s.log)));
    }
    if resp.has_focus() {
        lock_arrows(ui, &resp);
        if let Some(to) = key_step(ui, u) {
            u = to;
            cmds.push(commit(&c.source, from_unit(u, s.min, s.max, s.log)));
        }
    }
    let value = from_unit(u, s.min, s.max, s.log);
    let name = s.name.clone();
    let a11y = tlf!("{name}, perform control", name = name);
    resp.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Slider, true, a11y.clone());
        info.value = Some(value);
        info
    });
    let p = ui.painter();
    p.rect_filled(rect, 6.0, pal.raised);
    let ring = if resp.has_focus() { Stroke::new(2.0, pal.focus) } else { Stroke::new(1.0, pal.line) };
    p.rect_stroke(rect, 6.0, ring, egui::StrokeKind::Inside);
    let body = egui::TextStyle::Body.resolve(ui.style());
    let big = egui::FontId::proportional(20.0);
    p.text(rect.left_top() + vec2(10.0, 8.0), egui::Align2::LEFT_TOP, &name, body, pal.text);
    p.text(rect.right_top() + vec2(-10.0, 6.0), egui::Align2::RIGHT_TOP, number(value), big, pal.text);
    p.rect_filled(bar, 4.0, pal.sunken);
    let fill = Rect::from_min_size(bar.min, vec2(bar.width() * u as f32, bar.height()));
    p.rect_filled(fill, 4.0, pal.accent);
    if is_crossfader(app, c) {
        // an A/B crossfader: its ends named, its middle marked
        let small = egui::TextStyle::Small.resolve(ui.style());
        p.text(bar.left_top() + vec2(0.0, -2.0), egui::Align2::LEFT_BOTTOM, tl!("A"), small.clone(), pal.text);
        p.text(bar.right_top() + vec2(0.0, -2.0), egui::Align2::RIGHT_BOTTOM, tl!("B"), small, pal.text);
        p.line_segment([pos2(bar.center().x, bar.top()), pos2(bar.center().x, bar.bottom())], Stroke::new(1.0, pal.line));
    }
    let x = bar.left() + bar.width() * u as f32;
    p.line_segment([pos2(x, bar.top() - 3.0), pos2(x, bar.bottom() + 3.0)], Stroke::new(3.0, pal.text));
    let resp = resp.on_hover_text(tl!("Drag, or focus and use the arrow keys, Page Up and Down, Home and End"));
    control_menu(app, ui, &resp, i, count, c, cmds);
}

/// A control whose node or macro is gone: says so, and offers to take it off.
fn missing(app: &WeaveApp, ui: &Ui, i: usize, rect: Rect, resp: &egui::Response, cmds: &mut Vec<Command>) {
    let pal = app.theme.palette(app.light);
    ui.painter().rect_filled(rect, 6.0, pal.sunken);
    let text = tl!("A control whose parameter is gone");
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, text, egui::TextStyle::Body.resolve(ui.style()), pal.weak);
    let name = tlf!("Missing control {number}", number = i + 1);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name.clone()));
    crate::context_menu::attach(ui, resp, |ui| {
        if ui.button(tl!("Remove from Perform")).clicked() {
            cmds.push(Command::RemovePerformControl { index: i });
            ui.close();
        }
    });
}

/// Keeps the arrow keys with a focused control instead of moving the focus.
fn lock_arrows(ui: &Ui, resp: &egui::Response) {
    let filter = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() };
    ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, filter));
}

/// Where the keys pressed this frame move a focused control at place `u` (0..1): the arrows a
/// little, Page Up and Down more, Home and End to the ends.
fn key_step(ui: &Ui, u: f64) -> Option<f64> {
    let to = ui.input(|k| {
        let fine = 0.01;
        let coarse = 0.1;
        if k.key_pressed(egui::Key::ArrowRight) || k.key_pressed(egui::Key::ArrowUp) {
            Some(u + fine)
        } else if k.key_pressed(egui::Key::ArrowLeft) || k.key_pressed(egui::Key::ArrowDown) {
            Some(u - fine)
        } else if k.key_pressed(egui::Key::PageUp) {
            Some(u + coarse)
        } else if k.key_pressed(egui::Key::PageDown) {
            Some(u - coarse)
        } else if k.key_pressed(egui::Key::Home) {
            Some(0.0)
        } else if k.key_pressed(egui::Key::End) {
            Some(1.0)
        } else {
            None
        }
    });
    to.map(|v| v.clamp(0.0, 1.0))
}

/// A style's name in the menu.
fn style_name(style: PerformStyle) -> String {
    match style {
        PerformStyle::Fader => tl!("Fader").to_string(),
        PerformStyle::Knob => tl!("Knob").to_string(),
        PerformStyle::Button => tl!("Button").to_string(),
        PerformStyle::Toggle => tl!("Toggle").to_string(),
        PerformStyle::Pad => tl!("Pad").to_string(),
    }
}

/// A control's right-click menu: its style, a pad's up-and-down target, its place, taking it off.
fn control_menu(app: &WeaveApp, ui: &Ui, resp: &egui::Response, i: usize, count: usize, c: &PerformControl, cmds: &mut Vec<Command>) {
    crate::context_menu::attach(ui, resp, |ui| {
        ui.menu_button(tl!("Style"), |ui| {
            for style in PerformStyle::ALL {
                if ui.radio(c.style == style, style_name(style)).clicked() {
                    if c.style != style {
                        cmds.push(Command::SetPerformControl { index: i, control: PerformControl { style, ..c.clone() } });
                    }
                    ui.close();
                }
            }
        });
        if c.style == PerformStyle::Pad {
            ui.menu_button(tl!("Pad Up and Down"), |ui| pad_y_menu(app, ui, i, c, cmds));
        }
        ui.separator();
        if ui.add_enabled(i > 0, egui::Button::new(tl!("Move Earlier"))).clicked() {
            cmds.push(Command::MovePerformControl { from: i, to: i - 1 });
            ui.close();
        }
        if ui.add_enabled(i + 1 < count, egui::Button::new(tl!("Move Later"))).clicked() {
            cmds.push(Command::MovePerformControl { from: i, to: i + 1 });
            ui.close();
        }
        if ui.button(tl!("Remove from Perform")).clicked() {
            cmds.push(Command::RemovePerformControl { index: i });
            ui.close();
        }
    });
}

/// What a pad can move up and down: the selected node's number parameters, then every macro,
/// as in Add Control.
fn pad_y_menu(app: &WeaveApp, ui: &mut Ui, i: usize, c: &PerformControl, cmds: &mut Vec<Command>) {
    let doc = app.session.document();
    let mut pick = |ui: &mut Ui, y: PerformSource, text: String| {
        if ui.radio(c.y.as_ref() == Some(&y), text).clicked() {
            cmds.push(Command::SetPerformControl { index: i, control: PerformControl { y: Some(y), ..c.clone() } });
            ui.close();
        }
    };
    match app.selected.and_then(|id| doc.graph.node(id)).and_then(|n| weavecraft_nodes::def(&n.kind).map(|d| (n, d))) {
        Some((n, d)) => {
            for p in d.params.iter().filter(|p| p.choices.is_empty()) {
                pick(ui, PerformSource::Param { node: n.id, key: p.key.clone() }, format!("{} · {}", n.name, tl!(p.label.as_str())));
            }
        }
        None => {
            ui.label(tl!("Select a node to pick one of its parameters."));
        }
    }
    for m in &doc.extras.macros {
        pick(ui, PerformSource::Macro { name: m.name.clone() }, tlf!("Macro {name}", name = m.name));
    }
}

/// Whether `c` moves a Crossfader's position (drawn as an A/B crossfader).
fn is_crossfader(app: &WeaveApp, c: &PerformControl) -> bool {
    match &c.source {
        PerformSource::Param { node, key } => key == "position" && app.session.document().graph.node(*node).is_some_and(|n| n.kind == "texture.xfade"),
        PerformSource::Macro { .. } => false,
    }
}

/// The Perform control for a node's parameter, for the Inspector's menu.
pub fn param_control(node: NodeId, key: &str) -> PerformControl {
    control_for(PerformSource::Param { node, key: key.to_string() })
}

/// A plain fader on `source`, named by its target.
fn control_for(source: PerformSource) -> PerformControl {
    PerformControl { source, label: String::new(), style: PerformStyle::Fader, y: None }
}

/// The control app's extra outputs, side by side: a picture, a number or a level each.
fn outputs_strip(app: &mut WeaveApp, ui: &mut Ui, shown: &[weavecraft_graph::AppOutput]) {
    let pal = app.theme.palette(app.light);
    let ctx = ui.ctx().clone();
    let w = (ui.available_width() / shown.len().max(1) as f32 - 8.0).clamp(80.0, 260.0);
    ui.horizontal(|ui| {
        for o in shown {
            let doc = app.session.document();
            let name = doc.graph.node(o.node).map_or_else(String::new, |n| {
                let port = n.outputs.get(usize::from(o.port)).map(|p| p.name.clone()).unwrap_or_default();
                format!("{} · {}", n.name, tl!(port.as_str()))
            });
            ui.vertical(|ui| {
                ui.set_width(w);
                ui.label(egui::RichText::new(&name).color(pal.text));
                match app.runner.output(o.node, usize::from(o.port)) {
                    Some(weavecraft_nodes::Value::Texture(img)) => {
                        let frame = app.runner.frames();
                        let slot = app.ui.perform.thumbs.iter().position(|(x, _, _)| x == o);
                        let fresh = slot.and_then(|k| app.ui.perform.thumbs.get(k)).is_some_and(|(_, f, _)| *f == frame);
                        if !fresh {
                            let pixels = egui::ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &img.to_rgba8());
                            match slot.and_then(|k| app.ui.perform.thumbs.get_mut(k)) {
                                Some(t) => {
                                    t.2.set(pixels, egui::TextureOptions::LINEAR);
                                    t.1 = frame;
                                }
                                None => {
                                    let tex = ctx.load_texture(format!("weavecraft-app-output-{}-{}", o.node.0, o.port), pixels, egui::TextureOptions::LINEAR);
                                    app.ui.perform.thumbs.push((*o, frame, tex));
                                }
                            }
                        }
                        if let Some((_, _, tex)) = app.ui.perform.thumbs.iter().find(|(x, _, _)| x == o) {
                            let aspect = img.height as f32 / img.width.max(1) as f32;
                            let size = vec2(w, (w * aspect).min(ui.available_height().max(40.0)));
                            ui.add(egui::Image::new((tex.id(), size)).alt_text(name.clone()));
                        }
                    }
                    Some(weavecraft_nodes::Value::Audio(s)) => {
                        let peak = s.iter().fold(0.0f32, |m, x| m.max(x.abs())).min(1.0);
                        ui.add(egui::ProgressBar::new(peak).desired_width(w).text(tlf!("Level {percent}%", percent = format!("{:.0}", peak * 100.0))));
                    }
                    Some(v) => {
                        let text = v.scalar().map_or_else(|| v.describe(), number);
                        ui.label(egui::RichText::new(text).size(22.0).color(pal.text));
                    }
                    None => {
                        ui.label(egui::RichText::new(tl!("Nothing yet")).color(pal.weak));
                    }
                }
            });
        }
    });
}

/// Writes a launcher beside the saved document that opens it as a control app: a shell script
/// (or a command file on Windows) that runs this program with `--app`.
pub fn export_launcher(app: &WeaveApp) -> Result<std::path::PathBuf, String> {
    let doc = app.session.path().ok_or_else(|| tl!("Save the document first").to_string())?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let stem = doc.file_stem().map_or_else(|| "show".to_string(), |s| s.to_string_lossy().into_owned());
    let dir = doc.parent().ok_or("the document has no folder")?;
    let (path, body) = if cfg!(windows) {
        (dir.join(format!("{stem} control app.cmd")), format!("@echo off\r\nstart \"\" \"{}\" --app \"{}\"\r\n", exe.display(), doc.display()))
    } else {
        let quote = |p: &std::path::Path| format!("'{}'", p.display().to_string().replace('\'', "'\\''"));
        (
            dir.join(format!("{stem} control app.sh")),
            format!("#!/bin/sh\n# Opens {stem} as a WeaveCraft control app.\nexec {} --app {}\n", quote(&exe), quote(doc)),
        )
    };
    craft_atomic::atomic_write(&path, body.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    }
    Ok(path)
}

/// The control-app view: the document's Perform controls beside its output, under a slim bar
/// with the transport and the way back to the editor.
pub fn app_view(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let mut cmds: Vec<Command> = Vec::new();
    crate::toolbar::bar(ui, pal.chrome, |ui| {
        ui.label(egui::RichText::new(app.session.document().title.clone()).strong().color(pal.text));
        crate::toolbar::rule(ui);
        crate::toolbar::action_button(app, ui, "app-play", crate::actions::Action::PlayStop);
        crate::toolbar::action_button(app, ui, "app-rewind", crate::actions::Action::Rewind);
        crate::toolbar::rule(ui);
        crate::toolbar::action_button(app, ui, "app-editor", crate::actions::Action::ToggleAppMode);
    });
    let rest = ui.available_rect_before_wrap();
    let split = rest.left() + rest.width() * 0.55;
    let left = Rect::from_min_max(rest.min, pos2(split - 6.0, rest.bottom()));
    let right = Rect::from_min_max(pos2(split + 6.0, rest.top()), rest.max);
    ui.scope_builder(egui::UiBuilder::new().max_rect(left.shrink(8.0)), |ui| controls(app, ui, &mut cmds));
    let shown = app.session.document().extras.app_outputs.clone();
    let (main, strip) = if shown.is_empty() {
        (right, None)
    } else {
        let h = (right.height() * 0.3).clamp(90.0, 200.0);
        (Rect::from_min_max(right.min, pos2(right.right(), right.bottom() - h)), Some(Rect::from_min_max(pos2(right.left(), right.bottom() - h), right.max)))
    };
    ui.scope_builder(egui::UiBuilder::new().max_rect(main.shrink(8.0)), |ui| crate::panels::output(app, ui));
    if let Some(strip) = strip {
        ui.scope_builder(egui::UiBuilder::new().max_rect(strip.shrink(8.0)), |ui| outputs_strip(app, ui, &shown));
    }
    ui.allocate_rect(rest, Sense::hover());
    for c in cmds {
        app.apply(c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_and_values_round_trip_and_hostile_numbers_stay_in_range() {
        for (min, max, log) in [(0.0, 1.0, false), (20.0, 20_000.0, true), (-5.0, 5.0, false), (0.1, 20.0, true)] {
            for k in 0..=10 {
                let u = f64::from(k) / 10.0;
                let v = from_unit(u, min, max, log);
                assert!((min..=max).contains(&v));
                assert!((to_unit(v, min, max, log) - u).abs() < 1.0e-9, "{min}..{max} at {u}");
            }
        }
        assert!(to_unit(1000.0, 20.0, 20_000.0, true) > to_unit(1000.0, 20.0, 20_000.0, false), "a log scale gives the low end more room");
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!((0.0..=1.0).contains(&to_unit(bad, 0.0, 1.0, false)));
            assert!((0.0..=1.0).contains(&from_unit(bad, 0.0, 1.0, false)));
            assert!(to_unit(0.5, bad, 1.0, false) == 0.0 && from_unit(0.5, 0.0, bad, true) == 0.0);
        }
        assert_eq!(from_unit(0.5, 3.0, 3.0, false), 3.0, "an empty range gives its one value");
    }
}
