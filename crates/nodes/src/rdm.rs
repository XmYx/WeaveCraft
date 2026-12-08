//! RDM Discover: lists the RDM devices (lamps, dimmers, moving lights) behind Art-Net nodes, by
//! asking them for their table of devices (ArtTodRequest) and gathering the answers (ArtTodData),
//! as the Art-Net 4 specification describes. Each device is named by its RDM unique id.
//!
//! Like every network node it is off until its address is filled in; a bare port means this
//! computer. Art-Net nodes answer to port 6454 of the asking computer, so on a real lighting
//! network **Listen on** is usually `0.0.0.0:6454`. The network switch stops it.

use std::collections::BTreeSet;
use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::net::gate;
use crate::proto::dmx::{self, Uid};
use crate::proto::parse_addr;
use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, count, pv, set};

/// Devices kept at most.
pub const MAX_DEVICES: usize = 4096;
/// Packets read per tick at most.
const MAX_READS: usize = 64;

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "data.rdm_discover",
            "RDM Discover",
            Place { family: Family::Data, workspace: Workspace::Live, clock: Clock::Control },
            "Lists the RDM devices behind Art-Net nodes on a universe, by their unique ids, asking again every so often.",
            make,
        )
        .o("devices", K::Data)
        .o("count", K::Control)
        .p("universe", "Universe", 0.0, 0.0, 32_767.0)
        .p("every", "Ask every (s)", 5.0, 1.0, 60.0)
        .t("target", "Ask (address of an Art-Net node, or a broadcast address)", "", false)
        .t("listen", "Listen on (address:port; empty: any free port)", "", false),
    );
}

struct Rdm {
    sock: Option<UdpSocket>,
    to: Option<SocketAddr>,
    universe: Option<u16>,
    wait: f64,
    found: BTreeSet<Uid>,
    list: Option<Arc<str>>,
    buf: Vec<u8>,
    problem: Option<String>,
}

fn make(_: &Setup) -> Box<dyn Processor> {
    Box::new(Rdm { sock: None, to: None, universe: None, wait: 0.0, found: BTreeSet::new(), list: None, buf: vec![0; 2048], problem: None })
}

impl Rdm {
    fn open(&mut self, target: &str, listen: &str) -> Result<(), String> {
        self.sock = None;
        self.to = None;
        if target.trim().is_empty() {
            return Ok(());
        }
        weavecraft_core::network::allowed("RDM Discover")?;
        let to = parse_addr(target, dmx::ARTNET_PORT).ok_or_else(|| format!("`{}` is not an address", target.trim()))?;
        let at: SocketAddr = if listen.trim().is_empty() {
            if to.ip().is_loopback() { ([127, 0, 0, 1], 0).into() } else { ([0, 0, 0, 0], 0).into() }
        } else {
            parse_addr(listen, dmx::ARTNET_PORT).ok_or_else(|| format!("`{}` is not an address", listen.trim()))?
        };
        let s = UdpSocket::bind(at).map_err(|e| format!("cannot listen on {at}: {e}"))?;
        s.set_nonblocking(true).map_err(|e| e.to_string())?;
        s.set_broadcast(true).map_err(|e| e.to_string())?;
        self.sock = Some(s);
        self.to = Some(to);
        Ok(())
    }

    #[cfg(test)]
    fn port(&self) -> Option<u16> {
        self.sock.as_ref().and_then(|s| s.local_addr().ok()).map(|a| a.port())
    }
}

impl Processor for Rdm {
    fn set_texts(&mut self, texts: &[String]) {
        let t = |k: usize| texts.get(k).map_or("", String::as_str);
        self.problem = self.open(t(0), t(1)).err();
        (self.wait, self.universe) = (0.0, None);
        self.found.clear();
        self.list = None;
    }

    fn process(&mut self, cx: &Cx, p: &[f64], _: &[&Value], o: &mut [Value]) {
        gate(&mut self.sock, &mut self.problem);
        let universe = count(pv(p, 0).round(), 32_767) as u16;
        if self.universe != Some(universe) {
            // another universe: forget what was found and ask at once
            self.universe = Some(universe);
            self.found.clear();
            self.list = None;
            self.wait = 0.0;
        }
        let dt = if cx.dt.is_finite() && cx.dt > 0.0 { cx.dt } else { 0.0 };
        self.wait -= dt;
        if let (Some(sock), Some(to)) = (&self.sock, self.to) {
            if self.wait <= 0.0 {
                match sock.send_to(&dmx::art_tod_request(universe), to) {
                    Ok(_) => self.problem = None,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(e) => self.problem = Some(format!("could not ask {to}: {e}")),
                }
                self.wait = pv(p, 1).clamp(1.0, 60.0);
            }
            let mut changed = false;
            for _ in 0..MAX_READS {
                let Ok(n) = sock.recv(&mut self.buf) else { break };
                let Some(tod) = dmx::parse_art_tod_data(self.buf.get(..n).unwrap_or_default()) else { continue };
                if tod.universe != universe {
                    continue;
                }
                for id in tod.uids {
                    if self.found.len() < MAX_DEVICES {
                        changed |= self.found.insert(id);
                    }
                }
            }
            if changed || self.list.is_none() {
                let text: Vec<String> = self.found.iter().map(dmx::uid_text).collect();
                self.list = Some(Arc::from(text.join("\n").as_str()));
            }
        }
        set(o, 0, self.list.as_ref().map_or(Value::None, |l| Value::Data(Arc::clone(l))));
        set(o, 1, Value::Control(self.found.len() as f64));
    }

    fn problem(&self) -> Option<String> {
        self.problem.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn rdm_discover_asks_and_lists_the_devices_that_answer() {
        let _l = crate::net_test_lock();
        // a stand-in Art-Net node on the loopback interface
        let artnet_node = UdpSocket::bind("127.0.0.1:0").unwrap();
        artnet_node.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut r = Rdm { sock: None, to: None, universe: None, wait: 0.0, found: BTreeSet::new(), list: None, buf: vec![0; 2048], problem: None };
        r.set_texts(&[artnet_node.local_addr().unwrap().to_string(), "127.0.0.1:0".into()]);
        let d = crate::def("data.rdm_discover").unwrap();
        let mut params = std::collections::BTreeMap::new();
        params.insert("universe".to_string(), 3.0);
        let p = d.resolve(&params);
        let mut o = vec![Value::None; 2];
        let cx = Cx::at(0.0, 0.01, 0);
        r.process(&cx, &p, &[], &mut o);
        let mut buf = [0u8; 600];
        let (n, from) = artnet_node.recv_from(&mut buf).unwrap();
        assert_eq!(buf[8..10], [0x00, 0x80], "an ArtTodRequest");
        assert_eq!((buf[21], buf[24], n), (0, 3, 56));
        assert_eq!(from.port(), r.port().unwrap());
        // the node answers for universe 3 (two devices) and for universe 4 (ignored)
        let ids = [[0x7f, 0xf0, 0, 0, 0, 9], [0x7f, 0xf0, 0, 0, 0, 2]];
        artnet_node.send_to(&dmx::art_tod_data(3, 2, &ids), from).unwrap();
        artnet_node.send_to(&dmx::art_tod_data(4, 1, &[[1; 6]]), from).unwrap();
        for _ in 0..300 {
            r.process(&cx, &p, &[], &mut o);
            if o[1] == Value::Control(2.0) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(o[1], Value::Control(2.0));
        assert_eq!(o[0].text(), Some("7FF0:00000002\n7FF0:00000009"));
        // with the network off it stops and says why
        weavecraft_core::network::set_off(true);
        r.process(&cx, &p, &[], &mut o);
        weavecraft_core::network::set_off(false);
        assert!(r.problem().is_some_and(|e| e.contains("network access is turned off")));
    }
}
