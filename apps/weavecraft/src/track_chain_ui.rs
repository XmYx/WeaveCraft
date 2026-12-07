//! The Tracks panel's chain editor for an Articulated Solve node: its joints (parent, place,
//! how each turns) and its markers (a picked track tied to a point on a joint's part), kept as
//! the node's Chain text. Each change is one undo step; the node fits the edited chain on the
//! next frame, so the preview on the footage and the error and angles below follow at once.

use egui::Ui;
use weavecraft_engine::Command;
use weavecraft_nodes::track_chain::{ChainText, JointLine, MarkerLine, Turn, chain_text, clean_name, parse_chain};

use crate::app::WeaveApp;

/// The editor's fields for the next joint and marker.
#[derive(Clone, Debug)]
pub struct ChainUi {
    pub name: String,
    /// 0 for the root, else the joint before it (1-based).
    pub parent: usize,
    pub at: [f64; 3],
    /// 0 fixed, 1 ball, 2 hinge.
    pub turn: usize,
    pub axis: [f64; 3],
    pub limits: [f64; 2],
    /// The joint a new marker sits on (0-based).
    pub marker_joint: usize,
    pub marker_at: [f64; 3],
}

impl Default for ChainUi {
    fn default() -> Self {
        ChainUi { name: String::new(), parent: 0, at: [0.0; 3], turn: 2, axis: [0.0, 1.0, 0.0], limits: [-90.0, 90.0], marker_joint: 0, marker_at: [0.0; 3] }
    }
}

fn turn_name(k: usize) -> &'static str {
    match k {
        0 => tl!("Fixed"),
        1 => tl!("Ball"),
        _ => tl!("Hinge"),
    }
}

fn xyz(ui: &mut Ui, v: &mut [f64; 3], speed: f64) {
    for (k, axis) in [tl!("X"), tl!("Y"), tl!("Z")].into_iter().enumerate() {
        let l = ui.label(axis).id;
        ui.add(egui::DragValue::new(&mut v[k]).speed(speed).range(-1e5..=1e5)).labelled_by(l);
    }
}

fn turn_label(t: &Turn) -> String {
    match t {
        Turn::Fixed => tl!("fixed").to_string(),
        Turn::Ball => tl!("ball joint").to_string(),
        Turn::Hinge { axis, min, max } => tlf!("hinge about {x}, {y}, {z} from {min}° to {max}°", x = axis[0], y = axis[1], z = axis[2], min = min, max = max),
    }
}

/// The section, when the graph has an Articulated Solve node.
pub fn show(app: &mut WeaveApp, ui: &mut Ui) {
    let Some(id) = app.session.document().graph.nodes().find(|n| n.kind == "track.chain").map(|n| n.id) else { return };
    let pal = app.theme.palette(app.light);
    crate::track_errors::heading(ui, tl!("Articulated Chain"), &pal);
    let text = app.session.document().graph.node(id).and_then(|n| n.texts.get("chain").cloned()).unwrap_or_default();
    let parsed = parse_chain(&text);
    let mut c = ChainText { joints: parsed.joints.clone(), markers: parsed.markers.clone(), bad_lines: Vec::new() };
    let mut changed = false;

    // the live fit: its error and joint angles on the current frame
    let fit = match app.runner.output(id, 2).and_then(|v| v.control()) {
        Some(e) if e >= 0.0 => tlf!("Fit on this frame: {error} px", error = format!("{e:.2}")),
        _ => tl!("Not fitted on this frame: tie tracks that are in view to the joints").to_string(),
    };
    ui.label(egui::RichText::new(fit).color(pal.weak));
    let turning = c.joints.iter().filter(|j| !matches!(j.turn, Turn::Fixed)).count().min(weavecraft_nodes::track_chain::ANGLES);
    let angles: Vec<String> = (0..turning).filter_map(|k| app.runner.output(id, 6 + k).and_then(|v| v.control()).map(|a| format!("{a:.1}°"))).collect();
    if !angles.is_empty() {
        ui.label(egui::RichText::new(tlf!("Angles: {angles}", angles = angles.join(", "))).color(pal.weak));
    }

    let mut drop_joint = None;
    for (k, j) in c.joints.iter().enumerate() {
        ui.horizontal(|ui| {
            let parent = j.parent.clone().unwrap_or_else(|| tl!("the root").to_string());
            let line = tlf!(
                "Joint {name} on {parent} at {x}, {y}, {z}, {turn}",
                name = j.name,
                parent = parent,
                x = j.at[0],
                y = j.at[1],
                z = j.at[2],
                turn = turn_label(&j.turn)
            );
            ui.label(line.as_str());
            if ui.small_button(tl!("Remove")).on_hover_text(tlf!("Removes joint {name} and its markers", name = j.name)).clicked() {
                drop_joint = Some(k);
            }
        });
    }
    if let Some(k) = drop_joint {
        let gone = c.joints.remove(k);
        c.markers.retain(|m| m.joint != gone.name);
        // children of a removed joint hang from its parent
        for j in &mut c.joints {
            if j.parent.as_deref() == Some(gone.name.as_str()) {
                j.parent = gone.parent.clone();
            }
        }
        changed = true;
    }

    let names: Vec<String> = c.joints.iter().map(|j| j.name.clone()).collect();
    let t = &mut app.ui.track.chain;
    ui.horizontal(|ui| {
        let l = ui.label(tl!("Name")).id;
        ui.add(egui::TextEdit::singleline(&mut t.name).desired_width(90.0)).labelled_by(l);
        let parent_name = if t.parent == 0 { tl!("the root").to_string() } else { names.get(t.parent - 1).cloned().unwrap_or_default() };
        egui::ComboBox::from_label(tl!("Parent")).selected_text(parent_name).show_ui(ui, |ui| {
            ui.selectable_value(&mut t.parent, 0, tl!("the root"));
            for (k, n) in names.iter().enumerate() {
                ui.selectable_value(&mut t.parent, k + 1, n.as_str());
            }
        });
    });
    ui.horizontal(|ui| {
        ui.label(tl!("Place in the parent"));
        xyz(ui, &mut t.at, 0.01);
    });
    ui.horizontal(|ui| {
        egui::ComboBox::from_label(tl!("Turns")).selected_text(turn_name(t.turn)).show_ui(ui, |ui| {
            for k in 0..3 {
                ui.selectable_value(&mut t.turn, k, turn_name(k));
            }
        });
        if t.turn == 2 {
            ui.label(tl!("Axis"));
            xyz(ui, &mut t.axis, 0.01);
            for (k, label) in [tl!("From (°)"), tl!("To (°)")].into_iter().enumerate() {
                let l = ui.label(label).id;
                ui.add(egui::DragValue::new(&mut t.limits[k]).speed(1.0).range(-360.0..=360.0)).labelled_by(l);
            }
        }
    });
    let new_name = clean_name(&t.name).filter(|n| !names.contains(n));
    let tip = tl!("Adds a joint to the chain with this name, parent, place and turn");
    if ui.add_enabled(new_name.is_some(), egui::Button::new(tl!("Add Joint"))).on_hover_text(tip).clicked()
        && let Some(name) = new_name
    {
        let turn = match t.turn {
            0 => Turn::Fixed,
            1 => Turn::Ball,
            _ if t.axis.iter().map(|v| v * v).sum::<f64>() > 1e-12 => {
                Turn::Hinge { axis: t.axis, min: t.limits[0].min(t.limits[1]), max: t.limits[0].max(t.limits[1]) }
            }
            _ => Turn::Ball,
        };
        let parent = if t.parent == 0 { None } else { names.get(t.parent - 1).cloned() };
        c.joints.push(JointLine { name, parent, at: t.at, turn });
        t.name.clear();
        // the next joint hangs from this one
        t.parent = c.joints.len();
        changed = true;
    }

    // markers
    let mut drop_marker = None;
    for (k, m) in c.markers.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.label(tlf!("Track {id} on {joint} at {x}, {y}, {z}", id = m.track, joint = m.joint, x = m.at[0], y = m.at[1], z = m.at[2]).as_str());
            if ui.small_button(tl!("Remove")).on_hover_text(tlf!("Unties track {id} from the chain", id = m.track)).clicked() {
                drop_marker = Some(k);
            }
        });
    }
    if let Some(k) = drop_marker {
        c.markers.remove(k);
        changed = true;
    }
    let pick = app.ui.track.pick;
    let t = &mut app.ui.track.chain;
    if names.is_empty() {
        ui.label(egui::RichText::new(tl!("Add a joint, then pick tracks in the footage and tie them to it.")).color(pal.weak));
    } else {
        ui.horizontal(|ui| {
            let joint = names.get(t.marker_joint).cloned().unwrap_or_default();
            egui::ComboBox::from_label(tl!("On joint")).selected_text(joint).show_ui(ui, |ui| {
                for (k, n) in names.iter().enumerate() {
                    ui.selectable_value(&mut t.marker_joint, k, n.as_str());
                }
            });
            xyz(ui, &mut t.marker_at, 0.01);
        });
        let label = match pick {
            Some(p) => tlf!("Tie Track {id}", id = p),
            None => tl!("Tie Track").to_string(),
        };
        let tip = tl!("Ties the picked track to this point on the joint's part");
        if ui.add_enabled(pick.is_some(), egui::Button::new(label)).on_hover_text(tip).clicked()
            && let (Some(track), Some(joint)) = (pick, names.get(t.marker_joint).cloned())
        {
            c.markers.retain(|m| m.track != track);
            c.markers.push(MarkerLine { track, joint, at: t.marker_at });
            changed = true;
        }
    }
    if !parsed.bad_lines.is_empty() {
        ui.label(egui::RichText::new(tl!("Some chain lines were not understood; edit the Chain text in the inspector.")).color(pal.warn));
    }
    if changed {
        app.apply(Command::SetText { id, key: "chain".into(), value: Some(chain_text(&c)) });
        app.status = tl!("Chain changed; fitting it again").to_string();
    }
}
