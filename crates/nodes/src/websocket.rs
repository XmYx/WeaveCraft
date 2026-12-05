//! A WebSocket client node, written from RFC 6455: it connects to a `ws://` server (plain TCP, no
//! TLS), sends its inputs as text messages and gives the latest text message it received, with a
//! number read from it.
//!
//! All network work happens on the node's own thread; a tick only hands over what to send and
//! picks up what arrived, so a slow or vanished server never stalls a clock. A bare port connects
//! to this machine (loopback); another machine is reached only when its address is typed in.
//! Messages over [`MAX_MESSAGE`] bytes close the connection. The network switch
//! ([`weavecraft_core::network`]) stops the node.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher as _, Hasher as _};
use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::proto::parse_addr;
use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, input, set};

/// The largest message sent or received, in bytes.
pub const MAX_MESSAGE: usize = 1 << 20;
/// The largest handshake answer read.
const MAX_HANDSHAKE: usize = 8 << 10;
/// Messages waiting in each direction at most; more are dropped (oldest kept).
const QUEUE: usize = 256;
const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const TIMEOUT: Duration = Duration::from_secs(3);

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "data.websocket",
            "WebSocket",
            Place { family: Family::Data, workspace: Workspace::Live, clock: Clock::Control },
            "Talks to a WebSocket server: sends its text and number inputs, gives the latest message and a number read from it.",
            make,
        )
        .i("send", K::Data)
        .i("value", K::Control)
        .o("message", K::Data)
        .o("value", K::Control)
        .o("connected", K::Control)
        .t("server", "Server (port, or ws://address:port/path)", "", false)
        .t("field", "Number from JSON field (empty: the first number)", "", false),
    );
}

// --- SHA-1 (FIPS 180-4) and base64 (RFC 4648), for the handshake's accept key ---

/// The SHA-1 digest of `data`.
pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0];
    let mut msg = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_be_bytes());
    for block in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for (wi, c) in w.iter_mut().zip(block.as_chunks::<4>().0) {
            *wi = u32::from_be_bytes(*c);
        }
        for t in 16..80 {
            w[t] = (w[t - 3] ^ w[t - 8] ^ w[t - 14] ^ w[t - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (t, wt) in w.iter().enumerate() {
            let (f, k) = match t {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let tmp = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*wt);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = tmp;
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 20];
    for (o, x) in out.as_chunks_mut::<4>().0.iter_mut().zip(h) {
        *o = x.to_be_bytes();
    }
    out
}

/// Standard base64 with padding.
pub fn base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(c.get(1).copied().unwrap_or(0)) << 8) | u32::from(c.get(2).copied().unwrap_or(0));
        let ch = |i: u32| char::from(A[((n >> i) & 63) as usize]);
        s.push(ch(18));
        s.push(ch(12));
        s.push(if c.len() > 1 { ch(6) } else { '=' });
        s.push(if c.len() > 2 { ch(0) } else { '=' });
    }
    s
}

/// The `Sec-WebSocket-Accept` a server answers to `key`.
pub fn accept_key(key: &str) -> String {
    base64(&sha1(format!("{key}{GUID}").as_bytes()))
}

// --- frames ---

/// One frame read from the wire.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub fin: bool,
    pub opcode: u8,
    pub payload: Vec<u8>,
}

/// The frame at the start of `buf` and the bytes it used; `Ok(None)` while it is incomplete.
pub fn parse_frame(buf: &[u8]) -> Result<Option<(Frame, usize)>, String> {
    let (Some(&b0), Some(&b1)) = (buf.first(), buf.get(1)) else { return Ok(None) };
    let (fin, opcode, masked) = (b0 & 0x80 != 0, b0 & 0x0F, b1 & 0x80 != 0);
    let mut at = 2usize;
    let len = match b1 & 0x7F {
        126 => {
            let Some(b) = buf.get(2..4) else { return Ok(None) };
            at = 4;
            u64::from(u16::from_be_bytes([b[0], b[1]]))
        }
        127 => {
            let Some(b) = buf.get(2..10) else { return Ok(None) };
            at = 10;
            b.iter().fold(0u64, |n, x| (n << 8) | u64::from(*x))
        }
        n => u64::from(n),
    };
    if len > MAX_MESSAGE as u64 {
        return Err(format!("a message of {len} bytes is over the {MAX_MESSAGE}-byte limit"));
    }
    let mask = if masked {
        let Some(m) = buf.get(at..at + 4) else { return Ok(None) };
        at += 4;
        Some([m[0], m[1], m[2], m[3]])
    } else {
        None
    };
    let end = at + len as usize;
    let Some(body) = buf.get(at..end) else { return Ok(None) };
    let payload = match mask {
        Some(m) => body.iter().zip(m.iter().cycle()).map(|(b, k)| b ^ k).collect(),
        None => body.to_vec(),
    };
    Ok(Some((Frame { fin, opcode, payload }, end)))
}

/// A frame as a client sends it: final, masked with `mask`.
pub fn client_frame(opcode: u8, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut v = vec![0x80 | (opcode & 0x0F)];
    match payload.len() {
        n if n < 126 => v.push(0x80 | n as u8),
        n if n <= 0xFFFF => {
            v.push(0x80 | 126);
            v.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            v.push(0x80 | 127);
            v.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    v.extend_from_slice(&mask);
    v.extend(payload.iter().zip(mask.iter().cycle()).map(|(b, k)| b ^ k));
    v
}

/// The number a message carries: JSON field `field` (dotted for nested objects) when given,
/// else the first number in the text.
pub fn number_in(text: &str, field: &str) -> Option<f64> {
    let field = field.trim();
    if !field.is_empty() {
        let json: serde_json::Value = serde_json::from_str(text).ok()?;
        let mut at = &json;
        for part in field.split('.') {
            at = at.get(part)?;
        }
        return at.as_f64().filter(|v| v.is_finite());
    }
    let start = text.find(|c: char| c.is_ascii_digit() || c == '-' || c == '.')?;
    let rest = text.get(start..)?;
    let end = rest.find(|c: char| !(c.is_ascii_digit() || matches!(c, '-' | '+' | '.' | 'e' | 'E'))).unwrap_or(rest.len());
    (1..=end).rev().find_map(|n| rest.get(..n)?.parse::<f64>().ok()).filter(|v| v.is_finite())
}

// --- the connection thread ---

enum Event {
    Open,
    Text(String),
    Closed,
}

fn random_u64() -> u64 {
    RandomState::new().build_hasher().finish()
}

/// Splits `ws://host:port/path` (or a bare port, or `host:port`) into an address text and a path.
fn split_url(url: &str) -> Result<(String, String), String> {
    let u = url.trim();
    if u.starts_with("wss://") {
        return Err("secure WebSocket (wss://) is not supported; use ws://".into());
    }
    let rest = u.strip_prefix("ws://").unwrap_or(u);
    let (host, path) = match rest.find('/') {
        Some(i) => (rest.get(..i).unwrap_or_default(), rest.get(i..).unwrap_or("/")),
        None => (rest, "/"),
    };
    if path.chars().any(|c| c.is_control() || c == ' ') || path.len() > 1024 {
        return Err("the path has spaces or control characters".into());
    }
    Ok((host.to_string(), path.to_string()))
}

fn handshake(s: &mut TcpStream, host: &str, path: &str) -> Result<(), String> {
    let key = base64(&[random_u64().to_le_bytes(), random_u64().to_le_bytes()].concat());
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut got = Vec::new();
    let mut byte = [0u8; 1];
    while !got.ends_with(b"\r\n\r\n") {
        if got.len() > MAX_HANDSHAKE {
            return Err("the server's answer is too long".into());
        }
        match s.read(&mut byte) {
            Ok(1) => got.push(byte[0]),
            Ok(_) => return Err("the server closed the connection".into()),
            Err(e) => return Err(e.to_string()),
        }
    }
    let text = String::from_utf8_lossy(&got);
    let mut lines = text.split("\r\n");
    if !lines.next().is_some_and(|l| l.starts_with("HTTP/1.1 101")) {
        return Err("the server did not switch to WebSocket".into());
    }
    let want = accept_key(&key);
    let ok = lines.filter_map(|l| l.split_once(':')).any(|(k, v)| k.trim().eq_ignore_ascii_case("sec-websocket-accept") && v.trim() == want);
    if ok { Ok(()) } else { Err("the server's accept key is wrong".into()) }
}

fn send(s: &mut TcpStream, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
    let m = random_u64().to_le_bytes();
    s.write_all(&client_frame(opcode, payload, [m[0], m[1], m[2], m[3]]))
}

fn run(url: &str, out: &Receiver<String>, events: &SyncSender<Event>, stop: &AtomicBool) -> Result<(), String> {
    weavecraft_core::network::allowed("WebSocket")?;
    let (host, path) = split_url(url)?;
    let addr = parse_addr(&host, 80).ok_or_else(|| format!("`{host}` is not an address"))?;
    let mut s = TcpStream::connect_timeout(&addr, TIMEOUT).map_err(|e| format!("cannot connect to {addr}: {e}"))?;
    s.set_read_timeout(Some(TIMEOUT)).map_err(|e| e.to_string())?;
    s.set_write_timeout(Some(TIMEOUT)).map_err(|e| e.to_string())?;
    handshake(&mut s, &addr.to_string(), &path)?;
    s.set_read_timeout(Some(Duration::from_millis(20))).map_err(|e| e.to_string())?;
    let _ = events.try_send(Event::Open);
    let (mut buf, mut message, mut tmp) = (Vec::new(), Vec::new(), vec![0u8; 16 << 10]);
    while !stop.load(Ordering::Relaxed) && !weavecraft_core::network::is_off() {
        loop {
            match out.try_recv() {
                Ok(text) => send(&mut s, 1, text.as_bytes()).map_err(|e| e.to_string())?,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Ok(()),
            }
        }
        match s.read(&mut tmp) {
            Ok(0) => return Err("the server closed the connection".into()),
            Ok(n) => buf.extend_from_slice(tmp.get(..n).unwrap_or_default()),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => continue,
            Err(e) => return Err(e.to_string()),
        }
        while let Some((f, used)) = parse_frame(&buf)? {
            buf.drain(..used);
            match f.opcode {
                0 | 1 => {
                    if message.len() + f.payload.len() > MAX_MESSAGE {
                        return Err(format!("a message is over the {MAX_MESSAGE}-byte limit"));
                    }
                    message.extend_from_slice(&f.payload);
                    if f.fin {
                        let text = String::from_utf8_lossy(&std::mem::take(&mut message)).into_owned();
                        let _ = events.try_send(Event::Text(text));
                    }
                }
                8 => {
                    let _ = send(&mut s, 8, &[]);
                    return Err("the server closed the connection".into());
                }
                9 => send(&mut s, 10, &f.payload).map_err(|e| e.to_string())?,
                _ => {}
            }
        }
    }
    let _ = send(&mut s, 8, &[]);
    Ok(())
}

// --- the node ---

struct Link {
    out: SyncSender<String>,
    events: Receiver<Event>,
    stop: Arc<AtomicBool>,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

struct Ws {
    link: Option<Link>,
    field: String,
    message: Option<Arc<str>>,
    value: f64,
    connected: bool,
    sent_text: Option<Arc<str>>,
    sent_value: Option<f64>,
    problem: Arc<Mutex<Option<String>>>,
}

fn make(_: &Setup) -> Box<dyn Processor> {
    Box::new(Ws {
        link: None,
        field: String::new(),
        message: None,
        value: 0.0,
        connected: false,
        sent_text: None,
        sent_value: None,
        problem: Arc::new(Mutex::new(None)),
    })
}

impl Ws {
    fn say(&self, p: Option<String>) {
        if let Ok(mut g) = self.problem.lock() {
            *g = p;
        }
    }

    fn connect(&mut self, url: &str) {
        self.link = None;
        self.connected = false;
        self.say(None);
        if url.trim().is_empty() {
            return;
        }
        if let Err(e) = weavecraft_core::network::allowed("WebSocket") {
            self.say(Some(e));
            return;
        }
        let (out_tx, out_rx) = sync_channel::<String>(QUEUE);
        let (ev_tx, ev_rx) = sync_channel::<Event>(QUEUE);
        let stop = Arc::new(AtomicBool::new(false));
        let (url, stop2, problem) = (url.to_string(), Arc::clone(&stop), Arc::clone(&self.problem));
        let spawned = std::thread::Builder::new().name("weavecraft-websocket".into()).spawn(move || {
            let why = match run(&url, &out_rx, &ev_tx, &stop2) {
                Ok(()) => "closed".to_string(),
                Err(e) => e,
            };
            if !stop2.load(Ordering::Relaxed) {
                if let Ok(mut g) = problem.lock() {
                    *g = Some(format!("WebSocket: {why}"));
                }
                let _ = ev_tx.try_send(Event::Closed);
            }
        });
        match spawned {
            Ok(_) => self.link = Some(Link { out: out_tx, events: ev_rx, stop }),
            Err(e) => self.say(Some(format!("cannot start the connection: {e}"))),
        }
    }
}

impl Processor for Ws {
    fn set_texts(&mut self, texts: &[String]) {
        self.field = texts.get(1).map_or("", |s| s.trim()).to_string();
        self.connect(texts.first().map_or("", String::as_str));
    }

    fn process(&mut self, _: &Cx, _: &[f64], i: &[&Value], o: &mut [Value]) {
        if weavecraft_core::network::is_off() && self.link.take().is_some() {
            self.connected = false;
            self.say(weavecraft_core::network::allowed("WebSocket").err());
        }
        if let Some(link) = &self.link {
            for _ in 0..QUEUE {
                match link.events.try_recv() {
                    Ok(Event::Open) => self.connected = true,
                    Ok(Event::Text(t)) => {
                        if let Some(v) = number_in(&t, &self.field) {
                            self.value = v;
                        }
                        self.message = Some(Arc::from(t.as_str()));
                    }
                    Ok(Event::Closed) => self.connected = false,
                    Err(_) => break,
                }
            }
            if self.connected {
                if let Some(t) = input(i, 0).text().filter(|t| self.sent_text.as_deref() != Some(*t)) {
                    let t: String = t.chars().take(MAX_MESSAGE / 4).collect();
                    if link.out.try_send(t.clone()).is_ok() {
                        self.sent_text = Some(Arc::from(t.as_str()));
                    }
                }
                if let Some(v) = input(i, 1).control().filter(|v| v.is_finite() && self.sent_value != Some(*v))
                    && link.out.try_send(format!("{v}")).is_ok()
                {
                    self.sent_value = Some(v);
                }
            }
        }
        set(o, 0, self.message.as_ref().map_or(Value::None, |m| Value::Data(Arc::clone(m))));
        set(o, 1, Value::Control(self.value));
        set(o, 2, Value::Control(if self.connected { 1.0 } else { 0.0 }));
    }

    fn problem(&self) -> Option<String> {
        self.problem.lock().ok().and_then(|g| g.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn the_handshake_key_matches_the_rfc() {
        assert_eq!(hex(&sha1(b"abc")), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(hex(&sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(hex(&sha1(&[b'a'; 1000])), "291e9a6c66994949b57ba5e650361e98fc36b1ba");
        assert_eq!(base64(b"foob"), "Zm9vYg==");
        assert_eq!(base64(b"fooba"), "Zm9vYmE=");
        // RFC 6455 section 1.3
        assert_eq!(accept_key("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }

    #[test]
    fn frames_round_trip_and_hostile_ones_are_refused() {
        for len in [0usize, 5, 125, 126, 70_000] {
            let payload: Vec<u8> = (0..len).map(|i| i as u8).collect();
            let wire = client_frame(1, &payload, [1, 2, 3, 4]);
            assert_eq!(parse_frame(&wire[..wire.len() - 1]).unwrap(), None, "incomplete");
            let (f, used) = parse_frame(&wire).unwrap().unwrap();
            assert_eq!((f.fin, f.opcode, used), (true, 1, wire.len()));
            assert_eq!(f.payload, payload);
        }
        assert!(parse_frame(&[0x81, 127, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]).is_err(), "an absurd length");
        assert_eq!(parse_frame(&[0x81]).unwrap(), None);
    }

    #[test]
    fn numbers_are_read_from_text_or_a_json_field() {
        assert_eq!(number_in("level 0.25 now", ""), Some(0.25));
        assert_eq!(number_in("{\"a\":{\"b\":-3}}", "a.b"), Some(-3.0));
        assert_eq!(number_in("{\"a\":1}", "x"), None);
        assert_eq!(number_in("no digits", ""), None);
        assert!(split_url("wss://x").is_err());
        assert_eq!(split_url("ws://127.0.0.1:9/feed").unwrap(), ("127.0.0.1:9".into(), "/feed".into()));
    }

    /// A one-connection server on loopback: it answers the handshake, then echoes each text
    /// message back with `echo: ` in front.
    fn echo_server() -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let Ok((mut s, _)) = l.accept() else { return };
            let mut head = Vec::new();
            let mut b = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") && s.read(&mut b).unwrap_or(0) == 1 {
                head.push(b[0]);
            }
            let head = String::from_utf8_lossy(&head).into_owned();
            let key = head.lines().find_map(|l| l.strip_prefix("Sec-WebSocket-Key: ")).unwrap_or_default().trim().to_string();
            let answer =
                format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n", accept_key(&key));
            let _ = s.write_all(answer.as_bytes());
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            loop {
                let Ok(n) = s.read(&mut tmp) else { return };
                if n == 0 {
                    return;
                }
                buf.extend_from_slice(&tmp[..n]);
                while let Ok(Some((f, used))) = parse_frame(&buf) {
                    buf.drain(..used);
                    if f.opcode == 8 {
                        return;
                    }
                    let reply = format!("echo: {}", String::from_utf8_lossy(&f.payload));
                    let mut frame = vec![0x81, reply.len() as u8];
                    frame.extend_from_slice(reply.as_bytes());
                    let _ = s.write_all(&frame);
                }
            }
        });
        port
    }

    #[test]
    fn the_node_talks_to_a_server_on_loopback() {
        let _l = crate::net_test_lock();
        let port = echo_server();
        let mut n = make(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        n.set_texts(&[port.to_string(), String::new()]);
        let mut o = vec![Value::None; 3];
        let cx = Cx::at(0.0, 0.001, 0);
        for _ in 0..500 {
            n.process(&cx, &[], &[&Value::None, &Value::Control(0.5)], &mut o);
            if o[0].text().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(o[2], Value::Control(1.0), "connected: {:?}", n.problem());
        assert_eq!(o[0].text(), Some("echo: 0.5"));
        assert_eq!(o[1], Value::Control(0.5));
        // a server that is not there is a problem, not a stall
        n.set_texts(&["127.0.0.1:1".into(), String::new()]);
        for _ in 0..300 {
            n.process(&cx, &[], &[&Value::None, &Value::None], &mut o);
            if n.problem().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(n.problem().is_some());
    }
}
