//! Pixel mapping over many universes: a fixture patch, written as text, lays groups of colour
//! fixtures (LED grids, strips, single lamps) over parts of a picture and sends their levels as
//! DMX over Art-Net or E1.31, one packet per universe.
//!
//! One line per group, words in any order, `#` starts a comment:
//!
//! ```text
//! universe 1 channel 1 grid 16x8 at 0 0 0.5 1 order grb snake
//! universe 3 strip 60 at 0.5 0 0.5 0.1 order rgbw
//! ```
//!
//! `universe` (default 1, or the line before's next free channel when left out), `channel` (the
//! first DMX channel, 1..512), `grid W×H` or `strip N` (fixtures, default one), `at x y w h` (the
//! part of the picture, fractions, default the whole), `order rgb|grb|bgr|rgbw` and `snake`
//! (every other row reversed). `gdtf FILE` takes each fixture's channel layout from a GDTF fixture
//! file instead of `order` (`mode N` or `mode NAME` picks its DMX mode, the first by default; a
//! file path or mode name with spaces cannot be written): its footprint, its red, green, blue and
//! white channels and a dimmer channel, which is sent at full. A group that does not fit in its universe carries on at channel
//! 1 of the next one, without splitting a fixture. The patch is held to [`MAX_UNIVERSES`]
//! universes and [`MAX_FIXTURES`] fixtures; a line that cannot be read is skipped and named in
//! the node's problem.

use std::net::{SocketAddr, UdpSocket};

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::proto::dmx;
use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, count, input, pv, set};

/// Universes one node sends at most.
pub const MAX_UNIVERSES: usize = 64;
/// Fixtures one patch holds at most.
pub const MAX_FIXTURES: usize = MAX_UNIVERSES * 170;
/// Lines read at most.
const MAX_LINES: usize = 256;

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "data.pixel_map_out",
            "Pixel Map Out",
            Place { family: Family::Data, workspace: Workspace::Live, clock: Clock::Render },
            "Sends a picture to LED grids, strips and lamps over many DMX universes, by a fixture patch written one group per line.",
            make,
        )
        .i("picture", K::Texture)
        .o("fixtures", K::Control)
        .o("universes", K::Control)
        .o("sent", K::Control)
        .c("protocol", "Protocol", 0, &["Art-Net", "E1.31 (sACN)"])
        .p("fps", "Packets per second", 30.0, 1.0, 44.0)
        .p("brightness", "Brightness", 1.0, 0.0, 1.0)
        .t("target", "Send to (address, or address:port)", "", false)
        .t("patch", "Fixture patch (one group per line)", "universe 1 channel 1 grid 8x1", true),
    );
}

/// How a fixture takes its colour channels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Rgb,
    Grb,
    Bgr,
    /// Red, green, blue and a white channel taking the part the three share.
    Rgbw,
    /// A fixture's own layout, from a GDTF file.
    Custom(crate::gdtf::Layout),
}

impl Order {
    fn width(self) -> usize {
        match self {
            Order::Rgbw => 4,
            Order::Custom(l) => l.width.clamp(1, dmx::SLOTS),
            _ => 3,
        }
    }
}

/// One line of the patch.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    /// Where its first fixture starts: universe and 0-based channel.
    pub universe: u16,
    pub channel: usize,
    pub across: usize,
    pub rows: usize,
    /// The part of the picture: x, y, w, h.
    pub at: [f32; 4],
    pub order: Order,
    pub snake: bool,
}

/// A read patch: its groups and the lines that could not be read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Patch {
    pub groups: Vec<Group>,
    pub skipped: Vec<String>,
}

fn num<T: std::str::FromStr>(w: Option<&&str>) -> Option<T> {
    w.and_then(|s| s.parse::<T>().ok())
}

/// Reads a patch, loading the GDTF and MVR files it names from disk. Never fails: unreadable
/// lines are listed in [`Patch::skipped`].
pub fn parse(text: &str) -> Patch {
    parse_with(text, &mut |path| crate::gdtf::read_file(std::path::Path::new(path)), &mut |path| crate::mvr::read_file(std::path::Path::new(path)))
}

/// Reads a patch, with `load` reading the GDTF files it names (each file once) and `scene` the
/// MVR files.
pub fn parse_with(
    text: &str,
    load: &mut dyn FnMut(&str) -> Result<crate::gdtf::FixtureType, String>,
    scene: &mut dyn FnMut(&str) -> Result<Vec<crate::mvr::Placed>, String>,
) -> Patch {
    let mut loaded: Vec<(String, Result<crate::gdtf::FixtureType, String>)> = Vec::new();
    let mut p = Patch::default();
    let mut fixtures = 0usize;
    // where the next group starts when its line names no universe or channel
    let (mut next_u, mut next_c) = (1u16, 0usize);
    for (n, raw) in text.lines().take(MAX_LINES).enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().take(32).collect();
        if words.first().is_some_and(|w| w.eq_ignore_ascii_case("mvr")) {
            // a whole scene: one group per patched fixture, at its place seen from above
            match words.get(1).map(|f| scene(f)) {
                Some(Ok(placed)) => {
                    for f in placed {
                        match f.layout {
                            Ok(l) if fixtures < MAX_FIXTURES => {
                                fixtures += 1;
                                p.groups.push(Group {
                                    universe: f.universe,
                                    channel: f.channel,
                                    across: 1,
                                    rows: 1,
                                    at: [f.u.clamp(0.0, 1.0), f.v.clamp(0.0, 1.0), 0.0, 0.0],
                                    order: Order::Custom(l),
                                    snake: false,
                                });
                            }
                            Ok(_) => p.skipped.push(format!("line {}: {}: more than {MAX_FIXTURES} fixtures", n + 1, f.name)),
                            Err(e) => p.skipped.push(format!("line {}: {}: {e}", n + 1, f.name)),
                        }
                    }
                }
                Some(Err(e)) => p.skipped.push(format!("line {}: {e}", n + 1)),
                None => p.skipped.push(format!("line {}: mvr takes a scene file", n + 1)),
            }
            continue;
        }
        let mut g = Group { universe: next_u, channel: next_c, across: 1, rows: 1, at: [0.0, 0.0, 1.0, 1.0], order: Order::Rgb, snake: false };
        let mut bad: Option<String> = None;
        let (mut gdtf, mut mode): (Option<&str>, &str) = (None, "");
        let mut k = 0;
        while k < words.len() && bad.is_none() {
            let w = words[k].to_ascii_lowercase();
            let arg = words.get(k + 1);
            k += match w.as_str() {
                "universe" | "u" => match num::<u16>(arg).filter(|u| *u <= dmx::ARTNET_MAX_UNIVERSE) {
                    Some(u) => {
                        g.universe = u;
                        if !words.iter().any(|x| x.eq_ignore_ascii_case("channel") || x.eq_ignore_ascii_case("ch")) {
                            g.channel = 0;
                        }
                        2
                    }
                    None => {
                        bad = Some("universe takes 0 to 32767".into());
                        1
                    }
                },
                "channel" | "ch" => match num::<usize>(arg).filter(|c| (1..=dmx::SLOTS).contains(c)) {
                    Some(c) => {
                        g.channel = c - 1;
                        2
                    }
                    None => {
                        bad = Some("channel takes 1 to 512".into());
                        1
                    }
                },
                "grid" => {
                    match arg.and_then(|s| s.to_ascii_lowercase().split_once(['x', '×']).map(|(a, b)| (a.parse::<usize>().ok(), b.parse::<usize>().ok()))) {
                        Some((Some(a), Some(b))) if (1..=1000).contains(&a) && (1..=1000).contains(&b) => {
                            (g.across, g.rows) = (a, b);
                            2
                        }
                        _ => {
                            bad = Some("grid takes W×H, each 1 to 1000".into());
                            1
                        }
                    }
                }
                "strip" => match num::<usize>(arg).filter(|n| (1..=10_000).contains(n)) {
                    Some(n) => {
                        (g.across, g.rows) = (n, 1);
                        2
                    }
                    None => {
                        bad = Some("strip takes 1 to 10000 fixtures".into());
                        1
                    }
                },
                "at" => {
                    let v: Vec<f32> = (1..=4).filter_map(|j| num::<f32>(words.get(k + j))).filter(|x| x.is_finite()).collect();
                    if v.len() == 4 {
                        let (x, y) = (v[0].clamp(0.0, 1.0), v[1].clamp(0.0, 1.0));
                        g.at = [x, y, v[2].clamp(0.0, 1.0 - x), v[3].clamp(0.0, 1.0 - y)];
                        5
                    } else {
                        bad = Some("at takes x y width height".into());
                        1
                    }
                }
                "order" => match arg.map(|s| s.to_ascii_lowercase()) {
                    Some(o) if o == "rgb" => {
                        g.order = Order::Rgb;
                        2
                    }
                    Some(o) if o == "grb" => {
                        g.order = Order::Grb;
                        2
                    }
                    Some(o) if o == "bgr" => {
                        g.order = Order::Bgr;
                        2
                    }
                    Some(o) if o == "rgbw" => {
                        g.order = Order::Rgbw;
                        2
                    }
                    _ => {
                        bad = Some("order is rgb, grb, bgr or rgbw".into());
                        1
                    }
                },
                "snake" => {
                    g.snake = true;
                    1
                }
                "gdtf" => match arg {
                    Some(f) => {
                        gdtf = Some(f);
                        2
                    }
                    None => {
                        bad = Some("gdtf takes a fixture file".into());
                        1
                    }
                },
                "mode" => match arg {
                    Some(m) => {
                        mode = m;
                        2
                    }
                    None => {
                        bad = Some("mode takes a number or a name".into());
                        1
                    }
                },
                other => {
                    bad = Some(format!("`{other}` is not a patch word"));
                    1
                }
            };
        }
        if bad.is_none()
            && let Some(file) = gdtf
        {
            if loaded.len() < 16 && !loaded.iter().any(|(f, _)| f == file) {
                loaded.push((file.to_string(), load(file)));
            }
            let layout = match loaded.iter().find(|(f, _)| f == file).map(|(_, r)| r) {
                Some(Ok(ft)) => match ft.mode(mode) {
                    Some(m) => m.layout(),
                    None => Err(format!("{file} has no mode `{mode}`")),
                },
                Some(Err(e)) => Err(e.clone()),
                None => Err("too many fixture files in one patch".into()),
            };
            match layout {
                Ok(l) => g.order = Order::Custom(l),
                Err(e) => bad = Some(e),
            }
        }
        let count_here = g.across.saturating_mul(g.rows);
        if bad.is_none() && fixtures.saturating_add(count_here) > MAX_FIXTURES {
            bad = Some(format!("more than {MAX_FIXTURES} fixtures"));
        }
        if let Some(why) = bad {
            p.skipped.push(format!("line {}: {why}", n + 1));
            continue;
        }
        // where this group ends decides where the next one starts
        let (u, c) = end_of(&g);
        if usize::from(u.saturating_sub(g.universe)) >= MAX_UNIVERSES {
            p.skipped.push(format!("line {}: spans more than {MAX_UNIVERSES} universes", n + 1));
            continue;
        }
        fixtures += count_here;
        (next_u, next_c) = (u, c);
        p.groups.push(g);
    }
    p
}

/// The universe and channel after a group's last fixture.
fn end_of(g: &Group) -> (u16, usize) {
    let w = g.order.width();
    let (mut u, mut c) = (g.universe, g.channel);
    let n = g.across.saturating_mul(g.rows);
    for _ in 0..n.min(MAX_FIXTURES) {
        if c + w > dmx::SLOTS {
            u = u.saturating_add(1);
            c = 0;
        }
        c += w;
    }
    (u, c)
}

/// The levels a patch sends for one picture: per universe (in the order first used), the 512
/// levels and how many are used. `frames` is reused between ticks.
pub fn render(patch: &Patch, brightness: f32, mut pick: impl FnMut(f32, f32) -> [f32; 3], frames: &mut Vec<(u16, [u8; dmx::SLOTS], usize)>) -> usize {
    for f in frames.iter_mut() {
        f.1 = [0; dmx::SLOTS];
        f.2 = 0;
    }
    let mut written = 0;
    for g in &patch.groups {
        let w = g.order.width();
        let (mut u, mut c) = (g.universe, g.channel);
        for r in 0..g.rows {
            for col in 0..g.across {
                let x = if g.snake && r % 2 == 1 { g.across - 1 - col } else { col };
                let uu = g.at[0] + g.at[2] * (x as f32 + 0.5) / g.across.max(1) as f32;
                let vv = g.at[1] + g.at[3] * (r as f32 + 0.5) / g.rows.max(1) as f32;
                let rgb = pick(uu, vv).map(|v| if v.is_finite() { v * brightness } else { 0.0 });
                let white = rgb[0].min(rgb[1]).min(rgb[2]).max(0.0);
                // (offset in the fixture, level) for each channel it takes
                let mut levels: [(usize, f32); 5] = [(usize::MAX, 0.0); 5];
                match g.order {
                    Order::Rgb => levels[..3].copy_from_slice(&[(0, rgb[0]), (1, rgb[1]), (2, rgb[2])]),
                    Order::Grb => levels[..3].copy_from_slice(&[(0, rgb[1]), (1, rgb[0]), (2, rgb[2])]),
                    Order::Bgr => levels[..3].copy_from_slice(&[(0, rgb[2]), (1, rgb[1]), (2, rgb[0])]),
                    Order::Rgbw => levels[..4].copy_from_slice(&[(0, rgb[0] - white), (1, rgb[1] - white), (2, rgb[2] - white), (3, white)]),
                    Order::Custom(l) => {
                        // with a white channel, white takes the part the three share
                        let w = if l.white.is_some() { white } else { 0.0 };
                        for (k, (at, v)) in
                            [(l.red, rgb[0] - w), (l.green, rgb[1] - w), (l.blue, rgb[2] - w), (l.white, w), (l.dimmer, 1.0)].into_iter().enumerate()
                        {
                            if let Some(at) = at {
                                levels[k] = (at, v);
                            }
                        }
                    }
                }
                if c + w > dmx::SLOTS {
                    u = u.saturating_add(1);
                    c = 0;
                }
                let at = match frames.iter().position(|f| f.0 == u) {
                    Some(k) => k,
                    None if frames.len() < MAX_UNIVERSES => {
                        frames.push((u, [0; dmx::SLOTS], 0));
                        frames.len() - 1
                    }
                    None => return written,
                };
                if let Some(f) = frames.get_mut(at) {
                    for (j, l) in levels {
                        if j < w
                            && let Some(s) = f.1.get_mut(c + j)
                        {
                            *s = dmx::level(l);
                        }
                    }
                    f.2 = f.2.max(c + w);
                }
                c += w;
                written += 1;
            }
        }
    }
    written
}

struct PixelMap {
    to: Option<(SocketAddr, UdpSocket)>,
    port_given: bool,
    text: String,
    protocol: usize,
    patch: Patch,
    frames: Vec<(u16, [u8; dmx::SLOTS], usize)>,
    seq: u8,
    wait: f64,
    sent: f64,
    cid: [u8; 16],
    problem: Option<String>,
}

fn make(s: &Setup) -> Box<dyn Processor> {
    let mut cid = [0u8; 16];
    let mut r = crate::Rng::new(s.seed ^ 0x91C);
    for c in &mut cid {
        *c = (r.next_u64() & 0xff) as u8;
    }
    Box::new(PixelMap {
        to: None,
        port_given: false,
        text: String::new(),
        protocol: 0,
        patch: Patch::default(),
        frames: Vec::new(),
        seq: 0,
        wait: 0.0,
        sent: 0.0,
        cid,
        problem: None,
    })
}

impl PixelMap {
    fn connect(&mut self) {
        let port = if self.protocol == 1 { dmx::SACN_PORT } else { dmx::ARTNET_PORT };
        match crate::net::target(&self.text, port) {
            Ok(t) => {
                self.to = t;
                self.problem = self.patch_problem();
            }
            Err(e) => {
                self.to = None;
                self.problem = Some(e);
            }
        }
    }

    fn patch_problem(&self) -> Option<String> {
        (!self.patch.skipped.is_empty()).then(|| format!("patch lines skipped: {}", self.patch.skipped.join("; ")))
    }
}

impl Processor for PixelMap {
    fn set_texts(&mut self, texts: &[String]) {
        self.text = texts.first().cloned().unwrap_or_default();
        self.patch = parse(texts.get(1).map_or("", String::as_str));
        let t = self.text.trim();
        self.port_given = t.parse::<u16>().is_ok() || t.parse::<SocketAddr>().is_ok();
        self.connect();
    }

    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        crate::net::gate(&mut self.to, &mut self.problem);
        let protocol = count(pv(p, 0).round(), 1);
        if protocol != self.protocol {
            self.protocol = protocol;
            if !self.port_given {
                self.connect();
            }
        }
        let dt = if cx.dt.is_finite() && cx.dt > 0.0 { cx.dt } else { 0.0 };
        self.wait -= dt;
        let bright = pv(p, 2).clamp(0.0, 1.0) as f32;
        let fixtures = match input(i, 0).texture() {
            Some(img) => render(
                &self.patch,
                bright,
                |u, v| {
                    let c = img.sample(u, v);
                    [c[0], c[1], c[2]]
                },
                &mut self.frames,
            ),
            None => render(&self.patch, 0.0, |_, _| [0.0; 3], &mut self.frames),
        };
        if let Some((addr, sock)) = &self.to
            && self.wait <= 0.0
        {
            self.seq = self.seq.wrapping_add(1).max(1);
            for (universe, levels, used) in &self.frames {
                let data = levels.get(..(*used).max(2)).unwrap_or(levels);
                let packet = if self.protocol == 1 {
                    dmx::sacn((*universe).max(1), self.seq, 100, self.cid, "WeaveCraft", data)
                } else {
                    dmx::artnet(*universe, self.seq, data)
                };
                match sock.send_to(&packet, addr) {
                    Ok(_) => self.sent += 1.0,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(e) => {
                        self.problem = Some(format!("could not send to {addr}: {e}"));
                        break;
                    }
                }
            }
            self.wait = 1.0 / pv(p, 1).clamp(1.0, 44.0);
        }
        set(o, 0, Value::Control(fixtures as f64));
        set(o, 1, Value::Control(self.frames.iter().filter(|f| f.2 > 0).count() as f64));
        set(o, 2, Value::Control(self.sent));
    }

    fn problem(&self) -> Option<String> {
        self.problem.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_patch_reads_its_groups_and_names_the_lines_it_skips() {
        let p = parse("# the wall\nuniverse 2 channel 4 grid 16x8 at 0 0 0.5 1 order grb snake\nstrip 60 order rgbw\nbogus 4\ngrid 0x3\n");
        assert_eq!(p.groups.len(), 2);
        let g = &p.groups[0];
        assert_eq!((g.universe, g.channel, g.across, g.rows, g.order, g.snake), (2, 3, 16, 8, Order::Grb, true));
        assert_eq!(p.skipped.len(), 2, "{:?}", p.skipped);
        // the strip carries on where the grid ended: 128 fixtures × 3 from channel 4 fill universe
        // 2 and spill into 3
        assert!(p.groups[1].universe >= 2);
    }

    #[test]
    fn a_gdtf_fixture_sets_the_footprint_and_where_each_colour_goes() {
        let mut loads = 0;
        let mut load = |path: &str| {
            loads += 1;
            if path == "wash.gdtf" { crate::gdtf::read_bytes(&crate::gdtf::tests::gdtf_bytes()) } else { Err(format!("{path}: no such file")) }
        };
        let text = "strip 2 gdtf wash.gdtf\nstrip 1 gdtf wash.gdtf mode 2\nstrip 1 gdtf wash.gdtf mode 7\nstrip 1 gdtf gone.gdtf";
        let p = parse_with(text, &mut load, &mut |_| Err("none".into()));
        assert_eq!(loads, 2, "each file is read once");
        assert_eq!(p.groups.len(), 2);
        assert_eq!(p.skipped.len(), 2, "{:?}", p.skipped);
        assert!(p.skipped[1].contains("gone.gdtf"));
        let mut frames = Vec::new();
        // pure red: the dimmer at full, red on, green and blue off; the 3-channel mode follows at 17
        assert_eq!(render(&p, 1.0, |_, _| [1.0, 0.0, 0.0], &mut frames), 3);
        let f = &frames[0].1;
        assert_eq!(f[..8], [255, 0, 0, 0, 255, 0, 0, 0]);
        assert_eq!(f[8..16], [255, 0, 0, 0, 255, 0, 0, 0]);
        assert_eq!(f[16..19], [255, 0, 0]);
        assert_eq!(frames[0].2, 19);
        // white light goes to the white channel
        render(&p, 1.0, |_, _| [1.0, 1.0, 1.0], &mut frames);
        assert_eq!(frames[0].1[4..8], [0, 0, 0, 255]);
    }

    #[test]
    fn an_mvr_scene_patches_each_fixture_at_its_place() {
        let p = parse_with("mvr rig.mvr\nmvr gone.mvr", &mut |_| Err("unused".into()), &mut |path| {
            if path == "rig.mvr" { crate::mvr::read_bytes(&crate::mvr::tests::mvr_bytes()) } else { Err(format!("{path}: no such file")) }
        });
        assert_eq!(p.groups.len(), 2, "{:?}", p.skipped);
        assert_eq!(p.skipped.len(), 2, "the fixture with no type, and the missing scene: {:?}", p.skipped);
        // the left fixture sees red, the right one blue
        let mut frames = Vec::new();
        render(&p, 1.0, |u, _| if u < 0.5 { [1.0, 0.0, 0.0] } else { [0.0, 0.0, 1.0] }, &mut frames);
        let u1 = frames.iter().find(|f| f.0 == 1).unwrap();
        assert_eq!(u1.1[..8], [255, 0, 0, 0, 255, 0, 0, 0]);
        let u2 = frames.iter().find(|f| f.0 == 2).unwrap();
        assert_eq!(u2.1[10..13], [0, 0, 255]);
    }

    #[test]
    fn a_large_grid_spills_into_the_next_universes_without_splitting_a_fixture() {
        let p = parse("universe 1 grid 60x6");
        let mut frames = Vec::new();
        let n = render(&p, 1.0, |_, _| [1.0, 0.5, 0.0], &mut frames);
        assert_eq!(n, 360);
        let universes: Vec<u16> = frames.iter().filter(|f| f.2 > 0).map(|f| f.0).collect();
        assert_eq!(universes, vec![1, 2, 3], "170 fixtures fit a universe");
        assert!(frames.iter().all(|f| f.2 % 3 == 0 && f.2 <= 510));
        assert_eq!(frames[0].1[..3], [255, 128, 0]);
    }

    #[test]
    fn rgbw_takes_the_shared_part_as_white_and_slices_pick_their_part_of_the_picture() {
        let p = parse("strip 2 at 0.5 0 0.5 1 order rgbw");
        let mut frames = Vec::new();
        let mut seen = Vec::new();
        render(
            &p,
            1.0,
            |u, v| {
                seen.push((u, v));
                [1.0, 1.0, 0.5]
            },
            &mut frames,
        );
        assert!(seen.iter().all(|(u, _)| *u > 0.5), "only the right half is sampled");
        assert_eq!(frames[0].1[..4], [128, 128, 0, 128]);
    }

    #[test]
    fn a_patch_sends_one_packet_per_universe() {
        let _l = crate::net_test_lock();
        let r = UdpSocket::bind("127.0.0.1:0").unwrap();
        r.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
        let at = r.local_addr().unwrap().to_string();
        let d = crate::def("data.pixel_map_out").unwrap();
        let mut node = d.make(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        node.set_texts(&[at, "universe 5 grid 100x2".into()]);
        let p = d.resolve(&std::collections::BTreeMap::new());
        let pic = Value::Texture(std::sync::Arc::new(crate::Image::filled(4, 4, [0.0, 1.0, 0.0, 1.0])));
        let mut o = vec![Value::None; 3];
        let cx = Cx { sample_rate: 48_000.0, frame_rate: 60.0, bpm: 120.0, time: 0.0, dt: 1.0 / 60.0, frames: 0 };
        node.process(&cx, &p, &[&pic], &mut o);
        assert_eq!(o[0], Value::Control(200.0));
        assert_eq!(o[1], Value::Control(2.0));
        let mut got = Vec::new();
        let mut buf = [0u8; 1500];
        for _ in 0..2 {
            let n = r.recv(&mut buf).unwrap();
            got.push(dmx::parse_artnet(&buf[..n]).unwrap());
        }
        got.sort_by_key(|g| g.0);
        assert_eq!((got[0].0, got[1].0), (5, 6));
        assert_eq!(got[0].1[..3], [0, 255, 0]);
    }

    proptest! {
        #[test]
        fn hostile_patches_never_panic_and_stay_bounded(text in ".{0,600}") {
            let p = parse(&text);
            let mut frames = Vec::new();
            let n = render(&p, 1.0, |_, _| [1.0; 3], &mut frames);
            prop_assert!(n <= MAX_FIXTURES && frames.len() <= MAX_UNIVERSES);
        }

        #[test]
        fn wordy_patches_never_panic(words in proptest::collection::vec("(universe|channel|grid|strip|at|order|snake|rgbw|[0-9]{1,6}|[0-9]x[0-9]{1,4}|-?[0-9.e]{1,8})", 0..40)) {
            let p = parse(&words.join(" "));
            let mut frames = Vec::new();
            render(&p, 1.0, |_, _| [0.5; 3], &mut frames);
            prop_assert!(frames.len() <= MAX_UNIVERSES);
        }
    }
}
