//! Stage tracking over PosiStageNet ([`crate::proto::psn`]): Stage Tracking Out sends points as
//! tracked positions (tracker 1 is the first point) for media and lighting servers to follow;
//! Stage Tracking In receives the positions a tracking system sends, as points.
//!
//! Like every network node they are off until an address is filled in. PSN's usual address is
//! the multicast group 236.10.10.10 on port 56565; a bare port means this computer. The network
//! switch stops them.

use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::net::{gate, target};
use crate::proto::parse_addr;
use crate::proto::psn::{self, Tracker};
use crate::value::Points;
use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, pv, set};

const MAX_READS: usize = 64;

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    let place = || Place { family: Family::Data, workspace: Workspace::Live, clock: Clock::Render };
    v.push(
        NodeDef::new(
            "data.stage_tracking_out",
            "Stage Tracking Out",
            place(),
            "Sends points as tracked positions over PosiStageNet, for media and lighting servers to follow.",
            out,
        )
        .i("points", K::Geometry)
        .o("trackers", K::Control)
        .o("sent", K::Control)
        .p("rate", "Packets per second", 60.0, 1.0, 120.0)
        .p("scale", "Metres per unit", 1.0, 0.01, 100.0)
        .t("target", "Send to (address:port; PSN uses 236.10.10.10:56565)", "", false)
        .t("name", "System name", "WeaveCraft", false),
    );
    v.push(
        NodeDef::new(
            "data.stage_tracking_in",
            "Stage Tracking In",
            place(),
            "Receives tracked positions over PosiStageNet from a tracking system, as points (tracker order).",
            inn,
        )
        .o("points", K::Geometry)
        .o("count", K::Control)
        .p("scale", "Units per metre", 1.0, 0.01, 100.0)
        .t("listen", "Listen on (port, or address:port; 0.0.0.0:56565 joins PSN's group)", "", false),
    );
}

// --- out ---

struct Out {
    to: Option<(SocketAddr, UdpSocket)>,
    name: String,
    wait: f64,
    info_wait: f64,
    frame: u8,
    clock_us: u64,
    sent: f64,
    problem: Option<String>,
}

fn out(_: &Setup) -> Box<dyn Processor> {
    Box::new(Out { to: None, name: "WeaveCraft".into(), wait: 0.0, info_wait: 0.0, frame: 0, clock_us: 0, sent: 0.0, problem: None })
}

impl Out {
    fn send(&mut self, packet: &[u8]) {
        let Some((addr, sock)) = &self.to else { return };
        match sock.send_to(packet, addr) {
            Ok(_) => {
                self.sent += 1.0;
                self.problem = None;
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => self.problem = Some(format!("could not send to {addr}: {e}")),
        }
    }
}

impl Processor for Out {
    fn set_texts(&mut self, texts: &[String]) {
        match target(texts.first().map_or("", String::as_str), psn::PORT) {
            Ok(t) => {
                self.to = t;
                self.problem = None;
            }
            Err(e) => {
                self.to = None;
                self.problem = Some(e);
            }
        }
        self.name = texts.get(1).map_or("WeaveCraft", |s| s.trim()).chars().filter(|c| !c.is_control()).take(64).collect();
        self.info_wait = 0.0;
    }

    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        gate(&mut self.to, &mut self.problem);
        let dt = if cx.dt.is_finite() && cx.dt > 0.0 { cx.dt.min(1.0) } else { 0.0 };
        self.wait -= dt;
        self.info_wait -= dt;
        self.clock_us = self.clock_us.wrapping_add((dt * 1e6) as u64);
        let scale = pv(p, 1).clamp(0.01, 100.0) as f32;
        let trackers: Vec<Tracker> = match crate::input(i, 0).geometry() {
            Some(g) => g.pos.iter().take(psn::MAX_TRACKERS).enumerate().map(|(k, q)| Tracker { id: k as u16 + 1, pos: q.map(|v| v * scale) }).collect(),
            None => Vec::new(),
        };
        if self.to.is_some() && self.wait <= 0.0 {
            self.frame = self.frame.wrapping_add(1);
            let packet = psn::data_packet(self.clock_us, self.frame, &trackers);
            self.send(&packet);
            if self.info_wait <= 0.0 {
                let names: Vec<(u16, String)> = trackers.iter().map(|t| (t.id, format!("Point {}", t.id))).collect();
                let info = psn::info_packet(self.clock_us, self.frame, &self.name, &names);
                self.send(&info);
                self.info_wait = 1.0;
            }
            self.wait = 1.0 / pv(p, 0).clamp(1.0, 120.0);
        }
        set(o, 0, Value::Control(trackers.len() as f64));
        set(o, 1, Value::Control(self.sent));
    }

    fn problem(&self) -> Option<String> {
        self.problem.clone()
    }
}

// --- in ---

struct In {
    sock: Option<UdpSocket>,
    buf: Vec<u8>,
    /// The latest position of each tracker, by id.
    seen: std::collections::BTreeMap<u16, [f32; 3]>,
    problem: Option<String>,
}

fn inn(_: &Setup) -> Box<dyn Processor> {
    Box::new(In { sock: None, buf: vec![0; 2048], seen: Default::default(), problem: None })
}

impl In {
    fn listen(text: &str) -> Result<Option<UdpSocket>, String> {
        if text.trim().is_empty() {
            return Ok(None);
        }
        weavecraft_core::network::allowed("Stage Tracking In")?;
        let at = parse_addr(text, psn::PORT).ok_or_else(|| format!("`{}` is not a port or an address", text.trim()))?;
        let s = UdpSocket::bind(at).map_err(|e| format!("cannot listen on {at}: {e}"))?;
        if at.ip().is_unspecified() {
            // on every interface: also join PSN's multicast group
            s.join_multicast_v4(&psn::GROUP, &std::net::Ipv4Addr::UNSPECIFIED).map_err(|e| format!("cannot join {}: {e}", psn::GROUP))?;
        }
        s.set_nonblocking(true).map_err(|e| e.to_string())?;
        Ok(Some(s))
    }

    #[cfg(test)]
    fn port(&self) -> Option<u16> {
        self.sock.as_ref().and_then(|s| s.local_addr().ok()).map(|a| a.port())
    }
}

impl Processor for In {
    fn set_texts(&mut self, texts: &[String]) {
        match In::listen(texts.first().map_or("", String::as_str)) {
            Ok(s) => {
                self.sock = s;
                self.problem = None;
            }
            Err(e) => {
                self.sock = None;
                self.problem = Some(e);
            }
        }
        self.seen.clear();
    }

    fn process(&mut self, _: &Cx, p: &[f64], _: &[&Value], o: &mut [Value]) {
        gate(&mut self.sock, &mut self.problem);
        if let Some(sock) = &self.sock {
            for _ in 0..MAX_READS {
                let Ok(n) = sock.recv(&mut self.buf) else { break };
                if let Some(ts) = psn::parse_data(self.buf.get(..n).unwrap_or_default()) {
                    for t in ts {
                        if self.seen.len() < 1024 || self.seen.contains_key(&t.id) {
                            self.seen.insert(t.id, t.pos);
                        }
                    }
                }
            }
        }
        let scale = pv(p, 0).clamp(0.01, 100.0) as f32;
        let mut pts = Points::default();
        for q in self.seen.values() {
            pts.pos.push(q.map(|v| v * scale));
            pts.color.push([1.0; 4]);
        }
        set(o, 1, Value::Control(pts.pos.len() as f64));
        set(o, 0, Value::Geometry(Arc::new(pts)));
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
    fn stage_tracking_out_sends_what_stage_tracking_in_reads() {
        let _l = crate::net_test_lock();
        let setup = Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 };
        let mut rx = In { sock: None, buf: vec![0; 2048], seen: Default::default(), problem: None };
        rx.set_texts(&["127.0.0.1:0".into()]);
        let port = rx.port().unwrap();
        let d = crate::def("data.stage_tracking_out").unwrap();
        let mut tx = d.make(&setup);
        tx.set_texts(&[format!("127.0.0.1:{port}"), "Test rig".into()]);
        let mut params = std::collections::BTreeMap::new();
        params.insert("scale".to_string(), 2.0);
        let p = d.resolve(&params);
        let pts = Points { pos: vec![[0.5, 1.0, 0.0], [-1.0, 0.0, 0.25]], ..Default::default() };
        let g = Value::Geometry(Arc::new(pts));
        let mut o = vec![Value::None; 2];
        tx.process(&Cx::at(0.0, 0.02, 0), &p, &[&g], &mut o);
        assert_eq!(o[0], Value::Control(2.0));
        assert!(o[1].control().unwrap() >= 2.0, "a data packet and an info packet");
        let pi = crate::def("data.stage_tracking_in").unwrap().resolve(&Default::default());
        let mut oi = vec![Value::None; 2];
        for _ in 0..300 {
            rx.process(&Cx::at(0.0, 0.02, 0), &pi, &[], &mut oi);
            if oi[1] == Value::Control(2.0) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let got = oi[0].geometry().unwrap();
        assert_eq!(got.pos, vec![[1.0, 2.0, 0.0], [-2.0, 0.0, 0.5]], "positions in metres, tracker order");
    }
}
