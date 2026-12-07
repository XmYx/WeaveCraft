//! Video Stream In: pictures from the network as a live texture source. It reads Motion JPEG
//! over HTTP (`multipart/x-mixed-replace`, as network cameras, encoders, media servers and our
//! own Video Stream Out send it) and single JPEG stills polled at a chosen rate.
//!
//! A reader thread connects, parses and decodes; the node only takes the newest decoded picture,
//! so the render clock never waits on the network. The connection comes back by itself after
//! a drop (with growing pauses, up to five seconds), the last picture holds meanwhile, and the
//! network switch stops it. Every byte from the network is hostile: header and frame sizes are
//! capped and a picture larger than the texture limit is refused.

use std::io::{Read as _, Write as _};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::{Cx, Family, Image, NodeDef, Place, Processor, Setup, Value, pv, set};

/// The largest header block read.
const MAX_HEADER: usize = 16 << 10;
/// The largest single frame read.
pub const MAX_FRAME: usize = 32 << 20;

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "texture.stream_in",
            "Video Stream In",
            Place { family: Family::Texture, workspace: Workspace::Live, clock: Clock::Render },
            "Pictures from the network: a Motion JPEG stream or a JPEG still over HTTP (network cameras, encoders, another WeaveCraft's Video Stream Out). Reconnects by itself; the last picture holds.",
            make,
        )
        .o("picture", K::Texture)
        .o("connected", K::Control)
        .o("frames", K::Control)
        .p("poll", "Stills per second", 10.0, 0.5, 60.0)
        .t("url", "Address (http://host:port/path)", "", false),
    );
}

/// An `http://` address split into the host and port to connect to and the request path.
pub fn parse_url(text: &str) -> Result<(String, u16, String), String> {
    let t = text.trim();
    let rest = t.strip_prefix("http://").ok_or("only http:// addresses are read (https and other protocols are not)")?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (rest.get(..i).unwrap_or_default(), rest.get(i..).unwrap_or("/")),
        None => (rest, "/"),
    };
    if authority.is_empty() || authority.contains('@') || authority.len() > 255 {
        return Err(format!("`{t}` has no host, or has a user name"));
    }
    let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
        let (h, after) = v6.split_once(']').ok_or("an IPv6 address needs its closing ]")?;
        let port = match after.strip_prefix(':') {
            Some(p) => p.parse::<u16>().map_err(|_| format!("`{p}` is not a port"))?,
            None => 80,
        };
        (h.to_string(), port)
    } else {
        match authority.split_once(':') {
            Some((h, p)) => (h.to_string(), p.parse::<u16>().map_err(|_| format!("`{p}` is not a port"))?),
            None => (authority.to_string(), 80),
        }
    };
    if host.is_empty() {
        return Err(format!("`{t}` has no host"));
    }
    if path.chars().any(|c| c.is_control() || c == ' ') || path.len() > 2048 {
        return Err("the path has spaces or control characters".into());
    }
    Ok((host, port, path.to_string()))
}

#[derive(Default)]
struct Shared {
    latest: Mutex<Option<Arc<Image>>>,
    frames: AtomicU64,
    connected: AtomicBool,
    stop: AtomicBool,
    /// Stills per second when the address gives single pictures, times 1000.
    poll_milli: AtomicU64,
    problem: Mutex<Option<String>>,
}

impl Shared {
    fn say(&self, p: Option<String>) {
        if let Ok(mut s) = self.problem.lock() {
            *s = p;
        }
    }
}

/// A JPEG as a linear-light picture.
pub fn decode_jpeg(bytes: &[u8]) -> Option<Image> {
    let max = crate::value::MAX_TEXTURE_SIDE;
    let d = craft_image_codecs::decode_as(craft_image_codecs::Format::Jpeg, bytes).ok()?;
    let (w, h) = (d.width(), d.height());
    if w == 0 || h == 0 || w > max || h > max {
        return None;
    }
    let lin: Vec<f32> = (0..=255u8).map(|v| crate::lut::srgb_to_linear(f32::from(v) / 255.0)).collect();
    let l = |v: u8| lin.get(usize::from(v)).copied().unwrap_or(0.0);
    let mut img = Image::new(w, h);
    for (d, [r, g, b, a]) in img.px.iter_mut().zip(d.to_rgba8().as_chunks::<4>().0) {
        *d = [l(*r), l(*g), l(*b), f32::from(*a) / 255.0];
    }
    Some(img)
}

/// Reads until `needle` appears and returns what came before it; what follows stays in `buf`.
fn read_until(s: &mut TcpStream, buf: &mut Vec<u8>, needle: &[u8], cap: usize, stop: &AtomicBool) -> std::io::Result<Vec<u8>> {
    let mut chunk = [0u8; 16 << 10];
    loop {
        if let Some(i) = buf.windows(needle.len()).position(|w| w == needle) {
            let head = buf.get(..i).unwrap_or_default().to_vec();
            buf.drain(..i + needle.len());
            return Ok(head);
        }
        if buf.len() > cap {
            return Err(std::io::Error::other("a header or frame is too large"));
        }
        if stop.load(Ordering::Relaxed) {
            return Err(std::io::Error::other("stopped"));
        }
        let n = s.read(&mut chunk)?;
        if n == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        buf.extend_from_slice(chunk.get(..n).unwrap_or_default());
    }
}

/// Reads exactly `n` bytes, taking what `buf` already holds first.
fn read_exact_into(s: &mut TcpStream, buf: &mut Vec<u8>, n: usize, stop: &AtomicBool) -> std::io::Result<Vec<u8>> {
    let mut chunk = [0u8; 64 << 10];
    while buf.len() < n {
        if stop.load(Ordering::Relaxed) {
            return Err(std::io::Error::other("stopped"));
        }
        let k = s.read(&mut chunk)?;
        if k == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        buf.extend_from_slice(chunk.get(..k).unwrap_or_default());
    }
    let out = buf.get(..n).unwrap_or_default().to_vec();
    buf.drain(..n);
    Ok(out)
}

/// A header's value from a header block (case-insensitive name).
fn header<'a>(block: &'a str, name: &str) -> Option<&'a str> {
    block.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim().eq_ignore_ascii_case(name).then(|| v.trim())
    })
}

/// The multipart boundary a content type names, as written.
fn boundary_of(content_type: &str) -> Option<String> {
    content_type
        .split(';')
        .find_map(|p| {
            let (k, v) = p.trim().split_once('=')?;
            k.trim().eq_ignore_ascii_case("boundary").then(|| v.trim().trim_matches('"').trim_start_matches("--").to_string())
        })
        .filter(|b| !b.is_empty() && b.len() <= 70)
}

fn publish(shared: &Shared, jpeg: &[u8]) {
    if let Some(img) = decode_jpeg(jpeg) {
        if let Ok(mut l) = shared.latest.lock() {
            *l = Some(Arc::new(img));
        }
        shared.frames.fetch_add(1, Ordering::Relaxed);
        shared.say(None);
    } else {
        shared.say(Some("a frame from the stream is not a picture this node reads (JPEG)".into()));
    }
}

/// One connection: the request, then frames until the stream ends or the node stops.
fn session(host: &str, port: u16, path: &str, shared: &Shared) -> Result<(), String> {
    weavecraft_core::network::allowed_io("reading a stream").map_err(|e| e.to_string())?;
    let addr = (host, port).to_socket_addrs().map_err(|e| format!("cannot find {host}: {e}"))?.next().ok_or_else(|| format!("cannot find {host}"))?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).map_err(|e| format!("cannot connect to {addr}: {e}"))?;
    let io = |e: std::io::Error| e.to_string();
    s.set_read_timeout(Some(Duration::from_secs(5))).map_err(io)?;
    s.set_write_timeout(Some(Duration::from_secs(3))).map_err(io)?;
    s.write_all(format!("GET {path} HTTP/1.0\r\nHost: {host}\r\nUser-Agent: WeaveCraft\r\nAccept: */*\r\nConnection: close\r\n\r\n").as_bytes()).map_err(io)?;
    let mut buf = Vec::new();
    let head = read_until(&mut s, &mut buf, b"\r\n\r\n", MAX_HEADER, &shared.stop).map_err(io)?;
    let head = String::from_utf8_lossy(&head).into_owned();
    let status = head.lines().next().unwrap_or_default();
    if status.split_whitespace().nth(1) != Some("200") {
        return Err(format!("the server answered `{}`", status.chars().take(80).collect::<String>()));
    }
    let ctype = header(&head, "content-type").unwrap_or_default();
    shared.connected.store(true, Ordering::Relaxed);
    if ctype.to_ascii_lowercase().starts_with("multipart/") {
        let marker = format!("--{}", boundary_of(ctype).ok_or("the stream names no part boundary")?);
        while !shared.stop.load(Ordering::Relaxed) {
            read_until(&mut s, &mut buf, marker.as_bytes(), MAX_FRAME, &shared.stop).map_err(io)?;
            let part = read_until(&mut s, &mut buf, b"\r\n\r\n", MAX_HEADER, &shared.stop).map_err(io)?;
            let part = String::from_utf8_lossy(&part).into_owned();
            if part.trim_start().starts_with("--") {
                return Ok(()); // the closing boundary
            }
            let frame = match header(&part, "content-length").and_then(|v| v.parse::<usize>().ok()) {
                Some(n) if n <= MAX_FRAME => read_exact_into(&mut s, &mut buf, n, &shared.stop).map_err(io)?,
                Some(_) => return Err("a frame is larger than this node reads".into()),
                None => {
                    // no length: the frame runs to the next boundary, which is put back
                    let mut needle = b"\r\n".to_vec();
                    needle.extend_from_slice(marker.as_bytes());
                    let f = read_until(&mut s, &mut buf, &needle, MAX_FRAME, &shared.stop).map_err(io)?;
                    let mut rest = marker.as_bytes().to_vec();
                    rest.append(&mut buf);
                    buf = rest;
                    f
                }
            };
            publish(shared, &frame);
        }
        Ok(())
    } else {
        // a still: read it whole, then ask again at the poll rate
        let frame = match header(&head, "content-length").and_then(|v| v.parse::<usize>().ok()) {
            Some(n) if n <= MAX_FRAME => read_exact_into(&mut s, &mut buf, n, &shared.stop).map_err(io)?,
            Some(_) => return Err("the picture is larger than this node reads".into()),
            None => {
                let mut chunk = [0u8; 64 << 10];
                loop {
                    let k = s.read(&mut chunk).map_err(io)?;
                    if k == 0 {
                        break;
                    }
                    buf.extend_from_slice(chunk.get(..k).unwrap_or_default());
                    if buf.len() > MAX_FRAME {
                        return Err("the picture is larger than this node reads".into());
                    }
                }
                std::mem::take(&mut buf)
            }
        };
        publish(shared, &frame);
        let per_second = shared.poll_milli.load(Ordering::Relaxed).max(500) as f64 / 1000.0;
        std::thread::sleep(Duration::from_secs_f64(1.0 / per_second));
        Ok(())
    }
}

fn run(host: String, port: u16, path: String, shared: Arc<Shared>) {
    let mut pause = 0.25f64;
    while !shared.stop.load(Ordering::Relaxed) {
        match session(&host, port, &path, &shared) {
            Ok(()) => pause = 0.25,
            Err(e) => {
                if !shared.stop.load(Ordering::Relaxed) {
                    shared.say(Some(format!("{e}; trying again")));
                }
                pause = (pause * 2.0).min(5.0);
            }
        }
        shared.connected.store(false, Ordering::Relaxed);
        // sleep in short steps so a stop is quick
        let mut slept = 0.0;
        while slept < pause && !shared.stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(50));
            slept += 0.05;
        }
    }
}

struct StreamIn {
    text: String,
    shared: Option<Arc<Shared>>,
    problem: Option<String>,
    last: Option<Arc<Image>>,
}

fn make(_: &Setup) -> Box<dyn Processor> {
    Box::new(StreamIn { text: String::new(), shared: None, problem: None, last: None })
}

impl StreamIn {
    fn stop(&mut self) {
        if let Some(s) = self.shared.take() {
            s.stop.store(true, Ordering::Relaxed);
        }
    }

    fn start(&mut self) {
        self.stop();
        self.problem = None;
        if self.text.trim().is_empty() {
            return;
        }
        if let Err(e) = weavecraft_core::network::allowed("this node") {
            self.problem = Some(e);
            return;
        }
        match parse_url(&self.text) {
            Ok((host, port, path)) => {
                let shared = Arc::new(Shared { poll_milli: AtomicU64::new(10_000), ..Shared::default() });
                let s = shared.clone();
                match std::thread::Builder::new().name("weavecraft-stream-in".into()).spawn(move || run(host, port, path, s)) {
                    Ok(_) => self.shared = Some(shared),
                    Err(e) => self.problem = Some(format!("cannot start the reader: {e}")),
                }
            }
            Err(e) => self.problem = Some(e),
        }
    }
}

impl Drop for StreamIn {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Processor for StreamIn {
    fn set_texts(&mut self, texts: &[String]) {
        let t = texts.first().cloned().unwrap_or_default();
        if t != self.text || self.shared.is_none() {
            self.text = t;
            self.start();
        }
    }

    fn process(&mut self, _: &Cx, p: &[f64], _: &[&Value], o: &mut [Value]) {
        if weavecraft_core::network::is_off() && self.shared.is_some() {
            self.stop();
            self.problem = weavecraft_core::network::allowed("this node").err();
        }
        let (mut connected, mut frames) = (0.0, 0.0);
        if let Some(s) = &self.shared {
            s.poll_milli.store((pv(p, 0).clamp(0.5, 60.0) * 1000.0) as u64, Ordering::Relaxed);
            if let Ok(l) = s.latest.lock()
                && let Some(img) = l.as_ref()
            {
                self.last = Some(img.clone());
            }
            connected = if s.connected.load(Ordering::Relaxed) { 1.0 } else { 0.0 };
            frames = s.frames.load(Ordering::Relaxed) as f64;
            self.problem = s.problem.lock().ok().and_then(|p| p.clone());
        }
        set(o, 0, self.last.clone().map_or(Value::None, Value::Texture));
        set(o, 1, Value::Control(connected));
        set(o, 2, Value::Control(frames));
    }

    fn problem(&self) -> Option<String> {
        self.problem.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn jpeg(c: u8) -> Vec<u8> {
        let rgb = vec![c; 16 * 8 * 3];
        craft_image_codecs::web::encode_jpeg_rgb8(16, 8, &rgb, 90, false, false, None, None, None, None).unwrap()
    }

    #[test]
    fn addresses_are_read_and_bad_ones_refused() {
        assert_eq!(parse_url("http://cam.local:8080/video").unwrap(), ("cam.local".into(), 8080, "/video".into()));
        assert_eq!(parse_url("http://10.0.0.2").unwrap(), ("10.0.0.2".into(), 80, "/".into()));
        assert_eq!(parse_url("http://[::1]:81/x").unwrap(), ("::1".into(), 81, "/x".into()));
        for bad in ["", "https://x/", "rtsp://cam/", "http://", "http://u:p@h/", "http://h:99999/", "http://h/a b", "http://[::1/"] {
            assert!(parse_url(bad).is_err(), "{bad}");
        }
    }

    /// Serves `frames` JPEGs as one multipart stream, with or without part lengths.
    fn serve(frames: Vec<Vec<u8>>, lengths: bool) -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut req = [0u8; 1024];
            let _ = s.read(&mut req);
            s.write_all(b"HTTP/1.0 200 OK\r\nContent-Type: multipart/x-mixed-replace; boundary=Frame\r\n\r\n").unwrap();
            for f in frames {
                if lengths {
                    s.write_all(format!("--Frame\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n", f.len()).as_bytes()).unwrap();
                } else {
                    s.write_all(b"--Frame\r\nContent-Type: image/jpeg\r\n\r\n").unwrap();
                }
                s.write_all(&f).unwrap();
                s.write_all(b"\r\n").unwrap();
            }
            s.write_all(b"--Frame--\r\n").unwrap();
            // hold the connection open a moment so the reader sees every part
            std::thread::sleep(Duration::from_millis(500));
        });
        port
    }

    fn wait_for(n: &mut Box<dyn Processor>, frames: f64) -> Vec<Value> {
        let mut o = vec![Value::None, Value::None, Value::None];
        for _ in 0..200 {
            n.process(&Cx::at(0.0, 0.016, 0), &[10.0], &[], &mut o);
            if o[2].control().unwrap_or(0.0) >= frames {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        o
    }

    #[test]
    fn a_motion_jpeg_stream_becomes_the_newest_picture() {
        let _net = crate::net_test_lock();
        for lengths in [true, false] {
            let port = serve(vec![jpeg(20), jpeg(240)], lengths);
            let mut n = make(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
            n.set_texts(&[format!("http://127.0.0.1:{port}/stream")]);
            let o = wait_for(&mut n, 2.0);
            assert!(o[2].control().unwrap() >= 2.0, "lengths {lengths}: {:?}", n.problem());
            let pic = o[0].texture().unwrap();
            assert_eq!((pic.width, pic.height), (16, 8));
            assert!(pic.mean()[0] > 0.5, "the newest (bright) frame is shown");
        }
    }

    #[test]
    fn a_dead_address_says_so_and_never_blocks() {
        let _net = crate::net_test_lock();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        let mut n = make(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        n.set_texts(&[format!("http://127.0.0.1:{port}/")]);
        let mut o = vec![Value::None, Value::None, Value::None];
        let mut said = false;
        for _ in 0..100 {
            let t = std::time::Instant::now();
            n.process(&Cx::at(0.0, 0.016, 0), &[10.0], &[], &mut o);
            assert!(t.elapsed() < Duration::from_millis(100), "the node never waits on the network");
            if n.problem().is_some() {
                said = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(said);
        assert_eq!(o[1].control(), Some(0.0));
    }

    #[test]
    fn hostile_streams_never_panic() {
        let _net = crate::net_test_lock();
        let bodies: [&[u8]; 5] = [
            b"HTTP/1.0 200 OK\r\nContent-Type: multipart/x-mixed-replace; boundary=b\r\n\r\n--b\r\nContent-Length: 999999999999\r\n\r\n",
            b"HTTP/1.0 200 OK\r\nContent-Type: multipart/x-mixed-replace\r\n\r\n",
            b"HTTP/1.0 200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: 4\r\n\r\n\xff\xd8\xff\xd9",
            b"HTTP/1.0 404 Not Found\r\n\r\n",
            b"\x00\x01garbage",
        ];
        for body in bodies {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = l.local_addr().unwrap().port();
            let body = body.to_vec();
            std::thread::spawn(move || {
                if let Ok((mut s, _)) = l.accept() {
                    let mut req = [0u8; 1024];
                    let _ = s.read(&mut req);
                    let _ = s.write_all(&body);
                }
            });
            let shared = Shared { poll_milli: AtomicU64::new(60_000), ..Shared::default() };
            assert!(session("127.0.0.1", port, "/", &shared).is_err() || shared.frames.load(Ordering::Relaxed) == 0);
        }
    }
}
