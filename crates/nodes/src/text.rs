//! The Text node: typed or wired text drawn into a texture with a font from the suite's fonts.
//!
//! The app hands its embedded craft-fonts faces over once at start ([`install_faces`]); a node
//! may name one by family or read a font file of its own. Glyph outlines come from
//! craft-font-catalog in design units, are flattened to lines and filled with the non-zero rule
//! at four sub-rows per pixel. A drawing is kept until its text or a parameter changes.

use std::borrow::Cow;
use std::sync::{Arc, OnceLock};

use craft_font_catalog::{FontOutline, GlyphPen};
use skrifa::instance::{LocationRef, Size};
use skrifa::{FontRef, GlyphId, MetadataProvider};
use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::{Cx, Family, Image, NodeDef, Place, Processor, Setup, Value, count, input, pv, set, side};

/// The most characters one Text node draws.
const MAX_GLYPHS: usize = 4096;
/// The most line segments one drawing may hold, so a hostile font cannot exhaust memory.
const MAX_SEGMENTS: usize = 400_000;
/// The largest font file a node reads.
const MAX_FONT_BYTES: u64 = 64 << 20;
/// Sub-rows sampled per pixel row.
const SUB: usize = 4;

/// One font face: its name and data (embedded in the program, or read from a file).
#[derive(Clone)]
pub struct Face {
    pub name: String,
    pub bytes: Arc<Cow<'static, [u8]>>,
    pub index: u32,
}

static FACES: OnceLock<Vec<Face>> = OnceLock::new();

/// Gives the Text nodes the fonts the app embeds (the first is the default). Only the first
/// call counts; later calls are ignored.
pub fn install_faces(faces: Vec<Face>) {
    let _ = FACES.set(faces);
}

/// The installed faces' names, for help and the command line.
pub fn face_names() -> Vec<String> {
    FACES.get().map(|f| f.iter().map(|x| x.name.clone()).collect()).unwrap_or_default()
}

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "texture.text",
            "Text",
            Place { family: Family::Texture, workspace: Workspace::Live, clock: Clock::Render },
            "Draws typed text (or text from a Data wire) in a font from the app's fonts or a font file: size, alignment, position, colour, letter and line spacing.",
            text,
        )
        .i("text", K::Data)
        .o("out", K::Texture)
        .t("text", "Text", "WeaveCraft", true)
        .t("family", "Font family", "", false)
        .t("font_file", "Font file", "", false)
        .p("size", "Size (px)", 48.0, 4.0, 1024.0)
        .c("align", "Align", 1, &["Left", "Centre", "Right"])
        .p("x", "X", 0.5, -1.0, 2.0)
        .p("y", "Y", 0.5, -1.0, 2.0)
        .p("tracking", "Letter spacing", 0.0, -0.5, 2.0)
        .p("leading", "Line spacing", 1.2, 0.5, 4.0)
        .p("r", "Red", 1.0, 0.0, 1.0)
        .p("g", "Green", 1.0, 0.0, 1.0)
        .p("b", "Blue", 1.0, 0.0, 1.0)
        .p("a", "Alpha", 1.0, 0.0, 1.0)
        .size(),
    );
}

/// Line segments in pixels (y down), as a pen collects them.
#[derive(Default)]
struct Lines {
    segs: Vec<[f32; 4]>,
    start: [f32; 2],
    at: [f32; 2],
    /// Design units to pixels, and where the glyph's origin lands.
    scale: f32,
    origin: [f32; 2],
}

impl Lines {
    fn map(&self, x: f32, y: f32) -> [f32; 2] {
        [self.origin[0] + x * self.scale, self.origin[1] - y * self.scale]
    }

    fn push(&mut self, to: [f32; 2]) {
        if self.segs.len() < MAX_SEGMENTS && to != self.at {
            self.segs.push([self.at[0], self.at[1], to[0], to[1]]);
        }
        self.at = to;
    }

    /// Steps for a curve spanning `len` pixels: about one per 2 pixels, 1..=16.
    fn steps(len: f32) -> usize {
        if len.is_finite() { ((len / 2.0) as usize).clamp(1, 16) } else { 1 }
    }
}

fn dist(a: [f32; 2], b: [f32; 2]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

impl GlyphPen for Lines {
    fn move_to(&mut self, x: f32, y: f32) {
        self.close();
        let p = self.map(x, y);
        self.start = p;
        self.at = p;
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.map(x, y);
        self.push(p);
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (a, c, b) = (self.at, self.map(x1, y1), self.map(x, y));
        let n = Self::steps(dist(a, c) + dist(c, b));
        for k in 1..=n {
            let t = k as f32 / n as f32;
            let u = 1.0 - t;
            self.push([u * u * a[0] + 2.0 * u * t * c[0] + t * t * b[0], u * u * a[1] + 2.0 * u * t * c[1] + t * t * b[1]]);
        }
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let (a, c1, c2, b) = (self.at, self.map(x1, y1), self.map(x2, y2), self.map(x, y));
        let n = Self::steps(dist(a, c1) + dist(c1, c2) + dist(c2, b));
        for k in 1..=n {
            let t = k as f32 / n as f32;
            let u = 1.0 - t;
            let (w0, w1, w2, w3) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
            self.push([w0 * a[0] + w1 * c1[0] + w2 * c2[0] + w3 * b[0], w0 * a[1] + w1 * c1[1] + w2 * c2[1] + w3 * b[1]]);
        }
    }

    fn close(&mut self) {
        let s = self.start;
        self.push(s);
    }
}

/// Fills closed outlines (non-zero winding) into a coverage mask of `w`×`h`.
fn fill(segs: &[[f32; 4]], w: usize, h: usize) -> Vec<f32> {
    let mut cover = vec![0.0f32; w * h];
    let mut hits: Vec<(f32, i32)> = Vec::new();
    let mut row = vec![0.0f32; w];
    for y in 0..h {
        row.iter_mut().for_each(|c| *c = 0.0);
        for sub in 0..SUB {
            let sy = y as f32 + (sub as f32 + 0.5) / SUB as f32;
            hits.clear();
            for s in segs {
                let (x0, y0, x1, y1) = (s[0], s[1], s[2], s[3]);
                if (y0 <= sy && y1 > sy) || (y1 <= sy && y0 > sy) {
                    let x = x0 + (sy - y0) / (y1 - y0) * (x1 - x0);
                    if x.is_finite() {
                        hits.push((x, if y1 > y0 { 1 } else { -1 }));
                    }
                }
            }
            hits.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut winding = 0;
            for pair in hits.windows(2) {
                winding += pair[0].1;
                if winding == 0 {
                    continue;
                }
                // the span [a, b) is inside: add its share of each pixel it crosses
                let (a, b) = (pair[0].0.clamp(0.0, w as f32), pair[1].0.clamp(0.0, w as f32));
                if b <= a {
                    continue;
                }
                let (first, last) = (a as usize, (b as usize).min(w.saturating_sub(1)));
                for (x, c) in row.iter_mut().enumerate().take(last + 1).skip(first) {
                    let (lo, hi) = (a.max(x as f32), b.min(x as f32 + 1.0));
                    if hi > lo {
                        *c += (hi - lo) / SUB as f32;
                    }
                }
            }
        }
        for (d, c) in cover[y * w..(y + 1) * w].iter_mut().zip(&row) {
            *d = c.clamp(0.0, 1.0);
        }
    }
    cover
}

/// Everything a drawing depends on; a new one is drawn only when this changes.
#[derive(Clone, PartialEq)]
struct Key {
    text: String,
    params: Vec<u64>,
    face: usize,
}

struct Text {
    typed: String,
    family: String,
    /// A font the node read from its own file.
    file: Option<Face>,
    problem: Option<String>,
    last: Option<(Key, Arc<Image>)>,
}

fn text(_: &Setup) -> Box<dyn Processor> {
    Box::new(Text { typed: "WeaveCraft".to_string(), family: String::new(), file: None, problem: None, last: None })
}

fn read_font(path: &str) -> Result<Face, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("cannot read {path}: {e}"))?;
    if meta.len() > MAX_FONT_BYTES {
        return Err(format!("{path} is larger than {} MB", MAX_FONT_BYTES >> 20));
    }
    let bytes = Arc::new(Cow::<'static, [u8]>::Owned(std::fs::read(path).map_err(|e| format!("cannot read {path}: {e}"))?));
    FontRef::from_index(&bytes[..], 0).map_err(|_| format!("{path} is not a font this version reads"))?;
    let name = std::path::Path::new(path).file_stem().map_or_else(|| path.to_string(), |s| s.to_string_lossy().into_owned());
    Ok(Face { name, bytes, index: 0 })
}

impl Text {
    /// The face to draw with and a number that tells faces apart: the node's own file, else the
    /// installed face whose name starts with the family (ignoring case), else the first one.
    fn face(&self) -> Option<(Face, usize)> {
        if let Some(f) = &self.file {
            return Some((f.clone(), usize::MAX));
        }
        let faces = FACES.get()?;
        let want = self.family.trim().to_lowercase();
        let k = if want.is_empty() { 0 } else { faces.iter().position(|f| f.name.to_lowercase().starts_with(&want)).unwrap_or(0) };
        faces.get(k).map(|f| (f.clone(), k))
    }
}

impl Processor for Text {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let (w, h) = (side(pv(p, 10)), side(pv(p, 11)));
        let wired = input(i, 0).text().map(str::to_string);
        let body: String = wired.unwrap_or_else(|| self.typed.clone()).chars().take(MAX_GLYPHS).collect();
        let Some((face, which)) = self.face() else {
            if self.problem.is_none() {
                self.problem = Some("No font: this build embeds no fonts; name a font file".to_string());
            }
            set(o, 0, Value::Texture(Arc::new(Image::new(w, h))));
            return;
        };
        let key = Key { text: body, params: p.iter().map(|v| v.to_bits()).collect(), face: which };
        if let Some((k, img)) = &self.last {
            if *k == key {
                set(o, 0, Value::Texture(Arc::clone(img)));
                return;
            }
        }
        let img = Arc::new(draw(&face, &key.text, p, w, h));
        self.last = Some((key, Arc::clone(&img)));
        set(o, 0, Value::Texture(img));
    }

    fn set_texts(&mut self, texts: &[String]) {
        self.typed = texts.first().cloned().unwrap_or_default();
        self.family = texts.get(1).cloned().unwrap_or_default();
        let path = texts.get(2).map(|s| s.trim()).unwrap_or_default();
        (self.file, self.problem) = if path.is_empty() {
            (None, None)
        } else {
            match read_font(path) {
                Ok(f) => (Some(f), None),
                Err(e) => (None, Some(e)),
            }
        };
        self.last = None;
    }

    fn problem(&self) -> Option<String> {
        self.problem.clone()
    }
}

/// Lays `body` out line by line and fills it in the parameters' colour.
fn draw(face: &Face, body: &str, p: &[f64], w: u32, h: u32) -> Image {
    let mut img = Image::new(w, h);
    let data: &[u8] = &face.bytes;
    let (Ok(outline), Ok(font)) = (FontOutline::from_bytes(data, face.index, &[]), FontRef::from_index(data, face.index)) else {
        return img;
    };
    let metrics = outline.metrics();
    let upem = f32::from(metrics.units_per_em).max(1.0);
    let px = pv(p, 0).clamp(4.0, 1024.0) as f32;
    let scale = px / upem;
    let align = count(pv(p, 1), 2);
    let tracking = pv(p, 4).clamp(-0.5, 2.0) as f32 * px;
    let line_gap = pv(p, 5).clamp(0.5, 4.0) as f32 * px;
    let advances = font.glyph_metrics(Size::unscaled(), LocationRef::default());
    let lines: Vec<&str> = body.split('\n').collect();
    // the block's height: the first line's ascent, the gaps down to the last baseline, its descent
    let ascent = metrics.ascent * scale;
    let block = ascent + line_gap * lines.len().saturating_sub(1) as f32 - metrics.descent * scale;
    let (fw, fh) = (w as f32, h as f32);
    let (cx, cy) = (pv(p, 2).clamp(-1.0, 2.0) as f32 * fw, pv(p, 3).clamp(-1.0, 2.0) as f32 * fh);
    let mut pen = Lines { scale, ..Lines::default() };
    for (n, line) in lines.iter().enumerate() {
        let glyphs: Vec<(u32, f32)> = line
            .chars()
            .map(|ch| {
                let g = outline.glyph_for(ch).unwrap_or(0);
                (g, advances.advance_width(GlyphId::new(g)).unwrap_or(upem * 0.5) * scale + tracking)
            })
            .collect();
        let width = glyphs.iter().map(|g| g.1).sum::<f32>() - if glyphs.is_empty() { 0.0 } else { tracking };
        let mut x = match align {
            0 => cx,
            1 => cx - width * 0.5,
            _ => cx - width,
        };
        let baseline = cy - block * 0.5 + ascent + line_gap * n as f32;
        for (g, adv) in glyphs {
            pen.origin = [x, baseline];
            // a glyph that fails to draw is skipped; whatever it drew is closed off
            let _ = outline.draw_to(g, &mut pen);
            pen.close();
            x += adv;
        }
    }
    let cover = fill(&pen.segs, w as usize, h as usize);
    let col = [pv(p, 6) as f32, pv(p, 7) as f32, pv(p, 8) as f32, pv(p, 9) as f32];
    for (px, c) in img.px.iter_mut().zip(cover) {
        if c > 0.0 {
            *px = [col[0], col[1], col[2], col[3] * c];
        }
    }
    img
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_square_fills_and_a_hole_stays_empty() {
        // an outer square one way round, an inner one the other: non-zero leaves the hole
        let square = |x0: f32, y0: f32, s: f32, cw: bool| {
            let mut pts = vec![[x0, y0], [x0 + s, y0], [x0 + s, y0 + s], [x0, y0 + s]];
            if !cw {
                pts.reverse();
            }
            (0..4).map(|k| [pts[k][0], pts[k][1], pts[(k + 1) % 4][0], pts[(k + 1) % 4][1]]).collect::<Vec<_>>()
        };
        let mut segs = square(2.0, 2.0, 12.0, true);
        segs.extend(square(6.0, 6.0, 4.0, false));
        let c = fill(&segs, 16, 16);
        assert!((c[3 * 16 + 3] - 1.0).abs() < 1e-4, "inside the ring");
        assert!(c[8 * 16 + 8] < 1e-4, "the hole");
        assert!(c[0] < 1e-4, "outside");
        // an edge pixel half inside is about half covered
        let half = fill(&[[0.0, 0.0, 0.0, 4.0], [0.0, 4.0, 2.5, 4.0], [2.5, 4.0, 2.5, 0.0], [2.5, 0.0, 0.0, 0.0]], 4, 4);
        assert!((half[4 + 2] - 0.5).abs() < 0.05, "{}", half[4 + 2]);
    }

    #[test]
    fn hostile_outlines_stay_bounded() {
        let mut pen = Lines { scale: f32::NAN, ..Lines::default() };
        for k in 0..(MAX_SEGMENTS + 10) {
            pen.line_to(k as f32, 2.0);
        }
        assert!(pen.segs.len() <= MAX_SEGMENTS);
        let c = fill(&[[f32::NAN, 0.0, f32::INFINITY, 5.0], [-1e30, 1.0, 1e30, 2.0]], 8, 8);
        assert!(c.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
    }

    #[test]
    fn a_bad_font_file_is_named_in_the_problem() {
        let mut t = text(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        t.set_texts(&["hi".into(), String::new(), "/nonexistent/font.ttf".into()]);
        assert!(t.problem().is_some_and(|p| p.contains("font.ttf")));
    }
}
