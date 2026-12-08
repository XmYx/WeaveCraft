//! `splat.file`: reads a Gaussian-splat file (`.ply`, `.compressed.ply`, `.spz` or `.glb`) into
//! the graph as splats. The file is read once and kept; it is read again when the path changes or
//! the file changes on disk (its size or modification time), checked about once a second.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::value::MAX_SPLATS;
use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Splat, Splats, Value, set};

/// The largest splat file read.
const MAX_FILE: u64 = 2 << 30;
/// Ticks between checks of the file on disk.
const RECHECK_TICKS: u32 = 60;

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "splat.file",
            "Splat File",
            Place { family: Family::Splat, workspace: Workspace::Splat, clock: Clock::Render },
            "Reads a splat file (.ply, .compressed.ply, .spz or .glb) as splats; it reads the file again when it changes on disk.",
            splat_file,
        )
        .o("splats", K::Splat)
        .o("count", K::Control)
        .t("file", "Splat file", "", false),
    );
}

/// What identifies one version of a file on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
}

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some(Stamp { len: meta.len(), modified: meta.modified().ok() })
}

/// Reads a splat file as the graph's splats (at most [`MAX_SPLATS`]), with the number of
/// splats the file holds.
pub fn read_splats(path: &Path) -> Result<(Splats, usize), String> {
    let len = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?.len();
    if len > MAX_FILE {
        return Err(format!("{} is larger than {} MB", path.display(), MAX_FILE >> 20));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let cloud = weavecraft_splat_format::read(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    let total = cloud.len();
    let items = (0..total.min(MAX_SPLATS))
        .filter_map(|i| {
            let (Some(&pos), Some(&scale), Some(&rot), Some(&opacity)) = (cloud.pos.get(i), cloud.scale.get(i), cloud.rot.get(i), cloud.opacity.get(i)) else {
                return None;
            };
            Some(Splat { pos, scale, rot, color: cloud.base_color(i), opacity })
        })
        .collect();
    Ok((Splats { items }, total))
}

struct SplatFile {
    path: Option<PathBuf>,
    stamp: Option<Stamp>,
    splats: Option<Arc<Splats>>,
    problem: Option<String>,
    ticks: u32,
}

fn splat_file(_: &Setup) -> Box<dyn Processor> {
    Box::new(SplatFile { path: None, stamp: None, splats: None, problem: None, ticks: 0 })
}

impl SplatFile {
    /// Reads the file when it is not the one kept (another path, or changed on disk).
    fn refresh(&mut self, path: Option<PathBuf>) {
        let Some(path) = path else {
            *self = SplatFile { path: None, stamp: None, splats: None, problem: None, ticks: 0 };
            return;
        };
        let now = stamp(&path);
        if self.path.as_ref() == Some(&path) && now.is_some() && self.stamp == now {
            return;
        }
        match read_splats(&path) {
            Ok((splats, total)) => {
                self.problem =
                    (total > splats.items.len()).then(|| format!("{}: only the first {} of its {total} splats are used", path.display(), splats.items.len()));
                self.splats = Some(Arc::new(splats));
            }
            Err(e) => {
                self.problem = Some(e);
                self.splats = None;
            }
        }
        self.path = Some(path);
        self.stamp = now;
    }
}

impl Processor for SplatFile {
    fn set_texts(&mut self, texts: &[String]) {
        let path = texts.first().map(|s| s.trim()).filter(|s| !s.is_empty()).map(PathBuf::from);
        self.refresh(path);
    }

    fn process(&mut self, _: &Cx, _: &[f64], _: &[&Value], o: &mut [Value]) {
        self.ticks = self.ticks.wrapping_add(1);
        if self.ticks.is_multiple_of(RECHECK_TICKS) {
            let path = self.path.clone();
            self.refresh(path);
        }
        match &self.splats {
            Some(s) => {
                set(o, 1, Value::Control(s.items.len() as f64));
                set(o, 0, Value::Splat(Arc::clone(s)));
            }
            None => {
                set(o, 0, Value::None);
                set(o, 1, Value::Control(0.0));
            }
        }
    }

    fn problem(&self) -> Option<String> {
        self.problem.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_splat_format::{Cloud, Format};

    fn setup() -> Setup {
        Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 }
    }

    fn cloud(n: usize) -> Cloud {
        let mut c = Cloud::new(1);
        for k in 0..n {
            c.push([k as f32 * 0.1, 0.0, 0.0], [0.05; 3], [1.0, 0.0, 0.0, 0.0], 0.8, [0.2, 0.1, 0.0], &[0.01; 9]);
        }
        c
    }

    fn temp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("weavecraft-splat-file-{}-{name}", std::process::id()))
    }

    #[test]
    fn a_written_file_reads_back_with_every_splat_and_is_read_again_when_it_changes() {
        for (name, format) in [("a.ply", Format::Ply), ("b.spz", Format::Spz)] {
            let path = temp(name);
            std::fs::write(&path, weavecraft_splat_format::write(&cloud(37), format).unwrap()).unwrap();
            let mut p = splat_file(&setup());
            p.set_texts(&[path.display().to_string()]);
            assert!(p.problem().is_none(), "{:?}", p.problem());
            let mut o = vec![Value::None, Value::None];
            p.process(&Cx::at(0.0, 0.016, 0), &[], &[], &mut o);
            assert_eq!(o[0].splats().unwrap().items.len(), 37);
            assert_eq!(o[1].control().unwrap() as usize, 37);
            // a bigger file under the same name is picked up without touching the node
            std::fs::write(&path, weavecraft_splat_format::write(&cloud(50), format).unwrap()).unwrap();
            for _ in 0..RECHECK_TICKS {
                p.process(&Cx::at(0.0, 0.016, 0), &[], &[], &mut o);
            }
            assert!(o[0].splats().unwrap().items.len() > 37, "the changed file is read again");
            std::fs::remove_file(&path).unwrap();
        }
    }

    #[test]
    fn a_missing_or_garbage_file_is_a_problem_and_no_splats() {
        let garbage = temp("garbage.ply");
        std::fs::write(&garbage, b"ply\nformat nonsense\n\x00\xff\xfe garbage").unwrap();
        for path in [PathBuf::from("/no/such/scene.ply"), garbage.clone()] {
            let mut p = splat_file(&setup());
            p.set_texts(&[path.display().to_string()]);
            assert!(p.problem().is_some(), "{} gives a problem", path.display());
            let mut o = vec![Value::Control(5.0), Value::Control(5.0)];
            p.process(&Cx::at(0.0, 0.016, 0), &[], &[], &mut o);
            assert!(matches!(o[0], Value::None));
        }
        // an empty path is no file and no problem
        let mut p = splat_file(&setup());
        p.set_texts(&[String::new()]);
        assert!(p.problem().is_none());
        std::fs::remove_file(&garbage).unwrap();
    }
}
