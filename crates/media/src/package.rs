//! Package a project with its media for another machine: one zip holding `project.weave`, the
//! media it uses under `media/`, and a `manifest.json`. Media paths inside the packaged document
//! are rewritten to be relative to it, so unpacking anywhere and opening `project.weave` finds
//! everything. Reading a package never writes outside the target folder.

use std::path::{Path, PathBuf};

use craft_zip::{Archive, Compression, Limits, Writer};
use serde_json::json;
use weavecraft_graph::{Document, MediaKind};

use crate::models;

/// The most a package may hold, packed or unpacked, in bytes.
pub const MAX_BYTES: u64 = 512 << 20;
/// The most files in a package.
pub const MAX_FILES: usize = 100_000;
/// The document's name inside a package.
pub const PROJECT: &str = "project.weave";
/// The folder beside the document that keeps what the app saves with it (the Spectral recording,
/// the clip's edits, the splat scene): `song.weave` keeps `song.weave-data/`.
pub const KEPT_EXTENSION: &str = "weave-data";

/// The kept folder of the document at `doc`.
pub fn kept_folder(doc: &Path) -> PathBuf {
    doc.with_extension(KEPT_EXTENSION)
}

/// What a packaging run did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub files: usize,
    pub bytes: u64,
    /// Media references whose files could not be found; the package holds the path as it was.
    pub missing: Vec<String>,
}

fn safe(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '.' { c } else { '_' }).collect();
    let s = s.trim_matches('.').to_string();
    if s.is_empty() { "media".into() } else { s.chars().take(80).collect() }
}

fn resolve(base: &Path, path: &str) -> PathBuf {
    let p = Path::new(path);
    if p.is_absolute() { p.to_path_buf() } else { base.join(p) }
}

fn files_of(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .collect();
    v.sort();
    Ok(v)
}

/// Writes `out` (a `.zip`): the document, its media and a manifest. `base` is the folder relative
/// media paths are relative to (the document's own folder).
pub fn package(doc: &Document, base: &Path, out: &Path) -> Result<Report, String> {
    package_with(doc, base, out, None)
}

/// [`package`], also carrying the files of the document's kept folder ([`kept_folder`]), so the
/// unpacked `project.weave` opens with them.
pub fn package_with(doc: &Document, base: &Path, out: &Path, kept: Option<&Path>) -> Result<Report, String> {
    let mut doc = doc.clone();
    let mut zip = Writer::new();
    let mut report = Report::default();
    let mut manifest_media = Vec::new();
    let mut used: Vec<String> = Vec::new();
    for m in &mut doc.extras.media {
        let mut dir = safe(&m.name);
        while used.contains(&dir) {
            dir.push('_');
        }
        used.push(dir.clone());
        let src = resolve(base, &m.path);
        let files = match m.kind {
            MediaKind::Sequence => files_of(&src),
            MediaKind::File => {
                if src.is_file() {
                    Ok(vec![src.clone()])
                } else {
                    Err(String::new())
                }
            }
        };
        let Ok(files) = files else {
            report.missing.push(m.name.clone());
            continue;
        };
        for f in &files {
            let len = std::fs::metadata(f).map_err(|e| format!("{}: {e}", f.display()))?.len();
            report.bytes += len;
            report.files += 1;
            if report.bytes > MAX_BYTES || report.files > MAX_FILES {
                return Err(format!("the media is larger than a package may be ({} MiB, {MAX_FILES} files)", MAX_BYTES >> 20));
            }
            let bytes = std::fs::read(f).map_err(|e| format!("{}: {e}", f.display()))?;
            let name = safe(&f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
            zip.add(&format!("media/{dir}/{name}"), &bytes, Compression::Deflated).map_err(|e| e.to_string())?;
        }
        manifest_media.push(json!({"name": m.name, "kind": m.kind, "files": files.len()}));
        m.path = match m.kind {
            MediaKind::Sequence => format!("media/{dir}"),
            MediaKind::File => {
                format!("media/{dir}/{}", safe(&files.first().and_then(|f| f.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()))
            }
        };
    }
    let mut kept_files = 0usize;
    if let Some(kept) = kept.filter(|k| k.is_dir()) {
        let inside = kept_folder(Path::new(PROJECT));
        for f in files_of(kept)? {
            let len = std::fs::metadata(&f).map_err(|e| format!("{}: {e}", f.display()))?.len();
            report.bytes += len;
            report.files += 1;
            if report.bytes > MAX_BYTES || report.files > MAX_FILES {
                return Err(format!("the media is larger than a package may be ({} MiB, {MAX_FILES} files)", MAX_BYTES >> 20));
            }
            let bytes = std::fs::read(&f).map_err(|e| format!("{}: {e}", f.display()))?;
            let name = safe(&f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
            zip.add(&format!("{}/{name}", inside.display()), &bytes, Compression::Deflated).map_err(|e| e.to_string())?;
            kept_files += 1;
        }
    }
    let project = weavecraft_format::to_bytes(&doc).map_err(|e| e.to_string())?;
    let manifest = json!({
        "kept_files": kept_files,
        "format": "weavecraft-package",
        "version": 1,
        "title": doc.title,
        "document": PROJECT,
        "nodes": doc.graph.node_count(),
        "media": manifest_media,
        "missing_media": report.missing,
        "models": models::needs(&doc, weavecraft_ai::runtime()).iter().map(|n| n.card.id).collect::<Vec<_>>(),
    });
    zip.add("manifest.json", manifest.to_string().as_bytes(), Compression::Deflated).map_err(|e| e.to_string())?;
    zip.add(PROJECT, &project, Compression::Deflated).map_err(|e| e.to_string())?;
    let bytes = zip.finish().map_err(|e| e.to_string())?;
    craft_atomic::atomic_write(out, &bytes).map_err(|e| format!("{}: {e}", out.display()))?;
    report.files += 2;
    Ok(report)
}

/// Unpacks a package into `dir` and returns the path of its `project.weave`. Entries with
/// unsafe names are skipped; sizes are counted as they are read.
pub fn unpackage(zip: &Path, dir: &Path) -> Result<PathBuf, String> {
    let meta = std::fs::metadata(zip).map_err(|e| format!("{}: {e}", zip.display()))?;
    if meta.len() > MAX_BYTES {
        return Err("the package is larger than a package may be".into());
    }
    let bytes = std::fs::read(zip).map_err(|e| format!("{}: {e}", zip.display()))?;
    let mut a = Archive::open(&bytes, Limits { max_entries: MAX_FILES as u64 + 2, max_total_bytes: MAX_BYTES }).map_err(|e| e.to_string())?;
    let mut project = None;
    for i in 0..a.len() {
        let Some(name) = a.entry_name(i).map_err(|e| e.to_string())? else { continue };
        if a.entry_is_dir(i).map_err(|e| e.to_string())? == Some(true) || a.entry_is_symlink(i).map_err(|e| e.to_string())? == Some(true) {
            continue;
        }
        let Some(rel) = craft_zip::sanitize_path(&name) else { continue };
        let Some(data) = a.read_index(i, MAX_BYTES).map_err(|e| e.to_string())? else { continue };
        let target = dir.join(rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        craft_atomic::atomic_write(&target, &data).map_err(|e| format!("{}: {e}", target.display()))?;
        if rel == PROJECT {
            project = Some(target);
        }
    }
    let project = project.ok_or("the package has no project.weave")?;
    weavecraft_format::load(&project).map_err(|e| format!("the packaged document is damaged: {e}"))?;
    Ok(project)
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_graph::MediaRef;
    use weavecraft_nodes::demos::template;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("weavecraft-pkg-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn project(base: &Path) -> Document {
        std::fs::create_dir_all(base.join("shot")).unwrap();
        for i in 1..=3 {
            std::fs::write(base.join("shot").join(format!("f{i:03}.png")), vec![i as u8; 100]).unwrap();
        }
        std::fs::write(base.join("hit.wav"), b"RIFFdata").unwrap();
        let mut doc = template("foley").unwrap();
        doc.extras.media = vec![
            MediaRef { name: "shot".into(), path: "shot".into(), kind: MediaKind::Sequence },
            MediaRef { name: "hit".into(), path: base.join("hit.wav").display().to_string(), kind: MediaKind::File },
            MediaRef { name: "gone".into(), path: "nowhere.wav".into(), kind: MediaKind::File },
        ];
        doc
    }

    #[test]
    fn a_package_moves_to_another_machine_and_opens() {
        let a = dir("a");
        let b = dir("b");
        let doc = project(&a);
        let zip = a.join("p.zip");
        let r = package(&doc, &a, &zip).unwrap();
        assert_eq!(r.missing, vec!["gone".to_string()]);
        assert_eq!(r.files, 4 + 2);
        let proj = unpackage(&zip, &b).unwrap();
        assert_eq!(proj, b.join(PROJECT));
        let back = weavecraft_format::load(&proj).unwrap();
        assert_eq!(back.graph, doc.graph);
        let shot = back.extras.media.iter().find(|m| m.name == "shot").unwrap();
        assert!(resolve(&b, &shot.path).join("f002.png").is_file(), "{shot:?}");
        let hit = back.extras.media.iter().find(|m| m.name == "hit").unwrap();
        assert_eq!(std::fs::read(resolve(&b, &hit.path)).unwrap(), b"RIFFdata");
        assert!(b.join("manifest.json").is_file());
        let _ = (std::fs::remove_dir_all(&a), std::fs::remove_dir_all(&b));
    }

    #[test]
    fn the_kept_folder_travels_with_the_package() {
        let a = dir("kept-a");
        let b = dir("kept-b");
        let doc = project(&a);
        let kept = kept_folder(&a.join("song.weave"));
        std::fs::create_dir_all(&kept).unwrap();
        std::fs::write(kept.join("spectral-recording.wav"), b"RIFFkept").unwrap();
        let zip = a.join("k.zip");
        let with = package_with(&doc, &a, &zip, Some(&kept)).unwrap();
        let without = package(&doc, &a, &a.join("n.zip")).unwrap();
        assert!(with.files > without.files);
        let proj = unpackage(&zip, &b).unwrap();
        assert_eq!(std::fs::read(kept_folder(&proj).join("spectral-recording.wav")).unwrap(), b"RIFFkept");
        let _ = (std::fs::remove_dir_all(&a), std::fs::remove_dir_all(&b));
    }

    #[test]
    fn a_hostile_package_cannot_write_outside_the_folder() {
        let a = dir("evil");
        let out = a.join("out");
        let mut w = Writer::new();
        // the writer may refuse these names; the reader must skip them either way
        let _ = w.add("../escape.txt", b"x", Compression::Stored);
        let _ = w.add("/abs.txt", b"y", Compression::Stored);
        w.add(PROJECT, &weavecraft_format::to_bytes(&Document::new("t")).unwrap(), Compression::Stored).unwrap();
        std::fs::write(a.join("evil.zip"), w.finish().unwrap()).unwrap();
        let p = unpackage(&a.join("evil.zip"), &out).unwrap();
        assert!(p.starts_with(&out));
        assert!(!a.join("escape.txt").exists());
        assert!(!Path::new("/abs.txt").exists());
        let _ = std::fs::remove_dir_all(&a);
    }

    #[test]
    fn what_is_not_a_package_is_an_error() {
        let a = dir("bad");
        std::fs::write(a.join("x.zip"), b"not a zip").unwrap();
        assert!(unpackage(&a.join("x.zip"), &a.join("o")).is_err());
        assert!(unpackage(&a.join("none.zip"), &a.join("o")).is_err());
        let mut w = Writer::new();
        w.add("other.txt", b"x", Compression::Stored).unwrap();
        std::fs::write(a.join("y.zip"), w.finish().unwrap()).unwrap();
        assert!(unpackage(&a.join("y.zip"), &a.join("o2")).unwrap_err().contains("project.weave"));
        let _ = std::fs::remove_dir_all(&a);
    }
}
