//! Colour look-up tables in the plain-text `.cube` form (the openly published cube LUT
//! specification): 1D and 3D tables with an optional input domain, applied with linear and
//! trilinear interpolation, and the texture node that grades through one.

use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::value::linear_to_srgb;
use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Value, ctl, input, pv, set};

/// The largest 3D table side read (129 is the largest in common use).
pub const MAX_3D: usize = 129;
/// The largest 1D table read.
pub const MAX_1D: usize = 65_536;
/// The largest `.cube` file read.
pub const MAX_FILE: u64 = 64 << 20;

/// A parsed table.
#[derive(Clone, Debug, PartialEq)]
pub struct Cube {
    pub title: String,
    /// 1 for a 1D table, 3 for a 3D one.
    pub dims: u8,
    pub size: usize,
    pub domain_min: [f32; 3],
    pub domain_max: [f32; 3],
    /// Entries; a 3D table's red index changes fastest.
    pub table: Vec<[f32; 3]>,
}

fn three(parts: &[&str]) -> Option<[f32; 3]> {
    let v: Vec<f32> = parts.iter().take(3).filter_map(|s| s.parse::<f32>().ok()).filter(|v| v.is_finite()).collect();
    match v.as_slice() {
        [a, b, c] if parts.len() == 3 => Some([*a, *b, *c]),
        _ => None,
    }
}

impl Cube {
    /// Reads a `.cube` text; the error names the line.
    pub fn parse(text: &str) -> Result<Cube, String> {
        let mut c = Cube { title: String::new(), dims: 0, size: 0, domain_min: [0.0; 3], domain_max: [1.0; 3], table: Vec::new() };
        for (n, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let bad = |what: &str| format!("line {}: {what}", n + 1);
            let parts: Vec<&str> = line.split_whitespace().take(5).collect();
            match parts.first().copied().unwrap_or_default() {
                "TITLE" => c.title = line.trim_start_matches("TITLE").trim().trim_matches('"').chars().take(256).collect(),
                "LUT_1D_SIZE" | "LUT_3D_SIZE" => {
                    if c.dims != 0 {
                        return Err(bad("a second table size"));
                    }
                    let size: usize = parts.get(1).and_then(|s| s.parse().ok()).ok_or_else(|| bad("the table size is not a number"))?;
                    let (dims, max) = if parts.first() == Some(&"LUT_1D_SIZE") { (1, MAX_1D) } else { (3, MAX_3D) };
                    if !(2..=max).contains(&size) {
                        return Err(bad(&format!("the table size must be 2 to {max}")));
                    }
                    c.dims = dims;
                    c.size = size;
                    let entries = if dims == 1 { size } else { size * size * size };
                    c.table.reserve(entries);
                }
                "DOMAIN_MIN" => c.domain_min = three(parts.get(1..).unwrap_or_default()).ok_or_else(|| bad("DOMAIN_MIN needs three numbers"))?,
                "DOMAIN_MAX" => c.domain_max = three(parts.get(1..).unwrap_or_default()).ok_or_else(|| bad("DOMAIN_MAX needs three numbers"))?,
                // keywords this reader does not use
                w if w.chars().next().is_some_and(char::is_alphabetic) => {}
                _ => {
                    if c.dims == 0 {
                        return Err(bad("a table entry before the table size"));
                    }
                    let want = if c.dims == 1 { c.size } else { c.size * c.size * c.size };
                    if c.table.len() >= want {
                        return Err(bad("more entries than the table size"));
                    }
                    c.table.push(three(&parts).ok_or_else(|| bad("an entry needs three numbers"))?);
                }
            }
        }
        let want = if c.dims == 1 { c.size } else { c.size * c.size * c.size };
        if c.dims == 0 {
            return Err("no LUT_1D_SIZE or LUT_3D_SIZE line".into());
        }
        if c.table.len() != want {
            return Err(format!("the table has {} entries, not {want}", c.table.len()));
        }
        if (0..3).any(|k| c.domain_max[k] <= c.domain_min[k]) {
            return Err("DOMAIN_MAX must be above DOMAIN_MIN".into());
        }
        Ok(c)
    }

    fn get(&self, r: usize, g: usize, b: usize) -> [f32; 3] {
        let n = self.size;
        self.table.get(r + g * n + b * n * n).copied().unwrap_or_default()
    }

    /// The colour `rgb` maps to.
    pub fn apply(&self, rgb: [f32; 3]) -> [f32; 3] {
        let last = self.size.saturating_sub(1) as f32;
        // position of each channel in table units
        let mut pos = [0.0f32; 3];
        for (k, p) in pos.iter_mut().enumerate() {
            let v = if rgb[k].is_finite() { rgb[k] } else { 0.0 };
            let t = (v - self.domain_min[k]) / (self.domain_max[k] - self.domain_min[k]);
            *p = (t.clamp(0.0, 1.0) * last).clamp(0.0, last);
        }
        if self.dims == 1 {
            let mut out = [0.0; 3];
            for (k, o) in out.iter_mut().enumerate() {
                let i = (pos[k] as usize).min(self.size.saturating_sub(2));
                let f = pos[k] - i as f32;
                let (a, b) = (self.table.get(i).copied().unwrap_or_default(), self.table.get(i + 1).copied().unwrap_or_default());
                *o = a[k] + (b[k] - a[k]) * f;
            }
            return out;
        }
        let i: [usize; 3] = pos.map(|p| (p as usize).min(self.size.saturating_sub(2)));
        let f = [pos[0] - i[0] as f32, pos[1] - i[1] as f32, pos[2] - i[2] as f32];
        let mut out = [0.0f32; 3];
        for corner in 0..8usize {
            let (dr, dg, db) = (corner & 1, (corner >> 1) & 1, (corner >> 2) & 1);
            let w = (if dr == 1 { f[0] } else { 1.0 - f[0] }) * (if dg == 1 { f[1] } else { 1.0 - f[1] }) * (if db == 1 { f[2] } else { 1.0 - f[2] });
            let c = self.get(i[0] + dr, i[1] + dg, i[2] + db);
            for (o, c) in out.iter_mut().zip(c) {
                *o += w * c;
            }
        }
        out
    }
}

/// Reads a `.cube` file.
pub fn read_cube(path: &str) -> Result<Cube, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("cannot read {path}: {e}"))?;
    if meta.len() > MAX_FILE {
        return Err(format!("{path} is larger than {} MB", MAX_FILE >> 20));
    }
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {path}: {e}"))?;
    Cube::parse(&text).map_err(|e| format!("{path}: {e}"))
}

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "texture.lut",
            "Colour LUT",
            Place { family: Family::Texture, workspace: Workspace::Live, clock: Clock::Render },
            "Grades a texture through a .cube look-up table (1D or 3D).",
            lut,
        )
        .i("in", K::Texture)
        .i("amount", K::Control)
        .o("out", K::Texture)
        .p("amount", "Amount", 1.0, 0.0, 1.0)
        .c("space", "Table expects", 0, &["Picture values (sRGB)", "Linear light"])
        .t("file", "LUT file (.cube)", "", false),
    );
}

/// The inverse of [`linear_to_srgb`].
pub fn srgb_to_linear(v: f32) -> f32 {
    let v = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
    if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

struct Lut {
    cube: Option<Arc<Cube>>,
    problem: Option<String>,
}

fn lut(_: &Setup) -> Box<dyn Processor> {
    Box::new(Lut { cube: None, problem: None })
}

impl Processor for Lut {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(src) = input(i, 0).texture() else {
            set(o, 0, Value::None);
            return;
        };
        let amount = ctl(i, 1, pv(p, 0)).clamp(0.0, 1.0) as f32;
        let Some(cube) = self.cube.as_ref().filter(|_| amount > 0.0) else {
            set(o, 0, Value::Texture(src.clone()));
            return;
        };
        let srgb = pv(p, 1) < 0.5;
        let mut img = (**src).clone();
        for px in &mut img.px {
            let rgb = if srgb { [linear_to_srgb(px[0]), linear_to_srgb(px[1]), linear_to_srgb(px[2])] } else { [px[0], px[1], px[2]] };
            let mut graded = cube.apply(rgb);
            if srgb {
                graded = graded.map(srgb_to_linear);
            }
            for (c, g) in px.iter_mut().zip(graded) {
                *c += (g - *c) * amount;
            }
        }
        set(o, 0, Value::Texture(Arc::new(img)));
    }

    fn set_texts(&mut self, texts: &[String]) {
        let path = texts.first().map(|s| s.trim()).unwrap_or_default();
        (self.cube, self.problem) = if path.is_empty() {
            (None, None)
        } else {
            match read_cube(path) {
                Ok(c) => (Some(Arc::new(c)), None),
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
    use crate::Image;

    fn grey(v: f32) -> Image {
        Image::filled(4, 4, [v, v, v, 1.0])
    }

    /// A 2-point 3D identity with the red and blue outputs swapped.
    fn swap_cube() -> String {
        let mut s = String::from("TITLE \"swap\"\n# comment\nLUT_3D_SIZE 2\n");
        for b in 0..2 {
            for g in 0..2 {
                for r in 0..2 {
                    s.push_str(&format!("{b} {g} {r}\n"));
                }
            }
        }
        s
    }

    #[test]
    fn a_3d_table_maps_with_trilinear_interpolation() {
        let c = Cube::parse(&swap_cube()).unwrap();
        assert_eq!(c.title, "swap");
        let out = c.apply([0.2, 0.5, 0.9]);
        assert!((out[0] - 0.9).abs() < 1e-5 && (out[1] - 0.5).abs() < 1e-5 && (out[2] - 0.2).abs() < 1e-5, "{out:?}");
        assert_eq!(c.apply([f32::NAN, 9.0, -3.0]), [0.0, 1.0, 0.0], "out-of-range and NaN input is held to the domain");
    }

    #[test]
    fn a_1d_table_with_a_domain_maps_each_channel() {
        let c = Cube::parse("LUT_1D_SIZE 3\nDOMAIN_MIN 0 0 0\nDOMAIN_MAX 2 2 2\n0 0 0\n0.25 0.5 1\n1 1 1\n").unwrap();
        let out = c.apply([1.0, 0.5, 2.0]);
        assert!((out[0] - 0.25).abs() < 1e-6 && (out[1] - 0.25).abs() < 1e-6 && (out[2] - 1.0).abs() < 1e-6, "{out:?}");
    }

    #[test]
    fn broken_tables_are_refused_with_the_line() {
        for bad in [
            "",
            "0 0 0\n",
            "LUT_3D_SIZE 2\n0 0 0\n",
            "LUT_3D_SIZE 9999\n",
            "LUT_1D_SIZE 2\n0 0\n1 1 1\n",
            "LUT_1D_SIZE 2\nDOMAIN_MIN 1 1 1\nDOMAIN_MAX 0 0 0\n0 0 0\n1 1 1\n",
        ] {
            assert!(Cube::parse(bad).is_err(), "{bad:?}");
        }
        assert!(Cube::parse("LUT_1D_SIZE 2\n0 0 0\n1 1 x\n").unwrap_err().starts_with("line 3"));
    }

    #[test]
    fn the_node_grades_through_a_file_and_says_when_it_cannot() {
        let dir = std::env::temp_dir().join(format!("weavecraft-lut-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("invert.cube");
        std::fs::write(&path, "LUT_1D_SIZE 2\n1 1 1\n0 0 0\n").unwrap();
        let mut n = lut(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        let src = Value::Texture(Arc::new(grey(0.0)));
        let mut o = vec![Value::None];
        n.process(&Cx::at(0.0, 0.016, 0), &[1.0, 0.0], &[&src], &mut o);
        assert_eq!(o[0].texture().unwrap().mean()[0], 0.0, "no file: unchanged");
        n.set_texts(&[path.display().to_string()]);
        n.process(&Cx::at(0.0, 0.016, 0), &[1.0, 0.0], &[&src], &mut o);
        assert!(o[0].texture().unwrap().mean()[0] > 0.99, "black inverts to white");
        n.process(&Cx::at(0.0, 0.016, 0), &[0.5, 0.0], &[&src], &mut o);
        assert!((o[0].texture().unwrap().mean()[0] - 0.5).abs() < 1e-3, "half the grade");
        n.set_texts(&[dir.join("gone.cube").display().to_string()]);
        assert!(n.problem().is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
