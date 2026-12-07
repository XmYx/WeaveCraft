//! The Export panel: the open document taken to other hosts (`weavecraft_media::export`). An
//! **Embed Kit** runs the graph inside another program (from Rust, or any language through
//! `weavecraft-cli host`); a **Device Bundle** runs it headless on a small Linux machine; a **Web
//! Page** plays a rendered loop of it in a browser. Plug-in export is not offered: it would need
//! a C interface, which needs `unsafe` code.

use std::path::PathBuf;

use egui::Ui;

use crate::app::WeaveApp;

/// What the Export panel keeps.
pub struct ExportUi {
    pub dir: String,
    pub seconds: f64,
}

impl Default for ExportUi {
    fn default() -> Self {
        ExportUi { dir: std::env::temp_dir().join("weavecraft-export").display().to_string(), seconds: 8.0 }
    }
}

/// The three exports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Embed,
    Device,
    Web,
}

/// Exports the open document; returns the files written.
pub fn export(app: &WeaveApp, kind: Kind) -> Result<Vec<PathBuf>, String> {
    let doc = app.session.document();
    let dir = PathBuf::from(app.ui.export.dir.trim());
    if dir.as_os_str().is_empty() {
        return Err(tl!("Choose a folder to export to").to_string());
    }
    let base = app.session.path().and_then(std::path::Path::parent).map(std::path::Path::to_path_buf).unwrap_or_default();
    match kind {
        Kind::Embed => weavecraft_media::export::embed_kit(doc, &dir),
        Kind::Device => weavecraft_media::export::device_bundle(doc, &base, &dir),
        Kind::Web => weavecraft_media::export::web_page(doc, &dir, app.ui.export.seconds),
    }
}

pub fn show(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    ui.horizontal_wrapped(|ui| {
        let l = ui.label(tl!("Folder"));
        ui.add(egui::TextEdit::singleline(&mut app.ui.export.dir).desired_width(260.0)).labelled_by(l.id);
    });
    let mut go = None;
    ui.horizontal_wrapped(|ui| {
        if ui.button(tl!("Embed Kit")).on_hover_text(tl!("The document, its parameters and how to run it inside another program")).clicked() {
            go = Some(Kind::Embed);
        }
        if ui.button(tl!("Device Bundle")).on_hover_text(tl!("The document and its media with a launcher and a service, for a small Linux machine")).clicked() {
            go = Some(Kind::Device);
        }
        if ui.button(tl!("Web Page")).on_hover_text(tl!("A page with no script that plays a rendered loop")).clicked() {
            go = Some(Kind::Web);
        }
        ui.add(egui::DragValue::new(&mut app.ui.export.seconds).range(0.5..=120.0).speed(0.1).suffix(" s"))
            .on_hover_text(tl!("How long the web page's loop is"));
    });
    if let Some(kind) = go {
        app.status = match export(app, kind) {
            Ok(files) => tlf!("Exported {count} files to {folder}", count = files.len(), folder = app.ui.export.dir),
            Err(e) => tlf!("Export did not finish: {error}", error = e),
        };
    }
    ui.label(
        egui::RichText::new(tl!("Plug-in formats are not offered: a plug-in needs a C interface, which needs unsafe code this app does not use."))
            .color(pal.weak),
    );
}
