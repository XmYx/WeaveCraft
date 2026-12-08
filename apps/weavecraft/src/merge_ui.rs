//! The Merge panel: a three-way merge of `.weave` files from version control, in the app. Pick
//! the common base, ours and theirs; **Merge** joins them node by node and wire by wire
//! (`weavecraft_format::merge`) and lists what conflicted (ours was kept there); **Open result**
//! opens the merged document unsaved, to look at and save. **Set up git** makes a working copy
//! merge `.weave` files this way by itself (`.gitattributes` and the driver in `.git/config`).

use std::path::PathBuf;

use egui::Ui;
use weavecraft_engine::Session;
use weavecraft_format::merge::{Merged, install_driver, merge};

use crate::app::WeaveApp;

/// What the Merge panel keeps.
#[derive(Default)]
pub struct MergeUi {
    pub base: String,
    pub ours: String,
    pub theirs: String,
    pub repo: String,
    pub result: Option<Merged>,
}

/// Merges the three files named in the panel.
pub fn run(app: &mut WeaveApp) -> Result<(), String> {
    let m = &app.ui.merge;
    let load = |p: &str| {
        let p = PathBuf::from(p.trim());
        weavecraft_format::load(&p).map_err(|e| format!("{}: {e}", p.display()))
    };
    let (base, ours, theirs) = (load(&m.base)?, load(&m.ours)?, load(&m.theirs)?);
    app.ui.merge.result = Some(merge(&base, &ours, &theirs));
    Ok(())
}

/// Opens the merged document, unsaved.
pub fn open_result(app: &mut WeaveApp) {
    let Some(m) = app.ui.merge.result.clone() else { return };
    match Session::from_document(m.doc) {
        Ok(s) => {
            app.workspace = s.document().workspace;
            app.session = s;
            app.rewind();
            app.selected = None;
            app.status = tl!("The merged document is open; save it to keep it").to_string();
        }
        Err(e) => app.status = e.to_string(),
    }
}

pub fn show(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    if app.ui.merge.repo.is_empty()
        && let Some(dir) = app.session.path().and_then(std::path::Path::parent)
    {
        app.ui.merge.repo = dir.display().to_string();
    }
    egui::Grid::new("merge-files").num_columns(2).show(ui, |ui| {
        let m = &mut app.ui.merge;
        for (label, field) in [(tl!("Base"), &mut m.base), (tl!("Ours"), &mut m.ours), (tl!("Theirs"), &mut m.theirs)] {
            let l = ui.label(label);
            ui.add(egui::TextEdit::singleline(field).desired_width(320.0).hint_text(tl!("Path of a .weave file"))).labelled_by(l.id);
            ui.end_row();
        }
    });
    ui.horizontal(|ui| {
        if ui.button(tl!("Merge files")).clicked() {
            match run(app) {
                Ok(()) => {
                    let n = app.ui.merge.result.as_ref().map_or(0, |m| m.conflicts.len());
                    app.status = if n == 0 {
                        tl!("Merged with no conflicts").to_string()
                    } else {
                        tlf!("Merged with {count} conflicts; ours was kept there", count = n)
                    };
                }
                Err(e) => app.status = tlf!("Cannot merge: {error}", error = e),
            }
        }
        if ui.add_enabled(app.ui.merge.result.is_some(), egui::Button::new(tl!("Open result"))).clicked() {
            open_result(app);
        }
    });
    if let Some(m) = &app.ui.merge.result {
        ui.label(tlf!("{nodes} nodes, {wires} wires", nodes = m.doc.graph.node_count(), wires = m.doc.graph.edges().len()));
        if m.conflicts.is_empty() {
            ui.label(egui::RichText::new(tl!("No conflicts.")).color(pal.weak));
        }
        for c in &m.conflicts {
            ui.label(egui::RichText::new(c).color(pal.warn));
        }
    }
    ui.separator();
    ui.horizontal_wrapped(|ui| {
        let l = ui.label(tl!("Working copy"));
        ui.add(egui::TextEdit::singleline(&mut app.ui.merge.repo).desired_width(240.0)).labelled_by(l.id);
        if ui.button(tl!("Set up git")).on_hover_text(tl!("Make git merge .weave files node by node in this working copy")).clicked() {
            let repo = PathBuf::from(app.ui.merge.repo.trim());
            let cli = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("weavecraft-cli")))
                .map_or_else(|| "weavecraft-cli".into(), |p| p.display().to_string());
            app.status = match install_driver(&repo, &format!("{cli} merge %O %A %B")) {
                Ok(w) if w.is_empty() => tl!("This working copy was already set up").to_string(),
                Ok(w) => tlf!("Set up: {files}", files = w.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")),
                Err(e) => e,
            };
        }
    });
}
