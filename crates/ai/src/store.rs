//! Where model files live, and the one way they get there: a consented, SHA-256 checked download.
//!
//! Each model has its own folder under the store (`<store>/<card id>/`) holding exactly the files
//! its card lists, plus `consent.json` at the top with the user's agreements. Downloads go through
//! `craft_ai::fetch` (resumable, `.part` while in flight, verified, then renamed), the same code
//! the suite's local text models use.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use craft_ai_core::ConsentLedger;
use sha2::{Digest, Sha256};

use crate::card::{ModelCard, ModelFile};
use crate::consent;
use crate::error::AiError;
use crate::licence::LicenceBook;

/// The file the agreements are kept in.
const CONSENT_FILE: &str = "consent.json";
/// The environment variable that points the store somewhere else (CI, portable installs).
pub const STORE_ENV: &str = "WEAVECRAFT_MODELS";

/// Download progress, for a status line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Download {
    /// File `index` of `count` starts (or resumes).
    Started {
        index: usize,
        count: usize,
        total: u64,
    },
    Progress {
        done: u64,
        total: u64,
        bytes_per_sec: u64,
    },
    Verifying,
    /// Every file is on disk and verified.
    Done,
}

/// The folder models are kept in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelStore {
    dir: PathBuf,
    /// The settings file with the user's licence acceptances (restricted weights only).
    licences: Option<PathBuf>,
}

impl ModelStore {
    /// A store in `dir`, with licence acceptances in the app settings
    /// ([`LicenceBook::default_path`]).
    pub fn new(dir: impl Into<PathBuf>) -> ModelStore {
        ModelStore { dir: dir.into(), licences: LicenceBook::default_path() }
    }

    /// The same store with licence acceptances read from `path` (tests, portable installs).
    pub fn with_licences(mut self, path: impl Into<PathBuf>) -> ModelStore {
        self.licences = Some(path.into());
        self
    }

    /// The user's licence acceptances (none without a settings folder).
    pub fn licences(&self) -> LicenceBook {
        self.licences.as_deref().map(LicenceBook::load).unwrap_or_default()
    }

    /// Where acceptances are saved, for the app's consent dialog.
    pub fn licences_path(&self) -> Option<&Path> {
        self.licences.as_deref()
    }

    /// `$WEAVECRAFT_MODELS`, else `<data dir>/WeaveCraft/models`; `None` on a system without a
    /// data folder.
    pub fn default_dir() -> Option<PathBuf> {
        if let Some(d) = std::env::var_os(STORE_ENV).filter(|d| !d.is_empty()) {
            return Some(PathBuf::from(d));
        }
        dirs::data_dir().map(|d| d.join("WeaveCraft").join("models"))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The model's own folder.
    pub fn folder(&self, card: &ModelCard) -> PathBuf {
        self.dir.join(card.id)
    }

    fn path(&self, card: &ModelCard, file: &ModelFile) -> PathBuf {
        self.folder(card).join(file.name)
    }

    /// Whether every file is on disk at its listed size. The hash is checked when the files
    /// arrive and again by [`ModelStore::verified`] before a load.
    pub fn present(&self, card: &ModelCard) -> bool {
        card.files.iter().all(|f| fs::metadata(self.path(card, f)).is_ok_and(|m| m.is_file() && m.len() == f.bytes))
    }

    /// The model's files, after checking each one's size and SHA-256. A damaged file is reported,
    /// never loaded.
    pub fn verified(&self, card: &ModelCard) -> Result<Vec<PathBuf>, AiError> {
        let mut out = Vec::with_capacity(card.files.len());
        for f in card.files {
            let path = self.path(card, f);
            let len = fs::metadata(&path).map(|m| m.len()).map_err(|_| AiError::Missing { label: card.label.into() })?;
            if len != f.bytes {
                return Err(AiError::Missing { label: card.label.into() });
            }
            let got = sha256(&path).map_err(|e| AiError::Io(format!("{}: {e}", path.display())))?;
            if !got.eq_ignore_ascii_case(f.sha256) {
                return Err(AiError::Load { label: card.label.into(), why: format!("{} is damaged (its checksum does not match); download it again", f.name) });
            }
            out.push(path);
        }
        Ok(out)
    }

    /// The saved agreements (none when the file is missing or unreadable).
    pub fn ledger(&self) -> ConsentLedger {
        fs::read(self.dir.join(CONSENT_FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    fn save_ledger(&self, ledger: &ConsentLedger) -> Result<(), AiError> {
        fs::create_dir_all(&self.dir).map_err(|e| AiError::Io(format!("{}: {e}", self.dir.display())))?;
        let bytes = serde_json::to_vec_pretty(ledger).map_err(|e| AiError::Io(e.to_string()))?;
        let path = self.dir.join(CONSENT_FILE);
        craft_atomic::atomic_write(&path, &bytes).map_err(|e| AiError::Io(format!("{}: {e}", path.display())))
    }

    /// Whether the user must agree before `card` downloads.
    pub fn needs_consent(&self, card: &ModelCard) -> bool {
        consent::needs_consent(&self.ledger(), card)
    }

    /// Records the user's agreement to download `card`. Refused for a card that is not offered.
    pub fn agree(&self, card: &ModelCard) -> Result<(), AiError> {
        card.check()?;
        let mut ledger = self.ledger();
        if !consent::grant(&mut ledger, card) {
            return Err(AiError::Refused { label: card.label.into(), why: "its id cannot be recorded".into() });
        }
        self.save_ledger(&ledger)
    }

    /// Withdraws the agreement for `card` (its files stay until [`ModelStore::remove`]).
    pub fn withdraw(&self, card: &ModelCard) -> Result<(), AiError> {
        let mut ledger = self.ledger();
        consent::withdraw(&mut ledger, card);
        self.save_ledger(&ledger)
    }

    /// Downloads every missing file of `card`, then verifies them all. Refused without the user's
    /// agreement or for a card that is not offered. `keep_going` returning `false` cancels; a
    /// later call resumes.
    pub fn download(&self, card: &'static ModelCard, on: &dyn Fn(Download), keep_going: &dyn Fn() -> bool) -> Result<Vec<PathBuf>, AiError> {
        card.check()?;
        if !self.licences().allows(card) {
            return Err(AiError::LicenceNotAccepted { label: card.label.into(), licence: card.licence_label() });
        }
        if self.needs_consent(card) {
            return Err(AiError::NeedsConsent { label: card.label.into(), mb: card.megabytes(), licence: card.licence.into() });
        }
        let folder = self.folder(card);
        let count = card.files.len();
        for (index, f) in card.files.iter().enumerate() {
            if fs::metadata(self.path(card, f)).is_ok_and(|m| m.len() == f.bytes) {
                continue;
            }
            weavecraft_core::network::allowed("the model download").map_err(|why| AiError::Download { label: card.label.into(), why })?;
            let entry = craft_ai::ModelEntry {
                id: card.id,
                name: card.label,
                url: f.url,
                file: f.name,
                // Unused by the download itself (it serves the text models' tokenizer).
                tokenizer_url: "",
                sha256: Some(f.sha256),
                size_mb: f.bytes.div_ceil(1 << 20),
                min_ram_gb: 0.0,
                rec_ram_gb: 0.0,
                license: card.licence,
                quality: craft_ai::Quality::Small,
                // Unused by the download: it names the text engine that would load the file.
                arch: craft_ai::Arch::Llama,
                langs: "",
            };
            let progress = |e: &craft_ai::fetch::Event| match *e {
                craft_ai::fetch::Event::Started { total, .. } => on(Download::Started { index, count, total }),
                craft_ai::fetch::Event::Progress { done, total, bytes_per_sec } => on(Download::Progress { done, total, bytes_per_sec }),
                craft_ai::fetch::Event::Verifying => on(Download::Verifying),
                craft_ai::fetch::Event::Done { .. } => {}
            };
            craft_ai::fetch::download(&entry, &folder, progress, Some(keep_going)).map_err(|e| match e {
                craft_ai::AiError::Cancelled => AiError::Cancelled,
                other => AiError::Download { label: card.label.into(), why: other.to_string() },
            })?;
        }
        let files = self.verified(card)?;
        on(Download::Done);
        Ok(files)
    }

    /// Deletes the model's folder.
    pub fn remove(&self, card: &ModelCard) -> Result<(), AiError> {
        let folder = self.folder(card);
        match fs::remove_dir_all(&folder) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(AiError::Io(format!("{}: {e}", folder.display()))),
        }
    }
}

/// The lowercase hex SHA-256 of a file.
pub fn sha256(path: &Path) -> std::io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(buf.get(..n).unwrap_or_default());
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card::{DEPTH_SMALL, Terms};

    #[test]
    fn agreement_is_saved_and_withdrawn() {
        let dir = tempfile::tempdir().unwrap();
        let store = ModelStore::new(dir.path());
        assert!(store.needs_consent(&DEPTH_SMALL));
        store.agree(&DEPTH_SMALL).unwrap();
        assert!(!ModelStore::new(dir.path()).needs_consent(&DEPTH_SMALL), "the agreement survives a restart");
        store.withdraw(&DEPTH_SMALL).unwrap();
        assert!(store.needs_consent(&DEPTH_SMALL));
    }

    #[test]
    fn nothing_downloads_without_agreement() {
        let dir = tempfile::tempdir().unwrap();
        let store = ModelStore::new(dir.path());
        let r = store.download(&DEPTH_SMALL, &|_| {}, &|| true);
        assert!(matches!(r, Err(AiError::NeedsConsent { .. })), "{r:?}");
        assert!(!store.folder(&DEPTH_SMALL).exists(), "nothing was written");
    }

    #[test]
    fn a_restricted_model_downloads_only_after_its_licence_is_accepted() {
        static NC: ModelCard = ModelCard {
            id: "nc-test",
            licence: "CC-BY-NC-4.0",
            licence_url: "https://creativecommons.org/licenses/by-nc/4.0/",
            terms: Terms::NonCommercial,
            restrictions: "non-commercial use only",
            ..DEPTH_SMALL
        };
        let dir = tempfile::tempdir().unwrap();
        let book = dir.path().join("settings").join("licences.json");
        let store = ModelStore::new(dir.path().join("models")).with_licences(&book);
        // Agreeing to the download is not accepting the licence.
        store.agree(&NC).unwrap();
        let r = store.download(&NC, &|_| {}, &|| true);
        assert!(matches!(r, Err(AiError::LicenceNotAccepted { .. })), "{r:?}");
        assert!(!store.folder(&NC).exists(), "nothing was written");
        let mut b = store.licences();
        b.accept(&NC, "tester");
        b.save(&book).unwrap();
        assert!(store.licences().allows(&NC));
        // A gated card is never offered at all.
        static GATED: ModelCard = ModelCard { terms: Terms::Gated, ..NC };
        assert!(store.agree(&GATED).is_err());
    }

    #[test]
    fn a_damaged_file_is_not_loaded() {
        static FILES: &[ModelFile] = &[ModelFile {
            name: "w.bin",
            url: "https://example.com/w.bin",
            sha256: "0000000000000000000000000000000000000000000000000000000000000000",
            bytes: 4,
        }];
        static CARD: ModelCard = ModelCard { id: "tiny", files: FILES, ..DEPTH_SMALL };
        let dir = tempfile::tempdir().unwrap();
        let store = ModelStore::new(dir.path());
        assert!(!store.present(&CARD));
        assert!(matches!(store.verified(&CARD), Err(AiError::Missing { .. })));
        fs::create_dir_all(store.folder(&CARD)).unwrap();
        fs::write(store.folder(&CARD).join("w.bin"), b"abcd").unwrap();
        assert!(store.present(&CARD));
        assert!(matches!(store.verified(&CARD), Err(AiError::Load { .. })));
    }

    #[test]
    fn a_garbled_ledger_reads_as_no_agreement() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(CONSENT_FILE), b"{not json").unwrap();
        assert!(ModelStore::new(dir.path()).needs_consent(&DEPTH_SMALL));
    }

    #[test]
    fn hashes_files() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x");
        fs::write(&p, b"abc").unwrap();
        assert_eq!(sha256(&p).unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
