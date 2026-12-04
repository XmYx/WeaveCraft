//! Cameras: webcams and USB (UVC) cameras through nokhwa (Video4Linux, Media Foundation,
//! AVFoundation), as textures for the render clock.
//!
//! A [`CameraFeed`] captures on its own thread, converts each frame to a linear-light
//! [`Image`] and passes it through a small lock-free ring; the render clock takes the newest
//! with [`CameraFeed::latest`] and never waits for the camera. A frame the render clock did not
//! take in time is dropped and counted. Decoding never trusts the camera: a short or malformed
//! frame is skipped, never a crash.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use nokhwa::utils::{ApiBackend, CameraFormat, CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType, Resolution};
use weavecraft_nodes::value::Image;

use crate::RtError;

/// How a camera sends its pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PixelFormat {
    Mjpeg,
    Yuyv,
    Nv12,
    Gray,
    Rgb,
    Bgr,
}

impl PixelFormat {
    pub fn label(self) -> &'static str {
        match self {
            PixelFormat::Mjpeg => "MJPEG",
            PixelFormat::Yuyv => "YUYV",
            PixelFormat::Nv12 => "NV12",
            PixelFormat::Gray => "Grey",
            PixelFormat::Rgb => "RGB",
            PixelFormat::Bgr => "BGR",
        }
    }

    fn from_frame(f: FrameFormat) -> PixelFormat {
        match f {
            FrameFormat::MJPEG => PixelFormat::Mjpeg,
            FrameFormat::YUYV => PixelFormat::Yuyv,
            FrameFormat::NV12 => PixelFormat::Nv12,
            FrameFormat::GRAY => PixelFormat::Gray,
            FrameFormat::RAWRGB => PixelFormat::Rgb,
            FrameFormat::RAWBGR => PixelFormat::Bgr,
        }
    }

    fn to_frame(self) -> FrameFormat {
        match self {
            PixelFormat::Mjpeg => FrameFormat::MJPEG,
            PixelFormat::Yuyv => FrameFormat::YUYV,
            PixelFormat::Nv12 => FrameFormat::NV12,
            PixelFormat::Gray => FrameFormat::GRAY,
            PixelFormat::Rgb => FrameFormat::RAWRGB,
            PixelFormat::Bgr => FrameFormat::RAWBGR,
        }
    }
}

/// One way a camera can run: size, frame rate and pixel format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CameraMode {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub format: PixelFormat,
}

impl CameraMode {
    fn from_format(f: &CameraFormat) -> CameraMode {
        CameraMode { width: f.width(), height: f.height(), fps: f.frame_rate(), format: PixelFormat::from_frame(f.format()) }
    }

    fn to_format(self) -> CameraFormat {
        CameraFormat::new(Resolution::new(self.width, self.height), self.format.to_frame(), self.fps)
    }
}

/// A camera as the device list shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CameraInfo {
    /// The platform's index or path for the camera; saved with the document.
    pub id: String,
    pub name: String,
}

/// Every pixel format the conversion below understands.
const FORMATS: [FrameFormat; 6] = [FrameFormat::MJPEG, FrameFormat::YUYV, FrameFormat::NV12, FrameFormat::GRAY, FrameFormat::RAWRGB, FrameFormat::RAWBGR];

fn index(id: &str) -> CameraIndex {
    match id.trim().parse::<u32>() {
        Ok(n) => CameraIndex::Index(n),
        Err(_) => CameraIndex::String(id.trim().to_string()),
    }
}

/// Every camera the platform lists. A platform with no camera support or no permission gives an
/// empty list.
pub fn cameras() -> Vec<CameraInfo> {
    #[cfg(target_os = "macos")]
    nokhwa::nokhwa_initialize(|_| {});
    match nokhwa::query(ApiBackend::Auto) {
        Ok(list) => list.into_iter().map(|c| CameraInfo { id: c.index().to_string(), name: c.human_name() }).collect(),
        Err(_) => Vec::new(),
    }
}

/// The modes a camera offers, largest first. Opens the camera briefly.
pub fn camera_modes(id: &str) -> Result<Vec<CameraMode>, RtError> {
    let want = RequestedFormat::with_formats(RequestedFormatType::None, &FORMATS);
    let mut cam = nokhwa::Camera::new(index(id), want).map_err(|e| RtError::Camera(e.to_string()))?;
    let mut modes: Vec<CameraMode> = cam.compatible_camera_formats().map_err(|e| RtError::Camera(e.to_string()))?.iter().map(CameraMode::from_format).collect();
    modes.sort_by(|a, b| {
        (u64::from(b.width) * u64::from(b.height), b.fps).cmp(&(u64::from(a.width) * u64::from(a.height), a.fps)).then(a.format.cmp(&b.format))
    });
    modes.dedup();
    Ok(modes)
}

/// Counters a feed shares with the window.
#[derive(Debug, Default)]
struct FeedStats {
    frames: AtomicU64,
    dropped: AtomicU64,
    bad: AtomicU64,
    lost: AtomicBool,
}

/// A running camera. Dropping it stops the capture (the thread ends after the camera's next
/// frame, so a stuck camera never stalls the window).
pub struct CameraFeed {
    stop: Arc<AtomicBool>,
    stats: Arc<FeedStats>,
    frames: rtrb::Consumer<Arc<Image>>,
    mode: CameraMode,
    name: String,
    _thread: JoinHandle<()>,
}

impl std::fmt::Debug for CameraFeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CameraFeed").field("name", &self.name).field("mode", &self.mode).finish_non_exhaustive()
    }
}

/// The longest a camera may take to open.
const OPEN_TIMEOUT: Duration = Duration::from_secs(8);
/// Failed reads in a row after which the camera counts as gone.
const LOST_AFTER: u32 = 30;

impl CameraFeed {
    /// Opens camera `id` in `mode` (the camera's closest match), or at its highest frame rate
    /// when `mode` is `None`, and starts capturing.
    pub fn open(id: &str, mode: Option<CameraMode>) -> Result<CameraFeed, RtError> {
        let id = id.to_string();
        let stop = Arc::new(AtomicBool::new(false));
        let stats = Arc::new(FeedStats::default());
        let (mut tx, rx) = rtrb::RingBuffer::<Arc<Image>>::new(3);
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(CameraMode, String), String>>();
        let (s, st) = (stop.clone(), stats.clone());
        let thread = std::thread::Builder::new()
            .name("weavecraft-camera".into())
            .spawn(move || {
                // The camera is opened on its own thread: some platforms tie it to the thread.
                let kind = match mode {
                    Some(m) => RequestedFormatType::Closest(m.to_format()),
                    None => RequestedFormatType::AbsoluteHighestFrameRate,
                };
                let opened = nokhwa::Camera::new(index(&id), RequestedFormat::with_formats(kind, &FORMATS)).and_then(|mut c| c.open_stream().map(|()| c));
                let mut cam = match opened {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e.to_string()));
                        return;
                    }
                };
                let got = CameraMode::from_format(&cam.camera_format());
                let _ = ready_tx.send(Ok((got, cam.info().human_name())));
                let mut failures = 0u32;
                while !s.load(Ordering::Relaxed) {
                    let Ok(buf) = cam.frame() else {
                        failures += 1;
                        if failures >= LOST_AFTER {
                            st.lost.store(true, Ordering::Relaxed);
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(20));
                        continue;
                    };
                    failures = 0;
                    let res = buf.resolution();
                    let Some(img) = to_image(PixelFormat::from_frame(buf.source_frame_format()), res.width(), res.height(), buf.buffer()) else {
                        st.bad.fetch_add(1, Ordering::Relaxed);
                        continue;
                    };
                    st.frames.fetch_add(1, Ordering::Relaxed);
                    if tx.push(Arc::new(img)).is_err() {
                        st.dropped.fetch_add(1, Ordering::Relaxed);
                    }
                }
                let _ = cam.stop_stream();
            })
            .map_err(|e| RtError::Thread(e.to_string()))?;
        match ready_rx.recv_timeout(OPEN_TIMEOUT) {
            Ok(Ok((mode, name))) => Ok(CameraFeed { stop, stats, frames: rx, mode, name, _thread: thread }),
            Ok(Err(e)) => Err(RtError::Camera(e)),
            Err(_) => {
                stop.store(true, Ordering::Relaxed);
                Err(RtError::Camera("the camera did not open in time".into()))
            }
        }
    }

    /// The newest frame since the last call, dropping older ones; `None` when no new frame came.
    pub fn latest(&mut self) -> Option<Arc<Image>> {
        let mut newest = None;
        while let Ok(f) = self.frames.pop() {
            if newest.is_some() {
                self.stats.dropped.fetch_add(1, Ordering::Relaxed);
            }
            newest = Some(f);
        }
        newest
    }

    /// The mode the camera actually runs in.
    pub fn mode(&self) -> CameraMode {
        self.mode
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Frames captured so far.
    pub fn frames(&self) -> u64 {
        self.stats.frames.load(Ordering::Relaxed)
    }

    /// Frames dropped because a newer one arrived first.
    pub fn dropped(&self) -> u64 {
        self.stats.dropped.load(Ordering::Relaxed)
    }

    /// Frames the camera sent that could not be decoded.
    pub fn bad_frames(&self) -> u64 {
        self.stats.bad.load(Ordering::Relaxed)
    }

    /// The camera stopped answering (unplugged).
    pub fn lost(&self) -> bool {
        self.stats.lost.load(Ordering::Relaxed)
    }
}

impl Drop for CameraFeed {
    fn drop(&mut self) {
        // Not joined: a camera stuck in a read would hold the window. The thread sees the flag
        // after its next frame or failed read and ends.
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// sRGB-encoded 8-bit values to linear light.
fn srgb_table() -> &'static [f32; 256] {
    static T: std::sync::OnceLock<[f32; 256]> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        let mut t = [0.0f32; 256];
        for (i, v) in t.iter_mut().enumerate() {
            let c = i as f32 / 255.0;
            *v = if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
        }
        t
    })
}

/// BT.601 limited-range YCbCr to 8-bit RGB.
fn yuv(y: u8, u: u8, v: u8) -> [u8; 3] {
    let c = (f32::from(y) - 16.0) * 1.164;
    let d = f32::from(u) - 128.0;
    let e = f32::from(v) - 128.0;
    let q = |x: f32| x.round().clamp(0.0, 255.0) as u8;
    [q(c + 1.596 * e), q(c - 0.392 * d - 0.813 * e), q(c + 2.017 * d)]
}

/// Converts one camera frame to a linear-light image. `None` when the bytes do not hold a frame
/// of that size and format (a short read, a corrupt JPEG, a size beyond the texture limit).
pub fn to_image(format: PixelFormat, width: u32, height: u32, bytes: &[u8]) -> Option<Image> {
    let max = weavecraft_nodes::value::MAX_TEXTURE_SIDE;
    if width == 0 || height == 0 || width > max || height > max {
        return None;
    }
    let (w, h) = (width as usize, height as usize);
    let n = w.checked_mul(h)?;
    let lin = srgb_table();
    let px8 = |rgb: [u8; 3]| [lin[usize::from(rgb[0])], lin[usize::from(rgb[1])], lin[usize::from(rgb[2])], 1.0];
    match format {
        PixelFormat::Mjpeg => {
            let decoded = craft_image_codecs::decode_as(craft_image_codecs::Format::Jpeg, bytes).ok()?;
            // Some cameras say one size and send another: take what was sent.
            let (dw, dh) = (decoded.width(), decoded.height());
            if dw == 0 || dh == 0 || dw > max || dh > max {
                return None;
            }
            let mut img = Image::new(dw, dh);
            let rgba = decoded.to_rgba8();
            for (d, s) in img.px.iter_mut().zip(rgba.chunks_exact(4)) {
                if let [r, g, b, a] = s {
                    *d = [lin[usize::from(*r)], lin[usize::from(*g)], lin[usize::from(*b)], f32::from(*a) / 255.0];
                }
            }
            Some(img)
        }
        PixelFormat::Yuyv => {
            if w % 2 != 0 || bytes.len() < n.checked_mul(2)? {
                return None;
            }
            let mut img = Image::new(width, height);
            for (out, quad) in img.px.chunks_exact_mut(2).zip(bytes.chunks_exact(4)) {
                if let ([a, b], [y0, u, y1, v]) = (out, quad) {
                    *a = px8(yuv(*y0, *u, *v));
                    *b = px8(yuv(*y1, *u, *v));
                }
            }
            Some(img)
        }
        PixelFormat::Nv12 => {
            if w % 2 != 0 || h % 2 != 0 || bytes.len() < n.checked_add(n / 2)? {
                return None;
            }
            let (luma, chroma) = bytes.split_at(n);
            let mut img = Image::new(width, height);
            for (k, d) in img.px.iter_mut().enumerate() {
                let (x, y) = (k % w, k / w);
                let c = (y / 2) * w + (x / 2) * 2;
                let (u, v) = (chroma.get(c).copied().unwrap_or(128), chroma.get(c + 1).copied().unwrap_or(128));
                *d = px8(yuv(luma.get(k).copied().unwrap_or(16), u, v));
            }
            Some(img)
        }
        PixelFormat::Gray => {
            if bytes.len() < n {
                return None;
            }
            let mut img = Image::new(width, height);
            for (d, s) in img.px.iter_mut().zip(bytes) {
                *d = px8([*s, *s, *s]);
            }
            Some(img)
        }
        PixelFormat::Rgb | PixelFormat::Bgr => {
            if bytes.len() < n.checked_mul(3)? {
                return None;
            }
            let bgr = format == PixelFormat::Bgr;
            let mut img = Image::new(width, height);
            for (d, s) in img.px.iter_mut().zip(bytes.chunks_exact(3)) {
                if let [r, g, b] = s {
                    *d = if bgr { px8([*b, *g, *r]) } else { px8([*r, *g, *b]) };
                }
            }
            Some(img)
        }
    }
}
