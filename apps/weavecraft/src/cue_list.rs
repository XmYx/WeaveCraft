//! The Cue List panel: the show as numbered cues. Each cue recalls a parameter snapshot and/or a
//! channel preset over its fade time, and may go on to the next cue by itself after some seconds
//! while the graph plays. **Go** (G with the panel's keys) recalls the next cue, **Back** (B) the
//! one before; a cue's own Go button jumps to it. Parameter timelines live beside it: the Curve
//! node and the Curve Editor.
//!
//! Every change is an engine command (`set_cue`, `remove_cue`, `move_cue`, `go_cue`, and
//! `save_snapshot` for Save State as Cue), one undo step each.

use egui::Ui;
use weavecraft_engine::Command;
use weavecraft_graph::Cue;

use crate::actions::Action;
use crate::app::WeaveApp;

/// What the Cue List panel keeps between frames.
#[derive(Default)]
pub struct CueUi {
    pub name: String,
    pub snapshot: Option<String>,
    pub channels: Option<String>,
    pub fade: f64,
    pub follow: Option<f64>,
    /// The cue that went last and the engine time it went, for follow times.
    pub went: Option<(usize, f64)>,
}

/// The cue Go would recall.
pub fn next(app: &WeaveApp) -> Option<usize> {
    let ex = &app.session.document().extras;
    let n = ex.cue_at.map_or(0, |i| i + 1);
    (n < ex.cues.len()).then_some(n)
}

/// The cue Back would recall.
pub fn previous(app: &WeaveApp) -> Option<usize> {
    app.session.document().extras.cue_at.and_then(|i| i.checked_sub(1))
}

/// Goes to cue `index`, as one undo step; the status bar says which.
pub fn go(app: &mut WeaveApp, index: usize) {
    let name = app.session.document().extras.cues.get(index).map(|c| c.name.clone()).unwrap_or_default();
    if app.apply(Command::GoCue { index }).is_some() {
        app.ui.cues.went = Some((index, app.runner.time()));
        app.status = tlf!("Cue {number}: {name}", number = index + 1, name = name);
    }
}

pub fn go_next(app: &mut WeaveApp) {
    match next(app) {
        Some(i) => go(app, i),
        None => app.status = tl!("No cue after this one").to_string(),
    }
}

pub fn go_back(app: &mut WeaveApp) {
    match previous(app) {
        Some(i) => go(app, i),
        None => app.status = tl!("No cue before this one").to_string(),
    }
}

/// Once a frame while playing: a cue with a follow time goes on to the next when it is up.
pub fn follow(app: &mut WeaveApp) {
    let Some((at, when)) = app.ui.cues.went else { return };
    if !app.playing || app.session.document().extras.cue_at != Some(at) {
        return;
    }
    let Some(wait) = app.session.document().extras.cues.get(at).and_then(|c| c.follow) else { return };
    if app.runner.time() - when >= wait {
        app.ui.cues.went = None;
        if next(app).is_some() {
            go_next(app);
        }
    }
}

fn choice(ui: &mut Ui, salt: &str, label: &str, value: &mut Option<String>, names: &[String]) -> bool {
    let mut changed = false;
    let none = tl!("(none)").to_string();
    let shown = value.clone().unwrap_or_else(|| none.clone());
    egui::ComboBox::from_label(label).selected_text(shown).show_ui(ui, |ui| {
        ui.push_id(salt, |ui| {
            if ui.selectable_label(value.is_none(), none.as_str()).clicked() {
                *value = None;
                changed = true;
            }
            for n in names {
                if ui.selectable_label(value.as_deref() == Some(n.as_str()), n.as_str()).clicked() {
                    *value = Some(n.clone());
                    changed = true;
                }
            }
        });
    });
    changed
}

fn seconds(ui: &mut Ui, v: &mut f64, prefix: String) -> bool {
    let r = ui.add(egui::DragValue::new(v).range(0.0..=weavecraft_graph::cues::MAX_FADE).speed(0.05).prefix(prefix).suffix(" s"));
    r.drag_stopped() || (r.changed() && !r.dragged())
}

pub fn show(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let mut cmds: Vec<Command> = Vec::new();
    let mut go_to: Option<usize> = None;
    let doc = app.session.document();
    let snaps: Vec<String> = doc.extras.snapshots.iter().map(|s| s.name.clone()).collect();
    let presets: Vec<String> = doc.extras.channel_presets.iter().map(|p| p.name.clone()).collect();
    let cues = doc.extras.cues.clone();
    let at = doc.extras.cue_at;
    ui.horizontal(|ui| {
        for (salt, a) in [("cue-back", Action::CueBack), ("cue-go", Action::CueGo)] {
            crate::toolbar::action_button(app, ui, salt, a);
        }
        let next_text = match next(app).and_then(|i| cues.get(i).map(|c| (i, c))) {
            Some((i, c)) => tlf!("Next: {number} {name}", number = i + 1, name = c.name),
            None => tl!("End of the list").to_string(),
        };
        ui.label(egui::RichText::new(next_text).color(pal.weak));
        ui.separator();
        if ui.button(tl!("Save State as Cue")).on_hover_text(tl!("Snapshot every parameter now and add a cue that recalls it")).clicked() {
            let n = cues.len() + 1;
            let snap = tlf!("Cue {number}", number = n);
            cmds.push(Command::SaveSnapshot { name: snap.clone() });
            cmds.push(Command::SetCue {
                index: None,
                cue: Cue { name: snap.clone(), snapshot: Some(snap), channels: None, fade: app.ui.cues.fade, follow: None },
            });
        }
    });
    ui.separator();
    egui::ScrollArea::vertical().id_salt("cue-rows").max_height((ui.available_height() - 90.0).max(60.0)).auto_shrink([false, true]).show(ui, |ui| {
        if cues.is_empty() {
            ui.label(egui::RichText::new(tl!("No cues yet. Save snapshots (Morph Pad) or channel presets, then add cues that recall them.")).color(pal.weak));
        }
        let n = cues.len();
        for (i, c) in cues.iter().enumerate() {
            ui.horizontal(|ui| {
                let now = at == Some(i);
                // the current cue is marked in words, not by colour alone
                let mark = if now { tl!("Now").to_string() } else { String::new() };
                ui.label(egui::RichText::new(format!("{:>3} {mark}", i + 1)).strong().color(if now { pal.accent } else { pal.text }));
                ui.label(egui::RichText::new(&c.name).color(pal.text));
                let what = match (&c.snapshot, &c.channels) {
                    (Some(s), Some(p)) => format!("{s} + {p}"),
                    (Some(s), None) => s.clone(),
                    (None, Some(p)) => p.clone(),
                    (None, None) => tl!("recalls nothing").to_string(),
                };
                ui.label(egui::RichText::new(what).color(pal.weak));
                let mut fade = c.fade;
                if seconds(ui, &mut fade, format!("{} ", tl!("Fade"))) && (fade - c.fade).abs() > 1e-9 {
                    cmds.push(Command::SetCue { index: Some(i), cue: Cue { fade, ..c.clone() } });
                }
                let mut auto = c.follow.is_some();
                if ui.checkbox(&mut auto, tl!("Follow")).on_hover_text(tl!("Go on to the next cue by itself after the follow time")).changed() {
                    cmds.push(Command::SetCue { index: Some(i), cue: Cue { follow: auto.then_some(c.follow.unwrap_or(4.0)), ..c.clone() } });
                }
                if let Some(mut f) = c.follow
                    && seconds(ui, &mut f, format!("{} ", tl!("after")))
                {
                    cmds.push(Command::SetCue { index: Some(i), cue: Cue { follow: Some(f), ..c.clone() } });
                }
                if ui.small_button(tl!("Go")).on_hover_text(tlf!("Go to cue {number}", number = i + 1)).clicked() {
                    go_to = Some(i);
                }
                if ui.add_enabled(i > 0, egui::Button::new(tl!("Up")).small()).on_hover_text(tl!("Move the cue earlier")).clicked() {
                    cmds.push(Command::MoveCue { from: i, to: i - 1 });
                }
                if ui.add_enabled(i + 1 < n, egui::Button::new(tl!("Down")).small()).on_hover_text(tl!("Move the cue later")).clicked() {
                    cmds.push(Command::MoveCue { from: i, to: i + 1 });
                }
                if ui.small_button(tl!("Remove")).on_hover_text(tlf!("Remove cue {number}", number = i + 1)).clicked() {
                    cmds.push(Command::RemoveCue { index: i });
                }
            });
        }
    });
    ui.separator();
    ui.horizontal_wrapped(|ui| {
        let l = ui.label(tl!("New cue")).id;
        let r = ui.add(egui::TextEdit::singleline(&mut app.ui.cues.name).hint_text(tl!("Name")).desired_width(120.0)).labelled_by(l);
        choice(ui, "cue-snap", &tl!("Snapshot"), &mut app.ui.cues.snapshot, &snaps);
        choice(ui, "cue-preset", &tl!("Channel preset"), &mut app.ui.cues.channels, &presets);
        seconds(ui, &mut app.ui.cues.fade, format!("{} ", tl!("Fade")));
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let can = !app.ui.cues.name.trim().is_empty() && (app.ui.cues.snapshot.is_some() || app.ui.cues.channels.is_some());
        if (ui.add_enabled(can, egui::Button::new(tl!("Add Cue"))).clicked() || (enter && can)) && can {
            let u = &mut app.ui.cues;
            cmds.push(Command::SetCue {
                index: None,
                cue: Cue { name: std::mem::take(&mut u.name), snapshot: u.snapshot.clone(), channels: u.channels.clone(), fade: u.fade, follow: u.follow },
            });
        }
    });
    for c in cmds {
        app.apply(c);
    }
    if let Some(i) = go_to {
        go(app, i);
    }
}
