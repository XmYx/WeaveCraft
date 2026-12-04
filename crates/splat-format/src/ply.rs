//! PLY: the header parser and table reader shared with the compressed variant, and the standard
//! 3D Gaussian layout (`x y z nx ny nz f_dc_* f_rest_* opacity scale_* rot_*`, with opacity as a
//! logit, scales as logarithms and the orientation as w, x, y, z).

use crate::{Cloud, FormatError, MAX_SPLATS, Result, SH_C0, logit, normalize, sh_rest, sigmoid, take};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ty {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    F32,
    F64,
}

impl Ty {
    fn parse(s: &str) -> Option<Ty> {
        Some(match s {
            "char" | "int8" => Ty::I8,
            "uchar" | "uint8" => Ty::U8,
            "short" | "int16" => Ty::I16,
            "ushort" | "uint16" => Ty::U16,
            "int" | "int32" => Ty::I32,
            "uint" | "uint32" => Ty::U32,
            "float" | "float32" => Ty::F32,
            "double" | "float64" => Ty::F64,
            _ => return None,
        })
    }

    fn size(self) -> usize {
        match self {
            Ty::I8 | Ty::U8 => 1,
            Ty::I16 | Ty::U16 => 2,
            Ty::I32 | Ty::U32 | Ty::F32 => 4,
            Ty::F64 => 8,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Enc {
    Ascii,
    Le,
    Be,
}

struct Prop {
    name: String,
    ty: Ty,
    list: bool,
}

struct Element {
    name: String,
    count: usize,
    props: Vec<Prop>,
}

struct Header {
    enc: Enc,
    elements: Vec<Element>,
    body: usize,
}

/// The longest header read.
const MAX_HEADER: usize = 1 << 20;

fn parse_header(bytes: &[u8]) -> Result<Header> {
    let window = bytes.get(..bytes.len().min(MAX_HEADER)).unwrap_or(bytes);
    let end = window.windows(10).position(|w| w == b"end_header").ok_or(FormatError::NotSplats("the PLY header never ends"))?;
    let body = window.iter().skip(end).position(|b| *b == b'\n').map(|n| end + n + 1).ok_or(FormatError::Damaged("the PLY header never ends"))?;
    let text = std::str::from_utf8(window.get(..end).unwrap_or(&[])).map_err(|_| FormatError::NotSplats("the PLY header is not text"))?;
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    if lines.next() != Some("ply") {
        return Err(FormatError::NotSplats("it does not start with ply"));
    }
    let mut enc = None;
    let mut elements: Vec<Element> = Vec::new();
    for line in lines {
        let w: Vec<&str> = line.split_whitespace().collect();
        match w.as_slice() {
            ["format", f, _] => {
                enc = Some(match *f {
                    "ascii" => Enc::Ascii,
                    "binary_little_endian" => Enc::Le,
                    "binary_big_endian" => Enc::Be,
                    _ => return Err(FormatError::Unsupported("unknown PLY encoding")),
                })
            }
            ["element", name, count] => {
                let count: usize = count.parse().map_err(|_| FormatError::Damaged("bad element count"))?;
                if count > 1 << 28 {
                    return Err(FormatError::TooMany(count));
                }
                if elements.len() >= 64 {
                    return Err(FormatError::Damaged("too many elements"));
                }
                elements.push(Element { name: (*name).to_string(), count, props: Vec::new() });
            }
            ["property", "list", _, _, _] => {
                if let Some(e) = elements.last_mut() {
                    e.props.push(Prop { name: String::new(), ty: Ty::U8, list: true });
                }
            }
            ["property", ty, name] => {
                let ty = Ty::parse(ty).ok_or(FormatError::Unsupported("unknown PLY property type"))?;
                let e = elements.last_mut().ok_or(FormatError::Damaged("a property before any element"))?;
                if e.props.len() >= 1024 {
                    return Err(FormatError::Damaged("too many properties"));
                }
                e.props.push(Prop { name: (*name).to_string(), ty, list: false });
            }
            _ => {}
        }
    }
    Ok(Header { enc: enc.ok_or(FormatError::NotSplats("the PLY header has no format"))?, elements, body })
}

enum Src<'a> {
    Bin { data: &'a [u8], stride: usize, offs: Vec<usize>, tys: Vec<Ty>, be: bool },
    Dense { vals: Vec<f64>, cols: usize },
}

/// One element's rows, read by column.
pub(crate) struct Table<'a> {
    names: Vec<String>,
    src: Src<'a>,
    pub rows: usize,
}

impl Table<'_> {
    pub fn col(&self, name: &str) -> Option<usize> {
        self.names.iter().position(|n| n == name)
    }

    /// The value at `row`, `col` (0 when out of range).
    pub fn get(&self, row: usize, col: usize) -> f64 {
        match &self.src {
            Src::Dense { vals, cols } => vals.get(row * cols + col).copied().unwrap_or(0.0),
            Src::Bin { data, stride, offs, tys, be } => {
                let (Some(off), Some(ty)) = (offs.get(col), tys.get(col)) else { return 0.0 };
                let at = row * stride + off;
                let Some(b) = data.get(at..at + ty.size()) else { return 0.0 };
                num(*ty, b, *be)
            }
        }
    }

    pub fn getf(&self, row: usize, col: Option<usize>, default: f32) -> f32 {
        col.map_or(default, |c| self.get(row, c) as f32)
    }
}

fn num(ty: Ty, b: &[u8], be: bool) -> f64 {
    fn arr<const N: usize>(b: &[u8], be: bool) -> [u8; N] {
        let mut a = [0u8; N];
        for (k, v) in a.iter_mut().enumerate() {
            *v = b.get(if be { N - 1 - k } else { k }).copied().unwrap_or(0);
        }
        a
    }
    match ty {
        Ty::I8 => f64::from(i8::from_le_bytes(arr(b, false))),
        Ty::U8 => f64::from(u8::from_le_bytes(arr(b, false))),
        Ty::I16 => f64::from(i16::from_le_bytes(arr(b, be))),
        Ty::U16 => f64::from(u16::from_le_bytes(arr(b, be))),
        Ty::I32 => f64::from(i32::from_le_bytes(arr(b, be))),
        Ty::U32 => f64::from(u32::from_le_bytes(arr(b, be))),
        Ty::F32 => f64::from(f32::from_le_bytes(arr(b, be))),
        Ty::F64 => f64::from_le_bytes(arr(b, be)),
    }
}

/// The elements up to the first one with a list property (the faces of a mesh, say), by name.
pub(crate) fn read_tables(bytes: &[u8]) -> Result<Vec<(String, Table<'_>)>> {
    let h = parse_header(bytes)?;
    let mut at = h.body;
    let mut out = Vec::new();
    let text = if h.enc == Enc::Ascii {
        Some(std::str::from_utf8(bytes.get(at..).unwrap_or(&[])).map_err(|_| FormatError::Damaged("the PLY body is not text"))?)
    } else {
        None
    };
    let mut lines = text.map(|t| t.lines().filter(|l| !l.trim().is_empty()));
    for e in &h.elements {
        if e.props.iter().any(|p| p.list) {
            break;
        }
        let names: Vec<String> = e.props.iter().map(|p| p.name.clone()).collect();
        let table = if let Some(lines) = lines.as_mut() {
            let cols = e.props.len();
            let mut vals = Vec::new();
            for _ in 0..e.count {
                let line = lines.next().ok_or(FormatError::Damaged("the PLY body ends early"))?;
                let before = vals.len();
                for tok in line.split_whitespace().take(cols) {
                    vals.push(tok.parse::<f64>().map_err(|_| FormatError::Damaged("a number does not parse"))?);
                }
                if vals.len() - before != cols {
                    return Err(FormatError::Damaged("a row has too few values"));
                }
            }
            Table { names, src: Src::Dense { vals, cols }, rows: e.count }
        } else {
            let tys: Vec<Ty> = e.props.iter().map(|p| p.ty).collect();
            let mut offs = Vec::with_capacity(tys.len());
            let mut stride = 0usize;
            for t in &tys {
                offs.push(stride);
                stride += t.size();
            }
            let len = e.count.checked_mul(stride).ok_or(FormatError::Damaged("the element is too large"))?;
            let data = take(bytes, at, len)?;
            at += len;
            Table { names, src: Src::Bin { data, stride, offs, tys, be: h.enc == Enc::Be }, rows: e.count }
        };
        out.push((e.name.clone(), table));
    }
    Ok(out)
}

pub(crate) fn read_ply_any(bytes: &[u8]) -> Result<Cloud> {
    let tables = read_tables(bytes)?;
    let find = |n: &str| tables.iter().find(|(name, _)| name == n).map(|(_, t)| t);
    let vertex = find("vertex").ok_or(FormatError::NotSplats("the PLY has no vertex element"))?;
    if vertex.col("packed_position").is_some() {
        let chunk = find("chunk").ok_or(FormatError::Damaged("a compressed PLY without chunks"))?;
        return crate::compressed::read(chunk, vertex, find("sh"));
    }
    from_vertex(vertex)
}

/// The Gaussians of an ordinary 3DGS vertex table (or a plain coloured point cloud).
fn from_vertex(t: &Table<'_>) -> Result<Cloud> {
    if t.rows > MAX_SPLATS {
        return Err(FormatError::TooMany(t.rows));
    }
    let (Some(cx), Some(cy), Some(cz)) = (t.col("x"), t.col("y"), t.col("z")) else {
        return Err(FormatError::NotSplats("the PLY has no x, y, z"));
    };
    let dc = [t.col("f_dc_0"), t.col("f_dc_1"), t.col("f_dc_2")];
    let rgb = [t.col("red"), t.col("green"), t.col("blue")];
    let scale = [t.col("scale_0"), t.col("scale_1"), t.col("scale_2")];
    let rot = [t.col("rot_0"), t.col("rot_1"), t.col("rot_2"), t.col("rot_3")];
    let opacity = t.col("opacity");
    let mut rest = 0;
    while t.col(&format!("f_rest_{rest}")).is_some() {
        rest += 1;
    }
    let degree: u8 = if rest >= 45 {
        3
    } else if rest >= 24 {
        2
    } else if rest >= 9 {
        1
    } else {
        0
    };
    let k = sh_rest(degree);
    let rest_cols: Vec<Option<usize>> = (0..3 * k).map(|i| t.col(&format!("f_rest_{i}"))).collect();
    let mut c = Cloud::new(degree);
    for i in 0..t.rows {
        let pos = [t.get(i, cx) as f32, t.get(i, cy) as f32, t.get(i, cz) as f32];
        let d = if dc[0].is_some() {
            [t.getf(i, dc[0], 0.0), t.getf(i, dc[1], 0.0), t.getf(i, dc[2], 0.0)]
        } else if rgb[0].is_some() {
            std::array::from_fn(|k| (t.getf(i, rgb[k], 128.0) / 255.0 - 0.5) / SH_C0)
        } else {
            [0.0; 3]
        };
        let s = if scale[0].is_some() { std::array::from_fn(|k| t.getf(i, scale[k], -4.6).clamp(-30.0, 30.0).exp()) } else { [0.01; 3] };
        let q = if rot[0].is_some() {
            [t.getf(i, rot[0], 1.0), t.getf(i, rot[1], 0.0), t.getf(i, rot[2], 0.0), t.getf(i, rot[3], 0.0)]
        } else {
            [1.0, 0.0, 0.0, 0.0]
        };
        let a = if opacity.is_some() { sigmoid(t.getf(i, opacity, 10.0)) } else { 1.0 };
        let sh: Vec<f32> = rest_cols.iter().map(|c| t.getf(i, *c, 0.0)).collect();
        c.push(pos, s, normalize(q), a, d, &sh);
    }
    Ok(c)
}

/// The standard binary little-endian 3DGS PLY.
pub fn write_ply(c: &Cloud) -> Result<Vec<u8>> {
    if c.len() > MAX_SPLATS {
        return Err(FormatError::TooMany(c.len()));
    }
    let rest = 3 * sh_rest(c.sh_degree);
    let mut h = String::from("ply\nformat binary_little_endian 1.0\ncomment written by WeaveCraft\n");
    h.push_str(&format!("element vertex {}\n", c.len()));
    let mut names: Vec<String> = ["x", "y", "z", "nx", "ny", "nz", "f_dc_0", "f_dc_1", "f_dc_2"].iter().map(|s| (*s).to_string()).collect();
    names.extend((0..rest).map(|i| format!("f_rest_{i}")));
    names.extend(["opacity", "scale_0", "scale_1", "scale_2", "rot_0", "rot_1", "rot_2", "rot_3"].iter().map(|s| (*s).to_string()));
    for n in &names {
        h.push_str(&format!("property float {n}\n"));
    }
    h.push_str("end_header\n");
    let mut out = h.into_bytes();
    out.reserve(c.len() * names.len() * 4);
    let mut put = |v: f32| out.extend_from_slice(&v.to_le_bytes());
    for i in 0..c.len() {
        let (Some(p), Some(d), Some(s), Some(q), Some(a)) = (c.pos.get(i), c.dc.get(i), c.scale.get(i), c.rot.get(i), c.opacity.get(i)) else { break };
        p.iter().for_each(|v| put(*v));
        [0.0f32; 3].iter().for_each(|v| put(*v));
        d.iter().for_each(|v| put(*v));
        let sh = c.sh_of(i);
        (0..rest).for_each(|k| put(sh.get(k).copied().unwrap_or(0.0)));
        put(logit(*a));
        s.iter().for_each(|v| put(v.max(1e-12).ln()));
        q.iter().for_each(|v| put(*v));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{quat_angle, sample};

    fn close(a: &Cloud, b: &Cloud, eps: f32) {
        assert_eq!((a.len(), a.sh_degree), (b.len(), b.sh_degree));
        for i in 0..a.len() {
            for k in 0..3 {
                assert!((a.pos[i][k] - b.pos[i][k]).abs() < eps, "pos");
                assert!((a.scale[i][k] / b.scale[i][k] - 1.0).abs() < eps, "scale");
                assert!((a.dc[i][k] - b.dc[i][k]).abs() < eps, "dc");
            }
            assert!((a.opacity[i] - b.opacity[i]).abs() < eps, "opacity");
            assert!(quat_angle(a.rot[i], b.rot[i]) < 3e-3, "rot");
        }
        for (x, y) in a.sh.iter().zip(&b.sh) {
            assert!((x - y).abs() < eps, "sh");
        }
    }

    #[test]
    fn binary_ply_round_trips_every_degree() {
        for degree in 0..=3 {
            let c = sample(40, degree);
            let bytes = write_ply(&c).unwrap();
            close(&c, &crate::read(&bytes).unwrap(), 1e-4);
        }
    }

    #[test]
    fn ascii_and_big_endian_headers_read() {
        let ascii = b"ply\nformat ascii 1.0\nelement vertex 2\nproperty float x\nproperty float y\nproperty float z\nproperty uchar red\nproperty uchar green\nproperty uchar blue\nend_header\n1 2 3 255 0 0\n4 5 6 0 255 0\n";
        let c = crate::read(ascii).unwrap();
        assert_eq!(c.len(), 2);
        assert_eq!(c.pos[1], [4.0, 5.0, 6.0]);
        assert!(c.base_color(0)[0] > 0.99 && c.base_color(0)[1] < 0.01);
        let mut be = b"ply\nformat binary_big_endian 1.0\nelement vertex 1\nproperty float x\nproperty float y\nproperty float z\nend_header\n".to_vec();
        for v in [1.5f32, -2.0, 8.0] {
            be.extend(v.to_be_bytes());
        }
        assert_eq!(crate::read(&be).unwrap().pos[0], [1.5, -2.0, 8.0]);
    }

    #[test]
    fn a_count_larger_than_the_data_is_refused_without_allocating() {
        let ply = b"ply\nformat binary_little_endian 1.0\nelement vertex 33554432\nproperty float x\nproperty float y\nproperty float z\nend_header\n1234";
        assert!(crate::read(ply).is_err());
        let huge = b"ply\nformat binary_little_endian 1.0\nelement vertex 999999999999\nproperty float x\nend_header\n";
        assert!(crate::read(huge).is_err());
    }

    #[test]
    fn a_mesh_with_faces_still_reads_its_vertices() {
        let mut m = b"ply\nformat binary_little_endian 1.0\nelement vertex 1\nproperty float x\nproperty float y\nproperty float z\nelement face 1\nproperty list uchar int vertex_indices\nend_header\n".to_vec();
        for v in [1.0f32, 2.0, 3.0] {
            m.extend(v.to_le_bytes());
        }
        m.extend([3u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(crate::read(&m).unwrap().pos[0], [1.0, 2.0, 3.0]);
    }

    #[test]
    fn truncated_files_error() {
        let bytes = write_ply(&sample(5, 1)).unwrap();
        for cut in [10, 80, bytes.len() - 1] {
            assert!(crate::read(&bytes[..cut]).is_err(), "{cut}");
        }
    }
}
