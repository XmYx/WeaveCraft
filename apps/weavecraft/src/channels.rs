//! The Channels panel: the document's named channels, values every parameter can follow by name
//! (a link from the Inspector's mode menu), OSC can set (`/channel/<name>` through the remote)
//! and a MIDI controller can move. A new value glides from the old one over the glide time;
//! presets save every channel's value and recall them with the same glide.
//!
//! Every change is an engine command (`set_channel`, `remove_channel`, `set_channel_midi`,
//! `save_channel_preset`, `recall_channel_preset`, `remove_channel_preset`), one undo step each.

use egui::Ui;
use weavecraft_engine::Command;

use crate::app::WeaveApp;

/// What the Channels panel keeps between frames.
#[derive(Default)]
pub struct ChannelsUi {
    pub new_name: String,
    pub preset_name: String,
    /// Seconds a new value glides over.
    pub glide: f64,
}

fn midi_text(m: Option<[u8; 2]>) -> String {
    match m {
        None => tl!("No MIDI").to_string(),
        Some([0, n]) => tlf!("MIDI controller {number}", number = n),
        Some([c, n]) => tlf!("MIDI controller {number} on channel {channel}", number = n, channel = c),
    }
}

pub fn show(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let mut cmds: Vec<Command> = Vec::new();
    let mut learn: Option<String> = None;
    ui.horizontal(|ui| {
        let l = ui.label(tl!("New channel")).id;
        let r = ui.add(egui::TextEdit::singleline(&mut app.ui.channels.new_name).hint_text(tl!("Name")).desired_width(140.0)).labelled_by(l);
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if (ui.button(tl!("Add Channel")).clicked() || enter) && !app.ui.channels.new_name.trim().is_empty() {
            cmds.push(Command::SetChannel { name: std::mem::take(&mut app.ui.channels.new_name), value: 0.0, seconds: 0.0 });
        }
        ui.separator();
        ui.add(
            egui::DragValue::new(&mut app.ui.channels.glide)
                .range(0.0..=weavecraft_graph::extras::MAX_GLIDE)
                .speed(0.05)
                .prefix(format!("{} ", tl!("Glide")))
                .suffix(" s"),
        )
        .on_hover_text(tl!("How long a new value or a recalled preset takes to arrive"));
    });
    let glide = app.ui.channels.glide;
    let channels = app.session.document().extras.channels.clone();
    ui.add_space(4.0);
    if channels.is_empty() {
        ui.label(egui::RichText::new(tl!("No channels yet. A channel is a named value that parameters, OSC and MIDI share.")).color(pal.weak));
    }
    egui::ScrollArea::vertical().id_salt("channels-list").max_height(ui.available_height() * 0.6).auto_shrink([false, true]).show(ui, |ui| {
        for c in &channels {
            ui.horizontal(|ui| {
                let mut v = c.value;
                let r = ui.add(egui::Slider::new(&mut v, 0.0..=1.0).clamping(egui::SliderClamping::Never).text(&c.name));
                if (r.drag_stopped() || (r.changed() && !r.dragged())) && (v - c.value).abs() > 1e-12 {
                    cmds.push(Command::SetChannel { name: c.name.clone(), value: v, seconds: glide });
                }
                ui.label(egui::RichText::new(midi_text(c.midi)).color(pal.weak));
                if c.midi.is_some() {
                    if ui.small_button(tl!("Unlink MIDI")).clicked() {
                        cmds.push(Command::SetChannelMidi { name: c.name.clone(), midi: None });
                    }
                } else if ui.small_button(tl!("Learn MIDI")).on_hover_text(tl!("Turn a knob or fader on the MIDI input next; the channel follows it")).clicked()
                {
                    learn = Some(c.name.clone());
                }
                if ui.small_button(tl!("Remove")).on_hover_text(tlf!("Remove channel {name}", name = c.name)).clicked() {
                    cmds.push(Command::RemoveChannel { name: c.name.clone() });
                }
            });
        }
    });
    ui.separator();
    ui.label(egui::RichText::new(tl!("Presets")).strong().color(pal.text));
    ui.horizontal(|ui| {
        let l = ui.label(tl!("Preset")).id;
        ui.add(egui::TextEdit::singleline(&mut app.ui.channels.preset_name).hint_text(tl!("Name")).desired_width(140.0)).labelled_by(l);
        let can = !channels.is_empty() && !app.ui.channels.preset_name.trim().is_empty();
        if ui.add_enabled(can, egui::Button::new(tl!("Save Preset"))).on_hover_text(tl!("Keep every channel's value under this name")).clicked() {
            cmds.push(Command::SaveChannelPreset { name: std::mem::take(&mut app.ui.channels.preset_name) });
        }
    });
    for p in app.session.document().extras.channel_presets.clone() {
        ui.horizontal(|ui| {
            ui.label(&p.name);
            if ui.small_button(tl!("Recall")).on_hover_text(tlf!("Glide every channel to {name}", name = p.name)).clicked() {
                cmds.push(Command::RecallChannelPreset { name: p.name.clone(), seconds: glide });
            }
            if ui.small_button(tl!("Remove")).on_hover_text(tlf!("Remove preset {name}", name = p.name)).clicked() {
                cmds.push(Command::RemoveChannelPreset { name: p.name.clone() });
            }
        });
    }
    for c in cmds {
        app.apply(c);
    }
    if let Some(name) = learn {
        app.learn_channel_midi(&name);
    }
}
