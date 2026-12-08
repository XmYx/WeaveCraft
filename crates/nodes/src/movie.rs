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
use craft_video::{hap, prores};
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
            "Plays a QuickTime or MP4 movie whose video is ProRes, Motion JPEG or Hap (with alpha) as a texture, following the transport or a time input.",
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
    /// Hap, Hap Alpha, Hap Q, Hap Q Alpha or Hap Alpha-Only: block-compressed frames that
    /// decode quickly and carry alpha; decoded in software here.
    Hap,
}

/// The Hap FourCCs a movie's video may carry.
const HAP_FOURCCS: [&[u8; 4]; 5] = [b"Hap1", b"Hap5", b"HapY", b"HapM", b"HapA"];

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
    /// The picture size the sample entry gives.
    pub size: (u32, u32),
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
            _ if t.entries.first().is_some_and(|e| HAP_FOURCCS.iter().any(|f| **f == e.format.0)) => Coding::Hap,
            _ => {
                let name = t.entries.first().map_or_else(|| "unknown".to_string(), |e| e.format.to_string());
                return Err(err(format!("its video is coded as “{}”; this version reads ProRes, Motion JPEG and Hap", name.trim())));
            }
        };
        let frames = t.samples.len().min(MAX_FRAMES);
        if frames == 0 {
            return Err(err("the movie has no frames".into()));
        }
        let seconds = t.duration as f64 / f64::from(t.timescale.max(1));
        let fps = if seconds > 0.0 { (frames as f64 / seconds).clamp(1.0, 240.0) } else { 24.0 };
        let size = t.video().map_or((0, 0), |v| (u32::from(v.width), u32::from(v.height)));
        if coding == Coding::Hap && (size.0 == 0 || size.1 == 0 || size.0 > MAX_TEXTURE_SIDE || size.1 > MAX_TEXTURE_SIDE) {
            return Err(err(format!("its Hap video is {}×{}, a size this version does not read", size.0, size.1)));
        }
        Ok(Movie { file, mp4, track, coding, frames, fps, size })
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
            Coding::Hap => {
                let (w, h) = self.size;
                let dec = hap::Decoder::new(w, h).map_err(|e| e.to_string())?;
                let pic = dec.decode_rgba(&data).map_err(|e| format!("frame {}: {e}", k + 1))?;
                Ok(rgba8_image(pic.width, pic.height, &pic.rgba))
            }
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

/// How a written movie's frames are coded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Codec {
    /// ProRes 422 HQ, 10-bit: large files, edits well.
    #[default]
    ProRes,
    /// Motion JPEG at the given quality: small files, every frame stands alone.
    MotionJpeg,
}

impl Codec {
    pub const ALL: [Codec; 2] = [Codec::ProRes, Codec::MotionJpeg];

    /// The English name (the caller translates it).
    pub fn label(self) -> &'static str {
        match self {
            Codec::ProRes => "ProRes 422 HQ",
            Codec::MotionJpeg => "Motion JPEG",
        }
    }
}

/// Writes a QuickTime movie (`.mov`) frame by frame, ProRes or Motion JPEG, the two codecs
/// [`Movie`] reads back. Frames go to `<file>.part`, which becomes the file only when
/// [`MovieWriter::finish`] succeeds, so a failed render never leaves half a movie under the name.
pub struct MovieWriter {
    writer: craft_media::isobmff::Mp4Writer<std::io::BufWriter<std::fs::File>>,
    track: usize,
    codec: Codec,
    encoder: Option<prores::Encoder>,
    width: u32,
    height: u32,
    part: std::path::PathBuf,
    path: std::path::PathBuf,
    frames: usize,
}

impl MovieWriter {
    /// Starts a `width`×`height` movie at `fps` frames a second (1 to 240).
    pub fn create(path: &Path, codec: Codec, width: u32, height: u32, fps: u32) -> Result<MovieWriter, String> {
        use craft_media::isobmff::{Brand, FourCc, Mp4Writer, SampleEntry, TrackConfig, WriterOptions};
        if width < 2 || height < 2 || width > MAX_TEXTURE_SIDE || height > MAX_TEXTURE_SIDE {
            return Err(format!("{width}×{height} is not a size a movie can have here"));
        }
        let (w16, h16) = (u16::try_from(width).map_err(|e| e.to_string())?, u16::try_from(height).map_err(|e| e.to_string())?);
        let mut part = path.as_os_str().to_owned();
        part.push(".part");
        let part = std::path::PathBuf::from(part);
        let file = std::fs::File::create(&part).map_err(|e| format!("{}: {e}", part.display()))?;
        let mut writer = Mp4Writer::new(std::io::BufWriter::new(file), WriterOptions::new(Brand::Mov)).map_err(|e| e.to_string())?;
        let entry = match codec {
            Codec::ProRes => SampleEntry::prores(FourCc(*b"apch"), w16, h16),
            Codec::MotionJpeg => SampleEntry::jpeg(w16, h16),
        };
        let track = writer.add_track(TrackConfig::new(entry, fps.clamp(1, 240))).map_err(|e| e.to_string())?;
        let encoder = (codec == Codec::ProRes).then(|| prores::Encoder::with_config(prores::EncoderConfig::new(prores::Profile::Hq, width, height)));
        Ok(MovieWriter { writer, track, codec, encoder, width, height, part, path: path.to_path_buf(), frames: 0 })
    }

    /// Adds one frame: a linear-light picture of the movie's size.
    pub fn write(&mut self, img: &Image) -> Result<(), String> {
        use craft_media::isobmff::WriteSample;
        if (img.width, img.height) != (self.width, self.height) {
            return Err(format!("a {}×{} frame in a {}×{} movie", img.width, img.height, self.width, self.height));
        }
        let data = match (&self.codec, self.encoder.as_mut()) {
            (Codec::ProRes, Some(enc)) => {
                let f = prores_frame(img)?;
                enc.encode(&f).map_err(|e| e.to_string())?
            }
            _ => {
                let rgb: Vec<u8> = img.to_rgba8().as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
                craft_image_codecs::web::encode_jpeg_rgb8(self.width, self.height, &rgb, 90, false, true, None, None, None, None).map_err(|e| e.to_string())?
            }
        };
        self.writer.write_sample(self.track, WriteSample { data: &data, duration: 1, composition_offset: 0, is_sync: true }).map_err(|e| e.to_string())?;
        self.frames += 1;
        Ok(())
    }

    /// Frames written so far.
    pub fn frames(&self) -> usize {
        self.frames
    }

    /// Ends the movie and gives it its name. Returns the frame count.
    pub fn finish(self) -> Result<usize, String> {
        use std::io::Write;
        if self.frames == 0 {
            let _ = std::fs::remove_file(&self.part);
            return Err("no frames were written".into());
        }
        let mut out = self.writer.finish().map_err(|e| e.to_string())?;
        out.flush().map_err(|e| format!("{}: {e}", self.part.display()))?;
        drop(out);
        std::fs::rename(&self.part, &self.path).map_err(|e| format!("{}: {e}", self.path.display()))?;
        Ok(self.frames)
    }

    /// Gives up: the partial file is removed.
    pub fn cancel(self) {
        drop(self.writer);
        let _ = std::fs::remove_file(&self.part);
    }
}

/// A linear-light picture as a 10-bit BT.709 video-range 4:2:2 ProRes frame (the inverse of
/// [`ycbcr_image`]).
fn prores_frame(img: &Image) -> Result<prores::Frame, String> {
    let (w, h) = (img.width as usize, img.height as usize);
    let mut f = prores::Frame::new(img.width, img.height, prores::ChromaFormat::Yuv422, 10, false).map_err(|e| e.to_string())?;
    let cw = f.chroma_width() as usize;
    let (kr, kb) = (0.2126f32, 0.0722f32);
    let kg = 1.0 - kr - kb;
    let enc = |v: f32| crate::value::linear_to_srgb(v.clamp(0.0, 1.0));
    let mut cb_sum = vec![0.0f32; cw * h];
    let mut cr_sum = vec![0.0f32; cw * h];
    let mut n = vec![0u8; cw * h];
    for (i, p) in img.px.iter().enumerate().take(w * h) {
        let (r, g, b) = (enc(p[0]), enc(p[1]), enc(p[2]));
        let y = kr * r + kg * g + kb * b;
        let cb = (b - y) / (2.0 * (1.0 - kb));
        let cr = (r - y) / (2.0 * (1.0 - kr));
        if let Some(v) = f.y.get_mut(i) {
            *v = (64.0 + 876.0 * y).round().clamp(4.0, 1019.0) as u16;
        }
        let (x, row) = (i % w, i / w);
        let c = row * cw + (x / 2).min(cw.saturating_sub(1));
        if let (Some(a), Some(b2), Some(k)) = (cb_sum.get_mut(c), cr_sum.get_mut(c), n.get_mut(c)) {
            *a += cb;
            *b2 += cr;
            *k += 1;
        }
    }
    for c in 0..cw * h {
        let k = f32::from(n.get(c).copied().unwrap_or(1).max(1));
        let to = |v: f32| (512.0 + 896.0 * v / k).round().clamp(4.0, 1019.0) as u16;
        if let (Some(dst), Some(v)) = (f.cb.get_mut(c), cb_sum.get(c)) {
            *dst = to(*v);
        }
        if let (Some(dst), Some(v)) = (f.cr.get_mut(c), cr_sum.get(c)) {
            *dst = to(*v);
        }
    }
    Ok(f)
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
        let now = if cx.time.is_finite() { cx.time } else { 0.0 };
        let t = self.playhead(p, now, ctl(i, 0, now));
        let Some(movie) = &self.movie else {
            set(o, 0, Value::None);
            set(o, 1, Value::Control(-1.0));
            set(o, 2, Value::Control(0.0));
            return;
        };
        set(o, 2, Value::Control(movie.seconds()));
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
/// An 8-bit sRGB RGBA picture as a linear-light texture.
pub fn rgba8_image(width: u32, height: u32, rgba: &[u8]) -> Image {
    let lin: Vec<f32> = (0..=255u8).map(|v| crate::lut::srgb_to_linear(f32::from(v) / 255.0)).collect();
    let l = |v: u8| lin.get(usize::from(v)).copied().unwrap_or(0.0);
    let mut img = Image::new(width, height);
    for (d, [r, g, b, a]) in img.px.iter_mut().zip(rgba.as_chunks::<4>().0) {
        *d = [l(*r), l(*g), l(*b), f32::from(*a) / 255.0];
    }
    img
}

/// The Hap kinds the transcoder writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HapKind {
    /// Hap: colour without alpha, the smallest and fastest.
    Hap,
    /// Hap Alpha: colour with alpha.
    Alpha,
    /// Hap Q: higher quality colour without alpha.
    Q,
    /// Hap Q Alpha: higher quality colour with alpha.
    QAlpha,
}

impl HapKind {
    pub const ALL: [HapKind; 4] = [HapKind::Hap, HapKind::Alpha, HapKind::Q, HapKind::QAlpha];

    /// The name the command line takes.
    pub fn key(self) -> &'static str {
        match self {
            HapKind::Hap => "hap",
            HapKind::Alpha => "hap-alpha",
            HapKind::Q => "hap-q",
            HapKind::QAlpha => "hap-q-alpha",
        }
    }

    fn variant(self) -> hap::Variant {
        match self {
            HapKind::Hap => hap::Variant::Hap,
            HapKind::Alpha => hap::Variant::HapAlpha,
            HapKind::Q => hap::Variant::HapQ,
            HapKind::QAlpha => hap::Variant::HapQAlpha,
        }
    }
}

/// The payload of a QuickTime / ISO visual sample entry (after its box header) for a codec the
/// muxer does not know: reserved bytes, data reference 1, the size, 72 dpi, one frame per
/// sample, the compressor name, the depth (32 with alpha) and the colour table id -1.
fn visual_entry(width: u16, height: u16, name: &str, alpha: bool) -> Vec<u8> {
    let mut b = Vec::with_capacity(78);
    b.extend_from_slice(&[0; 6]);
    b.extend_from_slice(&1u16.to_be_bytes());
    b.extend_from_slice(&[0; 16]);
    b.extend_from_slice(&width.to_be_bytes());
    b.extend_from_slice(&height.to_be_bytes());
    b.extend_from_slice(&0x0048_0000u32.to_be_bytes());
    b.extend_from_slice(&0x0048_0000u32.to_be_bytes());
    b.extend_from_slice(&0u32.to_be_bytes());
    b.extend_from_slice(&1u16.to_be_bytes());
    let mut compressor = [0u8; 32];
    let n = name.len().min(31);
    compressor[0] = n as u8;
    if let (Some(dst), Some(src)) = (compressor.get_mut(1..=n), name.as_bytes().get(..n)) {
        dst.copy_from_slice(src);
    }
    b.extend_from_slice(&compressor);
    b.extend_from_slice(&(if alpha { 32u16 } else { 24u16 }).to_be_bytes());
    b.extend_from_slice(&(-1i16).to_be_bytes());
    b
}

/// Writes every frame of the movie at `src` (ProRes, Motion JPEG or Hap) to a Hap movie at
/// `dst`, at the same size and rate. Written to `<dst>.part` and renamed only when whole.
/// `progress` hears each frame number and may return false to stop (the partial file goes).
pub fn transcode_to_hap(src: &Path, dst: &Path, kind: HapKind, progress: &mut dyn FnMut(usize, usize) -> bool) -> Result<usize, String> {
    use craft_media::isobmff::{Brand, FourCc, Mp4Writer, SampleEntry, TrackConfig, WriteSample, WriterOptions};
    let movie = Movie::open(src)?;
    let first = movie.frame(0)?;
    let (w, h) = (first.width, first.height);
    let (w16, h16) = (u16::try_from(w).map_err(|e| e.to_string())?, u16::try_from(h).map_err(|e| e.to_string())?);
    let enc = hap::Encoder::new(w, h, kind.variant()).map_err(|e| e.to_string())?.with_snappy(true);
    let fourcc = FourCc(kind.variant().fourcc());
    let mut part = dst.as_os_str().to_owned();
    part.push(".part");
    let part = std::path::PathBuf::from(part);
    let result = (|| -> Result<usize, String> {
        let file = std::fs::File::create(&part).map_err(|e| format!("{}: {e}", part.display()))?;
        let mut writer = Mp4Writer::new(std::io::BufWriter::new(file), WriterOptions::new(Brand::Mov)).map_err(|e| e.to_string())?;
        let alpha = matches!(kind, HapKind::Alpha | HapKind::QAlpha);
        let entry = SampleEntry::video(fourcc, CodecConfig::Unknown { fourcc, raw: visual_entry(w16, h16, "Hap", alpha) }, w16, h16);
        let fps = movie.fps.round().clamp(1.0, 240.0) as u32;
        let track = writer.add_track(TrackConfig::new(entry, fps)).map_err(|e| e.to_string())?;
        for k in 0..movie.frames {
            if !progress(k, movie.frames) {
                return Err("stopped".into());
            }
            let img = if k == 0 { first.clone() } else { movie.frame(k)? };
            if (img.width, img.height) != (w, h) {
                return Err(format!("frame {} changes size", k + 1));
            }
            let data = enc.encode_rgba(&img.to_rgba8()).map_err(|e| format!("frame {}: {e}", k + 1))?;
            writer.write_sample(track, WriteSample { data: &data, duration: 1, composition_offset: 0, is_sync: true }).map_err(|e| e.to_string())?;
        }
        let mut out = writer.finish().map_err(|e| e.to_string())?;
        std::io::Write::flush(&mut out).map_err(|e| format!("{}: {e}", part.display()))?;
        Ok(movie.frames)
    })();
    match result {
        Ok(n) => {
            std::fs::rename(&part, dst).map_err(|e| format!("{}: {e}", dst.display()))?;
            Ok(n)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            Err(e)
        }
    }
}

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
    fn written_movies_read_back_in_both_codecs() {
        for codec in Codec::ALL {
            let path = temp(&format!("written-{codec:?}.mov"));
            let mut w = MovieWriter::create(&path, codec, 32, 16, 24).unwrap();
            for level in [0.05f32, 0.3, 0.8] {
                let mut img = Image::new(32, 16);
                img.px.fill([level, level * 0.5, level * 0.25, 1.0]);
                w.write(&img).unwrap();
            }
            assert!(w.write(&Image::new(8, 8)).is_err(), "a frame of the wrong size is refused");
            assert_eq!(w.finish().unwrap(), 3);
            let m = Movie::open(&path).unwrap();
            assert_eq!(m.frames, 3, "{codec:?}");
            let frames: Vec<Image> = (0..3).map(|k| m.frame(k).unwrap()).collect();
            let (a, b, c) = (luma(&frames[0]), luma(&frames[1]), luma(&frames[2]));
            assert!(a < b && b < c, "{codec:?}: {a} {b} {c}");
            let p = frames[2].px[40];
            assert!(p[0] > p[1] && p[1] > p[2], "{codec:?}: warm stays warm {p:?}");
            let _ = std::fs::remove_file(&path);
        }
        let path = temp("empty.mov");
        let w = MovieWriter::create(&path, Codec::ProRes, 16, 16, 24).unwrap();
        assert!(w.finish().is_err(), "an empty movie is an error");
        assert!(!path.exists());
        assert!(MovieWriter::create(&temp("tiny.mov"), Codec::ProRes, 1, 1, 24).is_err());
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

    #[test]
    fn movies_transcode_to_hap_and_play_back_with_alpha() {
        let src = temp("hap-src.mov");
        std::fs::write(&src, test_movie(16, 16, &[200, 800, 500])).unwrap();
        for kind in HapKind::ALL {
            let dst = temp(&format!("hap-{}.mov", kind.key()));
            let mut seen = 0;
            let n = transcode_to_hap(&src, &dst, kind, &mut |k, _| {
                seen = k + 1;
                true
            })
            .unwrap();
            assert_eq!((n, seen), (3, 3));
            let m = Movie::open(&dst).unwrap();
            assert_eq!((m.coding, m.frames, m.size), (Coding::Hap, 3, (16, 16)));
            let (dark, bright) = (luma(&m.frame(0).unwrap()), luma(&m.frame(1).unwrap()));
            assert!(bright > dark, "{kind:?}: frames keep their order and levels");
            assert!(m.frame(1).unwrap().px.iter().all(|p| p[3] > 0.9), "opaque input stays opaque");
            let _ = std::fs::remove_file(&dst);
        }
        let stopped = temp("hap-stopped.mov");
        assert!(transcode_to_hap(&src, &stopped, HapKind::Hap, &mut |_, _| false).is_err());
        assert!(!stopped.exists() && !temp("hap-stopped.mov.part").exists(), "a stopped transcode leaves nothing");
        let _ = std::fs::remove_file(&src);
    }
}
