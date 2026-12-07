//! Panels over the running engine for patching and performing: the value console with probes and
//! error marks, the cost monitor, the dashboard of macros and the 2D morph pad.

use egui::{Rect, Sense, Stroke, Ui, pos2, vec2};
use weavecraft_engine::Command;
use weavecraft_graph::{MacroTarget, NodeId};

use crate::app::WeaveApp;

/// A line chart of `values` in a box `size` big, scaled to fit; `ceiling` fixes the top of the
/// scale (a budget line is drawn there when it is given).
pub fn sparkline(ui: &mut Ui, values: &[f32], size: egui::Vec2, color: egui::Color32, ceiling: Option<f32>, line: egui::Color32, back: egui::Color32) {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, 3.0, back);
    if values.len() < 2 {
        return;
    }
    let top = ceiling.unwrap_or_else(|| values.iter().fold(0.0f32, |m, v| m.max(*v))).max(1.0e-6);
    let n = values.len();
    let pts: Vec<egui::Pos2> = values
        .iter()
        .enumerate()
        .map(|(i, v)| pos2(rect.left() + rect.width() * i as f32 / (n - 1) as f32, rect.bottom() - 2.0 - (rect.height() - 4.0) * (v / top).clamp(0.0, 1.0)))
        .collect();
    ui.painter().add(egui::Shape::line(pts, Stroke::new(1.5, color)));
    if let Some(c) = ceiling {
        let y = rect.bottom() - 2.0 - (rect.height() - 4.0) * (c / top).clamp(0.0, 1.0);
        ui.painter().line_segment([pos2(rect.left(), y), pos2(rect.right(), y)], Stroke::new(1.0, line));
    }
}

/// Microseconds as a short text.
pub fn micros(us: f32) -> String {
    if us >= 1000.0 { format!("{:.2} ms", us / 1000.0) } else { format!("{us:.0} µs") }
}

// --- console ---

/// Every node output with its live value; tick the box to watch one (a sparkline of its recent
/// values appears), and read what is wrong with any node at the top.
pub fn console(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let search = ui.label(tl!("Filter")).id;
    ui.add(egui::TextEdit::singleline(&mut app.ui.console_filter).hint_text(tl!("Node or output name")).desired_width(f32::INFINITY)).labelled_by(search);
    let needle = app.ui.console_filter.to_lowercase();
    let problems: Vec<(NodeId, bool, String)> = app.runner.problems().iter().map(|(id, p)| (*id, p.error, p.text.clone())).collect();
    let mut select = None;
    if !problems.is_empty() {
        ui.add_space(4.0);
        for (id, error, text) in &problems {
            let name = app.session.document().graph.node(*id).map_or_else(|| id.to_string(), |n| n.name.clone());
            let color = if *error { pal.bad } else { pal.warn };
            let r = ui.add(egui::Button::new(egui::RichText::new(format!("! {name}: {text}")).color(color)).frame(false));
            if r.clicked() {
                select = Some(*id);
            }
        }
    }
    ui.add_space(4.0);
    let mut toggles: Vec<(NodeId, usize)> = Vec::new();
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        let nodes: Vec<(NodeId, String, Vec<String>)> =
            app.session.document().graph.nodes().map(|n| (n.id, n.name.clone(), n.outputs.iter().map(|p| p.name.clone()).collect())).collect();
        for (id, name, outs) in nodes {
            for (k, out) in outs.iter().enumerate() {
                let label = format!("{name} · {}", tl!(out.as_str()));
                if !needle.is_empty() && !label.to_lowercase().contains(&needle) {
                    continue;
                }
                ui.horizontal(|ui| {
                    let mut watched = app.runner.is_watched(id, k);
                    let cb = ui.add(egui::Checkbox::without_text(&mut watched));
                    let a11y = tlf!("Watch {node} {port}", node = name, port = out);
                    cb.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, watched, a11y.clone()));
                    if cb.changed() {
                        toggles.push((id, k));
                    }
                    ui.label(egui::RichText::new(&label).color(pal.text));
                    let v = if app.runner.is_idle(id) {
                        tl!("idle: nothing shown needs it").to_string()
                    } else {
                        app.runner.output(id, k).map_or_else(|| "-".to_string(), |v| v.describe())
                    };
                    ui.label(egui::RichText::new(v).monospace().color(pal.weak));
                    if app.runner.is_watched(id, k) {
                        let hist = app.runner.probe(id, k);
                        sparkline(ui, &hist, vec2(110.0, 18.0), pal.accent, None, pal.line, pal.sunken);
                        stop_at(app, ui, id, k, &name, out);
                    }
                });
            }
        }
        if app.session.document().graph.is_empty() {
            ui.label(egui::RichText::new(tl!("Add nodes to see their values here.")).color(pal.weak));
        }
    });
    for (id, k) in toggles {
        if app.runner.is_watched(id, k) {
            app.runner.unwatch(id, k);
        } else if !app.runner.watch(id, k) {
            app.status = tl!("Too many outputs are being watched").to_string();
        }
    }
    if let Some(id) = select {
        app.selected = Some(id);
    }
}

/// The watchpoint of a watched output: stop the engine when its value passes a limit.
fn stop_at(app: &mut WeaveApp, ui: &mut Ui, id: NodeId, k: usize, node: &str, port: &str) {
    let current = crate::debugger::get(app, id, k);
    let mut on = current.is_some();
    let cb = ui.add(egui::Checkbox::new(&mut on, tl!("Stop at")));
    let a11y = tlf!("Stop at {node} {port}", node = node, port = port);
    cb.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, a11y.clone()));
    let port16 = u16::try_from(k).unwrap_or(u16::MAX);
    let mut w = current.unwrap_or(crate::debugger::Watchpoint { node: id, port: port16, limit: 0.5, above: true });
    let mut changed = cb.changed();
    if on {
        let dir = if w.above { tl!("or more") } else { tl!("or less") };
        let r = ui.add(egui::DragValue::new(&mut w.limit).speed(0.01).range(-1.0e9..=1.0e9)).labelled_by(cb.id);
        // a drag is one step when it ends
        changed |= r.drag_stopped() || (r.changed() && !r.dragged());
        if ui.small_button(dir).on_hover_text(tl!("Stop when the value rises to the limit, or when it falls to it")).clicked() {
            w.above = !w.above;
            changed = true;
        }
    }
    if changed {
        if on {
            crate::debugger::set(app, w);
        } else {
            crate::debugger::clear(app, id, k);
        }
    }
}

// --- monitor ---

/// How the engine keeps up: the share of the audio block's time budget it uses, the history of
/// block times and which nodes cost the most.
pub fn monitor(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let m = app.runner.monitor().clone();
    let load = m.load();
    ui.horizontal(|ui| {
        let color = if load > 1.0 {
            pal.bad
        } else if load > 0.7 {
            pal.warn
        } else {
            pal.accent
        };
        ui.label(egui::RichText::new(tlf!("Load {percent}%", percent = format!("{:.1}", load * 100.0))).strong().color(color));
        let (r, _) = ui.allocate_exact_size(vec2(160.0, 10.0), Sense::hover());
        ui.painter().rect_filled(r, 3.0, pal.sunken);
        ui.painter().rect_filled(Rect::from_min_size(r.min, vec2(r.width() * load.clamp(0.0, 1.0), r.height())), 3.0, color);
        if ui.button(tl!("Reset")).on_hover_text(tl!("Forget the measured times")).clicked() {
            app.runner.reset_cook();
            app.ui.frame_ms.clear();
        }
    });
    ui.horizontal(|ui| {
        let mut lazy = app.session.document().extras.lazy;
        let r = ui
            .checkbox(&mut lazy, tl!("Compute only what is seen"))
            .on_hover_text(tl!("Leave out nodes that feed no output, viewer, watch or link, and keep steady nodes' results while nothing they read changes"));
        if r.changed() {
            app.apply(weavecraft_engine::Command::SetLazy { on: lazy });
        }
        if lazy {
            let (idle, reused) = app.runner.lazy_stats();
            ui.label(egui::RichText::new(tlf!("{idle} nodes idle, {reused} results reused", idle = idle, reused = reused)).color(pal.weak));
        }
    });
    ui.label(
        egui::RichText::new(tlf!(
            "Block {avg} average, {peak} slowest, {budget} available · {overruns} overruns",
            avg = micros(m.avg_us()),
            peak = micros(m.peak_us()),
            budget = micros(m.budget_us),
            overruns = m.overruns
        ))
        .color(pal.weak),
    );
    let frames: Vec<f32> = app.ui.frame_ms.iter().copied().collect();
    if !frames.is_empty() {
        let avg = frames.iter().sum::<f32>() / frames.len() as f32;
        let worst = frames.iter().fold(0.0f32, |a, b| a.max(*b));
        ui.label(
            egui::RichText::new(tlf!("Window frame {avg} ms average, {worst} ms slowest", avg = format!("{avg:.1}"), worst = format!("{worst:.1}")))
                .color(pal.weak),
        );
    }
    let hist: Vec<f32> = m.history.iter().copied().collect();
    let ceiling = m.budget_us.max(m.peak_us());
    sparkline(ui, &hist, vec2(ui.available_width().min(520.0), 44.0), pal.accent, (m.budget_us > 0.0).then_some(ceiling), pal.bad, pal.sunken);
    ui.add_space(6.0);
    let table = app.runner.cook_table();
    let total: f64 = table.iter().map(|(_, c)| c.total_us).sum::<f64>().max(1.0e-9);
    let top = table.iter().map(|(_, c)| c.avg_us).fold(0.0f32, f32::max).max(1.0e-6);
    ui.label(egui::RichText::new(tl!("Nodes by cost")).strong().color(pal.text));
    let mut select = None;
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        for (id, c) in table.iter().take(64) {
            let Some(n) = app.session.document().graph.node(*id) else { continue };
            ui.horizontal(|ui| {
                let share = c.total_us / total * 100.0;
                let b = ui.add(egui::Button::new(egui::RichText::new(&n.name).color(pal.text)).frame(false).min_size(vec2(130.0, 0.0)));
                if b.clicked() {
                    select = Some(*id);
                }
                let (r, _) = ui.allocate_exact_size(vec2(120.0, 8.0), Sense::hover());
                ui.painter().rect_filled(r, 2.0, pal.sunken);
                ui.painter().rect_filled(Rect::from_min_size(r.min, vec2(r.width() * (c.avg_us / top).clamp(0.0, 1.0), r.height())), 2.0, pal.clock(n.clock));
                ui.label(egui::RichText::new(format!("{} avg · {} max · {share:.0}%", micros(c.avg_us), micros(c.max_us))).monospace().color(pal.weak));
            });
        }
        if table.is_empty() {
            let hint = if app.playing { tl!("Measuring…") } else { tl!("Press Play to measure what each node costs.") };
            ui.label(egui::RichText::new(hint).color(pal.weak));
        }
    });
    if let Some(id) = select {
        app.selected = Some(id);
    }
}

// --- dashboard ---

/// A few macro controls, each driving many parameters. Moving one is heard at once; letting go
/// is one undo step. Add a parameter to a macro from the selected node.
pub fn dashboard(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let mut cmds: Vec<Command> = Vec::new();
    ui.horizontal(|ui| {
        let l = ui.label(tl!("New macro")).id;
        ui.add(egui::TextEdit::singleline(&mut app.ui.new_macro).hint_text(tl!("Name")).desired_width(140.0)).labelled_by(l);
        if ui.button(tl!("Add Macro")).clicked() {
            let n = app.session.document().extras.macros.len() + 1;
            let name = if app.ui.new_macro.trim().is_empty() { tlf!("Macro {number}", number = n) } else { app.ui.new_macro.trim().to_string() };
            cmds.push(Command::SetMacro { name, targets: Vec::new() });
            app.ui.new_macro.clear();
        }
    });
    ui.add_space(4.0);
    let macros = app.session.document().extras.macros.clone();
    let selected = app.selected.and_then(|id| app.session.document().graph.node(id).cloned());
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        for m in &macros {
            ui.separator();
            let mut v = app.ui.macro_drag.as_ref().filter(|(n, _)| *n == m.name).map_or(m.value, |(_, v)| *v);
            let resp = ui.add(egui::Slider::new(&mut v, 0.0..=1.0).text(&m.name));
            if resp.changed() {
                for (id, key, value) in m.values_at(v) {
                    app.param_live(id, &key, value);
                }
                app.ui.macro_drag = Some((m.name.clone(), v));
            }
            if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                app.ui.macro_drag = None;
                cmds.push(Command::SetMacroValue { name: m.name.clone(), value: v });
            }
            egui::CollapsingHeader::new(tlf!("{name}: parameters ({count})", name = m.name, count = m.targets.len())).id_salt(("macro", &m.name)).show(
                ui,
                |ui| {
                    let mut targets = m.targets.clone();
                    let mut edited = false;
                    let mut remove = None;
                    for (i, t) in targets.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            let node = app.session.document().graph.node(t.node).map_or_else(|| t.node.to_string(), |n| n.name.clone());
                            ui.label(egui::RichText::new(format!("{node} · {}", t.key)).color(pal.text));
                            let from = ui.add(egui::DragValue::new(&mut t.from).speed(0.01).prefix(format!("{} ", tl!("from"))));
                            let to = ui.add(egui::DragValue::new(&mut t.to).speed(0.01).prefix(format!("{} ", tl!("to"))));
                            for r in [&from, &to] {
                                if r.drag_stopped() || (r.changed() && !r.dragged()) {
                                    edited = true;
                                }
                            }
                            let del = ui.small_button("×");
                            del.widget_info(|| {
                                egui::WidgetInfo::labeled(
                                    egui::Role::Button,
                                    true,
                                    tlf!("Remove {node} {param} from {macro_name}", node = node, param = t.key, macro_name = m.name),
                                )
                            });
                            if del.clicked() {
                                remove = Some(i);
                            }
                        });
                    }
                    if let Some(i) = remove {
                        targets.remove(i);
                        edited = true;
                    }
                    if let Some(node) = &selected
                        && let Some(def) = weavecraft_nodes::def(&node.kind)
                    {
                        egui::ComboBox::from_id_salt(("add-target", &m.name)).selected_text(tl!("Add a parameter of the selected node")).show_ui(ui, |ui| {
                            for p in def.params.iter().filter(|p| p.choices.is_empty()) {
                                if targets.iter().any(|t| t.node == node.id && t.key == p.key) {
                                    continue;
                                }
                                if ui.selectable_label(false, tl!(p.label.as_str())).clicked() {
                                    let now = node.params.get(&p.key).copied().unwrap_or(p.default);
                                    targets.push(MacroTarget { node: node.id, key: p.key.clone(), from: now.min(p.max), to: p.max });
                                    edited = true;
                                }
                            }
                        });
                    } else {
                        ui.label(egui::RichText::new(tl!("Select a node in the graph to add its parameters.")).color(pal.weak));
                    }
                    if edited {
                        cmds.push(Command::SetMacro { name: m.name.clone(), targets });
                    }
                    if ui.button(tl!("Delete Macro")).clicked() {
                        cmds.push(Command::RemoveMacro { name: m.name.clone() });
                    }
                },
            );
        }
        if macros.is_empty() {
            ui.label(egui::RichText::new(tl!("No macros yet. A macro is one knob that moves many parameters.")).color(pal.weak));
        }
    });
    for c in cmds {
        app.apply(c);
    }
}

// --- morph pad ---

/// Four parameter snapshots at the corners of a square; the point you drag blends them.
pub fn morph(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let mut cmds: Vec<Command> = Vec::new();
    let snaps: Vec<String> = app.session.document().extras.snapshots.iter().map(|s| s.name.clone()).collect();
    ui.horizontal(|ui| {
        let l = ui.label(tl!("Snapshot")).id;
        ui.add(egui::TextEdit::singleline(&mut app.ui.snapshot_name).hint_text(tl!("Name")).desired_width(120.0)).labelled_by(l);
        if ui.button(tl!("Save Snapshot")).on_hover_text(tl!("Copy every parameter into a snapshot")).clicked() {
            let name = if app.ui.snapshot_name.trim().is_empty() {
                tlf!("Snapshot {number}", number = snaps.len() + 1)
            } else {
                app.ui.snapshot_name.trim().to_string()
            };
            cmds.push(Command::SaveSnapshot { name });
            app.ui.snapshot_name.clear();
        }
    });
    ui.horizontal(|ui| {
        ui.add(
            egui::DragValue::new(&mut app.ui.snapshot_fade)
                .range(0.0..=weavecraft_graph::cues::MAX_FADE)
                .speed(0.05)
                .prefix(format!("{} ", tl!("Fade")))
                .suffix(" s"),
        )
        .on_hover_text(tl!("How long a recalled snapshot takes to arrive: each parameter glides from where it is"));
    });
    let fade = app.ui.snapshot_fade;
    ui.horizontal_wrapped(|ui| {
        for s in &snaps {
            if ui.button(tlf!("Recall {name}", name = s)).clicked() {
                cmds.push(Command::RecallSnapshot { name: s.clone(), seconds: fade });
            }
            let del = ui.small_button("×");
            del.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tlf!("Delete snapshot {name}", name = s)));
            if del.clicked() {
                cmds.push(Command::RemoveSnapshot { name: s.clone() });
            }
        }
    });
    ui.add_space(4.0);
    let corners = app.session.document().extras.morph.corners.clone();
    let names = [tl!("Top left"), tl!("Top right"), tl!("Bottom left"), tl!("Bottom right")];
    egui::Grid::new("morph-corners").num_columns(4).show(ui, |ui| {
        for (i, label) in names.iter().enumerate() {
            let shown = corners.get(i).cloned().flatten().unwrap_or_else(|| tl!("(none)").to_string());
            egui::ComboBox::from_label(*label).selected_text(shown).show_ui(ui, |ui| {
                if ui.selectable_label(corners.get(i).is_some_and(Option::is_none), tl!("(none)")).clicked() {
                    cmds.push(Command::SetMorphCorner { corner: i, snapshot: None });
                }
                for s in &snaps {
                    if ui.selectable_label(corners.get(i).and_then(|c| c.as_ref()) == Some(s), s).clicked() {
                        cmds.push(Command::SetMorphCorner { corner: i, snapshot: Some(s.clone()) });
                    }
                }
            });
            if i % 2 == 1 {
                ui.end_row();
            }
        }
    });
    ui.add_space(6.0);
    let side = ui.available_width().min(ui.available_height()).clamp(80.0, 360.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(side, side), Sense::click_and_drag());
    app.hands.note_play(rect);
    let (x0, y0) = (app.session.document().extras.morph.x, app.session.document().extras.morph.y);
    let [mut x, mut y] = app.ui.morph_drag.unwrap_or([x0, y0]);
    let label = tlf!("Morph pad, x {x}, y {y}", x = format!("{x:.2}"), y = format!("{y:.2}"));
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, true, label.clone()));
    let mut moved = false;
    if (resp.dragged() || resp.clicked())
        && let Some(p) = resp.interact_pointer_pos()
    {
        x = f64::from(((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0));
        y = f64::from(((p.y - rect.top()) / rect.height()).clamp(0.0, 1.0));
        moved = true;
    }
    let mut keyed = false;
    if resp.has_focus() {
        let step = 0.05;
        let (dx, dy) = ui.input(|i| {
            (
                f64::from(i.key_pressed(egui::Key::ArrowRight) as i8 - i.key_pressed(egui::Key::ArrowLeft) as i8),
                f64::from(i.key_pressed(egui::Key::ArrowDown) as i8 - i.key_pressed(egui::Key::ArrowUp) as i8),
            )
        });
        if dx != 0.0 || dy != 0.0 {
            x = (x + dx * step).clamp(0.0, 1.0);
            y = (y + dy * step).clamp(0.0, 1.0);
            keyed = true;
        }
    }
    if moved || keyed {
        let mut ex = app.session.document().extras.clone();
        ex.morph.x = x;
        ex.morph.y = y;
        for (id, key, value) in ex.morph_values() {
            app.param_live(id, &key, value);
        }
        app.ui.morph_drag = Some([x, y]);
    }
    if resp.drag_stopped() || resp.clicked() || keyed {
        app.ui.morph_drag = None;
        cmds.push(Command::SetMorphPoint { x, y });
    }
    let p = ui.painter();
    p.rect_filled(rect, 6.0, pal.sunken);
    p.rect_stroke(rect, 6.0, Stroke::new(1.0, pal.line), egui::StrokeKind::Inside);
    for t in [0.25, 0.5, 0.75] {
        p.line_segment(
            [pos2(rect.left() + rect.width() * t, rect.top()), pos2(rect.left() + rect.width() * t, rect.bottom())],
            Stroke::new(1.0, pal.line.gamma_multiply(0.5)),
        );
        p.line_segment(
            [pos2(rect.left(), rect.top() + rect.height() * t), pos2(rect.right(), rect.top() + rect.height() * t)],
            Stroke::new(1.0, pal.line.gamma_multiply(0.5)),
        );
    }
    let small = egui::TextStyle::Small.resolve(ui.style());
    for (i, align, at) in [
        (0, egui::Align2::LEFT_TOP, rect.left_top() + vec2(6.0, 4.0)),
        (1, egui::Align2::RIGHT_TOP, rect.right_top() + vec2(-6.0, 4.0)),
        (2, egui::Align2::LEFT_BOTTOM, rect.left_bottom() + vec2(6.0, -4.0)),
        (3, egui::Align2::RIGHT_BOTTOM, rect.right_bottom() + vec2(-6.0, -4.0)),
    ] {
        if let Some(Some(n)) = corners.get(i) {
            p.text(at, align, n, small.clone(), pal.weak);
        }
    }
    let h = pos2(rect.left() + rect.width() * x as f32, rect.top() + rect.height() * y as f32);
    p.circle_filled(h, 7.0, pal.accent);
    p.circle_stroke(h, 9.0, Stroke::new(1.5, if resp.has_focus() { pal.focus } else { pal.text }));
    if corners.iter().all(Option::is_none) {
        p.text(rect.center(), egui::Align2::CENTER_CENTER, tl!("Pick a snapshot for each corner"), egui::TextStyle::Body.resolve(ui.style()), pal.weak);
    }
    for c in cmds {
        app.apply(c);
    }
}
