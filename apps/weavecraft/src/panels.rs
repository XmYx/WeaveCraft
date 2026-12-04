//! Panel bodies over the running engine: the node library, the inspector, the live preview with
//! its scope, and the transport.

use egui::{Color32, Rect, Sense, Stroke, Ui, pos2, vec2};
use weavecraft_engine::Command;
use weavecraft_nodes::{Family, registry};

use crate::app::WeaveApp;

/// The node library: a search field and the node types by family, the current workspace's
/// families open first. Clicking a type adds it to the graph. `only` limits it to one family.
pub fn library(app: &mut WeaveApp, ui: &mut Ui, only: Option<Family>) {
    let pal = app.theme.palette(app.light);
    let ws = app.workspace;
    let search = ui.label(tl!("Search")).id;
    ui.add(egui::TextEdit::singleline(&mut app.lib_filter).hint_text(tl!("Node name")).desired_width(f32::INFINITY)).labelled_by(search);
    ui.add_space(4.0);
    let needle = app.lib_filter.to_lowercase();
    let mut add = None;
    // this workspace's families first
    let mut families: Vec<Family> = Family::ALL.into_iter().filter(|f| only.is_none_or(|o| o == *f)).collect();
    families.sort_by_key(|f| !registry().iter().any(|d| d.family == *f && d.workspace == ws));
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        for family in families {
            let defs: Vec<_> = registry()
                .iter()
                .filter(|d| d.family == family && (needle.is_empty() || d.label.to_lowercase().contains(&needle) || d.kind.contains(&needle)))
                .collect();
            if defs.is_empty() {
                continue;
            }
            let mine = family != Family::Effects && defs.iter().any(|d| d.workspace == ws);
            let header =
                egui::CollapsingHeader::new(format!("{}  ({})", tl!(family.label()), defs.len())).id_salt(family.label()).default_open(only.is_some() || mine);
            let header = if needle.is_empty() { header } else { header.open(Some(true)) };
            header.show(ui, |ui| {
                for d in defs {
                    let text = egui::RichText::new(tl!(d.label.as_str())).color(pal.text);
                    if ui.add(egui::Button::new(text).frame(false)).on_hover_text(tl!(d.about)).clicked() {
                        add = Some(d.kind.as_str());
                    }
                }
            });
        }
    });
    if let Some(kind) = add {
        app.add_node(kind);
    }
}

/// The selected node: what it is, its parameters (turning one is heard at once; letting go is
/// one undo step) and the values on its outputs.
pub fn inspector(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let Some(id) = app.selected else {
        ui.label(egui::RichText::new(tl!("Select a node to see its parameters.")).color(pal.weak));
        return;
    };
    let Some(node) = app.session.document().graph.node(id).cloned() else {
        app.selected = None;
        return;
    };
    let def = weavecraft_nodes::def(&node.kind);
    ui.label(egui::RichText::new(&node.name).strong().color(pal.text));
    ui.label(egui::RichText::new(format!("{} · {}", node.kind, tl!(node.clock.label()))).color(pal.weak));
    match def {
        Some(d) => ui.label(egui::RichText::new(tl!(d.about)).color(pal.weak)),
        None => ui.label(egui::RichText::new(tl!("Unknown node type: it does nothing in this version.")).color(pal.weak)),
    };
    ui.add_space(6.0);
    let mut cmds = Vec::new();
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        for p in def.map(|d| d.params.as_slice()).unwrap_or(&[]) {
            let mut v = node.params.get(&p.key).copied().unwrap_or(p.default);
            let label = tl!(p.label.as_str()).to_string();
            if p.choices.is_empty() {
                let resp = ui.add(egui::Slider::new(&mut v, p.min..=p.max).logarithmic(p.log).clamping(egui::SliderClamping::Always).text(label));
                if resp.changed() {
                    app.runner.set_param_live(id, &p.key, v);
                }
                if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                    cmds.push(Command::SetParam { id, key: p.key.clone(), value: Some(v) });
                }
            } else {
                let at = (v.round().max(0.0) as usize).min(p.choices.len().saturating_sub(1));
                let shown = p.choices.get(at).copied().unwrap_or("");
                egui::ComboBox::from_label(label).selected_text(tl!(shown)).show_ui(ui, |ui| {
                    for (k, c) in p.choices.iter().enumerate() {
                        if ui.selectable_label(k == at, tl!(c)).clicked() && k != at {
                            cmds.push(Command::SetParam { id, key: p.key.clone(), value: Some(k as f64) });
                        }
                    }
                });
            }
        }
        for t in def.map(|d| d.texts.as_slice()).unwrap_or(&[]) {
            // The text being typed lives in egui's memory until focus leaves the field; then it
            // becomes one undo step.
            let current = node.texts.get(&t.key).cloned().unwrap_or_else(|| t.default.to_string());
            let mem = ui.scope_id().with(("weavecraft-text-param", id.0, t.key.as_str()));
            let mut buf = ui.data_mut(|d| d.get_temp::<String>(mem)).unwrap_or_else(|| current.clone());
            let label = ui.label(tl!(t.label.as_str()));
            let edit = if t.multiline { egui::TextEdit::multiline(&mut buf).desired_rows(3) } else { egui::TextEdit::singleline(&mut buf) };
            let resp = ui.add(edit.desired_width(f32::INFINITY)).labelled_by(label.id);
            if resp.lost_focus() {
                ui.data_mut(|d| d.remove::<String>(mem));
                if buf != current {
                    cmds.push(Command::SetText { id, key: t.key.clone(), value: Some(buf) });
                }
            } else if resp.has_focus() || resp.changed() {
                ui.data_mut(|d| d.insert_temp(mem, buf));
            }
        }
        if !node.outputs.is_empty() {
            ui.add_space(6.0);
            ui.label(egui::RichText::new(tl!("Outputs")).strong().color(pal.text));
            for (k, port) in node.outputs.iter().enumerate() {
                let v = app.runner.output(id, k).map_or_else(|| "-".to_string(), |v| v.describe());
                ui.label(egui::RichText::new(format!("{}: {v}", tl!(port.name.as_str()))).color(pal.weak));
            }
        }
        ui.add_space(6.0);
        if ui.button(tl!("Delete Node")).clicked() {
            cmds.push(Command::RemoveNode { id });
        }
    });
    for c in cmds {
        app.apply(c);
    }
}

/// The transport: play or stop, back to the start, the time and what the engine reports.
pub fn transport(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    ui.horizontal(|ui| {
        let label = if app.playing { tl!("Stop") } else { tl!("Play") };
        if ui.button(label).on_hover_text("Ctrl+Enter").clicked() {
            app.set_playing(!app.playing);
        }
        if ui.button(tl!("Rewind")).clicked() {
            app.rewind();
        }
        let t = app.runner.time();
        ui.label(egui::RichText::new(format!("{:02}:{:05.2}", (t / 60.0) as u64, t % 60.0)).monospace().color(pal.text));
        ui.label(egui::RichText::new(tlf!("{frames} frames", frames = app.runner.frames())).color(pal.weak));
        let warnings = app.runner.warnings().len();
        if warnings > 0 {
            ui.label(egui::RichText::new(tlf!("{count} warnings", count = warnings)).color(pal.accent)).on_hover_text(app.runner.warnings().join("\n"));
        }
    });
}

/// The last frame on a texture output, fitted into the space left, or a hint.
pub fn preview(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let rect = ui.available_rect_before_wrap();
    let resp = ui.allocate_rect(rect, Sense::hover());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, tl!("Output preview")));
    ui.painter().rect_filled(rect, 4.0, Color32::BLACK);
    match app.preview_texture(ui.ctx()) {
        Some((tex, size)) => {
            let scale = (rect.width() / size.x).min(rect.height() / size.y).max(0.0);
            let r = Rect::from_center_size(rect.center(), size * scale);
            ui.painter().image(tex, r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
        None => {
            let hint = if app.playing { tl!("Nothing on a Texture Out node yet.") } else { tl!("Press Play to run the graph.") };
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, hint, egui::TextStyle::Body.resolve(ui.style()), pal.weak);
        }
    }
}

/// The audio that played last, as a line.
pub fn scope(app: &WeaveApp, ui: &mut Ui, height: f32) {
    let pal = app.theme.palette(app.light);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    ui.painter().rect_filled(rect, 4.0, pal.sunken);
    let block = app.runner.last_block();
    if block.len() < 2 {
        return;
    }
    let n = block.len();
    let w = (rect.width().max(1.0)) as usize;
    let pts: Vec<egui::Pos2> = (0..w)
        .map(|x| {
            let k = x * (n - 1) / w;
            let s = block.get(k).copied().unwrap_or(0.0).clamp(-1.0, 1.0);
            pos2(rect.left() + x as f32, rect.center().y - s * (rect.height() * 0.45))
        })
        .collect();
    ui.painter().add(egui::Shape::line(pts, Stroke::new(1.5, pal.accent)));
}

/// The Output panel: transport, preview and scope.
pub fn output(app: &mut WeaveApp, ui: &mut Ui) {
    transport(app, ui);
    ui.add_space(4.0);
    let h = (ui.available_height() - 56.0).max(40.0);
    ui.allocate_ui(vec2(ui.available_width(), h), |ui| preview(app, ui));
    ui.add_space(4.0);
    scope(app, ui, 48.0);
}

/// The Foley main view: the transport, one button per sound model and the live output.
pub fn models(app: &mut WeaveApp, ui: &mut Ui) {
    transport(app, ui);
    let mut add = None;
    ui.horizontal_wrapped(|ui| {
        ui.label(egui::RichText::new(tl!("Add a sound model:")).color(app.theme.palette(app.light).weak));
        for d in registry().iter().filter(|d| d.family == Family::Foley) {
            if ui.button(tl!(d.label.as_str())).on_hover_text(tl!(d.about)).clicked() {
                add = Some(d.kind.as_str());
            }
        }
    });
    if let Some(kind) = add {
        app.add_node(kind);
    }
    ui.add_space(4.0);
    preview(app, ui);
}
