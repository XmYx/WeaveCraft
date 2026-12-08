//! What a document keeps beside itself: on every save of `song.weave` the Spectral recording
//! (with its layers), the Notes clip with its note edits, and the Splat workspace's scene are
//! written into `song.weave-data/` next to it, and they come back when the document opens.
//! Package Project carries the folder. Each part writes only when it has something and removes
//! its own stale files otherwise, so a document that keeps nothing gets no folder.

use std::path::Path;

use crate::app::WeaveApp;

impl WeaveApp {
    /// Writes the kept parts for the document saved at `doc`; the problems, in words (the
    /// document itself is saved either way).
    pub fn save_kept(&self, doc: &Path) -> Vec<String> {
        let dir = weavecraft_media::package::kept_folder(doc);
        let parts: [(&str, Result<(), String>); 3] = [
            (tl!("the Spectral recording"), self.spectral.save_kept(&dir)),
            (tl!("the Notes clip"), self.clip.save_kept(&dir)),
            (tl!("the splat scene"), self.splat.save_kept(&dir)),
        ];
        parts.into_iter().filter_map(|(what, r)| r.err().map(|e| tlf!("{part} was not kept: {error}", part = what, error = e))).collect()
    }

    /// Reads the kept parts of the document at `doc`; what came back and the problems, in words.
    pub fn load_kept(&mut self, doc: &Path) -> (Vec<String>, Vec<String>) {
        let dir = weavecraft_media::package::kept_folder(doc);
        if !dir.is_dir() {
            return (Vec::new(), Vec::new());
        }
        let parts: [(&str, Result<bool, String>); 3] = [
            (tl!("the Spectral recording"), self.spectral.load_kept(&dir)),
            (tl!("the Notes clip"), self.clip.load_kept(&dir)),
            (tl!("the splat scene"), self.splat.load_kept(&dir)),
        ];
        let mut back = Vec::new();
        let mut problems = Vec::new();
        for (what, r) in parts {
            match r {
                Ok(true) => back.push(what.to_string()),
                Ok(false) => {}
                Err(e) => problems.push(tlf!("{part} could not be read: {error}", part = what, error = e)),
            }
        }
        (back, problems)
    }

    /// After a save to `doc`: writes the kept parts and adds any problem to the status bar.
    pub(crate) fn after_save(&mut self, doc: &Path) {
        let problems = self.save_kept(doc);
        if !problems.is_empty() {
            self.status = format!("{} · {}", self.status, problems.join(" · "));
        }
    }

    /// After opening `doc`: reads the kept parts and says what came back.
    pub(crate) fn after_open(&mut self, doc: &Path) {
        let (back, problems) = self.load_kept(doc);
        if !back.is_empty() {
            self.status = tlf!("{status}, with {parts}", status = self.status, parts = back.join(", "));
        }
        if !problems.is_empty() {
            self.status = format!("{} · {}", self.status, problems.join(" · "));
        }
    }
}
