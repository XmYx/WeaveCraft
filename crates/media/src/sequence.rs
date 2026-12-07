//! Pictures to files, frame by frame: an offline render of a graph to a numbered picture
//! sequence (8-bit PNG, or half-float OpenEXR that keeps values above white) or a QuickTime
//! movie (ProRes 422 video with the sound as PCM), and the live recorder that writes what the
//! window shows on a thread of its own.
//!
//! An offline render computes every frame, however long each takes, so it runs as fast as the
//! machine allows and slower than real time for a heavy graph without losing a frame. Files are
//! written under a temporary name and renamed when complete, so a cancelled or failed render
//! never leaves a half-written movie under the name asked for.

use std::io::{BufWriter, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Instant;

use craft_media::isobmff::{Brand, FourCc, Mp4Writer, PcmConfig, SampleEntry, TrackConfig, WriteSample, WriterOptions};
use craft_video::prores;
use serde_json::{Value, json};
use weavecraft_graph::Document;
use weavecraft_nodes::Image;
use weavecraft_nodes::value::linear_to_srgb;
use weavecraft_sched::{DEFAULT_BLOCK, Runner};

use crate::{carry, render};

/// The longest offline render, in seconds.
pub const MAX_SECONDS: f64 = 600.0;
/// The most frames one render or recording writes.
pub const MAX_FRAMES: u64 = 216_000;
/// Frames the live recorder holds while its writer catches up; more are dropped and counted.
const RECORD_QUEUE: usize = 8;
/// Movie timescale: ticks per second that every common frame rate divides (23.976 to 60).
const TIMESCALE: u32 = 120_000;

/// How the pictures are written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PictureFormat {
    /// Numbered 8-bit PNG files.
    Png,
    /// Numbered half-float OpenEXR files in linear light (values above 1 kept).
    Exr,
    /// One QuickTime movie, ProRes 422 video (and the sound, offline).
    ProRes,
}

impl PictureFormat {
    pub const ALL: [PictureFormat; 3] = [PictureFormat::Png, PictureFormat::Exr, PictureFormat::ProRes];

    pub fn label(self) -> &'static str {
        match self {
            PictureFormat::Png => "PNG sequence",
            PictureFormat::Exr => "OpenEXR sequence (HDR)",
            PictureFormat::ProRes => "ProRes movie (.mov)",
        }
    }

    /// The name used on the command line and by the agent tools.
    pub fn id(self) -> &'static str {
        match self {
            PictureFormat::Png => "png",
            PictureFormat::Exr => "exr",
            PictureFormat::ProRes => "prores",
        }
    }

    pub fn from_id(s: &str) -> Option<PictureFormat> {
        PictureFormat::ALL.into_iter().find(|f| f.id() == s.trim().to_ascii_lowercase())
    }
}

/// What an offline render writes.
#[derive(Clone, Debug)]
pub struct SequenceOptions {
    pub seconds: f64,
    /// Pictures per second.
    pub fps: f64,
    /// The pictures: a movie file, or the first part of each numbered file (`shot` writes
    /// `shot_00001.png`, …).
    pub pictures: Option<(PathBuf, PictureFormat)>,
    pub wav: Option<PathBuf>,
    /// Keep the graph in the WAV and the first picture.
    pub embed: bool,
}

/// Turns a linear-light picture into the files of one format, frame after frame.
pub struct Sink {
    kind: SinkKind,
    size: Option<(u32, u32)>,
    written: u64,
    first: Option<PathBuf>,
    embed: Option<Document>,
}

enum SinkKind {
    Files { stem: PathBuf, exr: bool },
    Movie(Box<Movie>),
}

struct Movie {
    path: PathBuf,
    temp: PathBuf,
    fps: f64,
    sample_rate: u32,
    with_sound: bool,
    // opened at the first frame, when its size is known
    open: Option<OpenMovie>,
    sound: Vec<u8>,
}

/// An open movie: the writer, the encoder, the video track and the sound track if any.
type OpenMovie = (Mp4Writer<BufWriter<std::fs::File>>, prores::Encoder, usize, Option<usize>);

fn io(p: &Path, e: impl std::fmt::Display) -> String {
    format!("{}: {e}", p.display())
}

impl Sink {
    /// A sink writing `format` at `path`; a movie gets a sound track when `sample_rate` is given.
    pub fn new(path: &Path, format: PictureFormat, fps: f64, sample_rate: Option<u32>, embed: Option<Document>) -> Result<Sink, String> {
        if path.as_os_str().is_empty() {
            return Err("no file given for the pictures".into());
        }
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(|e| io(dir, e))?;
        }
        let kind = match format {
            PictureFormat::Png | PictureFormat::Exr => SinkKind::Files { stem: path.with_extension(""), exr: format == PictureFormat::Exr },
            PictureFormat::ProRes => {
                let path = if path.extension().is_none() { path.with_extension("mov") } else { path.to_path_buf() };
                let temp = path.with_extension("mov.partial");
                SinkKind::Movie(Box::new(Movie {
                    path,
                    temp,
                    fps: if fps.is_finite() { fps.clamp(1.0, 240.0) } else { 30.0 },
                    sample_rate: sample_rate.unwrap_or(48_000),
                    with_sound: sample_rate.is_some(),
                    open: None,
                    sound: Vec::new(),
                }))
            }
        };
        Ok(Sink { kind, size: None, written: 0, first: None, embed })
    }

    /// Frames written so far.
    pub fn written(&self) -> u64 {
        self.written
    }

    /// Writes one picture. Every picture takes the first one's size (others are resampled).
    pub fn push(&mut self, img: &Image) -> Result<(), String> {
        if self.written >= MAX_FRAMES {
            return Err(format!("more than {MAX_FRAMES} frames"));
        }
        let (w, h) = *self.size.get_or_insert((img.width, img.height));
        let resized;
        let img = if (img.width, img.height) == (w, h) {
            img
        } else {
            resized = resample(img, w, h);
            &resized
        };
        let n = self.written + 1;
        match &mut self.kind {
            SinkKind::Files { stem, exr } => {
                let name = stem.as_os_str().to_string_lossy().to_string();
                let path = PathBuf::from(format!("{name}_{n:05}.{}", if *exr { "exr" } else { "png" }));
                let bytes = if *exr { exr_bytes(img)? } else { png_bytes(img, if n == 1 { self.embed.as_ref() } else { None })? };
                craft_atomic::atomic_write(&path, &bytes).map_err(|e| io(&path, e))?;
                if n == 1 {
                    self.first = Some(path);
                }
            }
            SinkKind::Movie(m) => m.push(img)?,
        }
        self.written = n;
        Ok(())
    }

    /// Hands the sound played during the last frame to a movie (mono, at the sample rate given).
    pub fn push_sound(&mut self, samples: &[f32]) -> Result<(), String> {
        if let SinkKind::Movie(m) = &mut self.kind
            && m.with_sound
        {
            for s in samples {
                let s = if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 };
                m.sound.extend_from_slice(&s.to_le_bytes());
            }
            m.flush_sound()?;
        }
        Ok(())
    }

    /// Finishes the files; returns where they are (the movie, or the first picture).
    pub fn finish(self) -> Result<Option<PathBuf>, String> {
        match self.kind {
            SinkKind::Files { .. } => Ok(self.first),
            SinkKind::Movie(m) => m.finish().map(Some),
        }
    }

    /// Drops what was written of a movie (a cancelled render); picture files stay.
    pub fn abandon(self) {
        if let SinkKind::Movie(m) = self.kind {
            drop(m.open);
            let _ = std::fs::remove_file(&m.temp);
        }
    }
}

impl Movie {
    fn push(&mut self, img: &Image) -> Result<(), String> {
        if self.open.is_none() {
            let (w, h) = (
                u16::try_from(img.width).map_err(|_| "the picture is too wide for a movie")?,
                u16::try_from(img.height).map_err(|_| "the picture is too tall for a movie")?,
            );
            let file = std::fs::File::create(&self.temp).map_err(|e| io(&self.temp, e))?;
            let mut writer = Mp4Writer::new(BufWriter::new(file), WriterOptions::new(Brand::Mov)).map_err(|e| io(&self.temp, e))?;
            let profile = prores::Profile::Standard;
            let video = writer.add_track(TrackConfig::new(SampleEntry::prores(FourCc(profile.fourcc()), w, h), TIMESCALE)).map_err(|e| io(&self.temp, e))?;
            let audio = if self.with_sound {
                let pcm = PcmConfig { bits: 32, float: true, big_endian: false, signed: true, channels: 1, sample_rate: f64::from(self.sample_rate) };
                Some(writer.add_track(TrackConfig::new(SampleEntry::pcm(pcm), self.sample_rate)).map_err(|e| io(&self.temp, e))?)
            } else {
                None
            };
            let mut cfg = prores::EncoderConfig::new(profile, img.width, img.height);
            cfg.color = bt709();
            self.open = Some((writer, prores::Encoder::with_config(cfg), video, audio));
        }
        let duration = (f64::from(TIMESCALE) / self.fps).round().max(1.0) as u32;
        let frame = to_ycbcr(img)?;
        let path = self.temp.clone();
        let Some((writer, enc, video, _)) = self.open.as_mut() else { return Err("the movie is not open".into()) };
        let data = enc.encode(&frame).map_err(|e| io(&path, e))?;
        writer.write_sample(*video, WriteSample { data: &data, duration, composition_offset: 0, is_sync: true }).map_err(|e| io(&path, e))
    }

    fn flush_sound(&mut self) -> Result<(), String> {
        let path = self.temp.clone();
        if let Some((writer, _, _, Some(audio))) = self.open.as_mut()
            && !self.sound.is_empty()
        {
            writer.write_sample(*audio, WriteSample { data: &self.sound, duration: 1, composition_offset: 0, is_sync: true }).map_err(|e| io(&path, e))?;
            self.sound.clear();
        }
        Ok(())
    }

    fn finish(mut self) -> Result<PathBuf, String> {
        self.flush_sound()?;
        let Some((writer, ..)) = self.open.take() else { return Err("no frames were written".into()) };
        let mut out = writer.finish().map_err(|e| io(&self.temp, e))?;
        out.flush().map_err(|e| io(&self.temp, e))?;
        let file = out.into_inner().map_err(|e| io(&self.temp, e.error()))?;
        file.sync_all().map_err(|e| io(&self.temp, e))?;
        drop(file);
        std::fs::rename(&self.temp, &self.path).map_err(|e| io(&self.path, e))?;
        Ok(self.path)
    }
}

fn bt709() -> prores::ColorInfo {
    prores::ColorInfo { primaries: 1, transfer: 1, matrix: 1 }
}

/// A picture as 10-bit video-range BT.709 Y′CbCr 4:2:2 (sRGB-encoded), as the Movie node reads it.
fn to_ycbcr(img: &Image) -> Result<prores::Frame, String> {
    let (w, h) = (img.width as usize, img.height as usize);
    let mut f = prores::Frame::new(img.width, img.height, prores::ChromaFormat::Yuv422, 10, false).map_err(|e| e.to_string())?;
    f.color = bt709();
    let cw = f.chroma_width() as usize;
    let (kr, kb) = (0.2126f32, 0.0722f32);
    let kg = 1.0 - kr - kb;
    let yuv = |p: [f32; 4]| {
        let [r, g, b] = [linear_to_srgb(p[0]), linear_to_srgb(p[1]), linear_to_srgb(p[2])];
        let y = kr * r + kg * g + kb * b;
        (y, (b - y) / (2.0 * (1.0 - kb)), (r - y) / (2.0 * (1.0 - kr)))
    };
    let q = |v: f32, lo: f32, span: f32| (lo + v * span).round().clamp(4.0, 1019.0) as u16;
    for row in 0..h {
        for cx in 0..cw {
            let (mut cb, mut cr, mut n) = (0.0, 0.0, 0.0);
            for x in [2 * cx, 2 * cx + 1] {
                if x >= w {
                    continue;
                }
                let (y, b, r) = yuv(img.px.get(row * w + x).copied().unwrap_or([0.0; 4]));
                if let Some(d) = f.y.get_mut(row * w + x) {
                    *d = q(y, 64.0, 876.0);
                }
                cb += b;
                cr += r;
                n += 1.0;
            }
            let n = f32::max(n, 1.0);
            if let Some(d) = f.cb.get_mut(row * cw + cx) {
                *d = q(cb / n, 512.0, 896.0);
            }
            if let Some(d) = f.cr.get_mut(row * cw + cx) {
                *d = q(cr / n, 512.0, 896.0);
            }
        }
    }
    Ok(f)
}

fn png_bytes(img: &Image, doc: Option<&Document>) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    craft_png::write_8bit(&mut bytes, img.width, img.height, craft_png::Layout::Rgba, &img.to_rgba8()).map_err(|e| e.to_string())?;
    match doc {
        Some(d) => carry::embed_in_png(&bytes, d).ok_or_else(|| "could not embed the graph".to_string()),
        None => Ok(bytes),
    }
}

fn exr_bytes(img: &Image) -> Result<Vec<u8>, String> {
    use craft_exr::decode::{Compression, SampleDepth, write_rgba};
    let data: Vec<f32> = img.px.iter().flat_map(|p| p.map(|v| if v.is_finite() { v } else { 0.0 })).collect();
    let mut out = std::io::Cursor::new(Vec::new());
    write_rgba(&mut out, &data, img.width, img.height, SampleDepth::Half, Compression::Zip16, None).map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

fn resample(img: &Image, w: u32, h: u32) -> Image {
    let mut out = Image::new(w, h);
    for (i, d) in out.px.iter_mut().enumerate() {
        let (x, y) = ((i % w as usize) as f32 + 0.5, (i / w as usize) as f32 + 0.5);
        *d = img.sample(x / w as f32, y / h as f32);
    }
    out
}

/// Renders `doc` offline, every frame computed, and writes the pictures and the sound. `done`
/// counts frames as they are written; `cancel` stops between frames. Returns a summary.
pub fn render_sequence(doc: &Document, opts: &SequenceOptions, done: &AtomicUsize, cancel: &AtomicBool) -> Result<Value, String> {
    if !(opts.seconds.is_finite() && opts.seconds > 0.0 && opts.seconds <= MAX_SECONDS) {
        return Err(format!("the length must be between 0 and {MAX_SECONDS} seconds"));
    }
    if !(opts.fps.is_finite() && (1.0..=240.0).contains(&opts.fps)) {
        return Err("the frame rate must be between 1 and 240".into());
    }
    let mut doc = doc.clone();
    doc.transport.frame_rate = opts.fps;
    let mut runner = Runner::new(&doc, DEFAULT_BLOCK);
    runner.set_capture(false);
    let rate = runner.sample_rate();
    let carried = opts.embed.then(|| doc.clone());
    let mut sink = match &opts.pictures {
        Some((p, f)) => Some(Sink::new(p, *f, opts.fps, Some(rate), carried.clone())?),
        None => None,
    };
    let total = (opts.seconds * opts.fps).round().max(1.0) as u64;
    let mut sound: Vec<f32> = Vec::new();
    let mut frame_sound: Vec<f32> = Vec::new();
    let started = Instant::now();
    let (mut seen, mut missing) = (runner.frames(), 0u64);
    let mut written = 0u64;
    while written < total {
        if cancel.load(Ordering::Relaxed) {
            if let Some(s) = sink {
                s.abandon();
            }
            return Err(format!("cancelled after {written} of {total} frames"));
        }
        runner.step();
        let block = runner.last_block();
        if opts.wav.is_some() {
            sound.extend_from_slice(block);
        }
        frame_sound.extend_from_slice(block);
        let now = runner.frames();
        if now == seen {
            continue;
        }
        // a block holds at most a few frames; each new one writes the latest picture
        let new = (now - seen).min(total - written);
        seen = now;
        for _ in 0..new {
            match (sink.as_mut(), runner.frame()) {
                (Some(s), Some(img)) => {
                    s.push(img)?;
                    s.push_sound(&frame_sound)?;
                }
                (Some(s), None) => {
                    missing += 1;
                    s.push_sound(&frame_sound)?;
                }
                (None, _) => {}
            }
            frame_sound.clear();
            written += 1;
            done.store(written as usize, Ordering::Relaxed);
        }
    }
    let wall = started.elapsed().as_secs_f64();
    let pictures = match sink {
        Some(s) if s.written() == 0 => {
            s.abandon();
            return Err("the graph made no picture: give it a Texture Out node".into());
        }
        Some(s) => s.finish()?,
        None => None,
    };
    if let Some(p) = &opts.wav {
        let bytes = render::wav_bytes(&sound, rate, carried.as_ref(), None)?;
        craft_atomic::atomic_write(p, &bytes).map_err(|e| io(p, e))?;
    }
    Ok(json!({
        "seconds": opts.seconds,
        "fps": opts.fps,
        "frames": written,
        "frames_without_picture": missing,
        "format": opts.pictures.as_ref().map(|(_, f)| f.id()),
        "pictures": pictures.map(|p| p.display().to_string()),
        "wav": opts.wav.as_ref().map(|p| p.display().to_string()),
        "sample_rate": rate,
        "render_seconds": wall,
        "speed": if wall > 0.0 { opts.seconds / wall } else { 0.0 },
        "warnings": runner.warnings(),
    }))
}

/// The live recorder: pictures handed to [`Recorder::push`] are written on a thread of its own.
/// A full queue drops the picture and counts it rather than holding up the show; a write that
/// fails (a full disk) stops the recording and keeps the error for [`Recorder::problem`].
pub struct Recorder {
    tx: Option<mpsc::SyncSender<Arc<Image>>>,
    thread: Option<std::thread::JoinHandle<Result<Option<PathBuf>, String>>>,
    written: Arc<AtomicU64>,
    dropped: u64,
    problem: Arc<Mutex<Option<String>>>,
}

impl Recorder {
    /// Starts recording pictures to `path` in `format` at `fps` (the movie's frame duration).
    pub fn start(path: &Path, format: PictureFormat, fps: f64) -> Result<Recorder, String> {
        let mut sink = Sink::new(path, format, fps, None, None)?;
        let (tx, rx) = mpsc::sync_channel::<Arc<Image>>(RECORD_QUEUE);
        let written = Arc::new(AtomicU64::new(0));
        let problem = Arc::new(Mutex::new(None));
        let (w, p) = (written.clone(), problem.clone());
        let thread = std::thread::Builder::new()
            .name("weavecraft-recorder".into())
            .spawn(move || {
                for img in rx {
                    if let Err(e) = sink.push(&img) {
                        if let Ok(mut slot) = p.lock() {
                            *slot = Some(e.clone());
                        }
                        sink.abandon();
                        return Err(e);
                    }
                    w.store(sink.written(), Ordering::Relaxed);
                }
                sink.finish()
            })
            .map_err(|e| e.to_string())?;
        Ok(Recorder { tx: Some(tx), thread: Some(thread), written, dropped: 0, problem })
    }

    /// Queues a picture; returns false (and counts it) when the writer is behind or stopped.
    pub fn push(&mut self, img: Arc<Image>) -> bool {
        let ok = self.tx.as_ref().is_some_and(|tx| tx.try_send(img).is_ok());
        if !ok {
            self.dropped += 1;
        }
        ok
    }

    pub fn written(&self) -> u64 {
        self.written.load(Ordering::Relaxed)
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Why the recording stopped, when a write failed.
    pub fn problem(&self) -> Option<String> {
        self.problem.lock().ok().and_then(|p| p.clone())
    }

    /// Stops, waits for the queued pictures and closes the files; returns where they are.
    pub fn stop(mut self) -> Result<Option<PathBuf>, String> {
        drop(self.tx.take());
        match self.thread.take().map(std::thread::JoinHandle::join) {
            Some(Ok(r)) => r,
            Some(Err(_)) => Err("the recorder stopped unexpectedly".into()),
            None => Ok(None),
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        drop(self.tx.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_nodes::demos::template;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("weavecraft-seq-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::create_dir_all(&d);
        d
    }

    fn files(d: &Path, ext: &str) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(d).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == ext)).collect();
        v.sort();
        v
    }

    fn opts(pictures: Option<(PathBuf, PictureFormat)>, wav: Option<PathBuf>) -> SequenceOptions {
        SequenceOptions { seconds: 0.5, fps: 24.0, pictures, wav, embed: true }
    }

    #[test]
    fn a_png_sequence_has_one_file_per_frame_and_the_first_carries_the_graph() {
        let d = dir("png");
        let doc = template("visuals").unwrap();
        let (n, stop) = (AtomicUsize::new(0), AtomicBool::new(false));
        let r = render_sequence(&doc, &opts(Some((d.join("shot"), PictureFormat::Png)), Some(d.join("s.wav"))), &n, &stop).unwrap();
        let pngs = files(&d, "png");
        assert_eq!(pngs.len() as u64, r["frames"].as_u64().unwrap());
        assert_eq!(pngs.len(), 12, "half a second at 24 frames a second");
        assert_eq!(n.load(Ordering::Relaxed), 12);
        assert!(carry::extract_document(&std::fs::read(&pngs[0]).unwrap()).is_ok());
        assert!(d.join("s.wav").is_file());
        // the pictures move: the first and the last differ
        assert_ne!(std::fs::read(&pngs[0]).unwrap(), std::fs::read(&pngs[11]).unwrap());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn exr_frames_keep_values_brighter_than_white() {
        let img = Image::filled(8, 4, [4.0, 0.5, 0.0, 1.0]);
        let d = dir("exr");
        let p = d.join("hot.exr");
        std::fs::write(&p, exr_bytes(&img).unwrap()).unwrap();
        let bytes = std::fs::read(&p).unwrap();
        let limits = craft_exr::decode::Limits::default();
        let part = craft_exr::decode::decode_part(&bytes, 0, &|_| true, &limits).unwrap();
        let red = part.channel("R").unwrap();
        let samples: Vec<f32> = match &red.samples {
            craft_exr::decode::Samples::F16(v) => v.iter().map(|h| h.to_f32()).collect(),
            craft_exr::decode::Samples::F32(v) => v.clone(),
            craft_exr::decode::Samples::U32(v) => v.iter().map(|u| *u as f32).collect(),
        };
        assert!(!samples.is_empty() && samples.iter().all(|r| *r > 1.0), "red stays above white");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_prores_movie_reads_back_as_frames_with_its_sound() {
        let d = dir("mov");
        let doc = template("visuals").unwrap();
        let (n, stop) = (AtomicUsize::new(0), AtomicBool::new(false));
        let r = render_sequence(&doc, &opts(Some((d.join("clip.mov"), PictureFormat::ProRes)), None), &n, &stop).unwrap();
        let path = PathBuf::from(r["pictures"].as_str().unwrap());
        assert!(path.is_file() && !d.join("clip.mov.partial").exists());
        let m = weavecraft_nodes::movie::Movie::open(&path).unwrap();
        assert_eq!(m.frames, 12, "one movie frame per rendered frame");
        let first = m.frame(0).unwrap();
        assert!(first.width > 0 && first.px.iter().any(|p| p[0] + p[1] + p[2] > 0.01), "the frames decode to the picture");
        let f = craft_media::isobmff::open(std::fs::read(&path).unwrap()).unwrap();
        assert!(f.tracks.len() >= 2, "a sound track beside the pictures");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_cancelled_render_leaves_no_movie_and_a_graph_without_pictures_says_so() {
        let d = dir("cancel");
        let doc = template("visuals").unwrap();
        let (n, stop) = (AtomicUsize::new(0), AtomicBool::new(true));
        assert!(render_sequence(&doc, &opts(Some((d.join("c.mov"), PictureFormat::ProRes)), None), &n, &stop).is_err());
        assert!(!d.join("c.mov").exists() && !d.join("c.mov.partial").exists());
        let blank = Document::new("no picture");
        let e = render_sequence(&blank, &opts(Some((d.join("x"), PictureFormat::Png)), None), &n, &AtomicBool::new(false));
        assert!(e.is_err(), "a graph with no texture output has no pictures to write");
        assert!(!d.join("x_00001.png").exists());
        for bad in [SequenceOptions { seconds: f64::NAN, ..opts(None, None) }, SequenceOptions { fps: 0.0, ..opts(None, None) }] {
            assert!(render_sequence(&doc, &bad, &n, &AtomicBool::new(false)).is_err());
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_recorder_writes_what_it_is_given_and_drops_rather_than_waits() {
        let d = dir("rec");
        let mut rec = Recorder::start(&d.join("live"), PictureFormat::Png, 30.0).unwrap();
        let img = Arc::new(Image::filled(16, 8, [0.2, 0.4, 0.6, 1.0]));
        let mut queued = 0;
        for _ in 0..200 {
            if rec.push(img.clone()) {
                queued += 1;
            }
        }
        assert_eq!(queued + rec.dropped(), 200, "every picture is written or counted");
        rec.stop().unwrap();
        assert_eq!(files(&d, "png").len() as u64, queued);
        // a folder that cannot be written is an error, not a crash
        assert!(Recorder::start(Path::new("/proc/weavecraft-no/x"), PictureFormat::Png, 30.0).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
