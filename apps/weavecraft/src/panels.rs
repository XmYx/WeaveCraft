//! Panel bodies over the running engine: the node library, the inspector and the live preview
//! with its view choices and scope. The transport is in the toolbar and the Timeline panel.

use egui::{Color32, Rect, Sense, Stroke, Ui, pos2, vec2};
use weavecraft_engine::Command;
use weavecraft_nodes::{Family, NodeDef, registry};

use crate::app::WeaveApp;

/// A five-point star, outlined or filled, for the favourite toggle.
fn star(painter: &egui::Painter, c: egui::Pos2, r: f32, filled: bool, color: Color32) {
    let pts: Vec<egui::Pos2> = (0..10)
        .map(|i| {
            let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
            let rr = if i % 2 == 0 { r } else { r * 0.45 };
            pos2(c.x + rr * a.cos(), c.y + rr * a.sin())
        })
        .collect();
    if filled {
        for i in 0..5 {
            let (a, b, d) = (pts[(2 * i) % 10], pts[(2 * i + 1) % 10], pts[(2 * i + 9) % 10]);
            painter.add(egui::Shape::convex_polygon(vec![a, b, d], color, Stroke::NONE));
        }
        painter.add(egui::Shape::convex_polygon(vec![pts[1], pts[3], pts[5], pts[7], pts[9]], color, Stroke::NONE));
    }
    painter.add(egui::Shape::closed_line(pts, Stroke::new(1.2, color)));
}

/// Does a node type match what was typed? Name, type id, family and the one-line description all
/// count, so "foley" or "filter" finds a whole category.
fn matches(d: &NodeDef, needle: &str) -> bool {
    needle.is_empty()
        || d.label.to_lowercase().contains(needle)
        || d.kind.contains(needle)
        || d.family.label().to_lowercase().contains(needle)
        || d.about.to_lowercase().contains(needle)
}

/// The node library: a search field (it finds by name, family and description), the favourites
/// on top and the node types by family, the current workspace's families open first. Clicking a
/// type adds it to the graph; the star keeps it among the favourites. `only` limits it to one
/// family.
pub fn library(app: &mut WeaveApp, ui: &mut Ui, only: Option<Family>) {
    let pal = app.theme.palette(app.light);
    let ws = app.workspace;
    let search = ui
        .horizontal(|ui| {
            let id = ui.label(tl!("Search")).id;
            if !app.lib_filter.is_empty() {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if crate::toolbar::icon_button(ui, "library-clear", "close", tl!("Clear Search"), tl!("Clear Search")) {
                        app.lib_filter.clear();
                    }
                });
            }
            id
        })
        .inner;
    let field = ui
        .add(egui::TextEdit::singleline(&mut app.lib_filter).hint_text(tl!("Name or category")).desired_width(f32::INFINITY))
        .labelled_by(search)
        .on_hover_text(tl!("Enter adds the first node listed"));
    let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    ui.add_space(4.0);
    let needle = app.lib_filter.to_lowercase();
    let favourites = app.session.document().extras.favourites.clone();
    let mut add = None;
    let mut fav: Option<String> = None;
    let row = |ui: &mut Ui, d: &NodeDef, fav: &mut Option<String>, add: &mut Option<String>| {
        ui.horizontal(|ui| {
            let on = favourites.contains(&d.kind);
            let (r, resp) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::click());
            let label = tlf!("Favourite {name}", name = tl!(d.label.as_str()));
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, label.clone()));
            star(ui.painter(), r.center(), 6.5, on, if on || resp.hovered() { pal.accent } else { pal.weak });
            if resp.clicked() {
                *fav = Some(d.kind.clone());
            }
            crate::node_search::icon(ui, d);
            let text = egui::RichText::new(tl!(d.label.as_str())).color(pal.text);
            let name = crate::node_search::drag_source(ui.add(egui::Button::new(text).frame(false)), &d.kind).on_hover_text(tl!(d.about));
            if name.clicked() {
                *add = Some(d.kind.clone());
            }
            crate::context_menu::attach(ui, &name, |ui| {
                if ui.button(tl!("Add to Graph")).clicked() {
                    *add = Some(d.kind.clone());
                    ui.close();
                }
                let label = if on { tl!("Remove from Favourites") } else { tl!("Add to Favourites") };
                if ui.button(label).clicked() {
                    *fav = Some(d.kind.clone());
                    ui.close();
                }
            });
        });
    };
    // this workspace's families first
    let mut families: Vec<Family> = Family::ALL.into_iter().filter(|f| only.is_none_or(|o| o == *f)).collect();
    families.sort_by_key(|f| !registry().iter().any(|d| d.family == *f && d.workspace == ws));
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        let starred: Vec<&NodeDef> =
            registry().iter().filter(|d| favourites.contains(&d.kind) && matches(d, &needle) && only.is_none_or(|o| o == d.family)).collect();
        if !starred.is_empty() {
            egui::CollapsingHeader::new(format!("{}  ({})", tl!("Favourites"), starred.len())).id_salt("favourites").default_open(true).show(ui, |ui| {
                for d in starred {
                    row(ui, d, &mut fav, &mut add);
                }
            });
        }
        for family in families {
            let defs: Vec<&NodeDef> = registry().iter().filter(|d| d.family == family && matches(d, &needle)).collect();
            if defs.is_empty() {
                continue;
            }
            let mine = family != Family::Effects && defs.iter().any(|d| d.workspace == ws);
            let header =
                egui::CollapsingHeader::new(format!("{}  ({})", tl!(family.label()), defs.len())).id_salt(family.label()).default_open(only.is_some() || mine);
            let header = if needle.is_empty() { header } else { header.open(Some(true)) };
            header.show(ui, |ui| {
                for d in defs {
                    row(ui, d, &mut fav, &mut add);
                }
            });
        }
    });
    if let Some(kind) = fav {
        app.apply(Command::ToggleFavourite { kind });
    }
    // Enter in the search field adds the first node type that matches
    if add.is_none() && entered && !needle.is_empty() {
        add = registry().iter().find(|d| matches(d, &needle) && only.is_none_or(|o| o == d.family)).map(|d| d.kind.clone());
    }
    if let Some(kind) = add {
        app.add_node(&kind);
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
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(&node.name).strong().color(pal.text));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            use crate::actions::Action;
            for (salt, a) in [("inspector-delete", Action::Delete), ("inspector-duplicate", Action::Duplicate), ("inspector-frame", Action::FrameSelected)] {
                crate::toolbar::action_button(app, ui, salt, a);
            }
            if crate::toolbar::icon_button(ui, "inspector-help", "info", tl!("Node Help"), tl!("This node type's page in the Learn panel")) {
                app.ui.learn.topic = Some(node.kind.clone());
                app.ui.learn.search.clear();
                // the dock keeps this frame's arrangement, so the panel comes up next frame
                app.ui.pending_pane = Some(crate::dock::Pane::Learn);
            }
        });
    });
    // a button above may have removed the node
    if app.session.document().graph.node(id).is_none() {
        return;
    }
    ui.label(egui::RichText::new(format!("{} · {}", node.kind, tl!(node.clock.label()))).color(pal.weak));
    match def {
        Some(d) => ui.label(egui::RichText::new(tl!(d.about)).color(pal.weak)),
        None if crate::subgraph_ui::is_subgraph_kind(&node.kind) => {
            ui.label(egui::RichText::new(tl!("Part of a subgraph: a graph inside one node, wired to the outside through its ports.")).color(pal.weak))
        }
        None => ui.label(egui::RichText::new(tl!("Unknown node type: it does nothing in this version.")).color(pal.weak)),
    };
    let mut cmds = Vec::new();
    // a subgraph names itself in its own section below
    if node.subgraph.is_none() && !crate::subgraph_ui::is_subgraph_kind(&node.kind) {
        ui.horizontal(|ui| {
            let label = ui.label(tl!("Name"));
            if let Some(name) = crate::subgraph_ui::text_field(ui, ("weavecraft-node-name", id.0), &node.name, label.id) {
                cmds.push(Command::RenameNode { id, name });
            }
        });
    }
    crate::subgraph_ui::inspector(app, ui, id);
    ui.add_space(6.0);
    let mut learn: Option<String> = None;
    let mut learn_osc: Option<String> = None;
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        for p in def.map(|d| d.params.as_slice()).unwrap_or(&[]) {
            let mut v = node.params.get(&p.key).copied().unwrap_or(p.default);
            let label = tl!(p.label.as_str()).to_string();
            if p.choices.is_empty() {
                let resp = ui
                    .horizontal(|ui| {
                        let resp = ui.add(egui::Slider::new(&mut v, p.min..=p.max).logarithmic(p.log).clamping(egui::SliderClamping::Always).text(label));
                        crate::param_modes::button(app, ui, id, p, &mut cmds, &mut learn);
                        resp
                    })
                    .inner;
                app.hands.note_param(id, &p.key, resp.rect);
                if resp.changed() {
                    app.param_live(id, &p.key, v);
                }
                if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                    cmds.push(Command::SetParam { id, key: p.key.clone(), value: Some(v) });
                }
                crate::context_menu::attach(ui, &resp, |ui| {
                    let at_default = node.params.get(&p.key).is_none_or(|x| (*x - p.default).abs() < 1e-12);
                    if ui.add_enabled(!at_default, egui::Button::new(tlf!("Reset to {value}", value = format!("{:.3}", p.default)))).clicked() {
                        cmds.push(Command::SetParam { id, key: p.key.clone(), value: None });
                        ui.close();
                    }
                    let on_panel = app.session.document().extras.perform.iter().any(|c| c.source == crate::perform::param_control(id, &p.key).source);
                    if ui.add_enabled(!on_panel, egui::Button::new(tl!("Add to Perform"))).clicked() {
                        cmds.push(Command::AddPerformControl { control: crate::perform::param_control(id, &p.key) });
                        ui.close();
                    }
                    if ui
                        .button(tl!("Link to MIDI controller"))
                        .on_hover_text(tl!("Turn a knob or fader on the MIDI input next; the parameter follows it"))
                        .clicked()
                    {
                        learn = Some(p.key.clone());
                        ui.close();
                    }
                    if ui
                        .button(tl!("Link to OSC message"))
                        .on_hover_text(tl!("Move a control that sends OSC to an OSC In node next; the parameter follows it"))
                        .clicked()
                    {
                        learn_osc = Some(p.key.clone());
                        ui.close();
                    }
                    if app.session.document().extras.link(id, &p.key).is_some() && ui.button(tl!("Unlink")).clicked() {
                        cmds.push(Command::RemoveLink { node: id, key: p.key.clone() });
                        ui.close();
                    }
                });
                crate::param_modes::details(app, ui, id, p, &mut cmds);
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
        if node.kind == crate::path_editor::KIND {
            let current = node.texts.get("path").cloned().unwrap_or_else(|| weavecraft_nodes::paths::DEFAULT_PATH.to_string());
            if let Some(text) = crate::path_editor::show(ui, id, &current, &pal) {
                cmds.push(Command::SetText { id, key: "path".into(), value: Some(text) });
            }
        }
        if !node.outputs.is_empty() {
            ui.add_space(6.0);
            ui.label(egui::RichText::new(tl!("Outputs")).strong().color(pal.text));
            for (k, port) in node.outputs.iter().enumerate() {
                let v = app.runner.output(id, k).map_or_else(|| "-".to_string(), |v| v.describe());
                ui.horizontal(|ui| {
                    let mut watched = app.runner.is_watched(id, k);
                    let cb = ui.add(egui::Checkbox::without_text(&mut watched));
                    let a11y = tlf!("Watch {node} {port}", node = node.name, port = port.name);
                    cb.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, watched, a11y.clone()));
                    if cb.changed() {
                        if watched {
                            app.runner.watch(id, k);
                        } else {
                            app.runner.unwatch(id, k);
                        }
                    }
                    ui.label(egui::RichText::new(format!("{}: {v}", tl!(port.name.as_str()))).color(pal.weak));
                    let o = weavecraft_graph::AppOutput { node: id, port: u16::try_from(k).unwrap_or(u16::MAX) };
                    let mut list = app.session.document().extras.app_outputs.clone();
                    let mut on = list.contains(&o);
                    let a11y = tlf!("Show {port} in the control app", port = port.name);
                    let cb = ui.add(egui::Checkbox::new(&mut on, tl!("In app"))).on_hover_text(a11y.clone());
                    if cb.changed() {
                        if on {
                            list.push(o);
                        } else {
                            list.retain(|x| *x != o);
                        }
                        cmds.push(Command::SetAppOutputs { outputs: list });
                    }
                });
            }
        }
        if let Some(c) = app.runner.cook(id).filter(|c| c.calls > 0) {
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new(tlf!(
                    "Cost {avg} per tick, {max} at most",
                    avg = crate::live_panels::micros(c.avg_us),
                    max = crate::live_panels::micros(c.max_us)
                ))
                .color(pal.weak),
            );
        }
        if node.subgraph.is_some() {
            crate::library::module_panel(app, ui, id);
        }
        if let Some(p) = app.runner.problems().get(&id) {
            ui.add_space(6.0);
            ui.label(egui::RichText::new(&p.text).color(if p.error { pal.bad } else { pal.warn }));
        }
    });
    for c in cmds {
        app.apply(c);
    }
    if let Some(key) = learn {
        app.learn_midi(id, &key);
    }
    if let Some(key) = learn_osc {
        app.learn_osc(id, &key);
    }
}

/// The last frame on a texture output, shown the way the view choices say (fitted, filling or
/// at its real size, over the chosen background, with guides and facts when asked), or a hint.
/// Its context menu holds the view choices and the transport.
pub fn preview(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let ctx = ui.ctx().clone();
    let rect = ui.available_rect_before_wrap();
    let resp = ui.allocate_rect(rect, Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, tl!("Output preview")));
    let mut view = app.ui.view;
    let painter = ui.painter_at(rect);
    crate::view_options::paint_backing(&painter, rect, view.backing, &pal);
    match app.preview_texture(&ctx) {
        Some((tex, size)) => {
            let r = view.image_rect(rect, size);
            painter.image(tex, r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            if view.guides {
                crate::view_options::paint_guides(&painter, r.intersect(rect), &pal);
            }
            if view.info {
                let text = tlf!("{width} × {height} · frame {frame}", width = size.x, height = size.y, frame = app.runner.frames());
                let small = egui::TextStyle::Small.resolve(ui.style());
                let galley = painter.layout_no_wrap(text, small, pal.text);
                let at = rect.left_bottom() + vec2(8.0, -8.0 - galley.size().y);
                painter.rect_filled(Rect::from_min_size(at - vec2(4.0, 3.0), galley.size() + vec2(8.0, 6.0)), 3.0, Color32::BLACK.gamma_multiply(0.7));
                painter.galley(at, galley, pal.text);
            }
        }
        None => {
            let hint = if app.playing { tl!("Nothing on a Texture Out node yet.") } else { tl!("Press Play to run the graph.") };
            painter.text(rect.center(), egui::Align2::CENTER_CENTER, hint, egui::TextStyle::Body.resolve(ui.style()), pal.weak);
        }
    }
    if resp.has_focus() {
        painter.rect_stroke(rect, 4.0, Stroke::new(2.0, pal.focus), egui::StrokeKind::Inside);
    }
    let mut picked = Vec::new();
    {
        let app_ro: &WeaveApp = app;
        crate::context_menu::attach(ui, &resp, |ui| {
            crate::view_options::menu(&mut view, ui);
            ui.separator();
            for a in [crate::actions::Action::PlayStop, crate::actions::Action::Rewind, crate::actions::Action::ToggleBackdrop] {
                if crate::toolbar::entry(app_ro, ui, a) {
                    picked.push(a);
                    ui.close();
                }
            }
        });
    }
    app.ui.view = view;
    for a in picked {
        app.act(&ctx, a);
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

/// The Output panel: the view choices, the preview and, when it is on, the scope.
pub fn output(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let mut view = app.ui.view;
    crate::view_options::strip(&mut view, ui, &pal);
    app.ui.view = view;
    ui.add_space(4.0);
    if !view.scope {
        preview(app, ui);
        return;
    }
    let h = (ui.available_height() - 56.0).max(40.0);
    ui.allocate_ui(vec2(ui.available_width(), h), |ui| preview(app, ui));
    ui.add_space(4.0);
    scope(app, ui, 48.0);
}

/// The Foley main view: one button per sound model and the live output.
pub fn models(app: &mut WeaveApp, ui: &mut Ui) {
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
    // a sound workspace shows the sound first: the scope, then the picture
    scope(app, ui, 64.0);
    ui.add_space(4.0);
    preview(app, ui);
}
