//! Tempo sharing between WeaveCraft machines on one network: every peer follows one beat
//! timeline (a tempo and the moment its beat 0 fell), so their clip launches, quantised effects
//! and beat-synced nodes line up. Our own small protocol over UDP broadcast, no third-party
//! library or specification: a peer sends the timeline it follows once a second and whenever it
//! changes the tempo; the newest change wins (ties go to the higher peer id).
//!
//! Phase rests on the machines' own clocks: peers kept in time by the operating system's network
//! time agree to within a few milliseconds, which is what this promises.

use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The UDP port peers share.
pub const PORT: u16 = 7720;
/// How often a peer says where it is, in seconds.
const EVERY: f64 = 1.0;
/// A peer not heard from for this long has gone, in seconds.
const GONE: f64 = 5.0;
/// The largest message read.
const MAX_MESSAGE: usize = 512;
/// The most peers remembered.
const MAX_PEERS: usize = 64;

/// Seconds since the Unix epoch on this machine's clock.
pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// A beat timeline: `bpm`, and the moment (Unix seconds) its beat 0 fell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timeline {
    pub bpm: f64,
    pub origin: f64,
    /// When this tempo was set (Unix seconds; 0 for a peer that has set nothing yet).
    pub stamp: f64,
    /// The peer that set it.
    pub by: u64,
}

impl Timeline {
    /// The beat at Unix time `t`.
    pub fn beat_at(&self, t: f64) -> f64 {
        (t - self.origin) * self.bpm / 60.0
    }

    /// The same beat now but at `bpm`: the origin moves so the beat does not jump.
    fn retimed(&self, bpm: f64, t: f64, by: u64) -> Timeline {
        let beat = self.beat_at(t);
        Timeline { bpm, origin: t - beat * 60.0 / bpm.max(1.0), stamp: t, by }
    }

    /// Whether `other` is newer than this one.
    fn older_than(&self, other: &Timeline) -> bool {
        other.stamp > self.stamp || (other.stamp == self.stamp && other.by > self.by)
    }

    fn json(&self, peer: u64) -> String {
        serde_json::json!({"weave_tempo": 1, "peer": peer, "bpm": self.bpm, "origin": self.origin, "stamp": self.stamp, "by": self.by}).to_string()
    }

    /// A timeline read from a peer's message; `None` for anything malformed or out of range.
    pub fn parse(bytes: &[u8]) -> Option<(u64, Timeline)> {
        if bytes.len() > MAX_MESSAGE {
            return None;
        }
        let v: serde_json::Value = serde_json::from_slice(bytes).ok()?;
        if v.get("weave_tempo")?.as_u64()? != 1 {
            return None;
        }
        let num = |k: &str| v.get(k).and_then(serde_json::Value::as_f64).filter(|x| x.is_finite());
        let bpm = num("bpm")?;
        if !(20.0..=400.0).contains(&bpm) {
            return None;
        }
        let (origin, stamp) = (num("origin")?, num("stamp")?);
        // a timeline more than a day off this clock is a broken peer
        let t = now();
        if (origin - t).abs() > 1.0e7 || stamp < 0.0 || stamp > t + 86_400.0 {
            return None;
        }
        Some((v.get("peer")?.as_u64()?, Timeline { bpm, origin, stamp, by: v.get("by")?.as_u64()? }))
    }
}

#[derive(Debug)]
struct Shared {
    timeline: Timeline,
    /// Peers heard from and when (Unix seconds).
    peers: Vec<(u64, f64)>,
    /// Send now (the tempo changed here).
    tell: bool,
}

/// A running tempo peer. Dropping it leaves the network.
#[derive(Debug)]
pub struct TempoPeer {
    id: u64,
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for TempoPeer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl TempoPeer {
    /// Joins the tempo peers on `port` (normally [`PORT`]), starting from `bpm` at beat `beat`
    /// as a timeline that any peer already playing overrides.
    pub fn start(port: u16, bpm: f64, beat: f64) -> Result<TempoPeer, String> {
        weavecraft_core::network::allowed("tempo sharing")?;
        let socket = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::DGRAM, Some(socket2::Protocol::UDP)).map_err(|e| e.to_string())?;
        // several WeaveCraft windows on one machine share the port
        socket.set_reuse_address(true).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        socket.set_reuse_port(true).map_err(|e| e.to_string())?;
        socket.set_broadcast(true).map_err(|e| e.to_string())?;
        socket.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)).into()).map_err(|e| format!("Cannot listen for tempo peers on port {port}: {e}"))?;
        let socket: UdpSocket = socket.into();
        socket.set_read_timeout(Some(Duration::from_millis(100))).map_err(|e| e.to_string())?;
        let t = now();
        let id = (t.to_bits() ^ u64::from(std::process::id()).rotate_left(32)) | 1;
        let bpm = bpm.clamp(20.0, 400.0);
        let timeline = Timeline { bpm, origin: t - beat.max(0.0) * 60.0 / bpm, stamp: 0.0, by: id };
        let shared = Arc::new(Mutex::new(Shared { timeline, peers: Vec::new(), tell: true }));
        let stop = Arc::new(AtomicBool::new(false));
        let (s2, st2) = (shared.clone(), stop.clone());
        let thread = std::thread::Builder::new().name("weavecraft-tempo".into()).spawn(move || run(&socket, port, id, &s2, &st2)).map_err(|e| e.to_string())?;
        Ok(TempoPeer { id, shared, stop, thread: Some(thread) })
    }

    fn with<T>(&self, f: impl FnOnce(&mut Shared) -> T) -> T {
        match self.shared.lock() {
            Ok(mut g) => f(&mut g),
            Err(p) => f(&mut p.into_inner()),
        }
    }

    /// The timeline every peer follows.
    pub fn timeline(&self) -> Timeline {
        self.with(|s| s.timeline)
    }

    /// Sets the shared tempo from here, keeping the beat; the other peers follow.
    pub fn set_bpm(&self, bpm: f64) {
        if !bpm.is_finite() {
            return;
        }
        let id = self.id;
        self.with(|s| {
            s.timeline = s.timeline.retimed(bpm.clamp(20.0, 400.0), now(), id);
            s.tell = true;
        });
    }

    /// Peers heard from in the last few seconds (not counting this one).
    pub fn peers(&self) -> usize {
        let t = now();
        self.with(|s| s.peers.iter().filter(|(_, at)| t - at < GONE).count())
    }
}

fn run(socket: &UdpSocket, port: u16, id: u64, shared: &Mutex<Shared>, stop: &AtomicBool) {
    let mut buf = [0u8; MAX_MESSAGE];
    let mut last_sent = 0.0;
    let to = SocketAddr::from((Ipv4Addr::BROADCAST, port));
    while !stop.load(Ordering::Relaxed) {
        if let Ok((n, _)) = socket.recv_from(&mut buf)
            && let Some((peer, theirs)) = buf.get(..n).and_then(Timeline::parse)
            && peer != id
        {
            let t = now();
            let mut g = match shared.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            match g.peers.iter_mut().find(|(p, _)| *p == peer) {
                Some(p) => p.1 = t,
                None if g.peers.len() < MAX_PEERS => g.peers.push((peer, t)),
                None => {}
            }
            g.peers.retain(|(_, at)| t - at < GONE);
            if g.timeline.older_than(&theirs) {
                g.timeline = theirs;
            }
        }
        let t = now();
        let (tell, msg) = {
            let mut g = match shared.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            let tell = std::mem::take(&mut g.tell) || t - last_sent >= EVERY;
            (tell, g.timeline.json(id))
        };
        if tell {
            last_sent = t;
            // a network without broadcast still reaches peers on this machine
            if socket.send_to(msg.as_bytes(), to).is_err() {
                let _ = socket.send_to(msg.as_bytes(), (Ipv4Addr::LOCALHOST, port));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_retimed_timeline_keeps_the_beat_and_a_newer_one_wins() {
        let a = Timeline { bpm: 120.0, origin: 1000.0, stamp: 5.0, by: 1 };
        let b = a.retimed(90.0, 1010.0, 2);
        assert!((a.beat_at(1010.0) - b.beat_at(1010.0)).abs() < 1e-9);
        assert!(b.beat_at(1011.0) - b.beat_at(1010.0) < a.beat_at(1011.0) - a.beat_at(1010.0));
        assert!(a.older_than(&b) && !b.older_than(&a));
    }

    #[test]
    fn hostile_messages_are_ignored() {
        for m in [
            &b"{}"[..],
            b"not json",
            br#"{"weave_tempo":1,"peer":1,"bpm":1e9,"origin":0,"stamp":0,"by":1}"#,
            br#"{"weave_tempo":1,"peer":1,"bpm":120,"origin":1e300,"stamp":0,"by":1}"#,
        ] {
            assert!(Timeline::parse(m).is_none());
        }
        let ok = Timeline { bpm: 128.0, origin: now(), stamp: now(), by: 9 }.json(9);
        assert!(Timeline::parse(ok.as_bytes()).is_some_and(|(p, t)| p == 9 && t.bpm == 128.0));
    }
}
