//! Discovery: the remote control announced on the local network by multicast DNS service
//! discovery (RFC 6762 and RFC 6763) as an OSCQuery server, `_oscjson._tcp`, so control apps
//! find it without typing an address.
//!
//! The responder joins the multicast DNS group beside any responder the system already runs
//! (the port is shared), announces the service when it starts and every minute, answers
//! questions for the service or its instance, and says goodbye (records with no lifetime) when
//! it stops. Packets are built and read here from the RFC's wire format; a hostile packet is
//! read within bounds and otherwise ignored.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// The service type an OSCQuery server is announced as.
pub const SERVICE: &str = "_oscjson._tcp.local";
/// The multicast DNS group and port.
pub const GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
pub const PORT: u16 = 5353;
/// How long other machines keep the records, in seconds.
pub const TTL: u32 = 120;

const TYPE_A: u16 = 1;
const TYPE_PTR: u16 = 12;
const TYPE_TXT: u16 = 16;
const TYPE_SRV: u16 = 33;
const TYPE_ANY: u16 = 255;
const CLASS_IN: u16 = 1;
const FLUSH: u16 = 0x8000;

/// A DNS label from free text: letters, digits, spaces and dashes, at most 63 bytes.
pub fn label(text: &str) -> String {
    let mut s: String = text.chars().filter(|c| c.is_ascii_alphanumeric() || *c == ' ' || *c == '-').collect();
    s.truncate(63);
    let s = s.trim().to_string();
    if s.is_empty() { "WeaveCraft".into() } else { s }
}

fn push_label(out: &mut Vec<u8>, part: &str) {
    let b = part.as_bytes();
    let n = b.len().min(63);
    out.push(n as u8);
    out.extend(b.iter().take(n));
}

fn name(out: &mut Vec<u8>, dotted: &str) {
    // the instance's label keeps any dots of its own: only the service part is split
    match dotted.strip_suffix(SERVICE).map(|p| p.trim_end_matches('.')) {
        Some(inst) if !inst.is_empty() => {
            push_label(out, inst);
            for part in SERVICE.split('.') {
                push_label(out, part);
            }
        }
        _ => {
            for part in dotted.split('.').filter(|p| !p.is_empty()) {
                push_label(out, part);
            }
        }
    }
    out.push(0);
}

fn record(out: &mut Vec<u8>, owner: &str, kind: u16, class: u16, ttl: u32, data: &[u8]) {
    name(out, owner);
    out.extend(kind.to_be_bytes());
    out.extend(class.to_be_bytes());
    out.extend(ttl.to_be_bytes());
    out.extend(u16::try_from(data.len()).unwrap_or(u16::MAX).to_be_bytes());
    out.extend(data);
}

/// What is announced.
#[derive(Clone, Debug, PartialEq)]
pub struct Announce {
    /// The instance's label (the show's name).
    pub instance: String,
    /// The host's label, without `.local`.
    pub host: String,
    pub port: u16,
    pub address: Ipv4Addr,
}

impl Announce {
    pub fn instance_name(&self) -> String {
        format!("{}.{SERVICE}", label(&self.instance))
    }

    fn host_name(&self) -> String {
        format!("{}.local", label(&self.host).replace(' ', "-"))
    }

    /// The response packet that announces the service (`ttl` 0 says goodbye).
    pub fn packet(&self, ttl: u32) -> Vec<u8> {
        let mut out = vec![0, 0, 0x84, 0, 0, 0, 0, 4, 0, 0, 0, 0];
        let inst = self.instance_name();
        let host = self.host_name();
        let mut ptr = Vec::new();
        name(&mut ptr, &inst);
        record(&mut out, SERVICE, TYPE_PTR, CLASS_IN, ttl, &ptr);
        let mut srv = vec![0, 0, 0, 0];
        srv.extend(self.port.to_be_bytes());
        name(&mut srv, &host);
        record(&mut out, &inst, TYPE_SRV, CLASS_IN | FLUSH, ttl, &srv);
        record(&mut out, &inst, TYPE_TXT, CLASS_IN | FLUSH, ttl, b"\x09txtvers=1");
        record(&mut out, &host, TYPE_A, CLASS_IN | FLUSH, ttl, &self.address.octets());
        out
    }
}

/// Reads a name at `at` (following compression pointers, a bounded number of times), as
/// lower-case dotted text, and the offset after it in the packet.
fn read_name(p: &[u8], mut at: usize) -> Option<(String, usize)> {
    let mut parts: Vec<String> = Vec::new();
    let mut end = None;
    for _ in 0..128 {
        let len = usize::from(*p.get(at)?);
        if len == 0 {
            return Some((parts.join("."), end.unwrap_or(at + 1)));
        }
        if len & 0xC0 == 0xC0 {
            let off = ((len & 0x3F) << 8) | usize::from(*p.get(at + 1)?);
            end.get_or_insert(at + 2);
            if off >= p.len() {
                return None;
            }
            at = off;
            continue;
        }
        let label = p.get(at + 1..at + 1 + len)?;
        parts.push(String::from_utf8_lossy(label).to_ascii_lowercase());
        if parts.len() > 64 {
            return None;
        }
        at += 1 + len;
    }
    None
}

/// Whether a multicast DNS packet is a query that asks for `instance` or the service type.
pub fn asks_for(p: &[u8], instance: &str) -> bool {
    let (Some(flags), Some(qd)) = (p.get(2), p.get(4..6)) else { return false };
    if p.len() < 12 || flags & 0x80 != 0 {
        return false; // too short, or a response
    }
    let questions = u16::from_be_bytes([qd[0], qd[1]]).min(64);
    let (service, instance) = (SERVICE.to_ascii_lowercase(), instance.to_ascii_lowercase());
    let mut at = 12;
    for _ in 0..questions {
        let Some((n, next)) = read_name(p, at) else { return false };
        let Some(kind) = p.get(next..next + 2).map(|b| u16::from_be_bytes([b[0], b[1]])) else { return false };
        at = next + 4;
        if matches!(kind, TYPE_PTR | TYPE_SRV | TYPE_TXT | TYPE_ANY) && (n == service || n == instance) {
            return true;
        }
    }
    false
}

/// The address this machine reaches the local network from (no packet is sent).
pub fn local_address() -> Option<Ipv4Addr> {
    let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    s.connect((GROUP, PORT)).ok()?;
    match s.local_addr().ok()? {
        SocketAddr::V4(a) if !a.ip().is_unspecified() => Some(*a.ip()),
        _ => None,
    }
}

fn open() -> std::io::Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    // the system's own responder may hold the port: share it
    s.set_reuse_address(true)?;
    #[cfg(all(unix, not(any(target_os = "solaris", target_os = "illumos"))))]
    s.set_reuse_port(true)?;
    s.bind(&SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, PORT)).into())?;
    s.join_multicast_v4(&GROUP, &Ipv4Addr::UNSPECIFIED)?;
    s.set_multicast_ttl_v4(255)?;
    let u: UdpSocket = s.into();
    u.set_read_timeout(Some(Duration::from_millis(250)))?;
    Ok(u)
}

/// A running announcement; dropping it says goodbye and stops.
pub struct Responder {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Responder {
    /// Starts announcing `a`. Fails when network access is off or the group cannot be joined.
    pub fn start(a: Announce) -> Result<Responder, String> {
        weavecraft_core::network::allowed("service discovery")?;
        let sock = open().map_err(|e| format!("cannot join multicast DNS: {e}"))?;
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        let thread = std::thread::Builder::new()
            .name("weavecraft-dnssd".into())
            .spawn(move || {
                let to = SocketAddr::V4(SocketAddrV4::new(GROUP, PORT));
                let hello = a.packet(TTL);
                let instance = a.instance_name();
                // announced twice a second apart (RFC 6762 §8.3), then every minute
                let mut next = Instant::now();
                let mut sent = 0u32;
                let mut buf = vec![0u8; 9000];
                while !s2.load(Ordering::Relaxed) {
                    if Instant::now() >= next {
                        let _ = sock.send_to(&hello, to);
                        sent += 1;
                        next = Instant::now() + if sent < 2 { Duration::from_secs(1) } else { Duration::from_secs(60) };
                    }
                    if let Ok((n, _)) = sock.recv_from(&mut buf)
                        && asks_for(buf.get(..n).unwrap_or_default(), &instance)
                    {
                        let _ = sock.send_to(&hello, to);
                    }
                }
                let _ = sock.send_to(&a.packet(0), to);
            })
            .map_err(|e| e.to_string())?;
        Ok(Responder { stop, thread: Some(thread) })
    }
}

impl Drop for Responder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show() -> Announce {
        Announce { instance: "Night Set".into(), host: "stage left".into(), port: 7700, address: Ipv4Addr::new(192, 168, 1, 20) }
    }

    #[test]
    fn the_announcement_names_the_service_its_port_and_address() {
        let p = show().packet(TTL);
        assert_eq!(u16::from_be_bytes([p[6], p[7]]), 4, "four answers");
        assert_eq!(p[2] & 0x84, 0x84, "an authoritative response");
        let (first, _) = read_name(&p, 12).unwrap();
        assert_eq!(first, SERVICE.to_ascii_lowercase());
        assert!(p.windows(2).any(|w| w == 7700u16.to_be_bytes()), "the port is in the SRV record");
        assert!(p.windows(4).any(|w| w == [192, 168, 1, 20]), "the address is in the A record");
        assert!(p.windows(9).any(|w| w == b"Night Set"), "the instance keeps its spaces");
        let bye = show().packet(0);
        assert_ne!(bye, p);
        assert_eq!(bye.len(), p.len(), "a goodbye differs only by its lifetimes");
    }

    #[test]
    fn a_question_for_the_service_is_heard_and_others_and_rubbish_are_not() {
        let q = |n: &str, kind: u16| {
            let mut p = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
            name(&mut p, n);
            p.extend(kind.to_be_bytes());
            p.extend(1u16.to_be_bytes());
            p
        };
        let inst = show().instance_name();
        assert!(asks_for(&q(SERVICE, TYPE_PTR), &inst));
        assert!(asks_for(&q("_OSCjson._TCP.local", TYPE_PTR), &inst), "names are read without case");
        assert!(asks_for(&q(&inst, TYPE_SRV), &inst));
        assert!(!asks_for(&q("_http._tcp.local", TYPE_PTR), &inst));
        assert!(!asks_for(&q(SERVICE, TYPE_A), &inst));
        // a pointer that loops, a name that runs off the end, random bytes: no answer, no crash
        let mut looped = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0xC0, 12, 0, 12, 0, 1];
        assert!(!asks_for(&looped, &inst));
        looped.truncate(13);
        assert!(!asks_for(&looped, &inst));
        let mut x = 0x1234_5678u32;
        for _ in 0..2000 {
            let p: Vec<u8> = (0..(x % 80) as usize)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    (x & 0xFF) as u8
                })
                .collect();
            let _ = asks_for(&p, &inst);
        }
    }

    #[test]
    fn labels_are_held_to_dns_rules() {
        assert_eq!(label("a.b/c"), "abc");
        assert_eq!(label(""), "WeaveCraft");
        assert!(label(&"x".repeat(200)).len() <= 63);
    }
}
