//! Image sequences: a numbered run of picture files (PNG, JPEG, EXR, TIFF, the other formats
//! craft-image-codecs reads, and camera raw files) played as a texture on the render clock, at its own frame rate,
//! against the transport or a time input.
//!
//! The frames are named by a folder (every picture in it, in name order) or by a file name with
//! `#` for the frame number (`shot_####.png`, numbered with or without leading zeros). Only the
//! frame on screen is decoded; it is kept until the playhead moves to another frame.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::lut::srgb_to_linear;
use crate::value::MAX_TEXTURE_SIDE;
use crate::{Cx, Family, Image, NodeDef, Place, Processor, Setup, Value, count, ctl, pv, set};

/// The most frames one sequence lists.
pub const MAX_FRAMES: usize = 100_000;
/// The largest frame file read.
pub const MAX_FILE: u64 = 256 << 20;
/// The picture extensions a folder is read for.
const EXT: [&str; 9] = ["png", "jpg", "jpeg", "exr", "tif", "tiff", "bmp", "tga", "webp"];

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "texture.sequence",
            "Image Sequence",
            Place { family: Family::Texture, workspace: Workspace::Track, clock: Clock::Render },
            "Plays numbered picture files as a texture at their own frame rate, following the transport or a time input.",
            make,
        )
        .i("seconds", K::Control)
        .o("out", K::Texture)
        .o("frame", K::Control)
        .p("fps", "Frames per second", 24.0, 1.0, 240.0)
        .p("offset", "First frame shown at (seconds)", 0.0, -3600.0, 3600.0)
        .c("end", "After the last frame", 0, &["Loop", "Hold the last frame", "Show nothing"])
        .t("frames", "Frames (a folder, or a name with #### for the number)", "", false),
    );
}

fn is_raw(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(crate::raw::is_raw_ext)
}

fn is_picture(p: &Path) -> bool {
    is_raw(p) || p.extension().and_then(|e| e.to_str()).is_some_and(|e| EXT.contains(&e.to_ascii_lowercase().as_str()))
}

/// The frames `spec` names, in order.
pub fn list(spec: &str) -> Result<Vec<PathBuf>, String> {
    let spec = spec.trim();
    let path = Path::new(spec);
    if path.is_dir() {
        let mut v: Vec<PathBuf> = std::fs::read_dir(path)
            .map_err(|e| format!("{spec}: {e}"))?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.is_file() && is_picture(p))
            .take(MAX_FRAMES + 1)
            .collect();
        if v.len() > MAX_FRAMES {
            return Err(format!("{spec}: more than {MAX_FRAMES} pictures"));
        }
        v.sort();
        return if v.is_empty() { Err(format!("{spec}: no pictures in the folder")) } else { Ok(v) };
    }
    let name = path.file_name().and_then(|n| n.to_str()).ok_or_else(|| format!("`{spec}` is not a folder or a file name"))?;
    let hash = name.find('#').ok_or_else(|| format!("`{spec}` is not a folder, and has no # for the frame number"))?;
    let run = name.get(hash..).map_or(0, |s| s.chars().take_while(|c| *c == '#').count());
    let (prefix, suffix) = (name.get(..hash).unwrap_or_default(), name.get(hash + run..).unwrap_or_default());
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut found: Vec<(u64, PathBuf)> = Vec::new();
    for e in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?.filter_map(Result::ok) {
        let file = e.file_name();
        let Some(f) = file.to_str() else { continue };
        let Some(mid) = f.strip_prefix(prefix).and_then(|r| r.strip_suffix(suffix)) else { continue };
        if mid.is_empty() || mid.len() > 12 || !mid.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if let Ok(n) = mid.parse::<u64>() {
            found.push((n, e.path()));
            if found.len() > MAX_FRAMES {
                return Err(format!("{spec}: more than {MAX_FRAMES} frames"));
            }
        }
    }
    found.sort();
    if found.is_empty() {
        return Err(format!("{spec}: no numbered frames found"));
    }
    Ok(found.into_iter().map(|(_, p)| p).collect())
}

/// Reads one picture file into a linear-light texture. A camera raw file (by its extension) is
/// developed; a DNG is a TIFF inside, and read as one it would give only its small preview.
pub fn load(path: &Path) -> Result<Image, String> {
    let err = |e: String| format!("{}: {e}", path.display());
    let f = std::fs::File::open(path).map_err(|e| err(e.to_string()))?;
    let bytes = craft_image_codecs::read_bounded(f, MAX_FILE).map_err(|e| err(e.to_string()))?;
    if is_raw(path) { crate::raw::from_bytes(&bytes).map_err(err) } else { from_bytes(&bytes).map_err(err) }
}

/// Decodes one picture file's bytes (any format craft-image-codecs reads) into a linear-light
/// texture. A movie's Motion JPEG frames come through here too.
pub fn from_bytes(bytes: &[u8]) -> Result<Image, String> {
    let img = craft_image_codecs::decode(bytes).map_err(|e| e.to_string())?;
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 || w > MAX_TEXTURE_SIDE || h > MAX_TEXTURE_SIDE {
        return Err(format!("{w}×{h} is larger than a texture can be ({MAX_TEXTURE_SIDE} a side)"));
    }
    let rgba = img.to_rgba8();
    let mut out = Image::new(w, h);
    if rgba.len() != out.px.len() * 4 {
        return Err("the decoded pixels do not match the size".into());
    }
    let lin: Vec<f32> = (0..=255u8).map(|v| srgb_to_linear(f32::from(v) / 255.0)).collect();
    let l = |v: u8| lin.get(usize::from(v)).copied().unwrap_or(0.0);
    for (d, [r, g, b, a]) in out.px.iter_mut().zip(rgba.as_chunks::<4>().0) {
        *d = [l(*r), l(*g), l(*b), f32::from(*a) / 255.0];
    }
    Ok(out)
}

/// The frame shown at `seconds` of a run of `len` frames at `fps`, or `None` after the end when
/// the end shows nothing. `end`: 0 loops, 1 holds the last frame, 2 shows nothing.
pub fn frame_at(seconds: f64, fps: f64, len: usize, end: usize) -> Option<usize> {
    if len == 0 || !seconds.is_finite() {
        return None;
    }
    let f = (seconds * fps.clamp(1.0, 240.0)).floor();
    if f < 0.0 {
        return if end == 2 { None } else { Some(0) };
    }
    let f = f.min(1.0e15) as u64;
    let n = len as u64;
    match end {
        0 => usize::try_from(f % n).ok(),
        1 => usize::try_from(f.min(n - 1)).ok(),
        _ => (f < n).then(|| usize::try_from(f).ok()).flatten(),
    }
}

struct Sequence {
    frames: Vec<PathBuf>,
    shown: Option<(usize, Arc<Image>)>,
    problem: Option<String>,
}

fn make(_: &Setup) -> Box<dyn Processor> {
    Box::new(Sequence { frames: Vec::new(), shown: None, problem: None })
}

impl Processor for Sequence {
    fn set_texts(&mut self, texts: &[String]) {
        let spec = texts.first().map_or("", |s| s.trim());
        self.shown = None;
        (self.frames, self.problem) = if spec.is_empty() {
            (Vec::new(), None)
        } else {
            match list(spec) {
                Ok(f) => (f, None),
                Err(e) => (Vec::new(), Some(e)),
            }
        };
    }

    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let t = ctl(i, 0, cx.time) - pv(p, 1);
        let Some(k) = frame_at(t, pv(p, 0), self.frames.len(), count(pv(p, 2).round(), 2)) else {
            set(o, 0, Value::None);
            set(o, 1, Value::Control(-1.0));
            return;
        };
        if self.shown.as_ref().is_none_or(|(at, _)| *at != k) {
            let Some(path) = self.frames.get(k) else { return };
            match load(path) {
                Ok(img) => {
                    self.shown = Some((k, Arc::new(img)));
                    self.problem = None;
                }
                Err(e) => {
                    self.shown = None;
                    self.problem = Some(e);
                }
            }
        }
        match &self.shown {
            Some((_, img)) => set(o, 0, Value::Texture(Arc::clone(img))),
            None => set(o, 0, Value::None),
        }
        set(o, 1, Value::Control(k as f64));
    }

    fn problem(&self) -> Option<String> {
        self.problem.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_png(path: &Path, v: u8) {
        let px: Vec<u8> = (0..4 * 4).flat_map(|_| [v, v, v, 255]).collect();
        let mut bytes = Vec::new();
        craft_png::write_8bit(&mut bytes, 4, 4, craft_png::Layout::Rgba, &px).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn frames_follow_the_clock_loop_hold_or_end() {
        assert_eq!(frame_at(0.0, 24.0, 10, 0), Some(0));
        assert_eq!(frame_at(0.5, 24.0, 10, 0), Some(2));
        assert_eq!(frame_at(0.5, 24.0, 10, 1), Some(9));
        assert_eq!(frame_at(0.5, 24.0, 10, 2), None);
        assert_eq!(frame_at(-1.0, 24.0, 10, 0), Some(0));
        assert_eq!(frame_at(f64::NAN, 24.0, 10, 0), None);
        assert_eq!(frame_at(1.0e300, 24.0, 10, 0).map(|k| k < 10), Some(true));
        assert_eq!(frame_at(1.0, 24.0, 0, 0), None);
    }

    #[test]
    fn a_numbered_sequence_plays_in_number_order() {
        let dir = std::env::temp_dir().join(format!("weavecraft-seq-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 9 sorts after 10 by name; by number it comes first
        for (n, v) in [(9, 0u8), (10, 128), (11, 255)] {
            write_png(&dir.join(format!("shot_{n}.png")), v);
        }
        std::fs::write(dir.join("shot_notes.txt"), b"x").unwrap();
        let pattern = dir.join("shot_####.png").display().to_string();
        assert_eq!(list(&pattern).unwrap().len(), 3);
        let mut node = make(&Setup { sample_rate: 48_000.0, frame_rate: 24.0, seed: 1 });
        node.set_texts(&[pattern]);
        let p = [1.0, 0.0, 0.0];
        let mut o = vec![Value::None; 2];
        let mut means = Vec::new();
        for t in [0.0, 1.0, 2.0, 3.0] {
            node.process(&Cx::at(t, 1.0 / 24.0, 0), &p, &[&crate::NONE], &mut o);
            means.push(o[0].texture().unwrap().mean()[0]);
        }
        assert!(means[0] < 0.01 && means[1] > 0.1 && means[1] < 0.5 && means[2] > 0.99, "{means:?}");
        assert!((means[3] - means[0]).abs() < 1e-6, "it loops");
        assert!(node.problem().is_none());
        node.set_texts(&[dir.join("none_##.png").display().to_string()]);
        assert!(node.problem().is_some());
        node.set_texts(&[dir.display().to_string()]);
        assert!(node.problem().is_none(), "a folder of pictures works too");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_folder_of_camera_raw_frames_plays_developed_not_as_previews() {
        let dir = std::env::temp_dir().join(format!("weavecraft-rawseq-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for n in 1..=2 {
            std::fs::write(dir.join(format!("clip_{n:04}.DNG")), crate::raw::tests::test_dng(64, 48)).unwrap();
        }
        assert_eq!(list(&dir.display().to_string()).unwrap().len(), 2);
        let mut node = make(&Setup { sample_rate: 48_000.0, frame_rate: 24.0, seed: 1 });
        node.set_texts(&[dir.display().to_string()]);
        let mut o = vec![Value::None; 2];
        node.process(&Cx::at(0.0, 1.0 / 24.0, 0), &[1.0, 0.0, 0.0], &[&crate::NONE], &mut o);
        assert!(node.problem().is_none(), "{:?}", node.problem());
        let img = o[0].texture().unwrap();
        // the sensor's own size (less any border the developer trims), with its colours
        assert!(img.width > 32 && img.height > 24);
        let left = img.px[(img.height as usize / 2) * img.width as usize + img.width as usize / 4];
        assert!(left[0] > left[2] * 2.0, "{left:?}");
        // a raw file that is not one is the node's problem, not a crash
        std::fs::write(dir.join("clip_0001.DNG"), b"not raw").unwrap();
        node.set_texts(&[dir.join("clip_####.DNG").display().to_string()]);
        node.process(&Cx::at(0.0, 1.0 / 24.0, 0), &[1.0, 0.0, 0.0], &[&crate::NONE], &mut o);
        assert!(node.problem().is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
