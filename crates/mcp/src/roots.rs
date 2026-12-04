//! The folders an agent may read and write (house rule 18): `weavecraft-cli mcp` refuses to start
//! without `--automation-read-root` and `--automation-write-root`, and every tool that touches a
//! file checks its path here first.
//!
//! A path is resolved before it is checked, so `..`, symbolic links and relative paths cannot
//! leave a root: an existing path is canonicalized; a path to be written is checked through its
//! nearest existing parent. The write root is readable too, so an agent can open what it saved.

use std::path::{Path, PathBuf};

/// The read root and the write root, both canonical.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Roots {
    read: PathBuf,
    write: PathBuf,
}

impl Roots {
    /// Both roots must be existing folders.
    pub fn new(read: &Path, write: &Path) -> Result<Roots, String> {
        let folder = |p: &Path, what: &str| -> Result<PathBuf, String> {
            let c = p.canonicalize().map_err(|e| format!("{what} {}: {e}", p.display()))?;
            if c.is_dir() { Ok(c) } else { Err(format!("{what} {} is not a folder", p.display())) }
        };
        Ok(Roots { read: folder(read, "the automation read root")?, write: folder(write, "the automation write root")? })
    }

    pub fn read_root(&self) -> &Path {
        &self.read
    }

    pub fn write_root(&self) -> &Path {
        &self.write
    }

    /// `path` resolved, when it lies inside the read root or the write root.
    pub fn readable(&self, path: &Path) -> Result<PathBuf, String> {
        let p = resolve(path)?;
        if p.starts_with(&self.read) || p.starts_with(&self.write) {
            Ok(p)
        } else {
            Err(format!("{} is outside the automation read root ({})", path.display(), self.read.display()))
        }
    }

    /// `path` resolved, when writing it stays inside the write root.
    pub fn writable(&self, path: &Path) -> Result<PathBuf, String> {
        let p = resolve(path)?;
        if p.starts_with(&self.write) { Ok(p) } else { Err(format!("{} is outside the automation write root ({})", path.display(), self.write.display())) }
    }
}

/// The absolute path `path` names, with its longest existing part canonicalized (links
/// followed) and the not-yet-existing rest appended as plain names. A `..` or `.` in that rest
/// is refused, since it cannot be checked against folders that do not exist.
fn resolve(path: &Path) -> Result<PathBuf, String> {
    if path.as_os_str().is_empty() {
        return Err("an empty path".into());
    }
    let abs = if path.is_absolute() { path.to_path_buf() } else { std::env::current_dir().map_err(|e| e.to_string())?.join(path) };
    let mut base = abs.as_path();
    let mut rest = Vec::new();
    loop {
        if let Ok(c) = base.canonicalize() {
            let mut out = c;
            for part in rest.iter().rev() {
                out.push(part);
            }
            return Ok(out);
        }
        // `file_name` is `None` for a path ending in `..`: such a path is refused.
        let Some(name) = base.file_name() else { return Err(format!("{} leaves a folder that does not exist", path.display())) };
        rest.push(name.to_os_string());
        base = base.parent().ok_or_else(|| format!("{} has no existing folder", path.display()))?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!("weavecraft-roots-{tag}-{}", std::process::id()));
        let (read, write, other) = (base.join("in"), base.join("out"), base.join("elsewhere"));
        for d in [&read, &write, &other] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(read.join("a.weave"), b"{}").unwrap();
        std::fs::write(other.join("secret.weave"), b"{}").unwrap();
        (read, write, other)
    }

    #[test]
    fn paths_inside_the_roots_pass_and_escapes_are_refused() {
        let (read, write, other) = dirs("paths");
        let r = Roots::new(&read, &write).unwrap();
        assert!(r.readable(&read.join("a.weave")).is_ok());
        assert!(r.writable(&write.join("new/deeper/b.wav")).is_ok(), "a file to be made in new folders");
        assert!(r.readable(&write.join("b.wav")).is_ok(), "what was written can be read back");
        assert!(r.readable(&other.join("secret.weave")).is_err());
        assert!(r.writable(&read.join("a.weave")).is_err(), "the read root is not writable");
        assert!(r.readable(&read.join("../elsewhere/secret.weave")).is_err(), "`..` is resolved before the check");
        assert!(r.writable(&write.join("x/../../elsewhere/y.wav")).is_err());
        assert!(r.writable(Path::new("")).is_err());
        assert!(Roots::new(&read.join("missing"), &write).is_err());
        assert!(Roots::new(&read.join("a.weave"), &write).is_err(), "a root is a folder");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_a_root_is_refused() {
        let (read, write, other) = dirs("link");
        let link = read.join("link");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&other, &link).unwrap();
        let r = Roots::new(&read, &write).unwrap();
        assert!(r.readable(&link.join("secret.weave")).is_err());
    }
}
