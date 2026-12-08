//! **Browse…** beside every typed path: the system's file panel through craft-host's file service
//! (`craft_dialogs::service`), so a path can be picked instead of typed. The field stays: a typed
//! or pasted path works as before.
//!
//! The service is installed in the Host once ([`service`]); its panels live on the main thread
//! and are shown at the end of each frame by [`pump`] (on macOS Open is a free-standing panel,
//! elsewhere every panel is owned by the window). A button keeps its ticket in egui's memory and
//! fills its field when the answer comes, on a later frame; a cancelled panel changes nothing.

use std::cell::RefCell;
use std::path::Path;
use std::sync::Arc;

use craft_dialogs::service::{FilePanels, FileService};
use craft_host::{Files, PickId, PickRequest, Picked, Wake};
use egui::Ui;

/// What a Browse button asks the panel for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    /// An existing file.
    Open,
    /// An existing folder.
    Folder,
    /// A file to write (new or existing).
    Save,
}

thread_local! {
    /// The native panels: not `Send`, so they stay on the thread that draws the window.
    static PANELS: RefCell<Option<FilePanels>> = const { RefCell::new(None) };
}

/// The file service for the Host; its panels are kept for [`pump`] on this thread.
pub fn service() -> Arc<dyn Files> {
    let (service, panels) = FileService::new(Wake::none());
    PANELS.with(|p| *p.borrow_mut() = Some(panels));
    Arc::new(service)
}

/// Shows the next queued panel and collects answers; once per frame, after the window's UI.
pub fn pump(frame: &eframe::Frame) {
    PANELS.with(|p| {
        if let Some(panels) = p.borrow_mut().as_mut() {
            panels.pump(Some(frame));
        }
    });
}

/// The request for `pick`, starting beside the path already typed.
pub fn request(pick: Pick, purpose: &str, current: &str) -> PickRequest {
    let mut r = match pick {
        Pick::Open => PickRequest::open(purpose),
        Pick::Folder => PickRequest::folder(purpose),
        Pick::Save => PickRequest::save(purpose),
    };
    let current = Path::new(current.trim());
    let folder = if pick == Pick::Folder && current.is_dir() { Some(current) } else { current.parent() };
    if let Some(dir) = folder.filter(|d| !d.as_os_str().is_empty() && d.is_dir()) {
        r = r.directory(dir);
    }
    if pick == Pick::Save
        && let Some(name) = current.file_name().and_then(|n| n.to_str())
    {
        r = r.file_name(name);
    }
    r
}

/// The path an answer carries; `None` for a cancelled panel.
pub fn answered(picked: Picked) -> Option<String> {
    match picked {
        Picked::Paths(paths) => paths.into_iter().next().map(|p| p.display().to_string()),
        Picked::Saved { path, .. } => Some(path.display().to_string()),
        _ => None,
    }
}

/// A **Browse…** button that fills `value` with the path picked in the system's panel. `salt`
/// tells buttons in the same place apart. Returns whether `value` was filled this frame.
pub fn button(ui: &mut Ui, salt: &str, pick: Pick, value: &mut String) -> bool {
    let mem = ui.scope_id().with(("weavecraft-browse", salt));
    let host = crate::framework::host();
    let files = host.files();
    let mut filled = false;
    if let Some(ticket) = ui.data(|d| d.get_temp::<u64>(mem))
        && let Some(picked) = files.take_answer(PickId(ticket))
    {
        ui.data_mut(|d| d.remove::<u64>(mem));
        if let Some(path) = answered(picked) {
            *value = path;
            filled = true;
        }
    }
    let waiting = ui.data(|d| d.get_temp::<u64>(mem)).is_some();
    let about = match pick {
        Pick::Open => tl!("Choose the file in the system's file panel"),
        Pick::Folder => tl!("Choose the folder in the system's file panel"),
        Pick::Save => tl!("Choose where to write in the system's file panel"),
    };
    if ui.add_enabled(!waiting, egui::Button::new(tl!("Browse…"))).on_hover_text(about).clicked() {
        let id = files.pick(request(pick, salt, value));
        ui.data_mut(|d| d.insert_temp(mem, id.0));
    }
    if waiting {
        // the answer comes on a later frame
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
    }
    filled
}

/// A label, the typed path and its **Browse…** button on one row.
pub fn path_row(ui: &mut Ui, label: &str, hint: &str, value: &mut String, pick: Pick) {
    let l = ui.label(label).id;
    // narrower than a field alone, so the row with its button keeps the width it had
    ui.add(egui::TextEdit::singleline(value).hint_text(hint).desired_width(110.0)).labelled_by(l);
    button(ui, label, pick, value);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_starts_beside_the_typed_path() {
        let dir = std::env::temp_dir();
        let file = dir.join("weavecraft-browse-test.wav");
        let r = request(Pick::Save, "export", &file.display().to_string());
        assert_eq!(r.directory.as_deref(), Some(dir.as_path()));
        assert_eq!(r.file_name.as_deref(), Some("weavecraft-browse-test.wav"));
        let r = request(Pick::Folder, "folder", &dir.display().to_string());
        assert_eq!(r.directory.as_deref(), Some(dir.as_path()));
        // nothing typed, or a folder that is not there: the panel starts where it remembers
        assert!(request(Pick::Open, "open", "").directory.is_none());
        assert!(request(Pick::Open, "open", "/no/such/folder/x.wav").directory.is_none());
    }

    #[test]
    fn a_cancelled_panel_fills_nothing() {
        assert_eq!(answered(Picked::Cancelled), None);
        assert_eq!(answered(Picked::Paths(vec!["/a/b.wav".into()])).as_deref(), Some("/a/b.wav"));
        assert_eq!(answered(Picked::Saved { path: "/a/c.weave".into(), file_type: None }).as_deref(), Some("/a/c.weave"));
    }
}
