//! Video Stream Out: the picture on the network as Motion JPEG over HTTP, an open format every
//! browser, media player and many media servers and projectors read
//! (`http://<machine>:<port>/` streams; `/frame.jpg` is the latest still).
//!
//! The node only hands its newest picture to a server thread: the JPEG is made there, and only
//! while someone watches, so the render clock never waits on the network. At most
//! [`MAX_CLIENTS`] watchers; a watcher that stops reading is dropped. Like the other network
//! nodes it is off until its address is filled in, a bare port listens on this machine only,
//! and the network switch stops it.

use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::proto::parse_addr;
use crate::{Cx, Family, Image, NodeDef, Place, Processor, Setup, Value, input, pv, set};

/// Watchers served at once.
pub const MAX_CLIENTS: usize = 8;
/// The port used when only an address is given.
const DEFAULT_PORT: u16 = 8080;
/// The most bytes of a request read.
const MAX_REQUEST: usize = 4096;
const BOUNDARY: &str = "weavecraftframe";

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "texture.stream_out",
            "Video Stream Out",
            Place { family: Family::Texture, workspace: Workspace::Live, clock: Clock::Render },
            "Streams the picture on the network as Motion JPEG over HTTP, for browsers, media players and media servers.",
            make,
        )
        .i("picture", K::Texture)
        .o("watchers", K::Control)
        .o("sent", K::Control)
        .p("fps", "Frames per second", 25.0, 1.0, 60.0)
        .p("quality", "Quality", 80.0, 10.0, 100.0)
        .p("width", "Largest width", 1280.0, 64.0, 3840.0)
        .t("listen", "Listen on (port, or address:port)", "", false),
    );
}

/// What the node and the server threads share.
#[derive(Default)]
struct Shared {
    /// The newest picture, its number, and the JPEG made of it (made on demand).
    latest: Mutex<Latest>,
    fresh: Condvar,
    stop: AtomicBool,
    clients: AtomicUsize,
    sent: AtomicU64,
    quality: AtomicUsize,
    width: AtomicUsize,
}

#[derive(Default)]
struct Latest {
    picture: Option<Arc<Image>>,
    number: u64,
    jpeg: Option<(u64, Arc<Vec<u8>>)>,
}

impl Shared {
    /// The JPEG of the newest picture, made once per picture whoever asks first.
    fn jpeg(&self) -> Option<(u64, Arc<Vec<u8>>)> {
        let (pic, number) = {
            let l = self.latest.lock().ok()?;
            if let Some((n, j)) = &l.jpeg
                && *n == l.number
            {
                return Some((*n, j.clone()));
            }
            (l.picture.clone()?, l.number)
        };
        let bytes = Arc::new(encode(&pic, self.quality.load(Ordering::Relaxed), self.width.load(Ordering::Relaxed))?);
        if let Ok(mut l) = self.latest.lock()
            && l.number == number
        {
            l.jpeg = Some((number, bytes.clone()));
        }
        Some((number, bytes))
    }
}

/// A picture as JPEG at `quality`, scaled down to at most `width` pixels across.
fn encode(img: &Image, quality: usize, width: usize) -> Option<Vec<u8>> {
    let w = (img.width as usize).min(width.max(16));
    let h = ((img.height as usize * w) / (img.width as usize).max(1)).max(1);
    let mut rgb = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            let c = img.sample((x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / h as f32);
            for v in &c[..3] {
                rgb.push((crate::value::linear_to_srgb(*v) * 255.0 + 0.5) as u8);
            }
        }
    }
    craft_image_codecs::web::encode_jpeg_rgb8(w as u32, h as u32, &rgb, quality.clamp(10, 100) as u8, false, false, None, None, None, None).ok()
}

/// Accepts watchers until told to stop.
fn serve(listener: TcpListener, shared: Arc<Shared>) {
    while !shared.stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _)) => {
                if shared.clients.load(Ordering::Relaxed) >= MAX_CLIENTS {
                    let _ = (&stream).write_all(b"HTTP/1.0 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n");
                    continue;
                }
                let s = shared.clone();
                s.clients.fetch_add(1, Ordering::Relaxed);
                let spawned = std::thread::Builder::new().name("weavecraft-stream-client".into()).spawn(move || {
                    let _ = client(stream, &s);
                    s.clients.fetch_sub(1, Ordering::Relaxed);
                });
                if spawned.is_err() {
                    shared.clients.fetch_sub(1, Ordering::Relaxed);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(30)),
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

/// Serves one watcher: the stream, the latest still, or not found.
fn client(mut stream: TcpStream, shared: &Shared) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    let mut req = Vec::with_capacity(512);
    let mut buf = [0u8; 512];
    while !req.windows(4).any(|w| w == b"\r\n\r\n") && !req.windows(2).any(|w| w == b"\n\n") {
        let n = stream.read(&mut buf)?;
        if n == 0 || req.len() + n > MAX_REQUEST {
            return Ok(());
        }
        req.extend_from_slice(&buf[..n]);
    }
    let line = String::from_utf8_lossy(&req);
    let mut words = line.split_whitespace();
    let (method, path) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
    if method != "GET" {
        return stream.write_all(b"HTTP/1.0 405 Method Not Allowed\r\nContent-Length: 0\r\n\r\n");
    }
    match path.split('?').next().unwrap_or("") {
        "/frame.jpg" => match shared.jpeg() {
            Some((_, j)) => {
                stream.write_all(
                    format!("HTTP/1.0 200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\nCache-Control: no-store\r\n\r\n", j.len()).as_bytes(),
                )?;
                stream.write_all(&j)
            }
            None => stream.write_all(b"HTTP/1.0 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n"),
        },
        "/" | "/stream" | "/stream.mjpg" => {
            stream.write_all(
                format!(
                    "HTTP/1.0 200 OK\r\nContent-Type: multipart/x-mixed-replace; boundary={BOUNDARY}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
                )
                .as_bytes(),
            )?;
            let mut last = u64::MAX;
            while !shared.stop.load(Ordering::Relaxed) {
                // wait for a picture newer than the last one sent
                {
                    let Ok(mut l) = shared.latest.lock() else { return Ok(()) };
                    let mut waited = 0;
                    while (l.picture.is_none() || l.number == last) && waited < 20 && !shared.stop.load(Ordering::Relaxed) {
                        l = match shared.fresh.wait_timeout(l, Duration::from_millis(100)) {
                            Ok((g, _)) => g,
                            Err(_) => return Ok(()),
                        };
                        waited += 1;
                    }
                }
                let Some((n, j)) = shared.jpeg() else { continue };
                if n == last {
                    continue;
                }
                last = n;
                stream.write_all(format!("--{BOUNDARY}\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n", j.len()).as_bytes())?;
                stream.write_all(&j)?;
                stream.write_all(b"\r\n")?;
                shared.sent.fetch_add(1, Ordering::Relaxed);
            }
            Ok(())
        }
        _ => stream.write_all(b"HTTP/1.0 404 Not Found\r\nContent-Length: 0\r\n\r\n"),
    }
}

struct StreamOut {
    shared: Option<Arc<Shared>>,
    bound: Option<SocketAddr>,
    text: String,
    wait: f64,
    problem: Option<String>,
}

fn make(_: &Setup) -> Box<dyn Processor> {
    Box::new(StreamOut { shared: None, bound: None, text: String::new(), wait: 0.0, problem: None })
}

impl StreamOut {
    fn stop(&mut self) {
        if let Some(s) = self.shared.take() {
            s.stop.store(true, Ordering::Relaxed);
            s.fresh.notify_all();
        }
        self.bound = None;
    }

    fn start(&mut self) {
        self.stop();
        let t = self.text.trim();
        if t.is_empty() {
            self.problem = None;
            return;
        }
        let Some(addr) = parse_addr(t, DEFAULT_PORT) else {
            self.problem = Some(format!("`{t}` is not an address"));
            return;
        };
        let opened = weavecraft_core::network::allowed_io("streaming").and_then(|()| {
            let l = TcpListener::bind(addr)?;
            l.set_nonblocking(true)?;
            Ok(l)
        });
        match opened {
            Ok(l) => {
                self.bound = l.local_addr().ok();
                let shared = Arc::new(Shared::default());
                let s = shared.clone();
                match std::thread::Builder::new().name("weavecraft-stream".into()).spawn(move || serve(l, s)) {
                    Ok(_) => {
                        self.shared = Some(shared);
                        self.problem = None;
                    }
                    Err(e) => self.problem = Some(format!("cannot start the stream: {e}")),
                }
            }
            Err(e) => self.problem = Some(format!("cannot listen on {addr}: {e}")),
        }
    }

    #[cfg(test)]
    fn port(&self) -> Option<u16> {
        self.bound.map(|a| a.port())
    }
}

impl Drop for StreamOut {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Processor for StreamOut {
    fn set_texts(&mut self, texts: &[String]) {
        let t = texts.first().cloned().unwrap_or_default();
        if t != self.text || self.shared.is_none() {
            self.text = t;
            self.start();
        }
    }

    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        if weavecraft_core::network::is_off() && self.shared.is_some() {
            self.stop();
            self.problem = weavecraft_core::network::allowed("this node").err();
        }
        let dt = if cx.dt.is_finite() && cx.dt > 0.0 { cx.dt } else { 0.0 };
        self.wait -= dt;
        let (mut watchers, mut sent) = (0.0, 0.0);
        if let Some(s) = &self.shared {
            s.quality.store(pv(p, 1).clamp(10.0, 100.0) as usize, Ordering::Relaxed);
            s.width.store(pv(p, 2).clamp(64.0, 3840.0) as usize, Ordering::Relaxed);
            if self.wait <= 0.0
                && let Some(img) = input(i, 0).texture()
                && let Ok(mut l) = s.latest.lock()
            {
                // only a handle to the picture changes hands here; the JPEG is made elsewhere
                l.picture = Some(img.clone());
                l.number = l.number.wrapping_add(1);
                s.fresh.notify_all();
                self.wait = 1.0 / pv(p, 0).clamp(1.0, 60.0);
            }
            watchers = s.clients.load(Ordering::Relaxed) as f64;
            sent = s.sent.load(Ordering::Relaxed) as f64;
        }
        set(o, 0, Value::Control(watchers));
        set(o, 1, Value::Control(sent));
    }

    fn problem(&self) -> Option<String> {
        self.problem.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(at: &str) -> StreamOut {
        let mut n = StreamOut { shared: None, bound: None, text: String::new(), wait: 0.0, problem: None };
        n.set_texts(&[at.to_string()]);
        n
    }

    fn tick(n: &mut StreamOut, img: &Value) {
        let cx = Cx { sample_rate: 48_000.0, frame_rate: 25.0, bpm: 120.0, time: 0.0, dt: 0.05, frames: 0 };
        let mut o = vec![Value::None; 2];
        n.process(&cx, &[25.0, 80.0, 1280.0], &[img], &mut o);
    }

    fn get(port: u16, req: &[u8], want: usize) -> Vec<u8> {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        s.write_all(req).unwrap();
        let mut got = Vec::new();
        let mut buf = [0u8; 4096];
        while got.len() < want {
            match s.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => got.extend_from_slice(&buf[..n]),
            }
        }
        got
    }

    fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
        hay.windows(needle.len()).position(|w| w == needle)
    }

    #[test]
    fn a_watcher_gets_a_motion_jpeg_stream_of_the_picture_and_a_still() {
        let _l = crate::net_test_lock();
        let mut n = node("127.0.0.1:0");
        let port = n.port().unwrap();
        let pic = Value::Texture(Arc::new(Image::filled(64, 32, [0.2, 0.6, 0.9, 1.0])));
        tick(&mut n, &pic);
        let still = get(port, b"GET /frame.jpg HTTP/1.1\r\nHost: x\r\n\r\n", 100_000);
        let body = find(&still, b"\r\n\r\n").unwrap() + 4;
        assert!(still.starts_with(b"HTTP/1.0 200") && still[body..].starts_with(&[0xFF, 0xD8]), "a JPEG still");
        let feeder = std::thread::spawn(move || {
            for _ in 0..30 {
                tick(&mut n, &pic);
                std::thread::sleep(Duration::from_millis(50));
            }
            n
        });
        let stream = get(port, b"GET / HTTP/1.0\r\n\r\n", 20_000);
        assert!(find(&stream, b"multipart/x-mixed-replace").is_some());
        let frames = stream.windows(2).filter(|w| *w == [0xFF, 0xD8]).count();
        assert!(frames >= 2, "several frames arrive: {frames}");
        let n = feeder.join().unwrap();
        drop(n);
    }

    #[test]
    fn hostile_requests_get_an_answer_or_a_close_never_a_crash() {
        let _l = crate::net_test_lock();
        let mut n = node("127.0.0.1:0");
        let port = n.port().unwrap();
        let pic = Value::Texture(Arc::new(Image::filled(8, 8, [1.0; 4])));
        tick(&mut n, &pic);
        assert!(get(port, b"POST / HTTP/1.0\r\n\r\n", 10).starts_with(b"HTTP/1.0 405"));
        assert!(get(port, b"GET /../../etc/passwd HTTP/1.0\r\n\r\n", 10).starts_with(b"HTTP/1.0 404"));
        let flood = vec![b'A'; MAX_REQUEST * 4];
        let _ = get(port, &flood, 10);
        // still serving after all that
        assert!(get(port, b"GET /frame.jpg HTTP/1.0\r\n\r\n", 10).starts_with(b"HTTP/1.0 200"));
        // an address that is not one is a problem, not a crash
        assert!(node("not an address at all:x:y").problem.is_some());
    }
}
