//! The Footage Chain node and the footage helpers the bin uses.
//!
//! The node plays the document's footage chain (`weavecraft_graph::footage`) as one texture:
//! clip after clip, each from its in frame to its out frame, at the node's frame rate. The
//! scheduler hands it the chain as its one text ([`chain_text`]) whenever the chain or the bin
//! changes. Besides the picture it says where in the chain it is: the chain frame, which entry
//! and which frame of that clip, the clip's camera, and a cut marker on the first frame of every
//! new shot, which trackers wired to it read to start over instead of following points across
//! the cut.
//!
//! [`probe`] reads a folder, `####` name or movie for the bin (frames, rate and picture size),
//! and [`frame`] decodes one frame of a clip (thumbnails, scrubbing).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};
use weavecraft_graph::footage::{MAX_CHAIN, MAX_CLIP_FRAMES};
use weavecraft_graph::{ClipKind, Footage, FootageClip, Segment};

use crate::movie::Movie;
use crate::{Cx, Family, Image, NodeDef, Place, Processor, Setup, Value, count, ctl, pv, set};

/// The node type.
pub const KIND: &str = "texture.footage";
/// The picture output.
pub const OUT: u16 = 0;
/// The output holding the shown clip's camera number.
pub const CAMERA: u16 = 4;
/// The output that is 1 on the first frame of a new shot.
pub const CUT: u16 = 5;
/// The most clips kept open at once.
const MAX_OPEN: usize = 256;

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            KIND,
            "Footage Chain",
            Place { family: Family::Texture, workspace: Workspace::Track, clock: Clock::Render },
            "Plays the document's footage chain (the Track footage bin's clips in order, each from its in frame to its out frame) as one texture, and says which clip, frame and camera is showing and where each new shot starts.",
            make,
        )
        .i("seconds", K::Control)
        .o("out", K::Texture)
        .o("frame", K::Control)
        .o("clip", K::Control)
        .o("clip_frame", K::Control)
        .o("camera", K::Control)
        .o("cut", K::Control)
        .o("length", K::Control)
        .p("fps", "Frames per second", 24.0, 1.0, 240.0)
        .p("offset", "First frame shown at (seconds)", 0.0, -3600.0, 3600.0)
        .c("end", "After the last frame", 1, &["Loop", "Hold the last frame", "Show nothing"])
        .t("chain", "The chain (set from the footage bin)", "", false),
    );
}

/// The movie extensions read as movies.
const MOVIES: [&str; 4] = ["mov", "mp4", "m4v", "qt"];

/// Whether `spec` names a movie file (by its extension) and not a picture sequence.
pub fn is_movie(spec: &str) -> bool {
    Path::new(spec.trim()).extension().and_then(|e| e.to_str()).is_some_and(|e| MOVIES.contains(&e.to_ascii_lowercase().as_str()))
}

/// The text the scheduler hands the node for a document's footage.
pub fn chain_text(f: &Footage) -> String {
    serde_json::to_string(&f.segments()).unwrap_or_default()
}

/// A name for footage at `spec`: the movie's or `####` name's stem, or the folder's name.
fn name_of(spec: &str) -> String {
    let p = Path::new(spec.trim().trim_end_matches(['/', '\\']));
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = stem.trim_end_matches('#').trim_end_matches(['_', '.', '-', ' ']).to_string();
    if stem.is_empty() { "Clip".into() } else { stem }
}

/// Reads the footage at `spec` for the bin: its kind, frames, rate and picture size (from its
/// first frame). Footage that cannot be read gives the reason.
pub fn probe(spec: &str) -> Result<FootageClip, String> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Err("no path given".into());
    }
    let (kind, frames, fps, first) = if is_movie(spec) {
        let m = Movie::open(Path::new(spec))?;
        let first = m.frame(0)?;
        (ClipKind::Movie, m.frames, m.fps, first)
    } else {
        let list = crate::sequence::list(spec)?;
        let first = list.first().ok_or_else(|| format!("{spec}: no pictures"))?;
        (ClipKind::Sequence, list.len(), 24.0, crate::sequence::load(first)?)
    };
    let frames = u32::try_from(frames).unwrap_or(MAX_CLIP_FRAMES).min(MAX_CLIP_FRAMES);
    Ok(FootageClip { name: name_of(spec), path: spec.to_string(), kind, frames, fps, width: first.width, height: first.height, camera: 0 }.sanitized())
}

/// One opened clip.
enum Source {
    Pictures(Vec<PathBuf>),
    Movie(Box<Movie>),
}

impl Source {
    fn open(path: &str, kind: ClipKind) -> Result<Source, String> {
        match kind {
            ClipKind::Movie => Movie::open(Path::new(path)).map(|m| Source::Movie(Box::new(m))),
            ClipKind::Sequence => crate::sequence::list(path).map(Source::Pictures),
        }
    }

    fn frame(&self, k: u32) -> Result<Image, String> {
        let k = usize::try_from(k).map_err(|e| e.to_string())?;
        match self {
            Source::Pictures(list) => crate::sequence::load(list.get(k).ok_or_else(|| format!("frame {} is past the end", k + 1))?),
            Source::Movie(m) if k < m.frames => m.frame(k),
            Source::Movie(_) => Err(format!("frame {} is past the end", k + 1)),
        }
    }
}

/// Frame `k` of the clip at `path` (thumbnails and scrubbing; the node keeps its clips open).
pub fn frame(path: &str, kind: ClipKind, k: u32) -> Result<Image, String> {
    Source::open(path, kind)?.frame(k)
}

type Opened = (String, Result<Source, String>);

struct Player {
    segments: Vec<Segment>,
    /// The opened clips by path; an error says why one did not open.
    open: Vec<Opened>,
    /// Each segment's index into `open`.
    source: Vec<usize>,
    length: u64,
    shown: Option<(u64, Arc<Image>)>,
    /// The first picture size each camera showed, with the clip it came from.
    sizes: Vec<(u32, (u32, u32), String)>,
    problem: Option<String>,
}

fn make(_: &Setup) -> Box<dyn Processor> {
    Box::new(Player { segments: Vec::new(), open: Vec::new(), source: Vec::new(), length: 0, shown: None, sizes: Vec::new(), problem: None })
}

impl Player {
    fn load(&mut self, text: &str) {
        self.shown = None;
        self.sizes.clear();
        self.problem = None;
        self.segments = if text.trim().is_empty() { Vec::new() } else { serde_json::from_str::<Vec<Segment>>(text).unwrap_or_default() };
        self.segments.truncate(MAX_CHAIN);
        // a chain from a hostile text is held as the bin would hold it
        let mut at = 0u64;
        for s in &mut self.segments {
            s.end = s.end.clamp(s.start.min(MAX_CLIP_FRAMES), MAX_CLIP_FRAMES);
            s.start = s.start.min(s.end);
            s.at = at;
            at += s.frames();
        }
        self.length = at;
        let mut old: Vec<Opened> = std::mem::take(&mut self.open);
        self.source.clear();
        for s in &self.segments {
            let k = match self.open.iter().position(|(p, _)| *p == s.path) {
                Some(k) => k,
                None if self.open.len() < MAX_OPEN => {
                    // a clip already open stays open
                    let src = match old.iter().position(|(p, _)| *p == s.path) {
                        Some(i) => old.swap_remove(i).1,
                        None => Source::open(&s.path, s.kind),
                    };
                    self.open.push((s.path.clone(), src));
                    self.open.len() - 1
                }
                None => usize::MAX,
            };
            self.source.push(k);
        }
        self.problem = self.segments.iter().zip(&self.source).find_map(|(s, k)| match self.open.get(*k) {
            Some((_, Err(e))) => Some(format!("“{}”: {e}", s.name)),
            None => Some(format!("“{}”: too many clips open", s.name)),
            _ => None,
        });
    }

    /// Notes a decoded frame's size; one that differs from its camera's first is a problem.
    fn check_size(&mut self, seg: usize, img: &Image) -> Option<String> {
        let s = self.segments.get(seg)?;
        let size = (img.width, img.height);
        match self.sizes.iter().find(|(c, _, _)| *c == s.camera) {
            None => {
                self.sizes.push((s.camera, size, s.name.clone()));
                None
            }
            Some((_, first, name)) if *first != size => Some(format!(
                "“{}” is {}×{} but camera {} began at {}×{} with “{}”: give “{}” its own camera in the footage bin",
                s.name,
                size.0,
                size.1,
                s.camera + 1,
                first.0,
                first.1,
                name,
                s.name
            )),
            Some(_) => None,
        }
    }
}

impl Processor for Player {
    fn set_texts(&mut self, texts: &[String]) {
        let text = texts.first().map_or("", String::as_str);
        self.load(text);
    }

    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        set(o, 6, Value::Control(self.length as f64));
        let t = ctl(i, 0, cx.time) - pv(p, 1);
        let len = usize::try_from(self.length).unwrap_or(usize::MAX);
        let located = crate::sequence::frame_at(t, pv(p, 0), len, count(pv(p, 2).round(), 2))
            .and_then(|f| u64::try_from(f).ok())
            .and_then(|f| Footage::locate(&self.segments, f).map(|l| (f, l)));
        let Some((f, at)) = located else {
            set(o, 0, Value::None);
            for slot in 1..=4 {
                set(o, slot, Value::Control(-1.0));
            }
            set(o, 5, Value::Control(0.0));
            return;
        };
        if self.shown.as_ref().is_none_or(|(k, _)| *k != f) {
            let src = self.source.get(at.entry).and_then(|k| self.open.get(*k)).map(|(_, s)| s);
            let img = match src {
                Some(Ok(s)) => s.frame(at.frame),
                Some(Err(e)) => Err(e.clone()),
                None => Err("the clip is not open".into()),
            };
            let name = self.segments.get(at.entry).map(|s| s.name.clone()).unwrap_or_default();
            match img {
                Ok(img) => {
                    if let Some(p) = self.check_size(at.entry, &img) {
                        self.problem = Some(p);
                    }
                    self.shown = Some((f, Arc::new(img)));
                }
                Err(e) => {
                    self.shown = None;
                    self.problem = Some(format!("“{name}”: {e}"));
                }
            }
        }
        match &self.shown {
            Some((_, img)) => set(o, 0, Value::Texture(Arc::clone(img))),
            None => set(o, 0, Value::None),
        }
        let camera = self.segments.get(at.entry).map_or(0, |s| s.camera);
        set(o, 1, Value::Control(f as f64));
        set(o, 2, Value::Control(at.entry as f64));
        set(o, 3, Value::Control(f64::from(at.frame)));
        set(o, 4, Value::Control(f64::from(camera)));
        set(o, 5, Value::Control(if at.cut { 1.0 } else { 0.0 }));
    }

    fn problem(&self) -> Option<String> {
        self.problem.clone()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use weavecraft_graph::ChainEntry;

    pub(crate) fn write_png(path: &Path, w: u32, h: u32, v: u8) {
        let px: Vec<u8> = (0..w * h).flat_map(|_| [v, v, v, 255]).collect();
        let mut bytes = Vec::new();
        craft_png::write_8bit(&mut bytes, w, h, craft_png::Layout::Rgba, &px).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    /// Two folders: `a` (3 frames, 8×4) and `b` (2 frames, 6×6).
    pub(crate) fn folders(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("weavecraft-footage-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (a, b) = (dir.join("a"), dir.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        for (n, v) in [(1, 0u8), (2, 60), (3, 120)] {
            write_png(&a.join(format!("a_{n:04}.png")), 8, 4, v);
        }
        for n in 1..=2 {
            write_png(&b.join(format!("b_{n:04}.png")), 6, 6, 255);
        }
        (dir, a, b)
    }

    #[test]
    fn the_chain_plays_across_clips_marks_cuts_and_names_a_size_change() {
        let (dir, a, b) = folders("play");
        let mut ca = probe(&a.display().to_string()).unwrap();
        let mut cb = probe(&b.display().to_string()).unwrap();
        assert_eq!((ca.frames, ca.width, ca.height, cb.frames), (3, 8, 4, 2));
        assert_eq!(ca.name, "a", "named after the folder");
        ca.name = "A".into();
        cb.name = "B".into();
        let mut f = Footage {
            clips: vec![ca, cb],
            chain: vec![
                ChainEntry { clip: "A".into(), start: 1, end: 2, continues: false },
                ChainEntry { clip: "B".into(), start: 0, end: 1, continues: false },
                ChainEntry { clip: "A".into(), start: 0, end: 0, continues: true },
            ],
        };
        let mut node = make(&Setup { sample_rate: 48_000.0, frame_rate: 24.0, seed: 1 });
        node.set_texts(&[chain_text(&f)]);
        let mut o = vec![Value::None; 7];
        let p = [1.0, 0.0, 1.0];
        let mut seen = Vec::new();
        for t in 0..6 {
            node.process(&Cx::at(f64::from(t), 1.0, 0), &p, &[&crate::NONE], &mut o);
            let c = |k: usize| o[k].control().unwrap_or(-9.0);
            seen.push((c(2), c(3), c(5), o[0].texture().map(|t| t.width)));
        }
        assert_eq!(o[6].control(), Some(5.0), "the chain's length");
        assert_eq!(seen[0], (0.0, 1.0, 1.0, Some(8)), "the in frame, and the shot starts");
        assert_eq!(seen[1], (0.0, 2.0, 0.0, Some(8)));
        assert_eq!(seen[2], (1.0, 0.0, 1.0, Some(6)), "the next clip is a new shot");
        assert_eq!(seen[4], (2.0, 0.0, 0.0, Some(8)), "a clip comes back, continuing the shot");
        assert_eq!(seen[5], seen[4], "it holds the last frame");
        let problem = node.problem().unwrap_or_default();
        assert!(problem.contains("“B”") && problem.contains("own camera"), "{problem}");
        // with its own camera the other size is fine
        f.clips[1].camera = 1;
        node.set_texts(&[chain_text(&f)]);
        for t in 0..5 {
            node.process(&Cx::at(f64::from(t), 1.0, 0), &p, &[&crate::NONE], &mut o);
        }
        assert!(node.problem().is_none(), "{:?}", node.problem());
        assert_eq!(o[4].control(), Some(0.0));
        // a clip that went away is named, not a crash
        let _ = std::fs::remove_dir_all(&b);
        node.set_texts(&[chain_text(&f)]);
        node.process(&Cx::at(2.0, 1.0, 0), &p, &[&crate::NONE], &mut o);
        assert!(node.problem().is_some_and(|p| p.contains("“B”")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hostile_chain_texts_play_nothing_without_crashing() {
        let mut node = make(&Setup { sample_rate: 48_000.0, frame_rate: 24.0, seed: 1 });
        let mut o = vec![Value::None; 7];
        let many = format!(
            "[{}]",
            vec![r#"{"name":"x","path":"/nope","kind":"movie","start":4000000000,"end":1,"at":0,"camera":99,"width":0,"height":0,"fps":-1,"cut":true}"#; 3000]
                .join(",")
        );
        for text in ["", "{", "[{\"name\":1}]", many.as_str()] {
            node.set_texts(&[text.to_string()]);
            for t in [-1.0, 0.0, 1.0e300, f64::NAN] {
                node.process(&Cx::at(t, 1.0, 0), &[24.0, 0.0, 0.0], &[&crate::NONE], &mut o);
            }
            assert!(o[0].texture().is_none());
        }
        assert!(probe("").is_err() && probe("/no/such/folder").is_err());
    }
}
