//! The Clip Grid panel: every Clip Deck in the document is a layer row and its clips are cells.
//! Clicking a cell launches that clip on the deck's next beat or bar (the deck's own launch
//! setting), the square at the row's start stops the layer, and a layer composited through a
//! Blend node shows the blend mode it is mixed with, changeable here. The tempo every launch
//! follows sits above the grid ([`crate::tempo_sync`]).
//!
//! Every change is an engine command (`set_param` on the deck or the Blend node, `add_node` for
//! a new layer), one undo step each.

use egui::Ui;
use weavecraft_engine::Command;
use weavecraft_graph::{Document, NodeId};
use weavecraft_nodes::clips::CLIPS;

use crate::app::WeaveApp;

/// The node type a layer is.
pub const DECK: &str = "texture.clip_deck";
const BLEND: &str = "texture.blend";

/// One layer row.
#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub deck: NodeId,
    pub name: String,
    /// The node wired into each clip input, by name.
    pub clips: [Option<String>; CLIPS],
    /// The clip asked for (0 stopped).
    pub asked: usize,
    /// The Blend node this layer is composited through (on its `b` input), if any.
    pub blend: Option<NodeId>,
}

/// The document's layers, top to bottom in the order they sit in the node editor.
pub fn layers(doc: &Document) -> Vec<Layer> {
    let g = &doc.graph;
    let mut v: Vec<(f32, Layer)> = g
        .nodes()
        .filter(|n| n.kind == DECK)
        .map(|n| {
            let mut clips: [Option<String>; CLIPS] = Default::default();
            let mut blend = None;
            for e in g.edges() {
                if e.to.node == n.id
                    && let Some(slot) = clips.get_mut(usize::from(e.to.port))
                {
                    *slot = g.node(e.from.node).map(|s| s.name.clone());
                }
                if e.from.node == n.id && e.from.port == 0 && g.node(e.to.node).is_some_and(|b| b.kind == BLEND) && blend.is_none() {
                    blend = Some(e.to.node);
                }
            }
            let asked = n.params.get("clip").copied().unwrap_or(1.0).max(0.0) as usize;
            (n.pos[1], Layer { deck: n.id, name: n.name.clone(), clips, asked, blend })
        })
        .collect();
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    v.into_iter().map(|(_, l)| l).collect()
}

/// Launches clip `clip` (1-based; 0 stops) on a layer's deck.
pub fn launch(app: &mut WeaveApp, deck: NodeId, clip: usize) {
    let applied = app.apply(Command::SetParam { id: deck, key: "clip".into(), value: Some(clip.min(CLIPS) as f64) });
    if applied.is_some() {
        app.status = if clip == 0 { tl!("Layer stopped").to_string() } else { tlf!("Clip {clip} launched", clip = clip) };
    }
}

pub fn show(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    crate::tempo_sync::section(app, ui);
    ui.separator();
    let layers = layers(app.session.document());
    if layers.is_empty() {
        ui.label(egui::RichText::new(tl!("No layers yet. Add one: a layer is a Clip Deck node; wire pictures into its clip inputs.")).color(pal.weak));
    }
    let blend_modes: Vec<&'static str> =
        weavecraft_nodes::def(BLEND).and_then(|d| d.params.iter().find(|p| p.key == "mode")).map(|p| p.choices.clone()).unwrap_or_default();
    let mut act: Option<(NodeId, usize)> = None;
    let mut blend_set: Option<(NodeId, usize)> = None;
    egui::Grid::new("clip-grid").striped(true).spacing([6.0, 6.0]).show(ui, |ui| {
        ui.label(egui::RichText::new(tl!("Layer")).strong());
        ui.label("");
        for c in 1..=CLIPS {
            ui.label(egui::RichText::new(tlf!("Clip {n}", n = c)).strong());
        }
        ui.label(egui::RichText::new(tl!("Blend")).strong());
        ui.end_row();
        for l in &layers {
            let playing = app.runner.output(l.deck, 1).and_then(weavecraft_nodes::Value::control).map_or(0, |v| v.max(0.0) as usize);
            ui.label(&l.name);
            let stop_name = tlf!("Stop layer {layer}", layer = l.name);
            let stop = ui.add(egui::Button::new(tl!("Stop")).selected(l.asked == 0)).on_hover_text(stop_name.clone());
            stop.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, stop_name.clone()));
            if stop.clicked() {
                act = Some((l.deck, 0));
            }
            for (k, clip) in l.clips.iter().enumerate() {
                let n = k + 1;
                let text = match clip {
                    Some(name) if playing == n => format!("▶ {name}"),
                    Some(name) if l.asked == n => format!("… {name}"),
                    Some(name) => name.clone(),
                    None => tl!("empty").to_string(),
                };
                let colour = if playing == n {
                    pal.accent
                } else if clip.is_some() {
                    pal.text
                } else {
                    pal.weak
                };
                let b = egui::Button::new(egui::RichText::new(text).color(colour)).min_size(egui::vec2(96.0, 28.0)).selected(l.asked == n);
                let name = tlf!("Launch clip {n} on {layer}", n = n, layer = l.name);
                let r = ui.add_enabled(clip.is_some(), b).on_hover_text(name.clone());
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, clip.is_some(), name.clone()));
                if r.clicked() {
                    act = Some((l.deck, n));
                }
            }
            match l.blend {
                Some(b) => {
                    let now = app.session.document().graph.node(b).and_then(|n| n.params.get("mode")).copied().unwrap_or(0.0).max(0.0) as usize;
                    let mut pick = now;
                    let name = tlf!("Blend mode of {layer}", layer = l.name);
                    egui::ComboBox::from_id_salt(("clip-grid-blend", l.deck.0))
                        .selected_text(blend_modes.get(now).map_or_else(String::new, |m| tl!(m).to_string()))
                        .show_ui(ui, |ui| {
                            for (i, m) in blend_modes.iter().enumerate() {
                                ui.selectable_value(&mut pick, i, tl!(m));
                            }
                        })
                        .response
                        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, name.clone()));
                    if pick != now {
                        blend_set = Some((b, pick));
                    }
                }
                None => {
                    ui.label(egui::RichText::new(tl!("on its own")).color(pal.weak));
                }
            }
            ui.end_row();
        }
    });
    if let Some((deck, clip)) = act {
        launch(app, deck, clip);
    }
    if let Some((b, mode)) = blend_set {
        app.apply(Command::SetParam { id: b, key: "mode".into(), value: Some(mode as f64) });
    }
    ui.add_space(4.0);
    if ui.button(tl!("Add layer")).on_hover_text(tl!("Adds a Clip Deck: a layer of four clips")).clicked() {
        app.add_node(DECK);
    }
    if app.playing {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layers_name_their_clips_and_their_blend() {
        let mut d = Document::new("t");
        let mut add = |kind: &str, y: f32| d.graph.add_node(weavecraft_nodes::spec(kind, [0.0, y]).unwrap()).unwrap();
        let low = add(DECK, 200.0);
        let high = add(DECK, 0.0);
        let solid = add("texture.solid", 0.0);
        let blend = add(BLEND, 0.0);
        let s = |node, port| weavecraft_graph::Socket { node, port };
        d.graph.connect(weavecraft_graph::Edge { from: s(solid, 0), to: s(high, 2) }).unwrap();
        d.graph.connect(weavecraft_graph::Edge { from: s(high, 0), to: s(blend, 1) }).unwrap();
        let l = layers(&d);
        assert_eq!(l.iter().map(|l| l.deck).collect::<Vec<_>>(), vec![high, low], "top of the editor first");
        assert!(l[0].clips[2].is_some() && l[0].clips[0].is_none());
        assert_eq!(l[0].blend, Some(blend));
        assert_eq!(l[1].blend, None);
    }
}
