//! SPZ (the MIT-licensed open specification): a gzip stream of a 16-byte header and then, each
//! as one array over all splats, positions (three 24-bit fixed-point numbers), opacity (a byte),
//! colour (three bytes), log-scale (three bytes), orientation (three bytes in version 2, four in
//! version 3) and spherical-harmonic coefficients (bytes, coefficient-major, then channel).

use std::io::{Read as _, Write as _};

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;

use crate::{Cloud, FormatError, MAX_SPLATS, Result, le_u32, normalize, sh_rest, take};

const MAGIC: u32 = 0x5053_474e;
/// Colour byte = (DC × this + 0.5) × 255.
const COLOR_SCALE: f32 = 0.15;
const SQRT_1_2: f32 = std::f32::consts::FRAC_1_SQRT_2;

fn rot_bytes(version: u32) -> usize {
    if version >= 3 { 4 } else { 3 }
}

fn body_len(n: usize, degree: u8, version: u32) -> Option<usize> {
    let per = 9 + 1 + 3 + 3 + rot_bytes(version) + 3 * sh_rest(degree);
    n.checked_mul(per)
}

pub(crate) fn read_spz(bytes: &[u8]) -> Result<Cloud> {
    // the largest legal body plus the header bounds what a hostile stream may inflate to
    let limit = (MAX_SPLATS as u64) * (13 + 4 + 9 + 45) + 16;
    let mut raw = Vec::new();
    GzDecoder::new(bytes).take(limit).read_to_end(&mut raw).map_err(|_| FormatError::NotSplats("the gzip stream is damaged"))?;
    if le_u32(&raw, 0)? != MAGIC {
        return Err(FormatError::NotSplats("a gzip file that is not SPZ"));
    }
    let version = le_u32(&raw, 4)?;
    if !(2..=3).contains(&version) {
        return Err(FormatError::Unsupported("only SPZ versions 2 and 3 are read"));
    }
    let n = le_u32(&raw, 8)? as usize;
    if n > MAX_SPLATS {
        return Err(FormatError::TooMany(n));
    }
    let head = take(&raw, 12, 4)?;
    let (degree, frac) = (head.first().copied().unwrap_or(0), head.get(1).copied().unwrap_or(12));
    if degree > 3 {
        return Err(FormatError::Damaged("a spherical-harmonic degree above 3"));
    }
    let want = body_len(n, degree, version).ok_or(FormatError::Damaged("the size overflows"))?;
    let body = take(&raw, 16, want)?;
    let (pos, rest) = body.split_at(n * 9);
    let (alpha, rest) = rest.split_at(n);
    let (color, rest) = rest.split_at(n * 3);
    let (scale, rest) = rest.split_at(n * 3);
    let (rot, shb) = rest.split_at(n * rot_bytes(version));
    let k = sh_rest(degree);
    let unit = 1.0 / (1u32 << frac.min(24)) as f32;
    let mut c = Cloud::new(degree);
    for i in 0..n {
        let p: [f32; 3] = std::array::from_fn(|a| {
            let at = i * 9 + a * 3;
            let (b0, b1, b2) = (pos.get(at).copied().unwrap_or(0), pos.get(at + 1).copied().unwrap_or(0), pos.get(at + 2).copied().unwrap_or(0));
            let mut v = i32::from(b0) | (i32::from(b1) << 8) | (i32::from(b2) << 16);
            if v & 0x80_0000 != 0 {
                v |= !0xff_ffff;
            }
            v as f32 * unit
        });
        let byte = |s: &[u8], at: usize| f32::from(s.get(at).copied().unwrap_or(0));
        let dc = std::array::from_fn(|a| (byte(color, i * 3 + a) / 255.0 - 0.5) / COLOR_SCALE);
        let sc = std::array::from_fn(|a| (byte(scale, i * 3 + a) / 16.0 - 10.0).exp());
        let q = if version >= 3 {
            let b = [rot.get(i * 4), rot.get(i * 4 + 1), rot.get(i * 4 + 2), rot.get(i * 4 + 3)].map(|v| v.copied().unwrap_or(0));
            unpack_smallest(u32::from_le_bytes(b))
        } else {
            let x = byte(rot, i * 3) / 127.5 - 1.0;
            let y = byte(rot, i * 3 + 1) / 127.5 - 1.0;
            let z = byte(rot, i * 3 + 2) / 127.5 - 1.0;
            let w = (1.0 - x * x - y * y - z * z).max(0.0).sqrt();
            [w, x, y, z]
        };
        // the file orders coefficient by coefficient, each with red, green, blue
        let mut sh = vec![0.0f32; 3 * k];
        for j in 0..k {
            for ch in 0..3 {
                if let Some(slot) = sh.get_mut(ch * k + j) {
                    *slot = (byte(shb, (i * k + j) * 3 + ch) - 128.0) / 128.0;
                }
            }
        }
        c.push(p, sc, normalize(q), byte(alpha, i) / 255.0, dc, &sh);
    }
    Ok(c)
}

/// The orientation (w, x, y, z) of a version-3 rotation: the two high bits name the largest
/// component (in x, y, z, w order), and the other three are a sign bit and nine bits of magnitude
/// each, scaled to ±1/√2, the last of them in the lowest bits.
fn unpack_smallest(mut comp: u32) -> [f32; 4] {
    let largest = (comp >> 30) as usize;
    let mut xyzw = [0.0f32; 4];
    let mut sum = 0.0;
    for i in (0..4).rev() {
        if i == largest {
            continue;
        }
        let mag = (comp & 0x1ff) as f32;
        let neg = (comp >> 9) & 1 == 1;
        comp >>= 10;
        let v = SQRT_1_2 * mag / 511.0;
        let v = if neg { -v } else { v };
        sum += v * v;
        if let Some(slot) = xyzw.get_mut(i) {
            *slot = v;
        }
    }
    if let Some(slot) = xyzw.get_mut(largest) {
        *slot = (1.0 - sum).max(0.0).sqrt();
    }
    [xyzw[3], xyzw[0], xyzw[1], xyzw[2]]
}

fn pack_smallest(q: [f32; 4]) -> u32 {
    let xyzw = [q[1], q[2], q[3], q[0]];
    let largest = (0..4).fold(0, |m, i| if xyzw[i].abs() > xyzw[m].abs() { i } else { m });
    let flip = xyzw[largest] < 0.0;
    let mut comp = largest as u32;
    for (i, v) in xyzw.iter().enumerate() {
        if i != largest {
            let v = if flip { -v } else { *v };
            let mag = ((v.abs() / SQRT_1_2) * 511.0).round().clamp(0.0, 511.0) as u32;
            comp = (comp << 10) | (u32::from(v < 0.0) << 9) | mag;
        }
    }
    comp
}

/// Version-3 SPZ with 12 fractional bits (fewer when the scene is too wide for 24 bits).
pub fn write_spz(c: &Cloud) -> Result<Vec<u8>> {
    let n = c.len();
    if n > MAX_SPLATS {
        return Err(FormatError::TooMany(n));
    }
    let widest = c.pos.iter().flatten().fold(0.0f32, |m, v| m.max(v.abs()));
    let mut frac = 12u8;
    while frac > 0 && widest * (1u32 << frac) as f32 > 8_388_000.0 {
        frac -= 1;
    }
    let k = sh_rest(c.sh_degree);
    let mut raw = Vec::with_capacity(16 + n * (26 + 3 * k));
    raw.extend_from_slice(&MAGIC.to_le_bytes());
    raw.extend_from_slice(&3u32.to_le_bytes());
    raw.extend_from_slice(&(n as u32).to_le_bytes());
    raw.extend_from_slice(&[c.sh_degree, frac, 0, 0]);
    let scale = (1u32 << frac) as f32;
    for p in c.pos.iter().take(n) {
        for v in p {
            let q = (v * scale).round().clamp(-8_388_608.0, 8_388_607.0) as i32;
            raw.extend_from_slice(q.to_le_bytes().get(..3).unwrap_or(&[0, 0, 0]));
        }
    }
    let byte = |v: f32| v.round().clamp(0.0, 255.0) as u8;
    raw.extend(c.opacity.iter().map(|a| byte(a * 255.0)));
    for d in &c.dc {
        raw.extend(d.iter().map(|v| byte((v * COLOR_SCALE + 0.5) * 255.0)));
    }
    for s in &c.scale {
        raw.extend(s.iter().map(|v| byte((v.max(1e-12).ln() + 10.0) * 16.0)));
    }
    for q in &c.rot {
        raw.extend_from_slice(&pack_smallest(normalize(*q)).to_le_bytes());
    }
    for i in 0..n {
        let sh = c.sh_of(i);
        for j in 0..k {
            for ch in 0..3 {
                raw.push(byte(sh.get(ch * k + j).copied().unwrap_or(0.0) * 128.0 + 128.0));
            }
        }
    }
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(&raw).map_err(|e| FormatError::Io(e.to_string()))?;
    enc.finish().map_err(|e| FormatError::Io(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{quat_angle, sample};

    #[test]
    fn smallest_three_survives_every_orientation() {
        for q in sample(300, 0).rot.into_iter().chain([[1.0, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], [-0.5, 0.5, 0.5, -0.5]]) {
            assert!(quat_angle(q, unpack_smallest(pack_smallest(q))) < 0.01, "{q:?}");
        }
    }

    #[test]
    fn spz_round_trips_within_its_precision() {
        for degree in 0..=3 {
            let c = sample(300, degree);
            let bytes = write_spz(&c).unwrap();
            assert_eq!(&bytes[..2], &[0x1f, 0x8b]);
            let back = crate::read(&bytes).unwrap();
            assert_eq!((back.len(), back.sh_degree), (c.len(), degree));
            for i in 0..c.len() {
                for k in 0..3 {
                    assert!((back.pos[i][k] - c.pos[i][k]).abs() < 0.001, "pos");
                    assert!((back.scale[i][k] / c.scale[i][k] - 1.0).abs() < 0.07, "scale");
                    assert!((back.dc[i][k] - c.dc[i][k]).abs() < 0.03, "dc {} {}", back.dc[i][k], c.dc[i][k]);
                }
                assert!((back.opacity[i] - c.opacity[i]).abs() < 0.003);
                assert!(quat_angle(back.rot[i], c.rot[i]) < 0.01);
            }
            for (x, y) in back.sh.iter().zip(&c.sh) {
                assert!((x - y).abs() < 0.01);
            }
        }
    }

    #[test]
    fn a_wide_scene_gives_up_fractional_bits_not_range() {
        let mut c = Cloud::new(0);
        c.push([50_000.0, -40_000.0, 3.0], [0.1; 3], [1.0, 0.0, 0.0, 0.0], 1.0, [0.0; 3], &[]);
        let back = crate::read(&write_spz(&c).unwrap()).unwrap();
        assert!((back.pos[0][0] - 50_000.0).abs() < 1.0 && (back.pos[0][1] + 40_000.0).abs() < 1.0);
    }

    #[test]
    fn a_hostile_header_is_refused() {
        let mut raw = Vec::new();
        raw.extend_from_slice(&MAGIC.to_le_bytes());
        raw.extend_from_slice(&3u32.to_le_bytes());
        raw.extend_from_slice(&u32::MAX.to_le_bytes());
        raw.extend_from_slice(&[0, 12, 0, 0]);
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&raw).unwrap();
        assert!(matches!(crate::read(&enc.finish().unwrap()), Err(FormatError::TooMany(_))));
        let mut short = raw.clone();
        short[8..12].copy_from_slice(&1000u32.to_le_bytes());
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&short).unwrap();
        assert!(crate::read(&enc.finish().unwrap()).is_err());
    }
}
