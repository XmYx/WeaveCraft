//! Gaussian-splat files (layer beside `format`): binary and ASCII PLY, the compressed PLY that
//! stores 256-splat chunks, and SPZ (gzip), all read into and written from one [`Cloud`], plus the
//! spherical-harmonic maths a viewer or editor needs ([`sh`]).
//!
//! The crate depends on nothing in WeaveCraft so it can be proposed to craft-libs as it stands.
//! Everything read is hostile: counts are checked against the bytes present before anything is
//! allocated, decompression is bounded, and every number that reaches a [`Cloud`] is made finite
//! ([`Cloud::sanitize`]). The formats are implemented from their public descriptions (the PLY
//! format, the 3DGS property names, the compressed-PLY chunk layout and the MIT-licensed SPZ
//! specification).
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

mod compressed;
mod glb;
mod ply;
pub mod sh;
mod spz;

use std::path::Path;

pub use compressed::write_compressed_ply;
pub use glb::{read_glb, write_glb};
pub use ply::write_ply;
pub use spz::write_spz;

/// The most splats one file may hold.
pub const MAX_SPLATS: usize = 1 << 25;

/// What can go wrong reading or writing a splat file.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum FormatError {
    #[error("not a splat file: {0}")]
    NotSplats(&'static str),
    #[error("the file is damaged: {0}")]
    Damaged(&'static str),
    #[error("not supported: {0}")]
    Unsupported(&'static str),
    #[error("{0} splats is more than the {MAX_SPLATS} a file may hold")]
    TooMany(usize),
    #[error("{0}")]
    Io(String),
}

pub type Result<T> = std::result::Result<T, FormatError>;

/// The three file formats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Ply,
    CompressedPly,
    Spz,
    /// Binary glTF with the `KHR_gaussian_splatting` extension, for game engines.
    Glb,
}

impl Format {
    /// The format a file name asks for: `.ply`, `.compressed.ply` or `.spz`.
    pub fn from_path(p: &Path) -> Option<Format> {
        let name = p.file_name()?.to_str()?.to_ascii_lowercase();
        if name.ends_with(".compressed.ply") {
            Some(Format::CompressedPly)
        } else if name.ends_with(".ply") {
            Some(Format::Ply)
        } else if name.ends_with(".spz") {
            Some(Format::Spz)
        } else if name.ends_with(".glb") {
            Some(Format::Glb)
        } else {
            None
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Format::Ply => "PLY",
            Format::CompressedPly => "Compressed PLY",
            Format::Spz => "SPZ",
            Format::Glb => "glTF (binary)",
        }
    }
}

/// Band-0 spherical-harmonic constant: colour = 0.5 + C0 × DC.
pub const SH_C0: f32 = 0.282_094_8;

/// The extra coefficients per colour channel at a spherical-harmonic degree (0, 3, 8 or 15).
pub const fn sh_rest(degree: u8) -> usize {
    match degree {
        0 => 0,
        1 => 3,
        2 => 8,
        _ => 15,
    }
}

/// A set of 3D Gaussians as parallel arrays.
///
/// `sh` holds, for each splat, the coefficients beyond band 0 channel by channel: all the red
/// ones, then green, then blue ([`sh_rest`] of `sh_degree` each), the order PLY files use.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cloud {
    pub pos: Vec<[f32; 3]>,
    /// Standard deviation along each local axis (linear, not logarithmic).
    pub scale: Vec<[f32; 3]>,
    /// Orientation (w, x, y, z), unit length.
    pub rot: Vec<[f32; 4]>,
    /// 0..1.
    pub opacity: Vec<f32>,
    /// Band-0 coefficients per colour channel.
    pub dc: Vec<[f32; 3]>,
    pub sh_degree: u8,
    pub sh: Vec<f32>,
}

impl Cloud {
    pub fn new(sh_degree: u8) -> Cloud {
        Cloud { sh_degree: sh_degree.min(3), ..Cloud::default() }
    }

    pub fn len(&self) -> usize {
        self.pos.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pos.is_empty()
    }

    /// Coefficients per splat in `sh`.
    pub fn sh_stride(&self) -> usize {
        3 * sh_rest(self.sh_degree)
    }

    /// The splat's colour without view dependence, 0..1 per channel.
    pub fn base_color(&self, i: usize) -> [f32; 3] {
        self.dc.get(i).map_or([0.5; 3], |d| d.map(|v| (0.5 + SH_C0 * v).clamp(0.0, 1.0)))
    }

    /// The splat's extra coefficients, or an empty slice.
    pub fn sh_of(&self, i: usize) -> &[f32] {
        let n = self.sh_stride();
        self.sh.get(i * n..(i + 1) * n).unwrap_or(&[])
    }

    /// Adds one splat. `sh` is padded with zeros or cut to this cloud's stride.
    pub fn push(&mut self, pos: [f32; 3], scale: [f32; 3], rot: [f32; 4], opacity: f32, dc: [f32; 3], sh: &[f32]) {
        self.pos.push(pos);
        self.scale.push(scale);
        self.rot.push(rot);
        self.opacity.push(opacity);
        self.dc.push(dc);
        let n = self.sh_stride();
        self.sh.extend((0..n).map(|k| sh.get(k).copied().unwrap_or(0.0)));
    }

    /// Copies splat `i` of `other` onto the end (its extra coefficients padded or cut).
    pub fn push_from(&mut self, other: &Cloud, i: usize) {
        let (Some(&p), Some(&s), Some(&r), Some(&o), Some(&d)) =
            (other.pos.get(i), other.scale.get(i), other.rot.get(i), other.opacity.get(i), other.dc.get(i))
        else {
            return;
        };
        if other.sh_degree == self.sh_degree {
            self.push(p, s, r, o, d, other.sh_of(i));
            return;
        }
        let (from, to) = (sh_rest(other.sh_degree), sh_rest(self.sh_degree));
        let src = other.sh_of(i);
        let mut sh = vec![0.0; 3 * to];
        for c in 0..3 {
            for j in 0..from.min(to) {
                if let (Some(d), Some(s)) = (sh.get_mut(c * to + j), src.get(c * from + j)) {
                    *d = *s;
                }
            }
        }
        self.push(p, s, r, o, d, &sh);
    }

    /// A new cloud of the splats at `idx`, in that order (indices out of range are skipped).
    pub fn select(&self, idx: &[usize]) -> Cloud {
        let mut out = Cloud::new(self.sh_degree);
        for &i in idx {
            out.push_from(self, i);
        }
        out
    }

    /// Adds `other`'s splats; the result keeps the higher spherical-harmonic degree.
    pub fn append(&mut self, other: &Cloud) {
        if other.sh_degree > self.sh_degree {
            self.set_degree(other.sh_degree);
        }
        for i in 0..other.len() {
            self.push_from(other, i);
        }
    }

    /// Changes the degree: higher fills the new coefficients with zeros, lower drops bands.
    pub fn set_degree(&mut self, degree: u8) {
        let degree = degree.min(3);
        if degree == self.sh_degree {
            return;
        }
        let (from, to) = (sh_rest(self.sh_degree), sh_rest(degree));
        let mut sh = Vec::with_capacity(self.len() * 3 * to);
        for i in 0..self.len() {
            for c in 0..3 {
                for j in 0..to {
                    sh.push(if j < from { self.sh.get(i * 3 * from + c * from + j).copied().unwrap_or(0.0) } else { 0.0 });
                }
            }
        }
        self.sh = sh;
        self.sh_degree = degree;
    }

    /// The corners of the box around every centre, or `None` when empty.
    pub fn bounds(&self) -> Option<([f32; 3], [f32; 3])> {
        let first = *self.pos.first()?;
        Some(self.pos.iter().fold((first, first), |(lo, hi), p| (std::array::from_fn(|k| lo[k].min(p[k])), std::array::from_fn(|k| hi[k].max(p[k])))))
    }

    /// Makes every number finite and in range: broken centres and colours become zero, scales
    /// at least 1e-6, opacity 0..1, orientations unit length, and arrays the same length (cut
    /// to the shortest).
    pub fn sanitize(&mut self) {
        let n = [self.pos.len(), self.scale.len(), self.rot.len(), self.opacity.len(), self.dc.len()].into_iter().min().unwrap_or(0);
        self.sh_degree = self.sh_degree.min(3);
        self.pos.truncate(n);
        self.scale.truncate(n);
        self.rot.truncate(n);
        self.opacity.truncate(n);
        self.dc.truncate(n);
        self.sh.resize(n * self.sh_stride(), 0.0);
        let fin = |v: f32| if v.is_finite() { v } else { 0.0 };
        self.pos.iter_mut().for_each(|p| *p = p.map(fin));
        self.dc.iter_mut().for_each(|p| *p = p.map(fin));
        self.sh.iter_mut().for_each(|v| *v = fin(*v));
        self.opacity.iter_mut().for_each(|v| *v = fin(*v).clamp(0.0, 1.0));
        self.scale.iter_mut().for_each(|s| *s = s.map(|v| if v.is_finite() { v.abs().clamp(1e-6, 1e6) } else { 1e-2 }));
        self.rot.iter_mut().for_each(|q| *q = normalize(*q));
    }
}

/// `q` as a unit quaternion (identity when it has no direction).
pub fn normalize(q: [f32; 4]) -> [f32; 4] {
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if n.is_finite() && n > 1e-12 { q.map(|v| v / n) } else { [1.0, 0.0, 0.0, 0.0] }
}

/// Reads a splat file, telling the format from the bytes.
pub fn read(bytes: &[u8]) -> Result<Cloud> {
    let mut cloud = if bytes.starts_with(&[0x1f, 0x8b]) {
        spz::read_spz(bytes)?
    } else if bytes.starts_with(b"ply") {
        ply::read_ply_any(bytes)?
    } else if bytes.starts_with(b"glTF") {
        glb::read_glb(bytes)?
    } else {
        return Err(FormatError::NotSplats("it is neither PLY, SPZ nor glTF"));
    };
    cloud.sanitize();
    Ok(cloud)
}

/// Reads a splat file from disk (at most 4 GiB).
pub fn read_file(path: &Path) -> Result<Cloud> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).map_err(|e| FormatError::Io(format!("{}: {e}", path.display())))?;
    let mut bytes = Vec::new();
    file.take(4 << 30).read_to_end(&mut bytes).map_err(|e| FormatError::Io(format!("{}: {e}", path.display())))?;
    read(&bytes)
}

/// The bytes of `cloud` in `format`.
pub fn write(cloud: &Cloud, format: Format) -> Result<Vec<u8>> {
    match format {
        Format::Ply => write_ply(cloud),
        Format::CompressedPly => write_compressed_ply(cloud),
        Format::Spz => write_spz(cloud),
        Format::Glb => write_glb(cloud),
    }
}

/// Writes `cloud` to `path` in the format its name asks for (`.ply` when it names none).
pub fn write_file(cloud: &Cloud, path: &Path) -> Result<Format> {
    let format = Format::from_path(path).unwrap_or(Format::Ply);
    let bytes = write(cloud, format)?;
    std::fs::write(path, bytes).map_err(|e| FormatError::Io(format!("{}: {e}", path.display())))?;
    Ok(format)
}

/// `n` bytes of `b` from `at`, or a "file ends early" error.
pub(crate) fn take(b: &[u8], at: usize, n: usize) -> Result<&[u8]> {
    at.checked_add(n).and_then(|end| b.get(at..end)).ok_or(FormatError::Damaged("the file ends early"))
}

pub(crate) fn le_u32(b: &[u8], at: usize) -> Result<u32> {
    match take(b, at, 4)? {
        [a, b, c, d] => Ok(u32::from_le_bytes([*a, *b, *c, *d])),
        _ => Err(FormatError::Damaged("the file ends early")),
    }
}

pub(crate) fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

pub(crate) fn logit(a: f32) -> f32 {
    let a = a.clamp(1e-6, 1.0 - 1e-6);
    (a / (1.0 - a)).ln()
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// A small deterministic cloud with every field exercised.
    pub fn sample(n: usize, degree: u8) -> Cloud {
        let mut c = Cloud::new(degree);
        let mut s = 12345u32;
        let mut r = move || {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (s >> 8) as f32 / (1u32 << 24) as f32
        };
        for _ in 0..n {
            let sh: Vec<f32> = (0..3 * sh_rest(degree)).map(|_| r() - 0.5).collect();
            c.push(
                [r() * 4.0 - 2.0, r() * 4.0 - 2.0, r() * 4.0 - 2.0],
                [0.01 + r() * 0.2, 0.01 + r() * 0.2, 0.01 + r() * 0.2],
                normalize([r() - 0.5, r() - 0.5, r() - 0.5, r() - 0.5]),
                0.05 + 0.9 * r(),
                [r() * 2.0 - 1.0, r() * 2.0 - 1.0, r() * 2.0 - 1.0],
                &sh,
            );
        }
        c
    }

    /// The angle between two orientations in radians (a quaternion and its negative are equal).
    pub fn quat_angle(a: [f32; 4], b: [f32; 4]) -> f32 {
        let d: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
        2.0 * d.abs().min(1.0).acos()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn formats_come_from_names() {
        assert_eq!(Format::from_path(Path::new("a/b.PLY")), Some(Format::Ply));
        assert_eq!(Format::from_path(Path::new("b.compressed.ply")), Some(Format::CompressedPly));
        assert_eq!(Format::from_path(Path::new("b.spz")), Some(Format::Spz));
        assert_eq!(Format::from_path(Path::new("b.txt")), None);
    }

    #[test]
    fn select_append_and_degree_changes_keep_the_data() {
        let c = testing::sample(10, 3);
        let part = c.select(&[7, 2, 99]);
        assert_eq!(part.len(), 2);
        assert_eq!(part.pos[0], c.pos[7]);
        assert_eq!(part.sh_of(1), c.sh_of(2));
        let mut low = testing::sample(3, 1);
        low.append(&c);
        assert_eq!((low.len(), low.sh_degree), (13, 3));
        assert_eq!(low.sh_of(5).len(), 45);
        let mut n = c.clone();
        n.set_degree(1);
        assert_eq!(n.sh_of(4).len(), 9);
        assert_eq!(n.sh_of(4)[..3], c.sh_of(4)[..3]);
        assert_eq!(n.sh_of(4)[3..6], c.sh_of(4)[15..18]);
    }

    #[test]
    fn sanitize_repairs_hostile_numbers() {
        let mut c = Cloud::new(0);
        c.push([f32::NAN, 1.0, f32::INFINITY], [f32::NAN, -2.0, 0.0], [0.0; 4], 7.0, [f32::NAN; 3], &[]);
        c.sanitize();
        assert_eq!(c.pos[0], [0.0, 1.0, 0.0]);
        assert!(c.scale[0].iter().all(|v| *v >= 1e-6 && v.is_finite()));
        assert_eq!(c.rot[0], [1.0, 0.0, 0.0, 0.0]);
        assert_eq!(c.opacity[0], 1.0);
        assert_eq!(c.dc[0], [0.0; 3]);
    }

    #[test]
    fn unknown_bytes_are_refused() {
        assert!(matches!(read(b"hello"), Err(FormatError::NotSplats(_))));
        assert!(read(&[]).is_err());
    }

    proptest! {
        #[test]
        fn hostile_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..400)) {
            let _ = read(&bytes);
            let mut ply = b"ply\nformat binary_little_endian 1.0\nelement vertex 3\nproperty float x\nproperty float y\nproperty float z\nend_header\n".to_vec();
            ply.extend(&bytes);
            let _ = read(&ply);
            let mut gz = vec![0x1f, 0x8b];
            gz.extend(&bytes);
            let _ = read(&gz);
            let mut glb = b"glTF\x02\0\0\0".to_vec();
            glb.extend(&bytes);
            let _ = read(&glb);
        }
    }
}
