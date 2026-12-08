//! Laser Out: draws points on a network laser projector over the ILDA Digital Network
//! ([`crate::proto::idn`]).
//!
//! The points are one path, drawn in order and back to the start with the beam off. The path is
//! scanned at a set point rate: every tick sends the samples that are due since the last one, in
//! messages of at most [`idn::MAX_SAMPLES`] samples, so the projector always has the next stretch
//! of the path. Like every network node it is off until its address is filled in and sends to the
//! loopback interface for a bare port.

use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::net::{gate, target};
use crate::proto::idn::{self, Sample};
use crate::value::Points;
use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, count, input, pv, set};

/// The most one tick sends, in seconds of scanning, so a stalled clock cannot flood the network.
const MAX_AHEAD: f64 = 0.1;
/// How often the channel configuration is repeated, in seconds.
const CONFIG_EVERY: f64 = 0.25;
/// The most points a path keeps.
const MAX_POINTS: usize = 20_000;

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "data.laser_out",
            "Laser Out",
            Place { family: Family::Data, workspace: Workspace::Live, clock: Clock::Render },
            "Draws its points as one path on a network laser projector (ILDA Digital Network), at a set scan rate, with the beam off between the end and the start.",
            laser_out,
        )
        .i("points", K::Geometry)
        .o("samples", K::Control)
        .o("sent", K::Control)
        .p("rate", "Points per second", 30_000.0, 1_000.0, 100_000.0)
        .p("size", "Size", 1.0, 0.0, 1.0)
        .p("brightness", "Brightness", 1.0, 0.0, 1.0)
        .p("blank", "Blanked points between passes", 8.0, 0.0, 64.0)
        .p("channel", "Channel", 0.0, 0.0, 63.0)
        .t("target", "Send to (address, or address:port; IDN uses 7255)", "", false),
    );
}

fn laser_out(_: &Setup) -> Box<dyn Processor> {
    Box::new(LaserOut::default())
}

#[derive(Default)]
struct LaserOut {
    to: Option<(SocketAddr, UdpSocket)>,
    /// The points the path was last built from, to rebuild only when they change.
    from: Option<Arc<Points>>,
    path: Vec<Sample>,
    /// The next sample of the path to send.
    cursor: usize,
    /// Samples due but not yet sent (the fraction left from the last tick).
    owed: f64,
    seq: u16,
    clock_us: u64,
    config_wait: f64,
    /// Whether the channel is open on the projector (something was sent since the last close).
    open: bool,
    sent: f64,
    problem: Option<String>,
}

/// The path through `pts`: each point at `size`, in its colour times `brightness`, then `blank`
/// samples with the beam off at the first point, so the return stroke does not show.
fn build_path(pts: &Points, size: f32, brightness: f32, blank: usize) -> Vec<Sample> {
    let n = pts.pos.len().min(MAX_POINTS);
    let mut path = Vec::with_capacity(n + blank);
    for k in 0..n {
        let p = pts.pos[k];
        let c = pts.color.get(k).copied().unwrap_or([1.0; 4]);
        let a = if c[3].is_finite() { c[3].clamp(0.0, 1.0) } else { 0.0 };
        path.push(Sample { x: p[0] * size, y: p[1] * size, rgb: [c[0] * a * brightness, c[1] * a * brightness, c[2] * a * brightness] });
    }
    if let Some(first) = path.first().copied() {
        path.extend(std::iter::repeat_n(Sample { rgb: [0.0; 3], ..first }, blank));
    }
    path
}

impl LaserOut {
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

impl Processor for LaserOut {
    fn set_texts(&mut self, texts: &[String]) {
        match target(texts.first().map_or("", String::as_str), idn::PORT) {
            Ok(t) => {
                self.to = t;
                self.problem = None;
            }
            Err(e) => {
                self.to = None;
                self.problem = Some(e);
            }
        }
        (self.config_wait, self.open) = (0.0, false);
    }

    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        gate(&mut self.to, &mut self.problem);
        let rate = pv(p, 0).clamp(1_000.0, 100_000.0);
        let size = pv(p, 1).clamp(0.0, 1.0) as f32;
        let brightness = pv(p, 2).clamp(0.0, 1.0) as f32;
        let channel = count(pv(p, 4).round(), 63) as u8;
        match input(i, 0).geometry() {
            Some(g) => {
                if self.from.as_ref().is_none_or(|f| !Arc::ptr_eq(f, g)) {
                    self.path = build_path(g, size, brightness, count(pv(p, 3).round(), 64));
                    self.from = Some(g.clone());
                    self.cursor %= self.path.len().max(1);
                }
            }
            None => {
                self.path.clear();
                self.from = None;
            }
        }
        let dt = if cx.dt.is_finite() && cx.dt > 0.0 { cx.dt.min(MAX_AHEAD) } else { 0.0 };
        if self.path.is_empty() || self.to.is_none() {
            if self.open && self.to.is_some() {
                // nothing to draw: close the channel so the projector blanks
                self.seq = self.seq.wrapping_add(1);
                let close = idn::close_packet(self.seq, channel);
                self.send(&close);
            }
            self.open = false;
            self.owed = 0.0;
            set(o, 0, Value::Control(self.path.len() as f64));
            set(o, 1, Value::Control(self.sent));
            return;
        }
        self.owed = (self.owed + dt * rate).min(MAX_AHEAD * rate);
        self.config_wait -= dt;
        let mut chunk = Vec::with_capacity(idn::MAX_SAMPLES);
        while self.owed >= 1.0 {
            let n = (self.owed as usize).min(idn::MAX_SAMPLES);
            chunk.clear();
            for _ in 0..n {
                let Some(s) = self.path.get(self.cursor) else { break };
                chunk.push(*s);
                self.cursor = (self.cursor + 1) % self.path.len();
            }
            let duration_us = (n as f64 * 1e6 / rate).round() as u32;
            let config = !self.open || self.config_wait <= 0.0;
            if config {
                self.config_wait = CONFIG_EVERY;
            }
            self.seq = self.seq.wrapping_add(1);
            let packet = idn::wave_packet(self.seq, channel, self.clock_us as u32, duration_us, config, &chunk);
            self.send(&packet);
            self.open = true;
            self.clock_us = self.clock_us.wrapping_add(u64::from(duration_us));
            self.owed -= n as f64;
        }
        set(o, 0, Value::Control(self.path.len() as f64));
        set(o, 1, Value::Control(self.sent));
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
    fn laser_out_scans_the_path_at_its_rate_and_closes_when_it_empties() {
        let _l = crate::net_test_lock();
        let r = UdpSocket::bind("127.0.0.1:0").unwrap();
        r.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let at = r.local_addr().unwrap().to_string();
        let d = crate::def("data.laser_out").unwrap();
        let mut node = d.make(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        node.set_texts(&[at]);
        let mut params = std::collections::BTreeMap::new();
        params.insert("rate".to_string(), 10_000.0);
        params.insert("blank".to_string(), 2.0);
        let p = d.resolve(&params);
        // a red square
        let mut pts = Points::default();
        for xy in [[-0.5, -0.5], [0.5, -0.5], [0.5, 0.5], [-0.5, 0.5]] {
            pts.pos.push([xy[0], xy[1], 0.0]);
            pts.color.push([1.0, 0.0, 0.0, 1.0]);
        }
        let g = Value::Geometry(Arc::new(pts));
        let cx = Cx { sample_rate: 48_000.0, frame_rate: 60.0, bpm: 120.0, time: 0.0, dt: 0.05, frames: 0 };
        let mut o = vec![Value::None; 2];
        node.process(&cx, &p, &[&g], &mut o);
        assert_eq!(o[0], Value::Control(6.0), "four points and two blanked ones");
        // 0.05 s at 10 000 points a second is 500 samples, in messages that each fit a datagram
        let mut buf = [0u8; 2048];
        let mut got = Vec::new();
        let mut configured = Vec::new();
        while got.len() < 500 {
            let n = r.recv(&mut buf).unwrap();
            let w = idn::parse_wave(&buf[..n]).unwrap();
            assert!(w.samples.len() <= idn::MAX_SAMPLES);
            configured.push(w.configured);
            got.extend(w.samples);
        }
        assert_eq!(got.len(), 500);
        assert!(configured[0], "the first message carries the configuration");
        // the path repeats with the beam off on the return
        assert!(got[0].rgb[0] > 0.9 && got[4].rgb == [0.0; 3] && got[6].x == got[0].x);
        assert!(o[1].control().unwrap() >= 3.0);
        // with no points the channel is closed
        node.process(&cx, &p, &[&crate::NONE], &mut o);
        let n = r.recv(&mut buf).unwrap();
        assert_eq!(buf[0], idn::CMD_CLOSE, "{:?}", &buf[..n]);
    }
}
