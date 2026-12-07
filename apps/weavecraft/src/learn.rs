//! The Learn panel: a tip for the start, step-by-step tutorials that watch what you do in the app
//! and tick each step off, the example documents (the templates), the user guide by section and a
//! help page for every node type, all searchable. The Inspector's Help button opens the selected
//! node's page here. The tutorials take the place of videos: the app ships no video.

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
    /// The tutorial being followed, and how many of its steps were done when last looked at.
    pub tutorial: Option<usize>,
    pub done: usize,
}

/// One step of a tutorial: what to do, and how the app knows it is done.
pub struct Step {
    pub text: &'static str,
    pub done: fn(&WeaveApp) -> bool,
}

/// A tutorial: steps followed in the running app.
pub struct Tutorial {
    pub title: &'static str,
    pub about: &'static str,
    pub steps: &'static [Step],
}

fn has(app: &WeaveApp, kind: &str) -> Option<weavecraft_graph::NodeId> {
    app.session.document().graph.all_nodes().into_iter().find(|n| n.kind == kind).map(|n| n.id)
}

fn wired(app: &WeaveApp, from: &str, to: &str) -> bool {
    let g = &app.session.document().graph;
    let kind = |id| g.node(id).map(|n| n.kind.clone()).unwrap_or_default();
    g.edges().iter().any(|e| kind(e.from.node) == from && kind(e.to.node) == to)
}

/// The tutorials, in the order they build on each other.
pub const TUTORIALS: &[Tutorial] = &[
    Tutorial {
        title: "Make a first sound",
        about: "An oscillator into the audio output, playing.",
        steps: &[
            Step {
                text: "Add an Oscillator: press Shift+A over the graph and type its name, or pick it in the Browser.",
                done: |a| has(a, "audio.osc").is_some(),
            },
            Step { text: "Add an Audio Out node the same way.", done: |a| has(a, "audio.out").is_some() },
            Step { text: "Wire the Oscillator's out to the Audio Out's input: click one port, then the other.", done: |a| wired(a, "audio.osc", "audio.out") },
            Step { text: "Press Space (or Play) to run the graph.", done: |a| a.playing },
        ],
    },
    Tutorial {
        title: "Play a parameter live",
        about: "A large control, a parameter on the beat, and the control app view.",
        steps: &[
            Step {
                text: "Select a node, right-click one of its numbers in the Inspector and choose Add to Perform.",
                done: |a| !a.session.document().extras.perform.is_empty(),
            },
            Step {
                text: "Make a number follow the beat: its mode button, then Follow, then The beat.",
                done: |a| a.session.document().extras.links.iter().any(|l| matches!(l.source, weavecraft_graph::LinkSource::Beat { .. })),
            },
            Step { text: "Press F11 to see the document as a control app; F11 again comes back.", done: |a| a.session.document().extras.app_mode },
        ],
    },
    Tutorial {
        title: "Build a show with cues",
        about: "Snapshots, cues that recall them, and going through the list.",
        steps: &[
            Step { text: "Save a snapshot of every parameter on the Morph Pad.", done: |a| !a.session.document().extras.snapshots.is_empty() },
            Step { text: "Change a parameter, then Save State as Cue in the Cue List.", done: |a| !a.session.document().extras.cues.is_empty() },
            Step { text: "Add a second cue the same way.", done: |a| a.session.document().extras.cues.len() >= 2 },
            Step { text: "Go through the cues: point at the Cue List and press G (B goes back).", done: |a| a.session.document().extras.cue_at.is_some() },
        ],
    },
];

/// How many steps of tutorial `t`, in order, are done.
pub fn progress(app: &WeaveApp, t: &Tutorial) -> usize {
    t.steps.iter().take_while(|s| (s.done)(app)).count()
}

/// The user guide, built in.
const GUIDE: &str = include_str!("../../../docs/user-guide.md");

/// The guide's sections: (heading, text), one per `##` or `###` heading.
pub fn guide_sections() -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in GUIDE.lines() {
        if let Some(h) = line.strip_prefix("### ").or_else(|| line.strip_prefix("## ")) {
            out.push((h.trim().to_string(), String::new()));
        } else if let Some((_, body)) = out.last_mut() {
            // pictures are not shown here, and the marks around words are dropped
            if line.trim_start().starts_with("![") {
                continue;
            }
            body.push_str(&line.replace("**", "").replace('`', ""));
            body.push('\n');
        }
    }
    out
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
    tutorial_box(app, ui);
    let mut open_template = None;
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        ui.label(egui::RichText::new(tl!("Tutorials")).strong().color(pal.text));
        for (k, t) in TUTORIALS.iter().enumerate() {
            if ui.button(tlf!("Start Tutorial {name}", name = tl!(t.title))).clicked() {
                app.ui.learn.tutorial = Some(k);
                app.ui.learn.done = progress(app, t);
            }
            ui.add(egui::Label::new(egui::RichText::new(tl!(t.about)).color(pal.weak)).wrap());
        }
        ui.add_space(8.0);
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
        ui.add_space(8.0);
        ui.label(egui::RichText::new(tl!("User guide")).strong().color(pal.text));
        let words: Vec<String> = needle.to_lowercase().split_whitespace().map(str::to_string).collect();
        let mut sections = 0usize;
        for (title, body) in guide_sections() {
            let hay = format!("{title} {body}").to_lowercase();
            if !words.iter().all(|w| hay.contains(w)) {
                continue;
            }
            sections += 1;
            if sections > 60 {
                ui.label(egui::RichText::new(tl!("More sections match: type more words.")).color(pal.weak));
                break;
            }
            egui::CollapsingHeader::new(tlf!("Guide: {section}", section = title)).id_salt(("learn-guide", title.as_str())).show(ui, |ui| {
                ui.add(egui::Label::new(egui::RichText::new(body.trim()).color(pal.text)).wrap());
            });
        }
    });
    // the page asked for is opened once; then it folds like any other
    app.ui.learn.topic = None;
    if let Some(id) = open_template {
        let ctx = ui.ctx().clone();
        app.guarded(&ctx, crate::state::Pending::Template(id.to_string()));
    }
}

/// The tutorial being followed: its steps, each marked Done, Now or still to come (in words, not
/// colour alone); a step newly done is said in the status bar.
fn tutorial_box(app: &mut WeaveApp, ui: &mut Ui) {
    let Some(t) = app.ui.learn.tutorial.and_then(|k| TUTORIALS.get(k)) else { return };
    let pal = app.theme.palette(app.light);
    let done = progress(app, t);
    if done > app.ui.learn.done {
        app.status =
            if done >= t.steps.len() { tlf!("Tutorial {name} finished", name = tl!(t.title)) } else { tlf!("Tutorial step {number} done", number = done) };
    }
    app.ui.learn.done = done;
    let mut stop = false;
    egui::Frame::new().fill(pal.raised).corner_radius(egui::CornerRadius::same(6)).inner_margin(egui::Margin::same(8)).show(ui, |ui| {
        ui.label(egui::RichText::new(tl!(t.title)).strong().color(pal.accent));
        for (k, s) in t.steps.iter().enumerate() {
            let mark = if k < done {
                tl!("Done")
            } else if k == done {
                tl!("Now")
            } else {
                tl!("Next")
            };
            let color = if k == done { pal.text } else { pal.weak };
            ui.add(egui::Label::new(egui::RichText::new(format!("{} {}. {}", mark, k + 1, tl!(s.text))).color(color)).wrap());
        }
        if done >= t.steps.len() {
            ui.label(egui::RichText::new(tl!("Every step is done.")).color(pal.text));
        }
        stop = ui.button(tl!("Stop Tutorial")).clicked();
    });
    if stop {
        app.ui.learn.tutorial = None;
    }
    ui.add_space(6.0);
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
