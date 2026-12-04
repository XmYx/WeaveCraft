//! Compressed PLY: splats in chunks of 256. Each chunk stores the box of its centres, of its
//! log-scales and of its colours as floats; each splat then packs into four `uint`s — position as
//! 11-10-11 bits inside the chunk box, orientation as the smallest three components (2 bits for
//! which one is dropped, 10 bits each for the others), log-scale as 11-10-11 bits, and
//! colour and opacity as 8 bits each. Higher spherical-harmonic bands, when present, are an
//! `sh` element of bytes (`(b / 255 − 0.5) × 8`).

use crate::ply::Table;
use crate::{Cloud, FormatError, MAX_SPLATS, Result, SH_C0, normalize, sh_rest};

/// Splats per chunk.
const CHUNK: usize = 256;
const SQRT2: f32 = std::f32::consts::SQRT_2;

const CHUNK_PROPS: [&str; 18] = [
    "min_x",
    "min_y",
    "min_z",
    "max_x",
    "max_y",
    "max_z",
    "min_scale_x",
    "min_scale_y",
    "min_scale_z",
    "max_scale_x",
    "max_scale_y",
    "max_scale_z",
    "min_r",
    "min_g",
    "min_b",
    "max_r",
    "max_g",
    "max_b",
];

fn unorm(u: u32, bits: u32, lo: f32, hi: f32) -> f32 {
    let max = ((1u64 << bits) - 1) as f32;
    lo + (u as f32 / max) * (hi - lo)
}

fn quant(v: f32, bits: u32, lo: f32, hi: f32) -> u32 {
    let max = ((1u64 << bits) - 1) as f32;
    if hi - lo <= 1e-12 {
        return 0;
    }
    (((v - lo) / (hi - lo)).clamp(0.0, 1.0) * max).round() as u32
}

/// Unpacks three values packed 11-10-11 bits (first value in the top bits).
fn unpack3(p: u32, lo: [f32; 3], hi: [f32; 3]) -> [f32; 3] {
    [unorm(p >> 21, 11, lo[0], hi[0]), unorm((p >> 11) & 0x3ff, 10, lo[1], hi[1]), unorm(p & 0x7ff, 11, lo[2], hi[2])]
}

fn pack3(v: [f32; 3], lo: [f32; 3], hi: [f32; 3]) -> u32 {
    (quant(v[0], 11, lo[0], hi[0]) << 21) | (quant(v[1], 10, lo[1], hi[1]) << 11) | quant(v[2], 11, lo[2], hi[2])
}

fn unpack_rot(p: u32) -> [f32; 4] {
    let largest = (p >> 30) as usize;
    let comp = |shift: u32| ((((p >> shift) & 0x3ff) as f32) / 1023.0 - 0.5) * SQRT2;
    let three = [comp(20), comp(10), comp(0)];
    let mut q = [0.0f32; 4];
    let mut k = 0;
    for (i, slot) in q.iter_mut().enumerate() {
        if i != largest {
            *slot = three[k];
            k += 1;
        }
    }
    let rest: f32 = three.iter().map(|v| v * v).sum();
    if let Some(slot) = q.get_mut(largest) {
        *slot = (1.0 - rest).max(0.0).sqrt();
    }
    normalize(q)
}

fn pack_rot(q: [f32; 4]) -> u32 {
    let q = normalize(q);
    let largest = (0..4).fold(0, |m, i| if q[i].abs() > q[m].abs() { i } else { m });
    let sign = if q[largest] < 0.0 { -1.0 } else { 1.0 };
    let mut out = (largest as u32) << 30;
    let mut shift: u32 = 20;
    for (i, v) in q.iter().enumerate() {
        if i != largest {
            let u = (((v * sign / SQRT2) + 0.5).clamp(0.0, 1.0) * 1023.0).round() as u32;
            out |= u << shift;
            shift = shift.saturating_sub(10);
        }
    }
    out
}

pub(crate) fn read(chunk: &Table<'_>, v: &Table<'_>, sh: Option<&Table<'_>>) -> Result<Cloud> {
    if v.rows > MAX_SPLATS {
        return Err(FormatError::TooMany(v.rows));
    }
    let cols: Vec<usize> = CHUNK_PROPS.iter().take(12).filter_map(|n| chunk.col(n)).collect();
    if cols.len() != 12 {
        return Err(FormatError::Damaged("the chunk element lacks its bounds"));
    }
    let colour_cols: Vec<usize> = CHUNK_PROPS.iter().skip(12).filter_map(|n| chunk.col(n)).collect();
    let (Some(pp), Some(pr), Some(ps), Some(pc)) = (v.col("packed_position"), v.col("packed_rotation"), v.col("packed_scale"), v.col("packed_color")) else {
        return Err(FormatError::Damaged("the vertex element lacks packed properties"));
    };
    if chunk.rows < v.rows.div_ceil(CHUNK) {
        return Err(FormatError::Damaged("fewer chunks than splats need"));
    }
    let degree = sh.map_or(0, |t| {
        let mut k = 0;
        while t.col(&format!("f_rest_{k}")).is_some() {
            k += 1;
        }
        if k >= 45 {
            3
        } else if k >= 24 {
            2
        } else if k >= 9 {
            1
        } else {
            0
        }
    });
    let mut cloud = Cloud::new(degree);
    let take3 = |row: usize, at: usize| -> [f32; 3] { std::array::from_fn(|k| chunk.get(row, cols.get(at + k).copied().unwrap_or(0)) as f32) };
    for i in 0..v.rows {
        let row = i / CHUNK;
        let (lo, hi) = (take3(row, 0), take3(row, 3));
        let (slo, shi) = (take3(row, 6), take3(row, 9));
        let pos = unpack3(v.get(i, pp) as u32, lo, hi);
        let scale = unpack3(v.get(i, ps) as u32, slo, shi).map(|l| l.clamp(-30.0, 30.0).exp());
        let rot = unpack_rot(v.get(i, pr) as u32);
        let c = v.get(i, pc) as u32;
        let (clo, chi): ([f32; 3], [f32; 3]) = if colour_cols.len() == 6 {
            (
                std::array::from_fn(|k| chunk.get(row, colour_cols.get(k).copied().unwrap_or(0)) as f32),
                std::array::from_fn(|k| chunk.get(row, colour_cols.get(3 + k).copied().unwrap_or(0)) as f32),
            )
        } else {
            ([0.0; 3], [1.0; 3])
        };
        let ch = |shift: u32, k: usize| unorm((c >> shift) & 0xff, 8, clo[k], chi[k]);
        let dc = [(ch(24, 0) - 0.5) / SH_C0, (ch(16, 1) - 0.5) / SH_C0, (ch(8, 2) - 0.5) / SH_C0];
        let opacity = (c & 0xff) as f32 / 255.0;
        let mut rest = Vec::new();
        if let Some(t) = sh {
            for k in 0..3 * sh_rest(degree) {
                let b = t.col(&format!("f_rest_{k}")).map_or(128.0, |col| t.get(i, col));
                rest.push((b as f32 / 255.0 - 0.5) * 8.0);
            }
        }
        cloud.push(pos, scale, rot, opacity, dc, &rest);
    }
    Ok(cloud)
}

/// The compressed PLY of `c`. Positions, scales and colours are quantised inside each chunk's
/// box, so they come back within a fraction of a percent of the chunk's size.
pub fn write_compressed_ply(c: &Cloud) -> Result<Vec<u8>> {
    if c.len() > MAX_SPLATS {
        return Err(FormatError::TooMany(c.len()));
    }
    let n = c.len();
    let chunks = n.div_ceil(CHUNK);
    let rest = 3 * sh_rest(c.sh_degree);
    let mut h = String::from("ply\nformat binary_little_endian 1.0\ncomment written by WeaveCraft\n");
    h.push_str(&format!("element chunk {chunks}\n"));
    for p in CHUNK_PROPS {
        h.push_str(&format!("property float {p}\n"));
    }
    h.push_str(&format!("element vertex {n}\n"));
    for p in ["packed_position", "packed_rotation", "packed_scale", "packed_color"] {
        h.push_str(&format!("property uint {p}\n"));
    }
    if rest > 0 {
        h.push_str(&format!("element sh {n}\n"));
        for k in 0..rest {
            h.push_str(&format!("property uchar f_rest_{k}\n"));
        }
    }
    h.push_str("end_header\n");
    let mut out = h.into_bytes();
    let mut packed: Vec<[u32; 4]> = Vec::with_capacity(n);
    for ch in 0..chunks {
        let range = ch * CHUNK..((ch + 1) * CHUNK).min(n);
        let logs: Vec<[f32; 3]> = range.clone().map(|i| c.scale.get(i).map_or([0.0; 3], |s| s.map(|v| v.max(1e-12).ln()))).collect();
        let cols: Vec<[f32; 3]> = range.clone().map(|i| c.base_color(i)).collect();
        let pos: Vec<[f32; 3]> = range.clone().map(|i| c.pos.get(i).copied().unwrap_or([0.0; 3])).collect();
        let bounds = |v: &[[f32; 3]]| {
            let first = v.first().copied().unwrap_or([0.0; 3]);
            v.iter().fold((first, first), |(lo, hi), p| (std::array::from_fn(|k| lo[k].min(p[k])), std::array::from_fn(|k| hi[k].max(p[k]))))
        };
        let ((plo, phi), (slo, shi), (clo, chi)) = (bounds(&pos), bounds(&logs), bounds(&cols));
        for v in [plo, phi, slo, shi, clo, chi] {
            v.iter().for_each(|f| out.extend_from_slice(&f.to_le_bytes()));
        }
        for (k, i) in range.enumerate() {
            let q = c.rot.get(i).copied().unwrap_or([1.0, 0.0, 0.0, 0.0]);
            let col = cols.get(k).copied().unwrap_or([0.5; 3]);
            let a = (c.opacity.get(i).copied().unwrap_or(1.0).clamp(0.0, 1.0) * 255.0).round() as u32;
            let color = (quant(col[0], 8, clo[0], chi[0]) << 24) | (quant(col[1], 8, clo[1], chi[1]) << 16) | (quant(col[2], 8, clo[2], chi[2]) << 8) | a;
            packed.push([
                pack3(pos.get(k).copied().unwrap_or([0.0; 3]), plo, phi),
                pack_rot(q),
                pack3(logs.get(k).copied().unwrap_or([0.0; 3]), slo, shi),
                color,
            ]);
        }
    }
    for p in &packed {
        p.iter().for_each(|u| out.extend_from_slice(&u.to_le_bytes()));
    }
    if rest > 0 {
        for i in 0..n {
            let sh = c.sh_of(i);
            for k in 0..rest {
                out.push(((sh.get(k).copied().unwrap_or(0.0) / 8.0 + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{quat_angle, sample};

    #[test]
    fn orientations_survive_packing() {
        for c in sample(200, 0).rot {
            assert!(quat_angle(c, unpack_rot(pack_rot(c))) < 0.01, "{c:?}");
        }
        for q in [[1.0, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, -1.0], [0.0, 1.0, 0.0, 0.0]] {
            assert!(quat_angle(q, unpack_rot(pack_rot(q))) < 0.01, "{q:?}");
        }
    }

    #[test]
    fn a_compressed_ply_round_trips_within_quantisation() {
        for degree in [0, 3] {
            let c = sample(600, degree);
            let bytes = write_compressed_ply(&c).unwrap();
            let back = crate::read(&bytes).unwrap();
            assert_eq!((back.len(), back.sh_degree), (c.len(), degree));
            for i in 0..c.len() {
                for k in 0..3 {
                    assert!((back.pos[i][k] - c.pos[i][k]).abs() < 0.01, "pos {i}");
                    assert!((back.scale[i][k] / c.scale[i][k] - 1.0).abs() < 0.1, "scale {i}");
                }
                assert!((back.opacity[i] - c.opacity[i]).abs() < 0.005);
                assert!(quat_angle(back.rot[i], c.rot[i]) < 0.01);
                let (a, b) = (back.base_color(i), c.base_color(i));
                assert!((0..3).all(|k| (a[k] - b[k]).abs() < 0.01), "colour {i}");
            }
            for (x, y) in back.sh.iter().zip(&c.sh) {
                assert!((x - y).abs() < 0.02);
            }
        }
    }

    #[test]
    fn an_empty_cloud_and_a_single_chunk_work() {
        assert_eq!(crate::read(&write_compressed_ply(&Cloud::new(0)).unwrap()).unwrap().len(), 0);
        assert_eq!(crate::read(&write_compressed_ply(&sample(1, 0)).unwrap()).unwrap().len(), 1);
    }

    #[test]
    fn too_few_chunks_are_refused() {
        let bytes = write_compressed_ply(&sample(300, 0)).unwrap();
        let end = bytes.windows(10).position(|w| w == b"end_header").unwrap();
        let header = String::from_utf8_lossy(&bytes[..end]).replace("element chunk 2", "element chunk 1");
        let mut broken = header.into_bytes();
        broken.extend(&bytes[end..]);
        assert!(crate::read(&broken).is_err());
    }
}
