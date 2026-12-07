//! One graph across several machines: a leader sends its document, every edit it makes and its
//! transport time to followers over TCP; followers apply the edits and keep their time within a
//! frame of the leader's, so outputs on different machines show the same frame. Our own small
//! protocol of JSON lines:
//!
//! - leader → follower: `{"doc": …}` (the whole document, on joining and after undo or open),
//!   `{"cmd": …}` (one engine command), `{"pong": n, "t": seconds, "playing": bool}`;
//! - follower → leader: `{"ping": n}`, a few times a second. The round trip it measures gives the
//!   leader's time now: `t` plus half the round trip.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{Value as Json, json};
use weavecraft_engine::Command;
use weavecraft_graph::Document;

/// The TCP port a leader listens on unless asked otherwise.
pub const PORT: u16 = 7730;
/// The most followers one leader serves.
pub const MAX_FOLLOWERS: usize = 16;
/// The longest line read (a whole document).
const MAX_LINE: u64 = 32 << 20;

/// The leader's clock, shared with the threads that answer pings.
#[derive(Debug)]
struct Clock {
    time_bits: AtomicU64,
    playing: AtomicBool,
    at: Mutex<Instant>,
}

impl Clock {
    /// The leader's time now: the last time set plus what passed since, while playing.
    fn now(&self) -> (f64, bool) {
        let t = f64::from_bits(self.time_bits.load(Ordering::Relaxed));
        let playing = self.playing.load(Ordering::Relaxed);
        let since = match self.at.lock() {
            Ok(a) => a.elapsed().as_secs_f64(),
            Err(p) => p.into_inner().elapsed().as_secs_f64(),
        };
        (if playing { t + since } else { t }, playing)
    }
}

type Peers = Arc<Mutex<Vec<TcpStream>>>;

/// A running leader. Dropping it stops serving.
#[derive(Debug)]
pub struct Leader {
    peers: Peers,
    clock: Arc<Clock>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// The document a new follower is sent, kept current by [`Leader::send_doc`].
    doc: Arc<Mutex<String>>,
    pub addr: SocketAddr,
}

impl Drop for Leader {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn line(v: &Json) -> Vec<u8> {
    let mut s = v.to_string().into_bytes();
    s.push(b'\n');
    s
}

impl Leader {
    /// Leads on `port`, for this machine only or (`lan`) for the network too, starting from `doc`.
    pub fn start(port: u16, lan: bool, doc: &Document) -> Result<Leader, String> {
        weavecraft_core::network::allowed("multi-machine sync")?;
        let ip = if lan { Ipv4Addr::UNSPECIFIED } else { Ipv4Addr::LOCALHOST };
        let listener = TcpListener::bind((ip, port)).map_err(|e| format!("Cannot listen on port {port}: {e}"))?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        let peers: Peers = Arc::new(Mutex::new(Vec::new()));
        let clock = Arc::new(Clock { time_bits: AtomicU64::new(0), playing: AtomicBool::new(false), at: Mutex::new(Instant::now()) });
        let stop = Arc::new(AtomicBool::new(false));
        let doc = Arc::new(Mutex::new(json!({"doc": doc}).to_string()));
        let (p2, c2, s2, d2) = (peers.clone(), clock.clone(), stop.clone(), doc.clone());
        let thread = std::thread::Builder::new()
            .name("weavecraft-sync-lead".into())
            .spawn(move || {
                while !s2.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => welcome(stream, &p2, &c2, &d2, &s2),
                        Err(_) => std::thread::sleep(Duration::from_millis(50)),
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Leader { peers, clock, stop, thread: Some(thread), doc, addr })
    }

    fn broadcast(&self, v: &Json) {
        let bytes = line(v);
        let mut peers = match self.peers.lock() {
            Ok(p) => p,
            Err(p) => p.into_inner(),
        };
        // a follower that cannot take a line has gone
        peers.retain_mut(|s| s.write_all(&bytes).is_ok());
    }

    /// Sends the whole document (after undo, redo or opening another).
    pub fn send_doc(&self, doc: &Document) {
        let v = json!({ "doc": doc });
        if let Ok(mut d) = self.doc.lock() {
            *d = v.to_string();
        }
        self.broadcast(&v);
    }

    /// Sends one applied edit; `doc` is the document after it, for followers who join later.
    pub fn send_command(&self, cmd: &Command, doc: &Document) {
        if let Ok(mut d) = self.doc.lock() {
            *d = json!({ "doc": doc }).to_string();
        }
        self.broadcast(&json!({ "cmd": cmd }));
    }

    /// Sets the leader's time (seconds) and whether it is playing; pings are answered from it.
    pub fn set_time(&self, t: f64, playing: bool) {
        self.clock.time_bits.store(if t.is_finite() { t } else { 0.0 }.to_bits(), Ordering::Relaxed);
        self.clock.playing.store(playing, Ordering::Relaxed);
        if let Ok(mut a) = self.clock.at.lock() {
            *a = Instant::now();
        }
    }

    /// Followers connected.
    pub fn followers(&self) -> usize {
        self.peers.lock().map_or(0, |p| p.len())
    }
}

/// Takes a new follower: sends the document, then answers its pings on a thread of its own.
fn welcome(stream: TcpStream, peers: &Peers, clock: &Arc<Clock>, doc: &Arc<Mutex<String>>, stop: &Arc<AtomicBool>) {
    let mut guard = match peers.lock() {
        Ok(p) => p,
        Err(p) => p.into_inner(),
    };
    if guard.len() >= MAX_FOLLOWERS {
        return;
    }
    let _ = stream.set_nodelay(true);
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let Ok(mut writer) = stream.try_clone() else { return };
    let first = doc.lock().map(|d| d.clone()).unwrap_or_default();
    if writer.write_all(first.as_bytes()).is_err() || writer.write_all(b"\n").is_err() {
        return;
    }
    let Ok(reader) = stream.try_clone() else { return };
    guard.push(writer);
    drop(guard);
    let (clock, stop, peers) = (clock.clone(), stop.clone(), peers.clone());
    let _ = std::thread::Builder::new().name("weavecraft-sync-follower".into()).spawn(move || {
        let _ = reader.set_read_timeout(Some(Duration::from_millis(500)));
        let mut lines = BufReader::new(reader);
        let mut buf = String::new();
        while !stop.load(Ordering::Relaxed) {
            buf.clear();
            match (&mut lines).take(4096).read_line(&mut buf) {
                Ok(0) => return,
                Ok(_) => {
                    let Some(n) = serde_json::from_str::<Json>(&buf).ok().and_then(|v| v.get("ping").and_then(Json::as_u64)) else { continue };
                    let (t, playing) = clock.now();
                    let bytes = line(&json!({"pong": n, "t": t, "playing": playing}));
                    let mut ps = match peers.lock() {
                        Ok(p) => p,
                        Err(p) => p.into_inner(),
                    };
                    // answer on this follower's own stream (the one whose peer address matches)
                    let me = lines.get_ref().peer_addr().ok();
                    if let Some(s) = ps.iter_mut().find(|s| s.peer_addr().ok() == me) {
                        let _ = s.write_all(&bytes);
                    }
                }
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                Err(_) => return,
            }
        }
    });
}

/// What a follower hears.
#[derive(Clone, Debug, PartialEq)]
pub enum Heard {
    Doc(Box<Document>),
    Command(Box<Command>),
    /// The leader's time now (its time plus half the round trip) and whether it plays, with the
    /// round trip in seconds.
    Time {
        t: f64,
        playing: bool,
        rtt: f64,
    },
}

/// A follower connection. Dropping it leaves.
#[derive(Debug)]
pub struct Follower {
    rx: Receiver<Heard>,
    writer: TcpStream,
    sent: Arc<Mutex<Vec<(u64, Instant)>>>,
    next: u64,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Follower {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.writer.shutdown(std::net::Shutdown::Both);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// One line from the leader, as what it means; `None` for anything else.
fn hear(text: &str, sent: &Mutex<Vec<(u64, Instant)>>) -> Option<Heard> {
    let v: Json = serde_json::from_str(text).ok()?;
    if let Some(d) = v.get("doc") {
        let doc: Document = serde_json::from_value(d.clone()).ok()?;
        return Some(Heard::Doc(Box::new(doc.sanitized().ok()?)));
    }
    if let Some(c) = v.get("cmd") {
        return Some(Heard::Command(Box::new(serde_json::from_value(c.clone()).ok()?)));
    }
    let n = v.get("pong")?.as_u64()?;
    let t = v.get("t")?.as_f64().filter(|t| t.is_finite())?;
    let playing = v.get("playing")?.as_bool()?;
    let mut s = sent.lock().ok()?;
    let at = s.iter().position(|(k, _)| *k == n)?;
    let (_, when) = s.remove(at);
    let rtt = when.elapsed().as_secs_f64();
    Some(Heard::Time { t: if playing { t + rtt / 2.0 } else { t }, playing, rtt })
}

impl Follower {
    /// Follows the leader at `addr` (`host:port`).
    pub fn connect(addr: &str) -> Result<Follower, String> {
        weavecraft_core::network::allowed("multi-machine sync")?;
        let to: SocketAddr =
            std::net::ToSocketAddrs::to_socket_addrs(addr).map_err(|e| format!("{addr}: {e}"))?.next().ok_or_else(|| format!("{addr}: no address"))?;
        let stream = TcpStream::connect_timeout(&to, Duration::from_secs(3)).map_err(|e| format!("Cannot reach {addr}: {e}"))?;
        let _ = stream.set_nodelay(true);
        let reader = stream.try_clone().map_err(|e| e.to_string())?;
        let (tx, rx): (Sender<Heard>, Receiver<Heard>) = channel();
        let sent = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (s2, st2) = (sent.clone(), stop.clone());
        let thread = std::thread::Builder::new()
            .name("weavecraft-sync-follow".into())
            .spawn(move || {
                let mut lines = BufReader::new(reader);
                let mut buf = String::new();
                while !st2.load(Ordering::Relaxed) {
                    buf.clear();
                    match (&mut lines).take(MAX_LINE).read_line(&mut buf) {
                        Ok(0) | Err(_) => return,
                        Ok(_) => {
                            if let Some(h) = hear(&buf, &s2)
                                && tx.send(h).is_err()
                            {
                                return;
                            }
                        }
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Follower { rx, writer: stream, sent, next: 0, stop, thread: Some(thread) })
    }

    /// Asks the leader for its time; the answer comes back as [`Heard::Time`].
    pub fn ping(&mut self) -> bool {
        self.next += 1;
        if let Ok(mut s) = self.sent.lock() {
            s.push((self.next, Instant::now()));
            // unanswered pings are forgotten after a while
            if s.len() > 32 {
                s.remove(0);
            }
        }
        self.writer.write_all(&line(&json!({"ping": self.next}))).is_ok()
    }

    /// What arrived since the last call (at most `max`).
    pub fn poll(&self, max: usize) -> Vec<Heard> {
        self.rx.try_iter().take(max).collect()
    }

    /// Whether the connection is still up.
    pub fn connected(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_follower_gets_the_document_edits_and_the_leaders_time() {
        let mut doc = Document::new("sync");
        let leader = Leader::start(0, false, &doc).unwrap();
        let mut f = Follower::connect(&leader.addr.to_string()).unwrap();
        let wait = |f: &Follower, want: &dyn Fn(&Heard) -> bool| {
            let until = Instant::now() + Duration::from_secs(5);
            while Instant::now() < until {
                for h in f.poll(64) {
                    if want(&h) {
                        return Some(h);
                    }
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            None
        };
        assert!(wait(&f, &|h| matches!(h, Heard::Doc(d) if d.title == "sync")).is_some(), "the document on joining");
        let until = Instant::now() + Duration::from_secs(5);
        while leader.followers() == 0 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        doc.title = "renamed".into();
        leader.send_command(&Command::Rename { title: "renamed".into() }, &doc);
        assert!(wait(&f, &|h| matches!(h, Heard::Command(c) if **c == Command::Rename { title: "renamed".into() })).is_some(), "an edit");
        leader.set_time(12.0, true);
        assert!(f.ping());
        let Some(Heard::Time { t, playing, rtt }) = wait(&f, &|h| matches!(h, Heard::Time { .. })) else { panic!("no time") };
        assert!(playing && (12.0..13.0).contains(&t) && rtt < 1.0, "{t} {rtt}");
    }

    #[test]
    fn hostile_lines_are_ignored() {
        let sent = Mutex::new(Vec::new());
        for l in ["", "{", "[1]", r#"{"doc": 5}"#, r#"{"cmd": {"cmd": "nope"}}"#, r#"{"pong": 1, "t": 1, "playing": true}"#] {
            assert!(hear(l, &sent).is_none(), "{l}");
        }
    }
}
