//! Colour management through OpenColorIO configuration files (`config.ocio`, the openly documented
//! YAML format of the Academy Software Foundation's colour-management project), read by our own
//! code, and the texture node that converts between any two of a config's colour spaces.
//!
//! What is read: `roles`, `search_path`, `colorspaces` and `display_colorspaces` (with the
//! `to_reference` / `from_reference` keys of version 1 configs and the `*_scene_reference` /
//! `*_display_reference` keys of version 2), the first `view_transforms` entry as the bridge
//! between the scene and display references, and these transforms, forwards and inverse: Matrix,
//! Exponent, ExponentWithLinear, Log, LogAffine, LogCamera, CDL, Range, Group, ColorSpace and
//! File (`.cube` 1D and 3D, `.spi1d`). A 3D table runs forwards only; a transform this reader does
//! not know is an error that names it, never a silent pass-through.
//!
//! Configs are hostile input: file sizes, list lengths, nesting, the colour-space chain depth and
//! the work of building one conversion are capped, and a file transform may only read files
//! beside or below the config.

use std::cell::Cell;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::lut::Cube;
use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, ctl, input, pv, set};

/// The largest config file read.
pub const MAX_CONFIG: u64 = 8 << 20;
/// The most colour spaces one config holds.
const MAX_SPACES: usize = 4096;
/// The deepest YAML nesting or transform chain followed.
const MAX_DEPTH: usize = 48;
/// The most operations one conversion runs per pixel.
const MAX_OPS: usize = 256;
/// The most transforms visited while building one conversion.
const MAX_STEPS: usize = 10_000;

// --- a YAML subset: block and flow mappings and sequences, scalars, tags ---

/// A YAML node with its tag (`!<FileTransform>` gives `FileTransform`).
#[derive(Clone, Debug, PartialEq)]
pub struct Y {
    pub tag: Option<String>,
    pub v: YV,
}

#[derive(Clone, Debug, PartialEq)]
pub enum YV {
    Str(String),
    Seq(Vec<Y>),
    Map(Vec<(String, Y)>),
}

impl Y {
    fn s(v: &str) -> Y {
        Y { tag: None, v: YV::Str(v.to_string()) }
    }

    pub fn get(&self, key: &str) -> Option<&Y> {
        match &self.v {
            YV::Map(m) => m.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn str(&self) -> Option<&str> {
        match &self.v {
            YV::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn seq(&self) -> &[Y] {
        match &self.v {
            YV::Seq(s) => s,
            _ => &[],
        }
    }

    fn num(&self) -> Option<f64> {
        self.str()?.trim().parse::<f64>().ok().filter(|v| v.is_finite())
    }

    /// A number list (a sequence of numbers, or one number).
    fn nums(&self) -> Vec<f64> {
        match &self.v {
            YV::Seq(s) => s.iter().filter_map(Y::num).collect(),
            YV::Str(_) => self.num().into_iter().collect(),
            YV::Map(_) => Vec::new(),
        }
    }
}

/// Removes a `#` comment that is outside quotes and starts a word.
fn strip_comment(line: &str) -> &str {
    let (mut single, mut double) = (false, false);
    let mut prev_space = true;
    for (i, c) in line.char_indices() {
        match c {
            '\'' if !double => single = !single,
            '"' if !single => double = !double,
            '#' if !single && !double && prev_space => return line.get(..i).unwrap_or_default(),
            _ => {}
        }
        prev_space = c.is_whitespace();
    }
    line
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    let quoted = s.len() >= 2 && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')));
    match s.get(1..s.len().saturating_sub(1)) {
        Some(inner) if quoted => inner.replace("\\\"", "\"").replace("''", "'"),
        _ => s.to_string(),
    }
}

/// Splits `key: value` at the first `:` followed by a space or the end, outside quotes and brackets.
fn split_key(text: &str) -> Option<(String, &str)> {
    if text.starts_with(['{', '[', '!', '-', '|', '>']) {
        return None;
    }
    let (mut single, mut double, mut depth) = (false, false, 0i32);
    let b = text.as_bytes();
    for (i, c) in text.char_indices() {
        match c {
            '\'' if !double => single = !single,
            '"' if !single => double = !double,
            '{' | '[' if !single && !double => depth += 1,
            '}' | ']' if !single && !double => depth -= 1,
            ':' if !single && !double && depth == 0 && b.get(i + 1).is_none_or(|n| *n == b' ') => {
                return Some((unquote(text.get(..i).unwrap_or_default()), text.get(i + 1..).unwrap_or_default().trim()));
            }
            _ => {}
        }
    }
    None
}

fn is_item(t: &str) -> bool {
    t == "-" || t.starts_with("- ")
}

struct Parser {
    lines: Vec<(usize, String)>,
    at: usize,
    depth: usize,
}

impl Parser {
    fn new(text: &str) -> Parser {
        let lines = text
            .lines()
            .filter(|l| !l.trim_start().starts_with('%') && l.trim() != "---" && l.trim() != "...")
            .map(|l| {
                let indent = l.len() - l.trim_start_matches(' ').len();
                (indent, strip_comment(l).trim().to_string())
            })
            .filter(|(_, t)| !t.is_empty())
            .collect();
        Parser { lines, at: 0, depth: 0 }
    }

    fn peek(&self) -> Option<&(usize, String)> {
        self.lines.get(self.at)
    }

    fn node(&mut self, min_indent: usize) -> Result<Y, String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("the config nests too deeply".into());
        }
        let out = self.node_inner(min_indent);
        self.depth -= 1;
        out
    }

    fn node_inner(&mut self, min_indent: usize) -> Result<Y, String> {
        let Some((ind, text)) = self.peek().cloned() else { return Ok(Y::s("")) };
        if ind < min_indent {
            return Ok(Y::s(""));
        }
        if is_item(&text) {
            let mut items = Vec::new();
            while let Some((i2, t2)) = self.peek().cloned() {
                if i2 != ind || !is_item(&t2) {
                    break;
                }
                if items.len() >= 100_000 {
                    return Err("a list is too long".into());
                }
                let content = t2.get(1..).unwrap_or_default().trim_start();
                if content.is_empty() {
                    self.at += 1;
                    items.push(self.node(ind + 1)?);
                } else {
                    // the item's content as a line of its own, at the column it starts
                    let col = ind + (t2.len() - content.len());
                    let content = content.to_string();
                    if let Some(slot) = self.lines.get_mut(self.at) {
                        *slot = (col, content);
                    }
                    items.push(self.node(col)?);
                }
            }
            return Ok(Y { tag: None, v: YV::Seq(items) });
        }
        if split_key(&text).is_some() {
            let mut map = Vec::new();
            while let Some((i2, t2)) = self.peek().cloned() {
                if i2 != ind {
                    break;
                }
                let Some((key, rest)) = split_key(&t2) else { break };
                let rest = rest.to_string();
                self.at += 1;
                let v = self.value(&rest, ind + 1, Some(ind))?;
                if map.len() >= 100_000 {
                    return Err("a mapping is too long".into());
                }
                map.push((key, v));
            }
            return Ok(Y { tag: None, v: YV::Map(map) });
        }
        self.at += 1;
        // a lone tag (`- !<ColorSpace>`) takes the block that follows at its own column
        let lone_tag = text.starts_with('!') && !text.contains(char::is_whitespace);
        self.value(&text, if lone_tag { ind } else { ind + 1 }, None)
    }

    /// The value written after a key or a dash: inline, or the block on the following lines
    /// indented at least `child_min` (or a list at the key's own indent `seq_at`).
    fn value(&mut self, rest: &str, child_min: usize, seq_at: Option<usize>) -> Result<Y, String> {
        let mut rest = rest.trim();
        let mut tag = None;
        if rest.starts_with('!') {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let t = rest.get(..end).unwrap_or_default();
            tag = Some(t.trim_start_matches('!').trim_start_matches('<').trim_end_matches('>').to_string());
            rest = rest.get(end..).unwrap_or_default().trim();
        }
        let mut y = if rest.is_empty() {
            match self.peek().cloned() {
                Some((i, _)) if i >= child_min => self.node(i)?,
                Some((i, t)) if Some(i) == seq_at && is_item(&t) => self.node(i)?,
                _ => Y::s(""),
            }
        } else if rest.starts_with('|') || rest.starts_with('>') {
            let mut text = String::new();
            while let Some((i, t)) = self.peek() {
                if *i < child_min {
                    break;
                }
                text.push_str(t);
                text.push('\n');
                self.at += 1;
            }
            Y::s(&text)
        } else if rest.starts_with('{') || rest.starts_with('[') {
            let mut flow = rest.to_string();
            while !balanced(&flow) {
                let Some((_, t)) = self.peek().cloned() else { break };
                if flow.len() > 1 << 20 {
                    return Err("a flow value is too long".into());
                }
                flow.push(' ');
                flow.push_str(&t);
                self.at += 1;
            }
            let mut f = Flow { s: flow.as_bytes(), at: 0, depth: 0 };
            f.value()?
        } else {
            Y::s(&unquote(rest))
        };
        if tag.is_some() {
            y.tag = tag;
        }
        Ok(y)
    }
}

fn balanced(s: &str) -> bool {
    let (mut single, mut double, mut depth) = (false, false, 0i32);
    for c in s.chars() {
        match c {
            '\'' if !double => single = !single,
            '"' if !single => double = !double,
            '{' | '[' if !single && !double => depth += 1,
            '}' | ']' if !single && !double => depth -= 1,
            _ => {}
        }
    }
    depth <= 0
}

struct Flow<'a> {
    s: &'a [u8],
    at: usize,
    depth: usize,
}

impl Flow<'_> {
    fn ws(&mut self) {
        while self.s.get(self.at).is_some_and(u8::is_ascii_whitespace) {
            self.at += 1;
        }
    }

    fn value(&mut self) -> Result<Y, String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("the config nests too deeply".into());
        }
        self.ws();
        let mut tag = None;
        if self.s.get(self.at) == Some(&b'!') {
            let start = self.at;
            while self.s.get(self.at).is_some_and(|c| !c.is_ascii_whitespace() && !b",]}".contains(c)) {
                self.at += 1;
            }
            let t = String::from_utf8_lossy(self.s.get(start..self.at).unwrap_or_default()).into_owned();
            tag = Some(t.trim_start_matches('!').trim_start_matches('<').trim_end_matches('>').to_string());
            self.ws();
        }
        let mut y = match self.s.get(self.at) {
            Some(b'{') => {
                self.at += 1;
                let mut map = Vec::new();
                loop {
                    self.ws();
                    match self.s.get(self.at) {
                        Some(b'}') => {
                            self.at += 1;
                            break;
                        }
                        Some(b',') => {
                            self.at += 1;
                            continue;
                        }
                        None => return Err("a { is not closed".into()),
                        _ => {}
                    }
                    let before = self.at;
                    let key = self.scalar(b":,}");
                    self.ws();
                    let v = if self.s.get(self.at) == Some(&b':') {
                        self.at += 1;
                        self.value()?
                    } else {
                        Y::s("")
                    };
                    if self.at == before || map.len() >= 100_000 {
                        return Err("a mapping cannot be read".into());
                    }
                    map.push((key, v));
                }
                Y { tag: None, v: YV::Map(map) }
            }
            Some(b'[') => {
                self.at += 1;
                let mut seq = Vec::new();
                loop {
                    self.ws();
                    match self.s.get(self.at) {
                        Some(b']') => {
                            self.at += 1;
                            break;
                        }
                        Some(b',') => {
                            self.at += 1;
                            continue;
                        }
                        None => return Err("a [ is not closed".into()),
                        _ => {}
                    }
                    let before = self.at;
                    let v = self.value()?;
                    if self.at == before || seq.len() >= 1_000_000 {
                        return Err("a list cannot be read".into());
                    }
                    seq.push(v);
                }
                Y { tag: None, v: YV::Seq(seq) }
            }
            _ => Y::s(&self.scalar(b",]}")),
        };
        self.depth -= 1;
        if tag.is_some() {
            y.tag = tag;
        }
        Ok(y)
    }

    /// A plain or quoted scalar ending before one of `stops`.
    fn scalar(&mut self, stops: &[u8]) -> String {
        self.ws();
        let start = self.at;
        if let Some(q @ (b'"' | b'\'')) = self.s.get(self.at).copied() {
            self.at += 1;
            while let Some(c) = self.s.get(self.at) {
                self.at += 1;
                if *c == q {
                    break;
                }
            }
        } else {
            while let Some(c) = self.s.get(self.at) {
                // a `:` ends a key only when a space or a stop follows it
                if stops.contains(c) && (*c != b':' || self.s.get(self.at + 1).is_none_or(|n| n.is_ascii_whitespace() || stops.contains(n))) {
                    break;
                }
                self.at += 1;
            }
        }
        unquote(&String::from_utf8_lossy(self.s.get(start..self.at).unwrap_or_default()))
    }
}

/// Parses a YAML text in the subset OpenColorIO configs use.
pub fn parse_yaml(text: &str) -> Result<Y, String> {
    Parser::new(text).node(0)
}

// --- the colour model ---

/// A log curve: `log_slope * log_base(lin_slope * x + lin_offset) + log_offset`, with a linear
/// segment below `lin_break` (camera log curves) that meets the curve with the same slope.
#[derive(Clone, Debug)]
pub struct LogCurve {
    pub base: f64,
    pub log_slope: [f64; 3],
    pub log_offset: [f64; 3],
    pub lin_slope: [f64; 3],
    pub lin_offset: [f64; 3],
    pub lin_break: Option<[f64; 3]>,
}

impl LogCurve {
    fn eval(&self, k: usize, v: f64, inverse: bool) -> f64 {
        let base = if self.base > 0.0 && self.base != 1.0 { self.base } else { 2.0 };
        let ln_b = base.ln();
        let (ls, lo, ns, no) = (self.log_slope[k], self.log_offset[k], self.lin_slope[k], self.lin_offset[k]);
        let fwd = |x: f64| ls * (ns * x + no).max(1e-30).ln() / ln_b + lo;
        let seg = self.lin_break.map(|b| {
            let b = b[k];
            (b, fwd(b), ls * ns / ((ns * b + no).max(1e-30) * ln_b))
        });
        if !inverse {
            match seg {
                Some((b, y, s)) if v <= b => y + (v - b) * s,
                _ => fwd(v),
            }
        } else {
            match seg {
                Some((b, y, s)) if v <= y && s.abs() > 1e-12 => b + (v - y) / s,
                _ => {
                    let ls = if ls.abs() > 1e-12 { ls } else { 1.0 };
                    let ns = if ns.abs() > 1e-12 { ns } else { 1.0 };
                    (base.powf((v - lo) / ls) - no) / ns
                }
            }
        }
    }
}

/// One step of a conversion, run on RGB triples.
#[derive(Clone, Debug)]
pub enum Op {
    /// `out = m * in + offset` (row-major 3x3).
    Matrix { m: [f64; 9], offset: [f64; 3] },
    /// `out = max(in, 0) ^ e` per channel.
    Power([f64; 3]),
    /// The gamma curve with a linear toe (as sRGB's): forwards takes encoded values to linear.
    MonCurve { gamma: [f64; 3], offset: [f64; 3], inverse: bool },
    /// Linear to log forwards.
    Log(LogCurve, bool),
    /// ASC CDL: slope, offset, power then saturation (Rec. 709 weights).
    Cdl { slope: [f64; 3], offset: [f64; 3], power: [f64; 3], sat: f64, inverse: bool },
    /// Remaps `[min_in, max_in]` to `[min_out, max_out]` and clamps.
    Range { min_in: f64, max_in: f64, min_out: f64, max_out: f64 },
    /// A 1D table over `from[0]..from[1]`, per channel; inverse searches the (monotonic) table.
    Table1 { from: [f64; 2], table: Arc<Vec<[f32; 3]>>, inverse: bool },
    /// A 3D `.cube` table, forwards.
    Cube(Arc<Cube>),
}

fn invert3(m: &[f64; 9]) -> Option<[f64; 9]> {
    let [a, b, c, d, e, f, g, h, i] = *m;
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    if det.abs() < 1e-12 || !det.is_finite() {
        return None;
    }
    let k = 1.0 / det;
    Some([
        (e * i - f * h) * k,
        (c * h - b * i) * k,
        (b * f - c * e) * k,
        (f * g - d * i) * k,
        (a * i - c * g) * k,
        (c * d - a * f) * k,
        (d * h - e * g) * k,
        (b * g - a * h) * k,
        (a * e - b * d) * k,
    ])
}

fn three(v: &[f64], fill: f64) -> [f64; 3] {
    match v {
        [] => [fill; 3],
        [x] => [*x; 3],
        _ => [v.first().copied().unwrap_or(fill), v.get(1).copied().unwrap_or(fill), v.get(2).copied().unwrap_or(fill)],
    }
}

/// Encoded to linear (forwards) or linear to encoded for the gamma curve with a linear toe.
fn moncurve(v: f64, gamma: f64, offset: f64, inverse: bool) -> f64 {
    let g = gamma.max(1.0);
    if offset <= 0.0 || g <= 1.0 {
        return if inverse { v.max(0.0).powf(1.0 / g) } else { v.max(0.0).powf(g) };
    }
    // where the power segment meets the linear toe, in encoded and in linear values
    let enc_break = offset / (g - 1.0);
    let lin_break = ((enc_break + offset) / (1.0 + offset)).powf(g);
    if !inverse {
        if v <= enc_break { v * lin_break / enc_break } else { ((v + offset) / (1.0 + offset)).powf(g) }
    } else if v <= lin_break {
        v * enc_break / lin_break.max(1e-30)
    } else {
        v.powf(1.0 / g) * (1.0 + offset) - offset
    }
}

fn cdl(c: [f64; 3], slope: &[f64; 3], offset: &[f64; 3], power: &[f64; 3], sat: f64, inverse: bool) -> [f64; 3] {
    let luma = |c: [f64; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    if !inverse {
        let s: [f64; 3] = std::array::from_fn(|k| (c[k] * slope[k] + offset[k]).max(0.0).powf(power[k]));
        let l = luma(s);
        s.map(|v| l + (v - l) * sat)
    } else {
        let l = luma(c);
        let sat = if sat.abs() > 1e-9 { sat } else { 1.0 };
        let s = c.map(|v| l + (v - l) / sat);
        std::array::from_fn(|k| {
            let p = if power[k].abs() > 1e-9 { power[k] } else { 1.0 };
            let sl = if slope[k].abs() > 1e-9 { slope[k] } else { 1.0 };
            (s[k].max(0.0).powf(1.0 / p) - offset[k]) / sl
        })
    }
}

fn table1(v: f64, k: usize, from: &[f64; 2], table: &[[f32; 3]], inverse: bool) -> f64 {
    let n = table.len();
    if n < 2 {
        return v;
    }
    let last = (n - 1) as f64;
    let at = |i: usize| table.get(i).map_or(0.0, |e| f64::from(e[k]));
    if !inverse {
        let t = ((v - from[0]) / (from[1] - from[0])).clamp(0.0, 1.0) * last;
        let i = (t as usize).min(n - 2);
        let f = t - i as f64;
        at(i) + (at(i + 1) - at(i)) * f
    } else {
        // binary search the bracketing entries of a monotonic table
        let rising = at(n - 1) >= at(0);
        let below = |i: usize| if rising { at(i) <= v } else { at(i) >= v };
        if !below(0) {
            return from[0];
        }
        if below(n - 1) {
            return from[1];
        }
        let (mut lo, mut hi) = (0usize, n - 1);
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            if below(mid) { lo = mid } else { hi = mid }
        }
        let (a, b) = (at(lo), at(hi));
        let f = if (b - a).abs() > 1e-12 { (v - a) / (b - a) } else { 0.0 };
        from[0] + (lo as f64 + f) / last * (from[1] - from[0])
    }
}

impl Op {
    pub fn apply(&self, c: [f64; 3]) -> [f64; 3] {
        match self {
            Op::Matrix { m, offset } => std::array::from_fn(|r| m[r * 3] * c[0] + m[r * 3 + 1] * c[1] + m[r * 3 + 2] * c[2] + offset[r]),
            Op::Power(e) => std::array::from_fn(|k| c[k].max(0.0).powf(e[k])),
            Op::MonCurve { gamma, offset, inverse } => std::array::from_fn(|k| moncurve(c[k], gamma[k], offset[k], *inverse)),
            Op::Log(curve, inverse) => std::array::from_fn(|k| curve.eval(k, c[k], *inverse)),
            Op::Cdl { slope, offset, power, sat, inverse } => cdl(c, slope, offset, power, *sat, *inverse),
            Op::Range { min_in, max_in, min_out, max_out } => {
                let s = (max_out - min_out) / (max_in - min_in);
                c.map(|v| ((v - min_in) * s + min_out).clamp(min_out.min(*max_out), max_out.max(*min_out)))
            }
            Op::Table1 { from, table, inverse } => std::array::from_fn(|k| table1(c[k], k, from, table, *inverse)),
            Op::Cube(cube) => cube.apply(c.map(|v| v as f32)).map(f64::from),
        }
    }

    /// The inverse step, or why there is none.
    fn inverse(&self) -> Result<Op, String> {
        Ok(match self {
            Op::Matrix { m, offset } => {
                let inv = invert3(m).ok_or("a matrix that cannot be inverted")?;
                let o: [f64; 3] = std::array::from_fn(|r| -(inv[r * 3] * offset[0] + inv[r * 3 + 1] * offset[1] + inv[r * 3 + 2] * offset[2]));
                Op::Matrix { m: inv, offset: o }
            }
            Op::Power(e) => Op::Power(e.map(|v| if v.abs() > 1e-9 { 1.0 / v } else { 1.0 })),
            Op::MonCurve { gamma, offset, inverse } => Op::MonCurve { gamma: *gamma, offset: *offset, inverse: !inverse },
            Op::Log(curve, inverse) => Op::Log(curve.clone(), !inverse),
            Op::Cdl { slope, offset, power, sat, inverse } => Op::Cdl { slope: *slope, offset: *offset, power: *power, sat: *sat, inverse: !inverse },
            Op::Range { min_in, max_in, min_out, max_out } => Op::Range { min_in: *min_out, max_in: *max_out, min_out: *min_in, max_out: *max_in },
            Op::Table1 { from, table, inverse } => Op::Table1 { from: *from, table: table.clone(), inverse: !inverse },
            Op::Cube(_) => return Err("a 3D table (.cube) cannot run in the inverse direction".into()),
        })
    }
}

/// Reads a 1D table in the `.spi1d` text form.
pub fn parse_spi1d(text: &str) -> Result<(Vec<[f32; 3]>, [f64; 2]), String> {
    let mut from = [0.0, 1.0];
    let (mut len, mut comps) = (0usize, 1usize);
    let mut values: Vec<f32> = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if inside {
            if t.starts_with('}') {
                break;
            }
            for v in t.split_whitespace() {
                values.push(v.parse::<f32>().ok().filter(|v| v.is_finite()).ok_or("a .spi1d value is not a number")?);
                if values.len() > crate::lut::MAX_1D * 3 {
                    return Err("the .spi1d table is too long".into());
                }
            }
            continue;
        }
        let mut w = t.split_whitespace();
        match w.next() {
            Some("From") => {
                let a: Vec<f64> = w.filter_map(|s| s.parse().ok()).collect();
                if let [lo, hi] = a.as_slice()
                    && hi > lo
                {
                    from = [*lo, *hi];
                }
            }
            Some("Length") => len = w.next().and_then(|s| s.parse().ok()).unwrap_or(0),
            Some("Components") => comps = w.next().and_then(|s| s.parse().ok()).unwrap_or(1).clamp(1, 3),
            Some("{") => inside = true,
            _ => {}
        }
    }
    if !(2..=crate::lut::MAX_1D).contains(&len) || values.len() != len * comps {
        return Err("the .spi1d table's length does not match its values".into());
    }
    let table = values
        .chunks_exact(comps)
        .map(|c| match c {
            [v] => [*v; 3],
            [a, b] => [*a, *b, *b],
            _ => [c.first().copied().unwrap_or(0.0), c.get(1).copied().unwrap_or(0.0), c.get(2).copied().unwrap_or(0.0)],
        })
        .collect();
    Ok((table, from))
}

/// One colour space of a config.
#[derive(Clone, Debug)]
pub struct Space {
    pub name: String,
    pub aliases: Vec<String>,
    pub family: String,
    /// A display-referred space (OCIO 2 `display_colorspaces`).
    pub display: bool,
    pub is_data: bool,
    to_ref: Option<Y>,
    from_ref: Option<Y>,
}

/// A parsed config.
#[derive(Clone, Debug)]
pub struct Config {
    pub spaces: Vec<Space>,
    pub roles: Vec<(String, String)>,
    /// Where file transforms are looked for.
    search: Vec<PathBuf>,
    /// The first view transform: scene reference to display reference.
    view: Option<Y>,
    /// Transforms visited while building the current conversion.
    steps: Cell<usize>,
}

/// A relative path that stays inside the folder it is joined to.
fn safe_rel(p: &str) -> bool {
    let p = Path::new(p);
    !p.as_os_str().is_empty() && p.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

fn search_paths(y: Option<&Y>, dir: &Path) -> Vec<PathBuf> {
    let parts: Vec<String> = match y.map(|y| &y.v) {
        Some(YV::Str(s)) => s.split(':').map(str::to_string).collect(),
        Some(YV::Seq(s)) => s.iter().filter_map(|v| v.str().map(str::to_string)).collect(),
        _ => Vec::new(),
    };
    let mut out: Vec<PathBuf> = parts.iter().filter(|p| safe_rel(p)).take(64).map(|p| dir.join(p)).collect();
    out.push(dir.to_path_buf());
    out
}

impl Config {
    /// Parses a config's text; `dir` is its folder (for file transforms).
    pub fn parse(text: &str, dir: &Path) -> Result<Config, String> {
        let y = parse_yaml(text)?;
        if y.get("ocio_profile_version").is_none() && y.get("colorspaces").is_none() {
            return Err("not an OpenColorIO config (no ocio_profile_version or colorspaces)".into());
        }
        let mut spaces = Vec::new();
        for (list, display) in [("colorspaces", false), ("display_colorspaces", true)] {
            for cs in y.get(list).map(Y::seq).unwrap_or_default() {
                let Some(name) = cs.get("name").and_then(Y::str).filter(|s| !s.is_empty()) else { continue };
                if spaces.len() >= MAX_SPACES {
                    return Err("the config has too many colour spaces".into());
                }
                let pick = |keys: &[&str]| keys.iter().find_map(|k| cs.get(k)).cloned();
                spaces.push(Space {
                    name: name.chars().take(256).collect(),
                    aliases: cs.get("aliases").map(|a| a.seq().iter().filter_map(|v| v.str().map(str::to_string)).collect()).unwrap_or_default(),
                    family: cs.get("family").and_then(Y::str).unwrap_or_default().to_string(),
                    display,
                    is_data: cs.get("isdata").and_then(Y::str) == Some("true"),
                    to_ref: pick(&["to_reference", "to_scene_reference", "to_display_reference"]),
                    from_ref: pick(&["from_reference", "from_scene_reference", "from_display_reference"]),
                });
            }
        }
        if spaces.is_empty() {
            return Err("the config has no colour spaces".into());
        }
        let roles = match y.get("roles").map(|r| &r.v) {
            Some(YV::Map(m)) => m.iter().filter_map(|(k, v)| Some((k.clone(), v.str()?.to_string()))).collect(),
            _ => Vec::new(),
        };
        let view =
            y.get("view_transforms").and_then(|v| v.seq().first()).and_then(|v| v.get("from_scene_reference").or_else(|| v.get("from_reference"))).cloned();
        Ok(Config { spaces, roles, search: search_paths(y.get("search_path"), dir), view, steps: Cell::new(0) })
    }

    /// Reads a config file.
    pub fn read(path: &str) -> Result<Config, String> {
        let len = std::fs::metadata(path).map_err(|e| format!("cannot read {path}: {e}"))?.len();
        if len > MAX_CONFIG {
            return Err(format!("{path} is larger than {} MB", MAX_CONFIG >> 20));
        }
        let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {path}: {e}"))?;
        Config::parse(&text, Path::new(path).parent().unwrap_or(Path::new("."))).map_err(|e| format!("{path}: {e}"))
    }

    /// The colour space a name, an alias or a role names (case-insensitive).
    pub fn find(&self, name: &str) -> Option<&Space> {
        let name = name.trim();
        let by = |n: &str| self.spaces.iter().find(|s| s.name.eq_ignore_ascii_case(n) || s.aliases.iter().any(|a| a.eq_ignore_ascii_case(n)));
        by(name).or_else(|| self.roles.iter().find(|(r, _)| r.eq_ignore_ascii_case(name)).and_then(|(_, n)| by(n)))
    }

    /// The names of the colour spaces.
    pub fn names(&self) -> Vec<&str> {
        self.spaces.iter().map(|s| s.name.as_str()).collect()
    }

    /// The steps that take `src` values to `dst` values.
    pub fn processor(&self, src: &str, dst: &str) -> Result<Vec<Op>, String> {
        self.steps.set(0);
        let unknown = |n: &str| {
            let names = self.names();
            let shown: Vec<&str> = names.iter().take(12).copied().collect();
            format!("the config has no colour space or role \"{n}\" (it has: {}{})", shown.join(", "), if names.len() > 12 { ", …" } else { "" })
        };
        let s = self.find(src).ok_or_else(|| unknown(src))?;
        let d = self.find(dst).ok_or_else(|| unknown(dst))?;
        let mut ops = Vec::new();
        if s.name == d.name || s.is_data || d.is_data {
            return Ok(ops);
        }
        self.space_to_reference(s, &mut ops, 0)?;
        match (s.display, d.display) {
            (false, true) => {
                let v = self.view.as_ref().ok_or("the config has no view transform to go from scene to display colour spaces")?;
                self.transform(v, false, &mut ops, 0)?;
            }
            (true, false) => {
                let v = self.view.as_ref().ok_or("the config has no view transform to go from display to scene colour spaces")?;
                self.transform(v, true, &mut ops, 0)?;
            }
            _ => {}
        }
        self.reference_to_space(d, &mut ops, 0)?;
        Ok(ops)
    }

    fn space_to_reference(&self, s: &Space, ops: &mut Vec<Op>, depth: usize) -> Result<(), String> {
        match (&s.to_ref, &s.from_ref) {
            (Some(t), _) => self.transform(t, false, ops, depth),
            (None, Some(f)) => self.transform(f, true, ops, depth),
            (None, None) => Ok(()),
        }
    }

    fn reference_to_space(&self, s: &Space, ops: &mut Vec<Op>, depth: usize) -> Result<(), String> {
        match (&s.from_ref, &s.to_ref) {
            (Some(f), _) => self.transform(f, false, ops, depth),
            (None, Some(t)) => self.transform(t, true, ops, depth),
            (None, None) => Ok(()),
        }
    }

    /// Appends the steps of transform `t` (inverted when `inv`).
    fn transform(&self, t: &Y, inv: bool, ops: &mut Vec<Op>, depth: usize) -> Result<(), String> {
        self.steps.set(self.steps.get() + 1);
        if depth > MAX_DEPTH || ops.len() > MAX_OPS || self.steps.get() > MAX_STEPS {
            return Err("the config's transforms nest too deeply or take too many steps".into());
        }
        let inv = inv ^ (t.get("direction").and_then(Y::str) == Some("inverse"));
        let tag = t.tag.as_deref().unwrap_or_default();
        let get3 = |k: &str, fill: f64| three(&t.get(k).map(Y::nums).unwrap_or_default(), fill);
        let one = |k: &str, fill: f64| t.get(k).and_then(Y::num).unwrap_or(fill);
        let push = |op: Op, ops: &mut Vec<Op>| -> Result<(), String> {
            ops.push(if inv { op.inverse()? } else { op });
            Ok(())
        };
        match tag {
            "GroupTransform" => {
                let children = t.get("children").map(Y::seq).unwrap_or_default();
                if inv {
                    for c in children.iter().rev() {
                        self.transform(c, true, ops, depth + 1)?;
                    }
                } else {
                    for c in children {
                        self.transform(c, false, ops, depth + 1)?;
                    }
                }
                Ok(())
            }
            "ColorSpaceTransform" => {
                let (a, b) = (t.get("src").and_then(Y::str).unwrap_or_default(), t.get("dst").and_then(Y::str).unwrap_or_default());
                let (a, b) = if inv { (b, a) } else { (a, b) };
                let s = self.find(a).ok_or_else(|| format!("a colour space transform names \"{a}\", which the config lacks"))?;
                let d = self.find(b).ok_or_else(|| format!("a colour space transform names \"{b}\", which the config lacks"))?;
                self.space_to_reference(s, ops, depth + 1)?;
                self.reference_to_space(d, ops, depth + 1)
            }
            "MatrixTransform" => {
                let m = t.get("matrix").map(Y::nums).unwrap_or_default();
                let o = t.get("offset").map(Y::nums).unwrap_or_default();
                let m3 = match m.as_slice() {
                    [a, b, c, _, d, e, f, _, g, h, i, ..] => [*a, *b, *c, *d, *e, *f, *g, *h, *i],
                    _ => [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
                };
                push(Op::Matrix { m: m3, offset: three(&o, 0.0) }, ops)
            }
            "ExponentTransform" => push(Op::Power(get3("value", 1.0)), ops),
            "ExponentWithLinearTransform" => push(Op::MonCurve { gamma: get3("gamma", 1.0), offset: get3("offset", 0.0), inverse: false }, ops),
            "LogTransform" => push(
                Op::Log(
                    LogCurve { base: one("base", 2.0), log_slope: [1.0; 3], log_offset: [0.0; 3], lin_slope: [1.0; 3], lin_offset: [0.0; 3], lin_break: None },
                    false,
                ),
                ops,
            ),
            "LogAffineTransform" | "LogCameraTransform" => push(
                Op::Log(
                    LogCurve {
                        base: one("base", 2.0),
                        log_slope: get3("logSideSlope", 1.0),
                        log_offset: get3("logSideOffset", 0.0),
                        lin_slope: get3("linSideSlope", 1.0),
                        lin_offset: get3("linSideOffset", 0.0),
                        lin_break: (tag == "LogCameraTransform").then(|| get3("linSideBreak", 0.0)),
                    },
                    false,
                ),
                ops,
            ),
            "CDLTransform" => {
                push(Op::Cdl { slope: get3("slope", 1.0), offset: get3("offset", 0.0), power: get3("power", 1.0), sat: one("sat", 1.0), inverse: false }, ops)
            }
            "RangeTransform" => {
                let (a, b) = (one("min_in_value", 0.0), one("max_in_value", 1.0));
                let (c, d) = (one("min_out_value", a), one("max_out_value", b));
                if (b - a).abs() < 1e-12 || (d - c).abs() < 1e-12 {
                    return Err("a range transform with an empty range".into());
                }
                push(Op::Range { min_in: a, max_in: b, min_out: c, max_out: d }, ops)
            }
            "FileTransform" => {
                let src = t.get("src").and_then(Y::str).unwrap_or_default();
                push(self.file(src)?, ops)
            }
            "" => Err("a transform without a type tag".into()),
            other => Err(format!("the {other} is not supported by this reader")),
        }
    }

    /// The step a file transform's file gives, found on the search path.
    fn file(&self, src: &str) -> Result<Op, String> {
        if !safe_rel(src) {
            return Err(format!("the file transform \"{src}\" points outside the config's folder"));
        }
        let path = self.search.iter().map(|d| d.join(src)).find(|p| p.is_file()).ok_or_else(|| format!("the file transform's \"{src}\" was not found"))?;
        let len = std::fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?.len();
        if len > crate::lut::MAX_FILE {
            return Err(format!("{} is too large", path.display()));
        }
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
        match ext.as_str() {
            "cube" => {
                let c = Cube::parse(&text).map_err(|e| format!("{src}: {e}"))?;
                if c.dims == 1 {
                    let from = [f64::from(c.domain_min[0]), f64::from(c.domain_max[0])];
                    Ok(Op::Table1 { from, table: Arc::new(c.table), inverse: false })
                } else {
                    Ok(Op::Cube(Arc::new(c)))
                }
            }
            "spi1d" => {
                let (table, from) = parse_spi1d(&text).map_err(|e| format!("{src}: {e}"))?;
                Ok(Op::Table1 { from, table: Arc::new(table), inverse: false })
            }
            other => Err(format!("the file transform's .{other} files are not read (only .cube and .spi1d)")),
        }
    }
}

/// Runs `ops` on one colour.
pub fn run(ops: &[Op], c: [f32; 3]) -> [f32; 3] {
    let mut v = c.map(|x| if x.is_finite() { f64::from(x) } else { 0.0 });
    for op in ops {
        v = op.apply(v);
    }
    v.map(|x| if x.is_finite() { x as f32 } else { 0.0 })
}

// --- the node ---

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "texture.colourspace",
            "Colour Space",
            Place { family: Family::Texture, workspace: Workspace::Live, clock: Clock::Render },
            "Converts a texture between two colour spaces of an OpenColorIO config file (names, aliases or roles such as scene_linear).",
            colourspace,
        )
        .i("in", K::Texture)
        .i("amount", K::Control)
        .o("out", K::Texture)
        .p("amount", "Amount", 1.0, 0.0, 1.0)
        .t("config", "Colour config (.ocio)", "", false)
        .t("from", "From colour space", "scene_linear", false)
        .t("to", "To colour space", "", false),
    );
}

struct ColourSpace {
    ops: Option<Arc<Vec<Op>>>,
    problem: Option<String>,
}

fn colourspace(_: &Setup) -> Box<dyn Processor> {
    Box::new(ColourSpace { ops: None, problem: None })
}

impl Processor for ColourSpace {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(src) = input(i, 0).texture() else {
            set(o, 0, Value::None);
            return;
        };
        let amount = ctl(i, 1, pv(p, 0)).clamp(0.0, 1.0) as f32;
        let Some(ops) = self.ops.as_ref().filter(|ops| amount > 0.0 && !ops.is_empty()) else {
            set(o, 0, Value::Texture(src.clone()));
            return;
        };
        let mut img = (**src).clone();
        for px in &mut img.px {
            let out = run(ops, [px[0], px[1], px[2]]);
            for (c, g) in px.iter_mut().zip(out) {
                *c += (g - *c) * amount;
            }
        }
        set(o, 0, Value::Texture(Arc::new(img)));
    }

    fn set_texts(&mut self, texts: &[String]) {
        let t = |k: usize| texts.get(k).map(|s| s.trim()).unwrap_or_default();
        (self.ops, self.problem) = if t(0).is_empty() || t(2).is_empty() {
            (None, None)
        } else {
            match Config::read(t(0)).and_then(|c| c.processor(t(1), t(2))) {
                Ok(ops) => (Some(Arc::new(ops)), None),
                Err(e) => (None, Some(e)),
            }
        };
    }

    fn problem(&self) -> Option<String> {
        self.problem.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = r#"
ocio_profile_version: 2

search_path: luts
roles:
  scene_linear: Linear
  color_timing: Log2   # a comment

colorspaces:
  - !<ColorSpace>
    name: Linear
    family: ""
    aliases: [lin, "linear rec709"]
    description: |
      The reference: linear light.
      Second line: with a colon.

  - !<ColorSpace>
    name: Gamma 2.2
    from_reference: !<ExponentTransform> {value: [0.4545454545, 0.4545454545, 0.4545454545, 1], direction: forward}

  - !<ColorSpace>
    name: Log2
    to_reference: !<GroupTransform>
      children:
        - !<RangeTransform> {min_in_value: 0, max_in_value: 1, min_out_value: 0, max_out_value: 1}
        - !<LogTransform> {base: 2, direction: inverse}

  - !<ColorSpace>
    name: Wide
    to_reference: !<MatrixTransform> {matrix: [2, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]}

  - !<ColorSpace>
    name: Inverted
    to_reference: !<FileTransform> {src: invert.spi1d, interpolation: linear}

  - !<ColorSpace>
    name: sRGB encoded
    to_reference: !<ExponentWithLinearTransform> {gamma: 2.4, offset: 0.055}

  - !<ColorSpace>
    name: Raw
    isdata: true

  - !<ColorSpace>
    name: Unknown kind
    to_reference: !<FancyTransform> {}
"#;

    fn cfg(dir: &Path) -> Config {
        Config::parse(CONFIG, dir).unwrap()
    }

    #[test]
    fn the_yaml_subset_keeps_tags_lists_and_flow_values() {
        let y = parse_yaml(CONFIG).unwrap();
        let spaces = y.get("colorspaces").unwrap().seq();
        assert_eq!(spaces.len(), 8);
        assert_eq!(spaces[0].tag.as_deref(), Some("ColorSpace"));
        assert_eq!(spaces[1].get("from_reference").unwrap().tag.as_deref(), Some("ExponentTransform"));
        assert_eq!(spaces[1].get("from_reference").unwrap().get("value").unwrap().nums().len(), 4);
        assert!(spaces[0].get("description").unwrap().str().unwrap().contains("Second line"));
        assert_eq!(y.get("roles").unwrap().get("color_timing").unwrap().str(), Some("Log2"));
        assert_eq!(spaces[2].get("to_reference").unwrap().get("children").unwrap().seq().len(), 2);
    }

    #[test]
    fn names_aliases_and_roles_find_spaces() {
        let c = cfg(Path::new("."));
        assert_eq!(c.find("LIN").unwrap().name, "Linear");
        assert_eq!(c.find("scene_linear").unwrap().name, "Linear");
        assert!(c.find("nothing").is_none());
    }

    #[test]
    fn conversions_go_through_the_reference_and_back() {
        let c = cfg(Path::new("."));
        let g = run(&c.processor("Linear", "Gamma 2.2").unwrap(), [0.25, 0.25, 0.25]);
        assert!(g[0] > 0.25 && g[0] < 1.0, "encoding brightens mid tones: {g:?}");
        let back = run(&c.processor("Gamma 2.2", "Linear").unwrap(), g);
        assert!((back[0] - 0.25).abs() < 1e-4, "round trip: {back:?}");
        // log2-encoded 0.5 is 2^0.5 in linear
        let l = run(&c.processor("Log2", "scene_linear").unwrap(), [0.5, 0.5, 0.5]);
        assert!((l[0] - 2f32.sqrt()).abs() < 1e-4, "{l:?}");
        let w = run(&c.processor("Wide", "Linear").unwrap(), [0.5, 0.5, 0.5]);
        assert!(w[0] > w[1], "the matrix scales red: {w:?}");
        let back = run(&c.processor("Linear", "Wide").unwrap(), w);
        assert!((back[0] - 0.5).abs() < 1e-5, "the matrix inverts: {back:?}");
        assert!(c.processor("Linear", "Raw").unwrap().is_empty(), "data spaces pass through");
    }

    #[test]
    fn the_gamma_with_linear_toe_is_continuous_and_inverts() {
        let c = cfg(Path::new("."));
        let to_lin = c.processor("sRGB encoded", "Linear").unwrap();
        let mid = run(&to_lin, [0.5, 0.5, 0.5]);
        assert!(mid[0] > 0.2 && mid[0] < 0.22, "encoded half is about a fifth linear: {mid:?}");
        let to_enc = c.processor("Linear", "sRGB encoded").unwrap();
        for v in [0.0, 0.001, 0.003, 0.0031, 0.18, 1.0] {
            let back = run(&to_lin, run(&to_enc, [v; 3]));
            assert!((back[0] - v).abs() < 1e-5, "{v} -> {back:?}");
        }
    }

    #[test]
    fn file_transforms_read_tables_on_the_search_path_and_unknown_kinds_are_named() {
        let dir = std::env::temp_dir().join(format!("weavecraft-ocio-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("luts")).unwrap();
        std::fs::write(dir.join("luts/invert.spi1d"), "Version 1\nFrom 0 1\nLength 2\nComponents 1\n{\n1\n0\n}\n").unwrap();
        let c = cfg(&dir);
        let v = run(&c.processor("Inverted", "Linear").unwrap(), [0.25, 0.5, 1.0]);
        assert!((v[0] - 0.75).abs() < 1e-5 && v[2].abs() < 1e-5, "{v:?}");
        let back = run(&c.processor("Linear", "Inverted").unwrap(), v);
        assert!((back[0] - 0.25).abs() < 1e-4, "a 1D table inverts by search: {back:?}");
        let err = c.processor("Unknown kind", "Linear").unwrap_err();
        assert!(err.contains("FancyTransform"), "{err}");
        assert!(c.processor("Linear", "nope").unwrap_err().contains("Gamma 2.2"), "unknown names list the spaces");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_transforms_may_not_leave_the_config_folder() {
        let text = CONFIG.replace("invert.spi1d", "../../etc/passwd");
        let c = Config::parse(&text, Path::new(".")).unwrap();
        assert!(c.processor("Inverted", "Linear").unwrap_err().contains("outside"));
    }

    #[test]
    fn camera_log_curves_are_continuous_and_invert() {
        let curve = LogCurve { base: 10.0, log_slope: [0.25; 3], log_offset: [0.6; 3], lin_slope: [5.0; 3], lin_offset: [0.05; 3], lin_break: Some([0.01; 3]) };
        let op = Op::Log(curve, false);
        let inv = op.inverse().unwrap();
        for x in [-0.05, 0.0, 0.009, 0.0101, 0.18, 1.0, 10.0] {
            let back = inv.apply(op.apply([x; 3]));
            assert!((back[0] - x).abs() < 1e-6, "{x} -> {back:?}");
        }
        let (a, b) = (op.apply([0.01 - 1e-7; 3])[0], op.apply([0.01 + 1e-7; 3])[0]);
        assert!((a - b).abs() < 1e-5, "no jump at the break");
    }

    #[test]
    fn the_node_converts_a_texture_and_reports_bad_names() {
        let dir = std::env::temp_dir().join(format!("weavecraft-ocio-node-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.ocio");
        std::fs::write(&path, CONFIG).unwrap();
        let mut n = colourspace(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        let src = Value::Texture(Arc::new(crate::Image::filled(4, 4, [0.25, 0.25, 0.25, 1.0])));
        let mut o = vec![Value::None];
        n.set_texts(&[path.display().to_string(), "scene_linear".into(), "Gamma 2.2".into()]);
        assert!(n.problem().is_none(), "{:?}", n.problem());
        n.process(&Cx::at(0.0, 0.016, 0), &[1.0], &[&src], &mut o);
        assert!(o[0].texture().unwrap().mean()[0] > 0.4);
        n.set_texts(&[path.display().to_string(), "scene_linear".into(), "missing".into()]);
        assert!(n.problem().is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hostile_configs_never_panic() {
        let deep = "[".repeat(10_000);
        let long = "  - a:\n".repeat(200);
        let cycle = "colorspaces:\n  - !<ColorSpace>\n    name: a\n    to_reference: !<GroupTransform> {children: [!<ColorSpaceTransform> {src: b, dst: b}, !<ColorSpaceTransform> {src: b, dst: b}]}\n  - !<ColorSpace>\n    name: b\n    to_reference: !<GroupTransform> {children: [!<ColorSpaceTransform> {src: a, dst: a}, !<ColorSpaceTransform> {src: a, dst: a}]}\n";
        for text in [
            "",
            ":",
            "- - - -",
            "colorspaces: [",
            "{a: }}}",
            "ocio_profile_version: 2\ncolorspaces:\n  - name: x\n    to_reference: !<MatrixTransform> {matrix: [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}",
            deep.as_str(),
            long.as_str(),
            cycle,
        ] {
            if let Ok(c) = Config::parse(text, Path::new(".")) {
                let names: Vec<String> = c.names().iter().map(|s| s.to_string()).collect();
                for a in &names {
                    for b in &names {
                        let _ = c.processor(a, b);
                    }
                }
            }
        }
    }
}
