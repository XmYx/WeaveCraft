//! The user's acceptance of restricted weight licences, one record per model, kept in the app's
//! settings (never in documents).
//!
//! A restricted model (non-commercial, research-only, OpenRAIL use restrictions, community or
//! custom terms: [`ModelCard::restricted`]) downloads only after its licence is accepted here.
//! Each record says which model, which licence and which version of it (the licence plus the
//! publisher's pinned revision), who accepted it and when. A card whose licence or revision
//! changes needs a fresh acceptance. Only the app's own consent dialog calls [`LicenceBook::accept`];
//! the CLI and MCP may list restricted models but never accept a licence for the user.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::card::ModelCard;
use crate::error::AiError;

/// The environment variable that moves the settings folder (tests, portable installs).
pub const SETTINGS_ENV: &str = "WEAVECRAFT_SETTINGS";
const FILE: &str = "model-licences.json";
/// The most records the book keeps; older files with more are cut.
const MAX_RECORDS: usize = 4096;

/// One acceptance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Acceptance {
    pub model: String,
    pub licence: String,
    /// The licence and the publisher's pinned revision it was shown for.
    pub version: String,
    /// The account that accepted it (the operating-system user name).
    pub accepted_by: String,
    /// RFC 3339, UTC.
    pub accepted_at: String,
}

/// The version string an acceptance is tied to.
pub fn version(card: &ModelCard) -> String {
    format!("{} @ {}", card.licence, card.source)
}

/// The book of acceptances, read from and saved to one settings file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LicenceBook {
    #[serde(default)]
    pub records: Vec<Acceptance>,
}

impl LicenceBook {
    /// `$WEAVECRAFT_SETTINGS/model-licences.json`, else the config folder's
    /// `WeaveCraft/model-licences.json`; `None` without a config folder.
    pub fn default_path() -> Option<PathBuf> {
        if let Some(d) = std::env::var_os(SETTINGS_ENV).filter(|d| !d.is_empty()) {
            return Some(PathBuf::from(d).join(FILE));
        }
        dirs::config_dir().map(|d| d.join("WeaveCraft").join(FILE))
    }

    /// The book at `path`; empty when the file is missing or unreadable (nothing accepted).
    pub fn load(path: &Path) -> LicenceBook {
        let mut book: LicenceBook = fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        book.records.truncate(MAX_RECORDS);
        book
    }

    /// Saves atomically.
    pub fn save(&self, path: &Path) -> Result<(), AiError> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|e| AiError::Io(format!("{}: {e}", dir.display())))?;
        }
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| AiError::Io(e.to_string()))?;
        craft_atomic::atomic_write(path, &bytes).map_err(|e| AiError::Io(format!("{}: {e}", path.display())))
    }

    /// The acceptance that covers `card` as it is now, if any.
    pub fn accepted(&self, card: &ModelCard) -> Option<&Acceptance> {
        let v = version(card);
        self.records.iter().find(|r| r.model == card.id && r.version == v)
    }

    /// Whether `card` may download as far as its licence goes: open, or restricted and accepted.
    pub fn allows(&self, card: &ModelCard) -> bool {
        !card.restricted() || self.accepted(card).is_some()
    }

    /// Records that `who` accepted `card`'s licence now. For the app's consent dialog only.
    pub fn accept(&mut self, card: &ModelCard, who: &str) {
        self.records.retain(|r| r.model != card.id);
        let who: String = who.chars().filter(|c| !c.is_control()).take(128).collect();
        self.records.push(Acceptance {
            model: card.id.into(),
            licence: card.licence.into(),
            version: version(card),
            accepted_by: if who.trim().is_empty() { "unknown".into() } else { who },
            accepted_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        });
    }

    /// Withdraws the acceptance for `card`.
    pub fn withdraw(&mut self, card: &ModelCard) {
        self.records.retain(|r| r.model != card.id);
    }
}

/// The operating-system user name, for [`Acceptance::accepted_by`].
pub fn current_user() -> String {
    std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card::{DEPTH_SMALL, Terms};

    const NC: ModelCard = ModelCard {
        id: "nc-model",
        licence: "CC-BY-NC-4.0",
        licence_url: "https://creativecommons.org/licenses/by-nc/4.0/",
        terms: Terms::NonCommercial,
        restrictions: "non-commercial use only",
        ..DEPTH_SMALL
    };

    #[test]
    fn a_restricted_model_needs_its_licence_accepted_and_the_record_survives() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s").join(FILE);
        let mut book = LicenceBook::load(&path);
        assert!(book.allows(&DEPTH_SMALL), "open models need no acceptance");
        assert!(!book.allows(&NC));
        book.accept(&NC, "someone");
        book.save(&path).unwrap();
        let again = LicenceBook::load(&path);
        let a = again.accepted(&NC).unwrap();
        assert_eq!(a.accepted_by, "someone");
        assert!(chrono::DateTime::parse_from_rfc3339(&a.accepted_at).is_ok());
        assert!(again.allows(&NC));
        let mut again = again;
        again.withdraw(&NC);
        assert!(!again.allows(&NC));
    }

    #[test]
    fn a_changed_licence_or_revision_asks_again() {
        let mut book = LicenceBook::default();
        book.accept(&NC, "someone");
        let moved = ModelCard { source: "https://example.com/other-revision", ..NC };
        assert!(!book.allows(&moved));
        let relicensed = ModelCard { licence: "CC-BY-NC-SA-4.0", ..NC };
        assert!(!book.allows(&relicensed));
    }

    #[test]
    fn a_garbled_book_accepts_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        fs::write(&path, b"[[[").unwrap();
        assert!(!LicenceBook::load(&path).allows(&NC));
    }
}
