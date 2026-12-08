//! Key-Value Store: talks to a key-value server that speaks RESP, the serialization protocol of
//! Redis-compatible servers (written from its published protocol description). It reads a key
//! every so often, writes a key, publishes to a channel or follows a channel, by its **Mode**.
//!
//! All network work happens on the node's own thread; a tick only hands over what to send and
//! picks up what arrived, so a slow or vanished server never stalls a clock. A bare port connects
//! to this machine (loopback); another machine is reached only when its address is typed in.
//! Replies are bounded ([`MAX_BULK`], [`MAX_ITEMS`], nesting); the network switch stops the node.

use std::io::{BufRead, BufReader, Read as _, Write as _};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::proto::parse_addr;
use crate::websocket::number_in;
use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, count, input, pv, set};

/// The largest bulk string read or written, in bytes.
pub const MAX_BULK: usize = 1 << 20;
/// The most items in one array reply.
pub const MAX_ITEMS: usize = 64;
const MAX_DEPTH: usize = 4;
const MAX_LINE: usize = 512;
const QUEUE: usize = 64;
const TIMEOUT: Duration = Duration::from_secs(3);
/// RESP's usual port.
pub const PORT: u16 = 6379;
const MODES: &[&str] = &["Read a key", "Write a key", "Publish to a channel", "Follow a channel"];

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "data.kv_store",
            "Key-Value Store",
            Place { family: Family::Data, workspace: Workspace::Live, clock: Clock::Control },
            "Talks to a key-value server (RESP): reads or writes a key, publishes to a channel or follows one, and gives the latest text and a number read from it.",
            make,
        )
        .i("send", K::Data)
        .i("value", K::Control)
        .o("text", K::Data)
        .o("value", K::Control)
        .o("connected", K::Control)
        .c("mode", "Mode", 0, MODES)
        .p("every", "Read every (s)", 0.5, 0.05, 60.0)
        .t("server", "Server (port, or address:port; RESP uses 6379)", "", false)
        .t("name", "Key or channel", "", false)
        .t("field", "Number from JSON field (empty: the first number)", "", false),
    );
}

// --- the protocol ---

/// One RESP reply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Simple(String),
    Error(String),
    Int(i64),
    /// A bulk string; `None` is the nil reply.
    Bulk(Option<Vec<u8>>),
    /// An array; `None` is the nil array.
    Array(Option<Vec<Reply>>),
}

impl Reply {
    /// The reply as text, when it is a string or a number.
    pub fn text(&self) -> Option<String> {
        match self {
            Reply::Simple(s) => Some(s.clone()),
            Reply::Int(i) => Some(i.to_string()),
            Reply::Bulk(Some(b)) => Some(String::from_utf8_lossy(b).into_owned()),
            _ => None,
        }
    }
}

/// A command as a RESP array of bulk strings.
pub fn command(args: &[&[u8]]) -> Vec<u8> {
    let mut out = format!("*{}\r\n", args.len()).into_bytes();
    for a in args {
        out.extend(format!("${}\r\n", a.len()).as_bytes());
        out.extend_from_slice(a);
        out.extend(b"\r\n");
    }
    out
}

fn line(r: &mut impl BufRead) -> Result<String, String> {
    let mut buf = Vec::new();
    r.take(MAX_LINE as u64).read_until(b'\n', &mut buf).map_err(|e| e.to_string())?;
    if buf.is_empty() {
        return Err("the server closed the connection".into());
    }
    if !buf.ends_with(b"\r\n") {
        return Err("a reply line is too long or cut short".into());
    }
    buf.truncate(buf.len() - 2);
    String::from_utf8(buf).map_err(|_| "a reply line is not text".into())
}

fn length(s: &str, max: usize) -> Result<Option<usize>, String> {
    let n: i64 = s.parse().map_err(|_| format!("`{s}` is not a length"))?;
    if n < 0 {
        return Ok(None);
    }
    let n = usize::try_from(n).map_err(|_| "a length is out of range".to_string())?;
    if n > max { Err(format!("a reply of {n} is larger than {max}")) } else { Ok(Some(n)) }
}

/// Reads one reply; anything malformed, too large or too deep is an error.
pub fn read_reply(r: &mut impl BufRead) -> Result<Reply, String> {
    read_at(r, 0)
}

fn read_at(r: &mut impl BufRead, depth: usize) -> Result<Reply, String> {
    if depth > MAX_DEPTH {
        return Err("a reply is nested too deeply".into());
    }
    let l = line(r)?;
    let (kind, rest) = l.split_at_checked(1).ok_or("an empty reply line")?;
    Ok(match kind {
        "+" => Reply::Simple(rest.to_string()),
        "-" => Reply::Error(rest.to_string()),
        ":" => Reply::Int(rest.parse().map_err(|_| format!("`{rest}` is not a number"))?),
        "$" => match length(rest, MAX_BULK)? {
            None => Reply::Bulk(None),
            Some(n) => {
                let mut b = vec![0; n + 2];
                r.read_exact(&mut b).map_err(|e| e.to_string())?;
                if !b.ends_with(b"\r\n") {
                    return Err("a bulk string does not end its line".into());
                }
                b.truncate(n);
                Reply::Bulk(Some(b))
            }
        },
        "*" => match length(rest, MAX_ITEMS)? {
            None => Reply::Array(None),
            Some(n) => Reply::Array(Some((0..n).map(|_| read_at(r, depth + 1)).collect::<Result<_, _>>()?)),
        },
        _ => return Err(format!("`{kind}` does not start a reply")),
    })
}

// --- the connection thread ---

enum Event {
    Open,
    Text(String),
    Closed,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Read,
    Write,
    Publish,
    Follow,
}

struct Job {
    addr: std::net::SocketAddr,
    mode: Mode,
    name: String,
    every: Duration,
}

fn ask(s: &mut TcpStream, r: &mut BufReader<TcpStream>, args: &[&[u8]]) -> Result<Reply, String> {
    s.write_all(&command(args)).map_err(|e| e.to_string())?;
    match read_reply(r)? {
        Reply::Error(e) => Err(format!("the server refused: {}", e.chars().take(200).collect::<String>())),
        ok => Ok(ok),
    }
}

fn run(job: &Job, out: &Receiver<String>, events: &SyncSender<Event>, stop: &AtomicBool) -> Result<(), String> {
    let mut s = TcpStream::connect_timeout(&job.addr, TIMEOUT).map_err(|e| format!("cannot reach {}: {e}", job.addr))?;
    s.set_read_timeout(Some(TIMEOUT)).map_err(|e| e.to_string())?;
    s.set_write_timeout(Some(TIMEOUT)).map_err(|e| e.to_string())?;
    let mut r = BufReader::new(s.try_clone().map_err(|e| e.to_string())?);
    let name = job.name.as_bytes();
    if job.mode == Mode::Follow {
        ask(&mut s, &mut r, &[b"SUBSCRIBE", name])?;
    }
    let _ = events.try_send(Event::Open);
    let mut next_read = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        match job.mode {
            Mode::Read => {
                if Instant::now() >= next_read {
                    if let Some(t) = ask(&mut s, &mut r, &[b"GET", name])?.text() {
                        let _ = events.try_send(Event::Text(t));
                    }
                    next_read = Instant::now() + job.every;
                }
                std::thread::sleep(Duration::from_millis(10).min(job.every));
            }
            Mode::Write | Mode::Publish => match out.recv_timeout(Duration::from_millis(100)) {
                Ok(v) => {
                    let verb: &[u8] = if job.mode == Mode::Write { b"SET" } else { b"PUBLISH" };
                    ask(&mut s, &mut r, &[verb, name, v.as_bytes()])?;
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            },
            Mode::Follow => {
                // wait briefly for the start of a message, then read it whole
                s.set_read_timeout(Some(Duration::from_millis(100))).map_err(|e| e.to_string())?;
                let waiting = match r.fill_buf() {
                    Ok([]) => return Err("the server closed the connection".into()),
                    Ok(_) => false,
                    Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => true,
                    Err(e) => return Err(e.to_string()),
                };
                s.set_read_timeout(Some(TIMEOUT)).map_err(|e| e.to_string())?;
                if waiting {
                    continue;
                }
                if let Reply::Array(Some(items)) = read_reply(&mut r)?
                    && items.first().and_then(Reply::text).is_some_and(|k| k.eq_ignore_ascii_case("message"))
                    && let Some(t) = items.get(2).and_then(Reply::text)
                {
                    let _ = events.try_send(Event::Text(t));
                }
            }
        }
    }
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

struct Kv {
    link: Option<Link>,
    server: String,
    name: String,
    field: String,
    /// The mode and read interval the link was made for.
    made: Option<(Mode, u64)>,
    text: Option<Arc<str>>,
    value: f64,
    connected: bool,
    sent: Option<String>,
    problem: Arc<Mutex<Option<String>>>,
}

fn make(_: &Setup) -> Box<dyn Processor> {
    Box::new(Kv {
        link: None,
        server: String::new(),
        name: String::new(),
        field: String::new(),
        made: None,
        text: None,
        value: 0.0,
        connected: false,
        sent: None,
        problem: Arc::new(Mutex::new(None)),
    })
}

impl Kv {
    fn say(&self, p: Option<String>) {
        if let Ok(mut g) = self.problem.lock() {
            *g = p;
        }
    }

    fn connect(&mut self, mode: Mode, every: f64) {
        self.link = None;
        self.connected = false;
        self.made = Some((mode, every.to_bits()));
        self.sent = None;
        self.say(None);
        if self.server.is_empty() {
            return;
        }
        if self.name.is_empty() {
            self.say(Some("type the key or channel name".into()));
            return;
        }
        if let Err(e) = weavecraft_core::network::allowed("Key-Value Store") {
            self.say(Some(e));
            return;
        }
        let Some(addr) = parse_addr(&self.server, PORT) else {
            self.say(Some(format!("`{}` is not an address", self.server)));
            return;
        };
        let (out_tx, out_rx) = sync_channel::<String>(QUEUE);
        let (ev_tx, ev_rx) = sync_channel::<Event>(QUEUE);
        let stop = Arc::new(AtomicBool::new(false));
        let job = Job { addr, mode, name: self.name.clone(), every: Duration::from_secs_f64(every.clamp(0.05, 60.0)) };
        let (stop2, problem) = (Arc::clone(&stop), Arc::clone(&self.problem));
        let spawned = std::thread::Builder::new().name("weavecraft-kv".into()).spawn(move || {
            let result = run(&job, &out_rx, &ev_tx, &stop2);
            if !stop2.load(Ordering::Relaxed) {
                let why = result.err().unwrap_or_else(|| "closed".into());
                if let Ok(mut g) = problem.lock() {
                    *g = Some(format!("Key-Value Store: {why}"));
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

impl Processor for Kv {
    fn set_texts(&mut self, texts: &[String]) {
        let t = |k: usize| texts.get(k).map_or("", |s| s.trim()).to_string();
        self.server = t(0);
        self.name = t(1).chars().filter(|c| !c.is_control()).take(512).collect();
        self.field = t(2);
        self.made = None; // connect again on the next tick
        self.link = None;
    }

    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let mode = match count(pv(p, 0).round(), 3) {
            1 => Mode::Write,
            2 => Mode::Publish,
            3 => Mode::Follow,
            _ => Mode::Read,
        };
        let every = pv(p, 1).clamp(0.05, 60.0);
        if weavecraft_core::network::is_off() {
            if self.link.take().is_some() || self.made.is_none() {
                self.connected = false;
                self.made = Some((mode, every.to_bits()));
                if !self.server.is_empty() {
                    self.say(weavecraft_core::network::allowed("Key-Value Store").err());
                }
            }
        } else if self.made != Some((mode, every.to_bits())) {
            self.connect(mode, every);
        }
        if let Some(link) = &self.link {
            for _ in 0..QUEUE {
                match link.events.try_recv() {
                    Ok(Event::Open) => self.connected = true,
                    Ok(Event::Text(t)) => {
                        if let Some(v) = number_in(&t, &self.field) {
                            self.value = v;
                        }
                        self.text = Some(Arc::from(t.as_str()));
                    }
                    Ok(Event::Closed) => self.connected = false,
                    Err(_) => break,
                }
            }
            if self.connected && matches!(mode, Mode::Write | Mode::Publish) {
                // the text input wins; else the number
                let want = match input(i, 0).text() {
                    Some(t) => Some(t.chars().take(MAX_BULK / 4).collect::<String>()),
                    None => input(i, 1).control().filter(|v| v.is_finite()).map(|v| format!("{v}")),
                };
                if let Some(w) = want.filter(|w| self.sent.as_ref() != Some(w))
                    && link.out.try_send(w.clone()).is_ok()
                {
                    self.sent = Some(w);
                }
            }
        }
        set(o, 0, self.text.as_ref().map_or(Value::None, |m| Value::Data(Arc::clone(m))));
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
    use proptest::prelude::*;
    use std::net::TcpListener;

    #[test]
    fn replies_read_back_and_hostile_ones_are_refused() {
        let mut r: &[u8] = b"+OK\r\n:42\r\n$5\r\nhello\r\n$-1\r\n*3\r\n$7\r\nmessage\r\n$2\r\nch\r\n$4\r\n12.5\r\n-ERR no\r\n";
        assert_eq!(read_reply(&mut r).unwrap(), Reply::Simple("OK".into()));
        assert_eq!(read_reply(&mut r).unwrap().text().as_deref(), Some("42"));
        assert_eq!(read_reply(&mut r).unwrap().text().as_deref(), Some("hello"));
        assert_eq!(read_reply(&mut r).unwrap(), Reply::Bulk(None));
        let Reply::Array(Some(a)) = read_reply(&mut r).unwrap() else { panic!("not an array") };
        assert_eq!(a[2].text().as_deref(), Some("12.5"));
        assert!(matches!(read_reply(&mut r).unwrap(), Reply::Error(_)));
        for bad in [&b"$99999999\r\n"[..], b"*100000\r\n", b"$3\r\nab\r\n", b"?\r\n", b"+no end", b"*1\r\n*1\r\n*1\r\n*1\r\n*1\r\n*1\r\n+x\r\n"] {
            let mut r = bad;
            assert!(read_reply(&mut r).is_err(), "{bad:?}");
        }
        assert_eq!(command(&[b"SET", b"k", b"v1"]), b"*3\r\n$3\r\nSET\r\n$1\r\nk\r\n$2\r\nv1\r\n");
    }

    proptest! {
        #[test]
        fn hostile_replies_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..300)) {
            let mut r = bytes.as_slice();
            let _ = read_reply(&mut r);
        }
    }

    /// A tiny RESP server on the loopback interface: GET answers the stored value, SET stores,
    /// PUBLISH counts, SUBSCRIBE acknowledges and then pushes one message.
    fn server() -> (String, Arc<Mutex<Vec<String>>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap().to_string();
        let log = Arc::new(Mutex::new(Vec::new()));
        let log2 = Arc::clone(&log);
        std::thread::spawn(move || {
            let store = Arc::new(Mutex::new(String::from("21.5")));
            for s in l.incoming() {
                let Ok(s) = s else { return };
                let (log, store) = (Arc::clone(&log2), Arc::clone(&store));
                std::thread::spawn(move || {
                    let mut w = s.try_clone().unwrap();
                    let mut r = BufReader::new(s);
                    while let Ok(Reply::Array(Some(args))) = read_reply(&mut r) {
                        let args: Vec<String> = args.iter().filter_map(Reply::text).collect();
                        log.lock().unwrap().push(args.join(" "));
                        let answer = match args[0].as_str() {
                            "GET" => {
                                let v = store.lock().unwrap().clone();
                                format!("${}\r\n{v}\r\n", v.len())
                            }
                            "SET" => {
                                *store.lock().unwrap() = args[2].clone();
                                "+OK\r\n".into()
                            }
                            "PUBLISH" => ":1\r\n".into(),
                            "SUBSCRIBE" => {
                                let c = &args[1];
                                let body = "{\"level\": 0.7}";
                                format!(
                                    "*3\r\n$9\r\nsubscribe\r\n${}\r\n{c}\r\n:1\r\n*3\r\n$7\r\nmessage\r\n${}\r\n{c}\r\n${}\r\n{body}\r\n",
                                    c.len(),
                                    c.len(),
                                    body.len()
                                )
                            }
                            _ => "-ERR unknown\r\n".into(),
                        };
                        if w.write_all(answer.as_bytes()).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        (at, log)
    }

    fn node(mode: f64, texts: &[&str]) -> (Box<dyn Processor>, Vec<f64>) {
        let d = crate::def("data.kv_store").unwrap();
        let mut n = d.make(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        n.set_texts(&texts.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let mut params = std::collections::BTreeMap::new();
        params.insert("mode".to_string(), mode);
        params.insert("every".to_string(), 0.05);
        (n, d.resolve(&params))
    }

    fn until(n: &mut dyn Processor, p: &[f64], i: &[&Value], o: &mut [Value], done: impl Fn(&[Value]) -> bool) {
        for _ in 0..400 {
            n.process(&Cx::at(0.0, 0.01, 0), p, i, o);
            if done(o) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("never got there: {o:?} ({:?})", n.problem());
    }

    #[test]
    fn the_node_reads_writes_publishes_and_follows() {
        let _l = crate::net_test_lock();
        let (at, log) = server();
        let mut o = vec![Value::None; 3];
        // read a key: its number arrives
        let (mut n, p) = node(0.0, &[&at, "level", ""]);
        until(n.as_mut(), &p, &[&crate::NONE, &crate::NONE], &mut o, |o| o[1] == Value::Control(21.5));
        assert_eq!(o[2], Value::Control(1.0));
        // write a key from the number input, once per change
        let (mut w, pw) = node(1.0, &[&at, "level", ""]);
        let three = Value::Control(3.0);
        until(w.as_mut(), &pw, &[&crate::NONE, &three], &mut o, |_| log.lock().unwrap().iter().any(|l| l == "SET level 3"));
        for _ in 0..5 {
            w.process(&Cx::at(0.0, 0.01, 0), &pw, &[&crate::NONE, &three], &mut o);
        }
        // publish the text input
        let (mut pb, pp) = node(2.0, &[&at, "news", ""]);
        let t = Value::Data(Arc::from("hi"));
        until(pb.as_mut(), &pp, &[&t, &crate::NONE], &mut o, |_| log.lock().unwrap().iter().any(|l| l == "PUBLISH news hi"));
        // follow a channel, reading a JSON field
        let (mut f, pf) = node(3.0, &[&at, "news", "level"]);
        let mut o = vec![Value::None; 3];
        until(f.as_mut(), &pf, &[&crate::NONE, &crate::NONE], &mut o, |o| o[1] == Value::Control(0.7));
        assert!(o[0].text().is_some_and(|t| t.contains("level")));
        let sets = log.lock().unwrap().iter().filter(|l| l.starts_with("SET")).count();
        assert_eq!(sets, 1, "an unchanged value is not written again");
    }

    #[test]
    fn the_node_is_off_without_an_address_and_with_the_network_off() {
        let _l = crate::net_test_lock();
        let mut o = vec![Value::None; 3];
        let (mut n, p) = node(0.0, &["", "k", ""]);
        n.process(&Cx::at(0.0, 0.01, 0), &p, &[&crate::NONE, &crate::NONE], &mut o);
        assert_eq!((n.problem(), &o[2]), (None, &Value::Control(0.0)));
        weavecraft_core::network::set_off(true);
        let (mut n, p) = node(0.0, &["6379", "k", ""]);
        n.process(&Cx::at(0.0, 0.01, 0), &p, &[&crate::NONE, &crate::NONE], &mut o);
        weavecraft_core::network::set_off(false);
        assert!(n.problem().is_some_and(|e| e.contains("network access is turned off")));
    }
}
