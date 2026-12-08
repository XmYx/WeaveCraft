//! Nodes that talk to other programs and devices over open protocols: OSC in and out, DMX levels
//! over Art-Net or E1.31 fed from a picture (pixel mapping), TUIO multitouch, and SMPTE linear
//! time code written and read as audio.
//!
//! A network node is off until its address is filled in. A bare port number listens or sends on
//! the loopback interface only; another machine is reached only when its address is typed in.
//! Sockets never block: a tick sends what it has and reads what has arrived, a bounded amount.

use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::proto::{dmx, osc, parse_addr, timecode, tuio};
use crate::{Cx, Event, Family, NodeDef, Place, Points, Processor, Setup, Value, audio_out, count, input, pv, set};

/// Packets read per tick at most, so a flood cannot stall a clock.
const MAX_READS: usize = 64;
const RATES: &[&str] = &["24", "25", "29.97 drop", "30"];

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    let control = Place { family: Family::Control, workspace: Workspace::Live, clock: Clock::Control };
    v.push(
        NodeDef::new(
            "control.osc_in",
            "OSC In",
            control,
            "Listens for OSC messages and gives the first number of the latest one that matches the address pattern.",
            osc_in,
        )
        .o("value", K::Control)
        .o("events", K::Events)
        .o("message", K::Data)
        .t("listen", "Listen on (port, or address:port)", "", false)
        .t("pattern", "Address pattern (empty: every address)", "", false),
    );
    v.push(
        NodeDef::new(
            "control.osc_out",
            "OSC Out",
            Place { family: Family::Control, workspace: Workspace::Live, clock: Clock::Control },
            "Sends its input as an OSC message to another program, at most a set number of times a second.",
            osc_out,
        )
        .i("value", K::Control)
        .o("sent", K::Control)
        .p("rate", "Sends per second", 30.0, 1.0, 1000.0)
        .c("when", "Send", 0, &["When it changes", "Every time"])
        .t("target", "Send to (port, or address:port)", "", false)
        .t("address", "OSC address", "/weave/value", false),
    );
    v.push(
        NodeDef::new(
            "data.dmx_out",
            "DMX Out",
            Place { family: Family::Data, workspace: Workspace::Live, clock: Clock::Render },
            "Sends DMX levels over Art-Net, E1.31 or a USB DMX widget: a grid of colour fixtures sampled from a picture, and four channels from controls.",
            dmx_out,
        )
        .i("picture", K::Texture)
        .i("level 1", K::Control)
        .i("level 2", K::Control)
        .i("level 3", K::Control)
        .i("level 4", K::Control)
        .o("fixtures", K::Control)
        .o("sent", K::Control)
        .c("protocol", "Protocol", 0, &["Art-Net", "E1.31 (sACN)", "USB DMX widget"])
        .p("universe", "Universe", 1.0, 0.0, 63_999.0)
        .p("across", "Fixtures across", 8.0, 1.0, 170.0)
        .p("rows", "Fixture rows", 1.0, 1.0, 170.0)
        .c("wiring", "Wiring", 0, &["Row by row", "Snaking"])
        .c("order", "Colour order", 0, &["RGB", "GRB", "BGR"])
        .p("start", "First fixture channel", 1.0, 1.0, 510.0)
        .p("levels_at", "First control channel", 509.0, 1.0, 509.0)
        .p("fps", "Packets per second", 30.0, 1.0, 44.0)
        .t("target", "Send to (address, or address:port; for a USB widget, its device)", "", false),
    );
    v.push(
        NodeDef::new(
            "control.touch_in",
            "Touch In",
            Place { family: Family::Control, workspace: Workspace::Live, clock: Clock::Render },
            "Reads fingers and tagged objects from a TUIO touch surface or tracker, as points and controls.",
            touch_in,
        )
        .o("touches", K::Geometry)
        .o("count", K::Control)
        .o("x", K::Control)
        .o("y", K::Control)
        .t("listen", "Listen on (port, or address:port; TUIO uses 3333)", "", false),
    );
    let audio = Place { family: Family::Audio, workspace: Workspace::Live, clock: Clock::Audio };
    v.push(
        NodeDef::new(
            "audio.ltc_out",
            "Timecode Signal",
            audio,
            "Writes SMPTE linear time code as audio, following the transport, for other show machines to lock to.",
            ltc_out,
        )
        .o("out", K::Audio)
        .c("rate", "Frame rate", 1, RATES)
        .p("start", "Start at (hours)", 1.0, 0.0, 23.0)
        .p("level", "Level", 0.5, 0.0, 1.0),
    );
    v.push(
        NodeDef::new(
            "audio.ltc_in",
            "Timecode Reader",
            Place { family: Family::Audio, workspace: Workspace::Live, clock: Clock::Audio },
            "Reads SMPTE linear time code from audio and gives the time it carries, in seconds, and whether it is locked.",
            ltc_in,
        )
        .i("in", K::Audio)
        .o("seconds", K::Control)
        .o("locked", K::Control)
        .c("rate", "Frame rate", 1, RATES),
    );
}

fn rate(p: f64) -> timecode::Rate {
    timecode::Rate::ALL.get(count(p.round(), 3)).copied().unwrap_or(timecode::Rate::Fps25)
}

/// A socket for sending to `target`: on the loopback interface for a loopback target.
fn sender(target: &SocketAddr) -> std::io::Result<UdpSocket> {
    weavecraft_core::network::allowed_io("sending")?;
    let local: SocketAddr = match (target.is_ipv4(), target.ip().is_loopback()) {
        (true, true) => ([127, 0, 0, 1], 0).into(),
        (true, false) => ([0, 0, 0, 0], 0).into(),
        (false, true) => (std::net::Ipv6Addr::LOCALHOST, 0).into(),
        (false, false) => (std::net::Ipv6Addr::UNSPECIFIED, 0).into(),
    };
    let s = UdpSocket::bind(local)?;
    s.set_nonblocking(true)?;
    Ok(s)
}

fn listener(at: &SocketAddr) -> std::io::Result<UdpSocket> {
    weavecraft_core::network::allowed_io("listening")?;
    let s = UdpSocket::bind(at)?;
    s.set_nonblocking(true)?;
    Ok(s)
}

/// Closes `socket` and says why when the network switch has been turned off while the node
/// runs; it opens again when its address is next edited with the switch on.
pub(crate) fn gate<T>(socket: &mut Option<T>, problem: &mut Option<String>) {
    if weavecraft_core::network::is_off() && socket.take().is_some() {
        *problem = weavecraft_core::network::allowed("this node").err();
    }
}

/// A send target from a text, or the problem with it.
pub(crate) fn target(text: &str, default_port: u16) -> Result<Option<(SocketAddr, UdpSocket)>, String> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    let addr = parse_addr(text, default_port).ok_or_else(|| format!("`{}` is not an address", text.trim()))?;
    let sock = sender(&addr).map_err(|e| format!("cannot open a socket: {e}"))?;
    Ok(Some((addr, sock)))
}

/// A listening socket from a text, or the problem with it.
fn listen(text: &str) -> Result<Option<UdpSocket>, String> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    let addr = parse_addr(text, 0).ok_or_else(|| format!("`{}` is not a port or an address", text.trim()))?;
    listener(&addr).map(Some).map_err(|e| format!("cannot listen on {addr}: {e}"))
}

// --- OSC in ---

pub(crate) struct OscIn {
    sock: Option<UdpSocket>,
    pattern: String,
    buf: Vec<u8>,
    value: f64,
    problem: Option<String>,
}

impl OscIn {
    fn new() -> OscIn {
        OscIn { sock: None, pattern: String::new(), buf: vec![0; osc::MAX_PACKET], value: 0.0, problem: None }
    }

    #[cfg(test)]
    fn port(&self) -> Option<u16> {
        self.sock.as_ref().and_then(|s| s.local_addr().ok()).map(|a| a.port())
    }
}

fn osc_in(_: &Setup) -> Box<dyn Processor> {
    Box::new(OscIn::new())
}

impl Processor for OscIn {
    fn set_texts(&mut self, texts: &[String]) {
        let at = texts.first().map_or("", String::as_str);
        self.pattern = texts.get(1).map_or("", String::as_str).trim().to_string();
        let bound = self.sock.as_ref().and_then(|s| s.local_addr().ok());
        if bound.is_some() && bound == parse_addr(at, 0) {
            return;
        }
        match listen(at) {
            Ok(s) => {
                self.sock = s;
                self.problem = None;
            }
            Err(e) => {
                self.sock = None;
                self.problem = Some(e);
            }
        }
    }

    fn process(&mut self, cx: &Cx, _: &[f64], _: &[&Value], o: &mut [Value]) {
        gate(&mut self.sock, &mut self.problem);
        let mut events = Vec::new();
        let mut last = None;
        if let Some(sock) = &self.sock {
            for _ in 0..MAX_READS {
                let Ok(n) = sock.recv(&mut self.buf) else { break };
                let Ok(msgs) = osc::decode(self.buf.get(..n).unwrap_or_default()) else { continue };
                for m in msgs {
                    if !self.pattern.is_empty() && !osc::matches(&self.pattern, &m.addr) {
                        continue;
                    }
                    if let Some(v) = m.first_number() {
                        self.value = v;
                        if events.len() < crate::value::MAX_EVENTS {
                            events.push(Event { at: if cx.time.is_finite() { cx.time } else { 0.0 }, value: v });
                        }
                    }
                    last = Some(m);
                }
            }
        }
        set(o, 0, Value::Control(self.value));
        set(o, 1, Value::Events(events));
        if let Some(m) = last {
            let args: Vec<String> = m.args.iter().take(16).map(|a| format!("{a:?}")).collect();
            set(o, 2, Value::Data(Arc::from(format!("{} {}", m.addr, args.join(" ")).as_str())));
        }
    }

    fn problem(&self) -> Option<String> {
        self.problem.clone()
    }
}

// --- OSC out ---

struct OscOut {
    to: Option<(SocketAddr, UdpSocket)>,
    address: String,
    last: Option<f64>,
    wait: f64,
    sent: f64,
    problem: Option<String>,
}

fn osc_out(_: &Setup) -> Box<dyn Processor> {
    Box::new(OscOut { to: None, address: "/weave/value".into(), last: None, wait: 0.0, sent: 0.0, problem: None })
}

impl Processor for OscOut {
    fn set_texts(&mut self, texts: &[String]) {
        let addr = texts.get(1).map_or("", String::as_str).trim();
        self.address = if addr.starts_with('/') { addr.to_string() } else { format!("/{addr}") };
        match target(texts.first().map_or("", String::as_str), 9000) {
            Ok(t) => {
                self.to = t;
                self.problem = None;
            }
            Err(e) => {
                self.to = None;
                self.problem = Some(e);
            }
        }
        self.last = None;
    }

    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        gate(&mut self.to, &mut self.problem);
        let dt = if cx.dt.is_finite() && cx.dt > 0.0 { cx.dt } else { 0.0 };
        self.wait -= dt;
        if let (Some((addr, sock)), Some(v)) = (&self.to, input(i, 0).control()) {
            let changed = self.last != Some(v) || pv(p, 1) >= 0.5;
            if changed && self.wait <= 0.0 {
                let packet = osc::encode(&osc::Message::new(&self.address, vec![osc::Arg::Float(v as f32)]));
                match sock.send_to(&packet, addr) {
                    Ok(_) => {
                        self.sent += 1.0;
                        self.last = Some(v);
                        self.problem = None;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(e) => self.problem = Some(format!("could not send to {addr}: {e}")),
                }
                self.wait = 1.0 / pv(p, 0).clamp(1.0, 1000.0);
            }
        }
        set(o, 0, Value::Control(self.sent));
    }

    fn problem(&self) -> Option<String> {
        self.problem.clone()
    }
}

// --- DMX out ---

struct DmxOut {
    to: Option<(SocketAddr, UdpSocket)>,
    port_given: bool,
    text: String,
    protocol: usize,
    seq: u8,
    wait: f64,
    sent: f64,
    cid: [u8; 16],
    /// The USB DMX widget, when the protocol is USB.
    usb: crate::serial::Port,
    problem: Option<String>,
}

/// The serial speed a USB DMX widget is opened at (widgets of this kind take any).
const USB_BAUD: u32 = 115_200;

fn dmx_out(s: &Setup) -> Box<dyn Processor> {
    let mut cid = [0u8; 16];
    let mut r = crate::Rng::new(s.seed ^ 0xD3A);
    for c in &mut cid {
        *c = (r.next_u64() & 0xff) as u8;
    }
    Box::new(DmxOut {
        to: None,
        port_given: false,
        text: String::new(),
        protocol: 0,
        seq: 0,
        wait: 0.0,
        sent: 0.0,
        cid,
        usb: crate::serial::Port::new(),
        problem: None,
    })
}

impl DmxOut {
    fn connect(&mut self) {
        if self.protocol == 2 {
            // a USB widget: the target is its device
            self.to = None;
            self.problem = None;
            self.usb.set_device(&self.text);
            return;
        }
        self.usb.close();
        let port = if self.protocol == 1 { dmx::SACN_PORT } else { dmx::ARTNET_PORT };
        match target(&self.text, port) {
            Ok(t) => {
                self.to = t;
                self.problem = None;
            }
            Err(e) => {
                self.to = None;
                self.problem = Some(e);
            }
        }
    }
}

impl Processor for DmxOut {
    fn set_texts(&mut self, texts: &[String]) {
        self.text = texts.first().cloned().unwrap_or_default();
        let t = self.text.trim();
        self.port_given = t.parse::<u16>().is_ok() || t.parse::<SocketAddr>().is_ok();
        self.connect();
    }

    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        gate(&mut self.to, &mut self.problem);
        let protocol = count(pv(p, 0).round(), 2);
        if protocol != self.protocol {
            let was_usb = self.protocol == 2;
            self.protocol = protocol;
            if !self.port_given || was_usb || protocol == 2 {
                self.connect(); // the protocol's own port, or the widget
            }
        }
        let dt = if cx.dt.is_finite() && cx.dt > 0.0 { cx.dt } else { 0.0 };
        self.wait -= dt;
        let (across, rows) = (count(pv(p, 2), 170).max(1), count(pv(p, 3), 170).max(1));
        let order = match count(pv(p, 5).round(), 2) {
            1 => dmx::Order::Grb,
            2 => dmx::Order::Bgr,
            _ => dmx::Order::Rgb,
        };
        let start = count(pv(p, 6), 510).saturating_sub(1);
        let mut levels = [0u8; dmx::SLOTS];
        let fixtures = match input(i, 0).texture() {
            Some(img) => dmx::pixel_map(
                across,
                rows,
                pv(p, 4) >= 0.5,
                order,
                start,
                |u, v| {
                    let c = img.sample(u, v);
                    [c[0], c[1], c[2]]
                },
                &mut levels,
            ),
            None => 0,
        };
        let at = count(pv(p, 7), 509).saturating_sub(1);
        for k in 0..4 {
            if let (Some(slot), Some(v)) = (levels.get_mut(at + k), input(i, 1 + k).control()) {
                *slot = dmx::level(v as f32);
            }
        }
        if self.protocol == 2 {
            let mut ignored = Vec::new();
            self.usb.tick(USB_BAUD, &mut ignored);
            if self.wait <= 0.0 {
                let used = (start + fixtures * 3).max(at + 4).min(dmx::SLOTS);
                if self.usb.write(dmx::usb_widget_frame(&levels[..used])) {
                    self.sent += 1.0;
                }
                self.wait = 1.0 / pv(p, 8).clamp(1.0, 44.0);
            }
        } else if let Some((addr, sock)) = &self.to
            && self.wait <= 0.0
        {
            self.seq = self.seq.wrapping_add(1).max(1);
            let universe = count(pv(p, 1), 63_999) as u16;
            let used = (start + fixtures * 3).max(at + 4).min(dmx::SLOTS);
            let packet = if self.protocol == 1 {
                dmx::sacn(universe, self.seq, 100, self.cid, "WeaveCraft", &levels[..used])
            } else {
                dmx::artnet(universe, self.seq, &levels[..used])
            };
            match sock.send_to(&packet, addr) {
                Ok(_) => {
                    self.sent += 1.0;
                    self.problem = None;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => self.problem = Some(format!("could not send to {addr}: {e}")),
            }
            self.wait = 1.0 / pv(p, 8).clamp(1.0, 44.0);
        }
        set(o, 0, Value::Control(fixtures as f64));
        set(o, 1, Value::Control(self.sent));
    }

    fn problem(&self) -> Option<String> {
        self.problem.clone().or_else(|| if self.protocol == 2 { self.usb.problem() } else { None })
    }
}

// --- touch in ---

struct TouchIn {
    sock: Option<UdpSocket>,
    surface: tuio::Surface,
    buf: Vec<u8>,
    problem: Option<String>,
}

fn touch_in(_: &Setup) -> Box<dyn Processor> {
    Box::new(TouchIn::new())
}

impl TouchIn {
    fn new() -> TouchIn {
        TouchIn { sock: None, surface: tuio::Surface::default(), buf: vec![0; osc::MAX_PACKET], problem: None }
    }

    #[cfg(test)]
    fn port(&self) -> Option<u16> {
        self.sock.as_ref().and_then(|s| s.local_addr().ok()).map(|a| a.port())
    }
}

impl Processor for TouchIn {
    fn set_texts(&mut self, texts: &[String]) {
        match listen(texts.first().map_or("", String::as_str)) {
            Ok(s) => {
                self.sock = s;
                self.problem = None;
            }
            Err(e) => {
                self.sock = None;
                self.problem = Some(e);
            }
        }
        self.surface = tuio::Surface::default();
    }

    fn process(&mut self, _: &Cx, _: &[f64], _: &[&Value], o: &mut [Value]) {
        gate(&mut self.sock, &mut self.problem);
        if let Some(sock) = &self.sock {
            for _ in 0..MAX_READS {
                let Ok(n) = sock.recv(&mut self.buf) else { break };
                if let Ok(msgs) = osc::decode(self.buf.get(..n).unwrap_or_default()) {
                    for m in &msgs {
                        self.surface.apply(m);
                    }
                }
            }
        }
        // the surface's 0..1 square, top left at the origin, as -1..1 with y up
        let mut pts = Points::default();
        for t in self.surface.touches() {
            pts.pos.push([t.x * 2.0 - 1.0, 1.0 - t.y * 2.0, 0.0]);
            pts.color.push(if t.object { [1.0, 0.8, 0.2, 1.0] } else { [1.0; 4] });
        }
        let first = self.surface.touches().next().copied();
        set(o, 1, Value::Control(pts.pos.len() as f64));
        set(o, 2, Value::Control(first.map_or(0.0, |t| f64::from(t.x))));
        set(o, 3, Value::Control(first.map_or(0.0, |t| f64::from(t.y))));
        set(o, 0, Value::Geometry(Arc::new(pts)));
    }

    fn problem(&self) -> Option<String> {
        self.problem.clone()
    }
}

// --- linear time code ---

struct LtcOut {
    w: timecode::LtcWriter,
    sr: f64,
}

fn ltc_out(s: &Setup) -> Box<dyn Processor> {
    let sr = if s.sample_rate.is_finite() { s.sample_rate.clamp(8_000.0, 384_000.0) } else { 48_000.0 };
    Box::new(LtcOut { w: timecode::LtcWriter::new(timecode::Rate::Fps25), sr })
}

impl Processor for LtcOut {
    fn process(&mut self, cx: &Cx, p: &[f64], _: &[&Value], o: &mut [Value]) {
        self.w.set_rate(rate(pv(p, 0)));
        let start = pv(p, 1).clamp(0.0, 23.0).round() * 3600.0;
        let level = pv(p, 2).clamp(0.0, 1.0) as f32;
        let t0 = if cx.time.is_finite() { cx.time.max(0.0) } else { 0.0 };
        let Some(out) = audio_out(o, 0, cx.frames) else { return };
        for (k, s) in out.iter_mut().enumerate() {
            *s = self.w.level(start + t0 + k as f64 / self.sr) * level;
        }
    }
}

struct LtcIn {
    r: timecode::LtcReader,
    sr: f64,
}

fn ltc_in(s: &Setup) -> Box<dyn Processor> {
    let sr = if s.sample_rate.is_finite() { s.sample_rate.clamp(8_000.0, 384_000.0) } else { 48_000.0 };
    Box::new(LtcIn { r: timecode::LtcReader::new(timecode::Rate::Fps25, sr), sr })
}

impl Processor for LtcIn {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let want = rate(pv(p, 0));
        if want != self.r.rate() {
            self.r = timecode::LtcReader::new(want, self.sr);
        }
        let mut after = 0usize;
        let mut got = None;
        if let Some(a) = input(i, 0).audio() {
            for (k, x) in a.iter().enumerate() {
                if let Some(tc) = self.r.sample(*x) {
                    got = Some(tc);
                    after = a.len() - k;
                }
            }
        }
        // a frame's address is read as it ends: the time now is one frame on, plus what came after
        let seconds = match (got, self.r.current()) {
            (Some(tc), _) => tc.to_seconds() + 1.0 / tc.rate.fps() + after as f64 / self.sr,
            (None, Some(_)) => match o.first().and_then(Value::control) {
                Some(prev) => prev + cx.frames as f64 / self.sr,
                None => 0.0,
            },
            (None, None) => o.first().and_then(Value::control).unwrap_or(0.0),
        };
        set(o, 0, Value::Control(seconds));
        set(o, 1, Value::Control(if self.r.current().is_some() { 1.0 } else { 0.0 }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Image;
    use std::time::Duration;

    fn texts(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn cx() -> Cx {
        Cx::at(0.0, 1.0 / 60.0, 0)
    }

    use crate::net_test_lock as net_lock;

    #[test]
    fn the_network_switch_closes_and_refuses_every_socket() {
        let _l = net_lock();
        let (r, at) = receiver();
        let d = crate::def("control.osc_out").unwrap();
        let mut out = d.make(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        out.set_texts(&texts(&[&at, "/a"]));
        let p = d.resolve(&Default::default());
        let mut o = vec![Value::None];
        weavecraft_core::network::set_off(true);
        out.process(&cx(), &p, &[&Value::Control(0.5)], &mut o);
        let closed = out.problem();
        let mut inn = OscIn::new();
        inn.set_texts(&texts(&["127.0.0.1:0", ""]));
        let refused = inn.problem();
        weavecraft_core::network::set_off(false);
        assert_eq!(o[0], Value::Control(0.0), "nothing was sent");
        assert!(closed.is_some_and(|e| e.contains("network access is turned off")));
        assert!(refused.is_some_and(|e| e.contains("network access is turned off")) && inn.port().is_none());
        r.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
        assert!(r.recv(&mut [0u8; 64]).is_err(), "no packet arrived");
        // with the switch back on, editing the address opens the socket again
        out.set_texts(&texts(&[&at, "/a"]));
        out.process(&cx(), &p, &[&Value::Control(0.5)], &mut o);
        assert_eq!(o[0], Value::Control(1.0));
    }

    fn receiver() -> (UdpSocket, String) {
        let r = UdpSocket::bind("127.0.0.1:0").unwrap();
        r.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let a = r.local_addr().unwrap().to_string();
        (r, a)
    }

    #[test]
    fn osc_out_sends_on_loopback_and_osc_in_receives() {
        let _l = net_lock();
        let (r, at) = receiver();
        let d = crate::def("control.osc_out").unwrap();
        let mut out = d.make(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        out.set_texts(&texts(&[&at, "/mix/level"]));
        let p = d.resolve(&Default::default());
        let mut o = vec![Value::None];
        out.process(&cx(), &p, &[&Value::Control(0.25)], &mut o);
        let mut buf = [0u8; 1500];
        let n = r.recv(&mut buf).unwrap();
        let m = osc::decode(&buf[..n]).unwrap();
        assert_eq!((m[0].addr.as_str(), m[0].first_number()), ("/mix/level", Some(0.25)));
        assert_eq!(o[0], Value::Control(1.0));
        // nothing new is sent while the value holds
        out.process(&cx(), &p, &[&Value::Control(0.25)], &mut o);
        assert_eq!(o[0], Value::Control(1.0));

        let mut inn = OscIn::new();
        inn.set_texts(&texts(&["127.0.0.1:0", "/layer/*/opacity"]));
        let port = inn.port().unwrap();
        let s = UdpSocket::bind("127.0.0.1:0").unwrap();
        s.send_to(&osc::encode(&osc::Message::new("/other", vec![osc::Arg::Float(9.0)])), ("127.0.0.1", port)).unwrap();
        s.send_to(&osc::encode(&osc::Message::new("/layer/2/opacity", vec![osc::Arg::Int(3)])), ("127.0.0.1", port)).unwrap();
        let mut o = vec![Value::None; 3];
        for _ in 0..200 {
            inn.process(&cx(), &[], &[], &mut o);
            if o[0] == Value::Control(3.0) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(o[0], Value::Control(3.0));
        assert!(o[2].text().is_some_and(|t| t.starts_with("/layer/2/opacity")));
    }

    #[test]
    fn dmx_out_maps_a_picture_onto_a_universe() {
        let _l = net_lock();
        for (protocol, parse) in [(0.0, dmx::parse_artnet as fn(&[u8]) -> Option<(u16, Vec<u8>)>), (1.0, dmx::parse_sacn)] {
            let (r, at) = receiver();
            let d = crate::def("data.dmx_out").unwrap();
            let mut node = d.make(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
            node.set_texts(&texts(&[&at]));
            let mut params = std::collections::BTreeMap::new();
            params.insert("protocol".to_string(), protocol);
            params.insert("universe".to_string(), 3.0);
            params.insert("across".to_string(), 2.0);
            let p = d.resolve(&params);
            let mut img = Image::filled(4, 2, [1.0, 0.0, 0.0, 1.0]);
            for row in img.px.chunks_mut(4) {
                row[2..].fill([0.0, 0.0, 1.0, 1.0]);
            }
            let pic = Value::Texture(Arc::new(img));
            let mut o = vec![Value::None; 2];
            node.process(&cx(), &p, &[&pic, &Value::Control(0.5), &crate::NONE, &crate::NONE, &crate::NONE], &mut o);
            assert_eq!(o[0], Value::Control(2.0));
            let mut buf = [0u8; 1500];
            let n = r.recv(&mut buf).unwrap();
            let (u, levels) = parse(&buf[..n]).unwrap();
            assert_eq!(u, 3);
            assert_eq!(levels[..6], [255, 0, 0, 0, 0, 255]);
            assert_eq!(levels[508], 128);
        }
    }

    #[test]
    fn dmx_out_writes_levels_to_a_usb_widget() {
        // a plain file stands in for the widget's serial device
        let dir = std::env::temp_dir().join(format!("weavecraft-usb-dmx-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dev = dir.join("ttyUSB9");
        std::fs::write(&dev, b"").unwrap();
        let d = crate::def("data.dmx_out").unwrap();
        let mut node = d.make(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        node.set_texts(&texts(&[&dev.display().to_string()]));
        let mut params = std::collections::BTreeMap::new();
        params.insert("protocol".to_string(), 2.0);
        let p = d.resolve(&params);
        let mut o = vec![Value::None; 2];
        let pic = Value::Texture(Arc::new(Image::filled(4, 2, [0.0, 1.0, 0.0, 1.0])));
        let ins = [&pic, &Value::Control(1.0), &crate::NONE, &crate::NONE, &crate::NONE];
        for _ in 0..300 {
            node.process(&cx(), &p, &ins, &mut o);
            if o[1].control().is_some_and(|n| n >= 1.0) && std::fs::metadata(&dev).is_ok_and(|m| m.len() > 0) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(node.problem(), None);
        let bytes = std::fs::read(&dev).unwrap();
        let levels = dmx::parse_usb_widget_frame(&bytes[..bytes.iter().position(|b| *b == 0xE7).unwrap() + 1]).unwrap();
        assert_eq!(levels[..3], [0, 255, 0], "the first fixture is green");
        assert_eq!(levels[508], 255, "the first control channel");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn touch_in_reads_a_tuio_stream() {
        let _l = net_lock();
        let mut t = TouchIn::new();
        t.set_texts(&texts(&["127.0.0.1:0"]));
        let port = t.port().unwrap();
        let s = UdpSocket::bind("127.0.0.1:0").unwrap();
        s.send_to(&osc::encode_bundle(1, &tuio::cursor_frame(&[(1, 0.0, 0.0), (2, 1.0, 1.0)], 1)), ("127.0.0.1", port)).unwrap();
        let mut o = vec![Value::None; 4];
        for _ in 0..200 {
            t.process(&cx(), &[], &[], &mut o);
            if o[1] == Value::Control(2.0) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let g = o[0].geometry().unwrap();
        assert_eq!(g.pos, vec![[-1.0, 1.0, 0.0], [1.0, -1.0, 0.0]]);
    }

    #[test]
    fn written_timecode_is_read_back_by_the_reader() {
        let setup = Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 };
        let (dw, dr) = (crate::def("audio.ltc_out").unwrap(), crate::def("audio.ltc_in").unwrap());
        let (mut w, mut r) = (dw.make(&setup), dr.make(&setup));
        let (pw, pr) = (dw.resolve(&Default::default()), dr.resolve(&Default::default()));
        let mut sig = vec![Value::None];
        let mut o = vec![Value::None; 2];
        let block = 480;
        for k in 0..200 {
            let c = Cx { sample_rate: 48_000.0, frame_rate: 60.0, bpm: 120.0, time: 10.0 + k as f64 * 0.01, dt: 0.01, frames: block };
            w.process(&c, &pw, &[], &mut sig);
            r.process(&c, &pr, &[&sig[0]], &mut o);
        }
        // one hour (the start) plus the transport, read within a frame
        let expect = 3600.0 + 10.0 + 2.0;
        let got = o[0].control().unwrap();
        assert!((got - expect).abs() < 0.05, "{got} vs {expect}");
        assert_eq!(o[1], Value::Control(1.0));
    }
}
