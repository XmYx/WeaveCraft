//! Open protocols, written from their public specifications: OSC 1.0 messages and bundles, DMX
//! over Art-Net 4 and E1.31 (sACN), TUIO 1.1 touch, MIDI time code and show control, SMPTE linear
//! time code as audio, PJLink class 1 projector control, MIDI 1.0 messages from a device, and
//! laser samples over the ILDA Digital Network.
//!
//! Every decoder treats its input as hostile: lengths are checked before every read, counts and
//! nesting are capped, and a bad packet is an error, never a panic.

pub mod dmx;
pub mod firmata;
pub mod idn;
pub mod midi;
pub mod osc;
pub mod pjlink;
pub mod psn;
pub mod timecode;
pub mod tuio;

/// Is `addr` a loopback address, the default every network node binds to?
pub fn is_loopback(addr: &std::net::SocketAddr) -> bool {
    addr.ip().is_loopback()
}

/// A socket address from what the user typed: a bare port means that port on the loopback
/// interface (`9000` is `127.0.0.1:9000`), a host name or address is taken as written. `None`
/// for an empty or unreadable entry.
pub fn parse_addr(text: &str, default_port: u16) -> Option<std::net::SocketAddr> {
    use std::net::ToSocketAddrs as _;
    let t = text.trim();
    if t.is_empty() || t.len() > 255 {
        return None;
    }
    if let Ok(port) = t.parse::<u16>() {
        return Some(std::net::SocketAddr::from(([127, 0, 0, 1], port)));
    }
    if let Ok(a) = t.parse::<std::net::SocketAddr>() {
        return Some(a);
    }
    if let Ok(ip) = t.parse::<std::net::IpAddr>() {
        return Some(std::net::SocketAddr::new(ip, default_port));
    }
    let with_port = if t.contains(':') { t.to_string() } else { format!("{t}:{default_port}") };
    with_port.to_socket_addrs().ok()?.next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_port_means_loopback() {
        let a = parse_addr("9000", 1).unwrap();
        assert!(is_loopback(&a) && a.port() == 9000);
        assert_eq!(parse_addr("127.0.0.1", 6454).unwrap().port(), 6454);
        assert!(parse_addr("", 1).is_none() && parse_addr(" ", 1).is_none());
    }
}
