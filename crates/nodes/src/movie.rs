//! Movie files: a QuickTime or MP4 file whose video is ProRes or Motion JPEG, played as a texture
//! on the render clock against the transport or a time input. These are the footage formats
//! where every frame stands alone, so any frame can be shown without decoding the ones before it.
//!
//! The container is read by craft-media and ProRes by craft-video (both clean-room, from the
//! public specifications); only the frame on screen is decoded, and it is kept until the playhead
//! moves to another frame. A file with another codec says which one it has and shows nothing.
//! Pictures are taken as BT.709 (or BT.601 or BT.2020 when the frame says so), video range, and
//! brought to linear light with the sRGB curve, which is close to the camera curves but not the
//! same: grade-critical work should use an image sequence in a known colour space.

use std::path::Path;
use std::sync::Arc;

use craft_media::isobmff::{self, CodecConfig, Mp4File, TrackKind};
use craft_video::prores;
use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::lut::srgb_to_linear;
use crate::value::MAX_TEXTURE_SIDE;
use crate::{Cx, Family, Image, NodeDef, Place, Processor, Setup, Value, count, ctl, pv, set};

/// The largest single frame read from a movie, in bytes.
pub const MAX_SAMPLE: u32 = 256 << 20;
/// The most frames one movie is played for.
pub const MAX_FRAMES: usize = 4_000_000;

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "texture.movie",
            "Movie File",
            Place { family: Family::Texture, workspace: Workspace::Track, clock: Clock::Render },
            "Plays a QuickTime or MP4 movie whose video is ProRes or Motion JPEG as a texture, following the transport or a time input.",
            make,
        )
        .i("seconds", K::Control)
        .o("out", K::Texture)
        .o("frame", K::Control)
        .o("length", K::Control)
        .p("offset", "First frame shown at (seconds)", 0.0, -3600.0, 3600.0)
        .c("end", "After the last frame", 0, &["Loop", "Hold the last frame", "Show nothing"])
        .c("cue", "Play from", 0, &["The clock", "Cue point 1", "Cue point 2", "Cue point 3", "Cue point 4"])
        .p("cue_1", "Cue point 1 (seconds)", 0.0, 0.0, 36_000.0)
        .p("cue_2", "Cue point 2 (seconds)", 0.0, 0.0, 36_000.0)
        .p("cue_3", "Cue point 3 (seconds)", 0.0, 0.0, 36_000.0)
        .p("cue_4", "Cue point 4 (seconds)", 0.0, 0.0, 36_000.0)
        .t("file", "Movie file (.mov or .mp4)", "", false),
    );
}

/// How a movie's frames are coded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coding {
    ProRes,
    Jpeg,
}

/// An open movie: its file, its sample table and the video track that is played.
pub struct Movie {
    file: std::fs::File,
    mp4: Mp4File,
    track: usize,
    pub coding: Coding,
    /// The number of frames.
    pub frames: usize,
    /// Frames per second, from the track's length and frame count.
    pub fps: f64,
}

impl std::fmt::Debug for Movie {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Movie").field("coding", &self.coding).field("frames", &self.frames).field("fps", &self.fps).finish_non_exhaustive()
    }
}

impl Movie {
    /// Opens `path` and finds its video. A file that is not a movie, has no video, or has video
    /// in a codec this node does not read is an error that says so.
    pub fn open(path: &Path) -> Result<Movie, String> {
        let err = |e: String| format!("{}: {e}", path.display());
        let file = std::fs::File::open(path).map_err(|e| err(e.to_string()))?;
        if !file.metadata().map_err(|e| err(e.to_string()))?.is_file() {
            return Err(err("not a file".into()));
        }
        let reader = file.try_clone().map_err(|e| err(e.to_string()))?;
        let mp4 = isobmff::open(reader).map_err(|e| err(format!("not a QuickTime or MP4 movie this version reads ({e})")))?;
        let track = mp4.track_of_kind(TrackKind::Video).ok_or_else(|| err("the movie has no video".into()))?;
        let t = mp4.tracks.get(track).ok_or_else(|| err("the movie has no video".into()))?;
        let coding = match t.codec() {
            Some(CodecConfig::ProRes { .. }) => Coding::ProRes,
            Some(CodecConfig::Jpeg { .. }) => Coding::Jpeg,
            _ => {
                let name = t.entries.first().map_or_else(|| "unknown".to_string(), |e| e.format.to_string());
                return Err(err(format!("its video is coded as “{}”; this version reads ProRes and Motion JPEG", name.trim())));
            }
        };
        let frames = t.samples.len().min(MAX_FRAMES);
        if frames == 0 {
            return Err(err("the movie has no frames".into()));
        }
        let seconds = t.duration as f64 / f64::from(t.timescale.max(1));
        let fps = if seconds > 0.0 { (frames as f64 / seconds).clamp(1.0, 240.0) } else { 24.0 };
        Ok(Movie { file, mp4, track, coding, frames, fps })
    }

    /// The movie's length in seconds.
    pub fn seconds(&self) -> f64 {
        self.frames as f64 / self.fps.max(1.0)
    }

    /// Decodes frame `k` (0 is the first).
    pub fn frame(&self, k: usize) -> Result<Image, String> {
        let size = self.mp4.tracks.get(self.track).and_then(|t| t.samples.get(k)).map(|s| s.size).ok_or("there is no such frame")?;
        if size > MAX_SAMPLE {
            return Err(format!("frame {} is larger than this version reads", k + 1));
        }
        let data = self.mp4.read_sample(&self.file, self.track, k).map_err(|e| format!("frame {}: {e}", k + 1))?;
        match self.coding {
            Coding::ProRes => {
                let f = prores::decode_frame(&data).map_err(|e| format!("frame {}: {e}", k + 1))?;
                ycbcr_image(&f)
            }
            Coding::Jpeg => crate::sequence::from_bytes(&data).map_err(|e| format!("frame {}: {e}", k + 1)),
        }
    }
}

/// A decoded ProRes frame as a linear-light texture: video-range Y′CbCr in the frame's matrix to
/// R′G′B′, then the sRGB curve to linear. Half-width chroma takes its nearest sample.
pub fn ycbcr_image(f: &prores::Frame) -> Result<Image, String> {
    let (w, h) = (f.width as usize, f.height as usize);
    if w == 0 || h == 0 || f.width > MAX_TEXTURE_SIDE || f.height > MAX_TEXTURE_SIDE {
        return Err(format!("{}×{} is larger than a texture can be ({MAX_TEXTURE_SIDE} a side)", f.width, f.height));
    }
    let cw = f.chroma_width() as usize;
    if f.y.len() < w * h || cw == 0 || f.cb.len() < cw * h || f.cr.len() < cw * h {
        return Err("the decoded frame is smaller than its size says".into());
    }
    let depth = u32::from(f.bit_depth.clamp(8, 16));
    let s = depth - 8;
    let (y0, ys, c0, cs) = ((16u32 << s) as f32, (219u32 << s) as f32, (128u32 << s) as f32, (224u32 << s) as f32);
    let amax = ((1u64 << depth) - 1) as f32;
    // the luma weights of the matrix the frame names: BT.601, BT.2020, or BT.709 for anything else
    let (kr, kb) = match f.color.matrix {
        5 | 6 => (0.299f32, 0.114f32),
        9 => (0.2627, 0.0593),
        _ => (0.2126, 0.0722),
    };
    let kg = 1.0 - kr - kb;
    let half = cw < w;
    let mut out = Image::new(f.width, f.height);
    for (i, d) in out.px.iter_mut().enumerate() {
        let (x, row) = (i % w, i / w);
        let cx = if half { (x / 2).min(cw - 1) } else { x.min(cw - 1) };
        let y = (f32::from(f.y.get(i).copied().unwrap_or(0)) - y0) / ys;
        let cb = (f32::from(f.cb.get(row * cw + cx).copied().unwrap_or(0)) - c0) / cs;
        let cr = (f32::from(f.cr.get(row * cw + cx).copied().unwrap_or(0)) - c0) / cs;
        let r = y + 2.0 * (1.0 - kr) * cr;
        let b = y + 2.0 * (1.0 - kb) * cb;
        let g = (y - kr * r - kb * b) / kg;
        let a = f.alpha.as_ref().map_or(1.0, |p| f32::from(p.get(i).copied().unwrap_or(0)) / amax);
        *d = [srgb_to_linear(r.clamp(0.0, 1.0)), srgb_to_linear(g.clamp(0.0, 1.0)), srgb_to_linear(b.clamp(0.0, 1.0)), a.clamp(0.0, 1.0)];
    }
    Ok(out)
}

struct Player {
    movie: Option<Movie>,
    shown: Option<(usize, Arc<Image>)>,
    problem: Option<String>,
    /// The cue point jumped to and the clock time of the jump; `None` follows the clock.
    cue: Option<(usize, f64)>,
    /// The Play from choice last seen, so a held choice jumps once.
    asked: usize,
}

fn make(_: &Setup) -> Box<dyn Processor> {
    Box::new(Player { movie: None, shown: None, problem: None, cue: None, asked: 0 })
}

impl Player {
    /// Where in the movie to show at clock time `now`: from a cue point when one was jumped to
    /// (a new choice of Play from jumps), else the clock (or the time input) less the offset.
    fn playhead(&mut self, p: &[f64], now: f64, clock: f64) -> f64 {
        let want = count(pv(p, 2).round(), 4);
        if want != self.asked {
            self.asked = want;
            self.cue = (want > 0).then_some((want, now));
        }
        match self.cue {
            Some((n, at)) => pv(p, 2 + n) + (now - at),
            None => clock - pv(p, 0),
        }
    }
}

impl Processor for Player {
    fn set_texts(&mut self, texts: &[String]) {
        let path = texts.first().map_or("", |s| s.trim());
        self.shown = None;
        (self.movie, self.problem) = if path.is_empty() {
            (None, None)
        } else {
            match Movie::open(Path::new(path)) {
                Ok(m) => (Some(m), None),
                Err(e) => (None, Some(e)),
            }
        };
    }

    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(movie) = &self.movie else {
            set(o, 0, Value::None);
            set(o, 1, Value::Control(-1.0));
            set(o, 2, Value::Control(0.0));
            return;
        };
        set(o, 2, Value::Control(movie.seconds()));
        let now = if cx.time.is_finite() { cx.time } else { 0.0 };
        let t = self.playhead(p, now, ctl(i, 0, now));
        let Some(k) = crate::sequence::frame_at(t, movie.fps, movie.frames, count(pv(p, 1).round(), 2)) else {
            set(o, 0, Value::None);
            set(o, 1, Value::Control(-1.0));
            return;
        };
        if self.shown.as_ref().is_none_or(|(at, _)| *at != k) {
            match movie.frame(k) {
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

/// A small ProRes movie for tests: `levels.len()` frames of `w`×`h`, each a flat grey of the
/// given 10-bit luma, at 24 frames a second, as the bytes of a QuickTime file.
#[cfg(test)]
pub(crate) fn test_movie(w: u32, h: u32, levels: &[u16]) -> Vec<u8> {
    use craft_media::isobmff::{Brand, FourCc, Mp4Writer, SampleEntry, TrackConfig, WriteSample, WriterOptions};
    let cfg = prores::EncoderConfig { threads: false, ..prores::EncoderConfig::new(prores::Profile::Hq, w, h) };
    let mut enc = prores::Encoder::with_config(cfg);
    let mut writer = Mp4Writer::new(std::io::Cursor::new(Vec::new()), WriterOptions::new(Brand::Mov)).unwrap();
    let track = writer.add_track(TrackConfig::new(SampleEntry::prores(FourCc(*b"apch"), u16::try_from(w).unwrap(), u16::try_from(h).unwrap()), 24)).unwrap();
    for level in levels {
        let mut frame = prores::Frame::new(w, h, prores::ChromaFormat::Yuv422, 10, false).unwrap();
        frame.y.fill(*level);
        let data = enc.encode(&frame).unwrap();
        writer.write_sample(track, WriteSample { data: &data, duration: 1, composition_offset: 0, is_sync: true }).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("weavecraft-movie-{}-{name}", std::process::id()))
    }

    fn luma(img: &Image) -> f32 {
        img.px.iter().map(|p| p[1]).sum::<f32>() / img.px.len().max(1) as f32
    }

    #[test]
    fn a_prores_movie_opens_and_its_frames_come_back_in_order() {
        let path = temp("order.mov");
        // dark, mid and bright grey in 10-bit video range (64 is black, 940 is white)
        std::fs::write(&path, test_movie(64, 32, &[100, 500, 900])).unwrap();
        let m = Movie::open(&path).unwrap();
        assert_eq!((m.coding, m.frames), (Coding::ProRes, 3));
        assert!((m.fps - 24.0).abs() < 0.5, "{}", m.fps);
        let frames: Vec<Image> = (0..3).map(|k| m.frame(k).unwrap()).collect();
        assert_eq!((frames[0].width, frames[0].height), (64, 32));
        let (a, b, c) = (luma(&frames[0]), luma(&frames[1]), luma(&frames[2]));
        assert!(a < b && b < c, "each frame is brighter than the one before: {a} {b} {c}");
        // grey stays grey: no colour cast from the conversion
        let p = frames[1].px[0];
        assert!((p[0] - p[1]).abs() < 0.02 && (p[2] - p[1]).abs() < 0.02, "{p:?}");
        assert!(m.frame(3).is_err(), "past the end is an error, not a panic");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn video_range_black_and_white_map_to_zero_and_one() {
        let mut f = prores::Frame::new(16, 16, prores::ChromaFormat::Yuv444, 10, false).unwrap();
        let black = ycbcr_image(&f).unwrap();
        assert!(luma(&black) < 0.01);
        f.y.fill(940);
        let white = ycbcr_image(&f).unwrap();
        assert!(luma(&white) > 0.98);
        // a frame whose planes are shorter than its size says is refused
        f.cb.truncate(3);
        assert!(ycbcr_image(&f).is_err());
    }

    #[test]
    fn what_is_not_a_readable_movie_is_a_problem_not_a_crash() {
        let rubbish = temp("rubbish.mov");
        std::fs::write(&rubbish, b"this is not a movie at all, only some bytes that look like nothing").unwrap();
        assert!(Movie::open(&rubbish).is_err());
        // a real movie cut short: opening or reading a frame fails with a message
        let cut = temp("cut.mov");
        let whole = test_movie(64, 32, &[300, 600]);
        std::fs::write(&cut, &whole[..whole.len() / 2]).unwrap();
        if let Ok(m) = Movie::open(&cut) {
            assert!((0..m.frames).any(|k| m.frame(k).is_err()) || m.frames < 2);
        }
        assert!(Movie::open(Path::new("/no/such/folder/shot.mov")).is_err());
        assert!(Movie::open(&std::env::temp_dir()).is_err(), "a folder is not a movie");
        for p in [rubbish, cut] {
            let _ = std::fs::remove_file(p);
        }
    }

    #[test]
    fn a_cue_point_jumps_the_movie_there_and_plays_on_from_it() {
        let mut pl = Player { movie: None, shown: None, problem: None, cue: None, asked: 0 };
        // offset 1 s; cue points at 10 and 20 s
        let mut p = [1.0, 0.0, 0.0, 10.0, 20.0, 0.0, 0.0];
        assert_eq!(pl.playhead(&p, 5.0, 5.0), 4.0, "the clock less the offset");
        p[2] = 2.0;
        assert_eq!(pl.playhead(&p, 6.0, 6.0), 20.0, "jumped to cue point 2");
        assert_eq!(pl.playhead(&p, 7.5, 7.5), 21.5, "and plays on from it");
        p[2] = 1.0;
        assert_eq!(pl.playhead(&p, 8.0, 8.0), 10.0);
        p[2] = 0.0;
        assert_eq!(pl.playhead(&p, 9.0, 9.0), 8.0, "back on the clock");
    }

    #[test]
    fn the_node_plays_the_movie_against_the_clock_and_says_what_is_wrong() {
        let path = temp("node.mov");
        std::fs::write(&path, test_movie(64, 32, &[100, 900])).unwrap();
        let mut p = Player { movie: None, shown: None, problem: None, cue: None, asked: 0 };
        p.set_texts(&[path.display().to_string()]);
        assert!(p.problem().is_none(), "{:?}", p.problem());
        let m = p.movie.as_ref().unwrap();
        assert_eq!(m.frames, 2);
        assert!((m.seconds() - 2.0 / 24.0).abs() < 0.01);
        p.set_texts(&["/no/such/file.mov".to_string()]);
        assert!(p.problem().is_some());
        p.set_texts(&[String::new()]);
        assert!(p.problem().is_none() && p.movie.is_none(), "no file named is not a problem");
        let _ = std::fs::remove_file(&path);
    }
}
