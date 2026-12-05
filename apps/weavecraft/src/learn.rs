//! The Learn panel: a tip for the start, the example documents (the templates) and a help page
//! for every node type, searchable. The Inspector's Help button opens the selected node's page
//! here. There are no tutorial videos: the app ships none.

use egui::Ui;

use crate::app::WeaveApp;

/// What the Learn panel keeps between frames.
#[derive(Default)]
pub struct LearnUi {
    pub search: String,
    /// Which start-up tip is shown.
    pub tip: usize,
    /// The node type whose help is opened (from the Inspector).
    pub topic: Option<String>,
}

/// Start-up tips, one shown at a time.
const TIPS: &[&str] = &[
    "Press Ctrl+K to find any command, node type, template or panel by name.",
    "Press Shift+A over the graph to add a node where the pointer is.",
    "Right-click (or press the Menu key on) almost anything for what you can do with it.",
    "Space plays and stops while nothing has the keyboard focus.",
    "Right-click a parameter in the Inspector to add it to the Perform panel as a large control.",
    "F11 shows the document as a small control app: its Perform controls and its output.",
    "A macro on the Dashboard is one knob that moves many parameters.",
    "Save snapshots and blend four of them on the Morph Pad.",
    "Tick an output in the Console to watch its value over time.",
    "Every edit is one step in the History panel; click an older step to go back to it.",
];

/// The tip after `tip`, going round.
pub fn next_tip(tip: usize) -> usize {
    (tip + 1) % TIPS.len().max(1)
}

/// Whether a node type matches the search words (each word somewhere in its name, type, family
/// or description).
pub fn matches(def: &weavecraft_nodes::NodeDef, needle: &str) -> bool {
    let hay = format!("{} {} {} {}", def.label, def.kind, def.family.label(), def.about).to_lowercase();
    needle.split_whitespace().all(|w| hay.contains(&w.to_lowercase()))
}

pub fn show(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    // the start-up tip
    egui::Frame::new().fill(pal.raised).corner_radius(egui::CornerRadius::same(6)).inner_margin(egui::Margin::same(8)).show(ui, |ui| {
        ui.horizontal(|ui| {
            let tip = TIPS.get(app.ui.learn.tip % TIPS.len().max(1)).copied().unwrap_or("");
            ui.label(egui::RichText::new(tl!("Tip")).strong().color(pal.accent));
            ui.add(egui::Label::new(egui::RichText::new(tl!(tip)).color(pal.text)).wrap());
        });
        if ui.button(tl!("Next Tip")).clicked() {
            app.ui.learn.tip = next_tip(app.ui.learn.tip);
        }
    });
    ui.add_space(6.0);
    let mut open_template = None;
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        ui.label(egui::RichText::new(tl!("Example documents")).strong().color(pal.text));
        for t in weavecraft_nodes::demos::TEMPLATES {
            if ui.button(tlf!("Open Example {name}", name = tl!(t.title))).on_hover_text(tl!("Replaces the document; Undo does not bring it back")).clicked() {
                open_template = Some(t.id);
            }
            ui.add(egui::Label::new(egui::RichText::new(tl!(t.about)).color(pal.weak)).wrap());
            ui.add_space(4.0);
        }
        ui.add_space(8.0);
        ui.label(egui::RichText::new(tl!("Node help")).strong().color(pal.text));
        let l = ui.label(tl!("Search help")).id;
        ui.add(egui::TextEdit::singleline(&mut app.ui.learn.search).hint_text(tl!("Name, family or what it does")).desired_width(f32::INFINITY)).labelled_by(l);
        let needle = app.ui.learn.search.trim().to_string();
        let topic = app.ui.learn.topic.clone();
        let mut shown = 0usize;
        for def in weavecraft_nodes::registry() {
            let chosen = topic.as_deref() == Some(def.kind.as_str());
            if !chosen && !matches(def, &needle) {
                continue;
            }
            shown += 1;
            if shown > 200 {
                ui.label(egui::RichText::new(tl!("More match: type more of the name.")).color(pal.weak));
                break;
            }
            let title = tlf!("Help: {node}", node = tl!(def.label.as_str()));
            let header = egui::CollapsingHeader::new(title).id_salt(("learn-node", def.kind.as_str()));
            let header = if chosen { header.open(Some(true)) } else { header };
            header.show(ui, |ui| node_page(app, ui, def));
        }
        if shown == 0 {
            ui.label(egui::RichText::new(tl!("No node type matches.")).color(pal.weak));
        }
    });
    // the page asked for is opened once; then it folds like any other
    app.ui.learn.topic = None;
    if let Some(id) = open_template {
        let ctx = ui.ctx().clone();
        app.guarded(&ctx, crate::state::Pending::Template(id.to_string()));
    }
}

/// One node type's help: what it does, its ports and its parameters with their ranges.
fn node_page(app: &WeaveApp, ui: &mut Ui, def: &weavecraft_nodes::NodeDef) {
    let pal = app.theme.palette(app.light);
    ui.add(egui::Label::new(egui::RichText::new(tl!(def.about)).color(pal.text)).wrap());
    ui.label(
        egui::RichText::new(tlf!(
            "{family} family, {clock} clock, type {kind}",
            family = tl!(def.family.label()),
            clock = tl!(def.clock.label()),
            kind = def.kind
        ))
        .color(pal.weak),
    );
    let ports = |list: &[(&'static str, weavecraft_core::DataKind)]| -> String {
        list.iter()
            .map(|(name, kind)| {
                let k = format!("{kind:?}");
                format!("{} ({})", tl!(*name), tl!(k.as_str()))
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    if !def.inputs.is_empty() {
        ui.label(egui::RichText::new(tlf!("Inputs: {ports}", ports = ports(&def.inputs))).color(pal.text));
    }
    if !def.outputs.is_empty() {
        ui.label(egui::RichText::new(tlf!("Outputs: {ports}", ports = ports(&def.outputs))).color(pal.text));
    }
    for p in &def.params {
        let range = if p.choices.is_empty() {
            tlf!("{min} to {max}, default {default}", min = p.min, max = p.max, default = p.default)
        } else {
            p.choices.iter().map(|c| tl!(*c).to_string()).collect::<Vec<_>>().join(", ")
        };
        ui.label(egui::RichText::new(format!("{}: {range}", tl!(p.label.as_str()))).color(pal.weak));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tips_go_round_and_search_needs_every_word() {
        let mut t = 0;
        for _ in 0..TIPS.len() {
            t = next_tip(t);
        }
        assert_eq!(t, 0);
        let echo = weavecraft_nodes::def("audio.delay").unwrap();
        assert!(matches(echo, "Echo FEEDBACK"), "words in any order and case, from the name and the description");
        assert!(matches(echo, ""));
        assert!(!matches(echo, "echo nothing-like-this"));
    }
}
