//! The packed GPU form of a splat: eight 32-bit words (32 bytes), so tens of millions fit in GPU
//! memory. Position stays `f32`; scale, opacity and rotation are half floats; colour is 8 bits per
//! channel (the display's precision).

use crate::Gaussian;

/// Bytes per packed splat.
pub const SPLAT_BYTES: usize = 32;

/// `v` as an IEEE half float, rounded to nearest even. Values beyond the half range become
/// infinity, NaN stays NaN.
pub fn f16_bits(v: f32) -> u16 {
    let x = v.to_bits();
    let sign = ((x >> 16) & 0x8000) as u16;
    let exp = ((x >> 23) & 0xff) as i32;
    let man = x & 0x007f_ffff;
    if exp == 0xff {
        // infinity or NaN
        return sign | 0x7c00 | if man != 0 { 0x0200 } else { 0 };
    }
    let e = exp - 127 + 15;
    if e >= 0x1f {
        return sign | 0x7c00;
    }
    if e <= 0 {
        // subnormal half (or zero)
        if e < -10 {
            return sign;
        }
        let m = man | 0x0080_0000;
        let shift = (14 - e) as u32;
        let half = m >> shift;
        let rest = m & ((1 << shift) - 1);
        let mid = 1 << (shift - 1);
        let round = u32::from(rest > mid || (rest == mid && (half & 1) == 1));
        return sign | (half + round) as u16;
    }
    let half = ((e as u32) << 10) | (man >> 13);
    let rest = man & 0x1fff;
    let round = u32::from(rest > 0x1000 || (rest == 0x1000 && (half & 1) == 1));
    // a carry out of the mantissa rolls into the exponent, which is the right result
    sign | (half + round) as u16
}

/// The `f32` value of half-float bits.
pub fn f16_value(h: u16) -> f32 {
    let sign = if h & 0x8000 != 0 { -1.0f32 } else { 1.0 };
    let exp = i32::from((h >> 10) & 0x1f);
    let man = f32::from(h & 0x03ff);
    match exp {
        0 => sign * man * (2.0f32).powi(-24),
        0x1f if man == 0.0 => sign * f32::INFINITY,
        0x1f => f32::NAN,
        _ => sign * (1.0 + man / 1024.0) * (2.0f32).powi(exp - 15),
    }
}

fn pair(a: f32, b: f32) -> u32 {
    u32::from(f16_bits(a)) | (u32::from(f16_bits(b)) << 16)
}

fn unorm8(v: f32) -> u32 {
    if v.is_nan() { 0 } else { (v.clamp(0.0, 1.0) * 255.0).round() as u32 }
}

/// The eight words of one splat.
pub fn pack(g: &Gaussian) -> [u32; 8] {
    let c = g.color;
    [
        g.pos[0].to_bits(),
        g.pos[1].to_bits(),
        g.pos[2].to_bits(),
        pair(g.scale[0], g.scale[1]),
        pair(g.scale[2], g.opacity),
        pair(g.rot[0], g.rot[1]),
        pair(g.rot[2], g.rot[3]),
        unorm8(c[0]) | (unorm8(c[1]) << 8) | (unorm8(c[2]) << 16) | (255 << 24),
    ]
}

/// The splats packed into little-endian bytes, as the GPU reads them.
pub fn pack_bytes(splats: &[Gaussian]) -> Vec<u8> {
    let mut out = Vec::with_capacity(splats.len() * SPLAT_BYTES);
    for g in splats {
        for w in pack(g) {
            out.extend_from_slice(&w.to_le_bytes());
        }
    }
    out
}

/// The splat eight packed words describe.
pub fn unpack(w: &[u32; 8]) -> Gaussian {
    let half = |word: u32, hi: bool| f16_value(if hi { (word >> 16) as u16 } else { (word & 0xffff) as u16 });
    let byte = |k: u32| ((w[7] >> (8 * k)) & 0xff) as f32 / 255.0;
    Gaussian {
        pos: [f32::from_bits(w[0]), f32::from_bits(w[1]), f32::from_bits(w[2])],
        scale: [half(w[3], false), half(w[3], true), half(w[4], false)],
        opacity: half(w[4], true),
        rot: [half(w[5], false), half(w[5], true), half(w[6], false), half(w[6], true)],
        color: [byte(0), byte(1), byte(2)],
    }
}

/// What the GPU will see of `g` once packed (for tests and for the CPU reference to compare
/// like with like).
pub fn quantized(g: &Gaussian) -> Gaussian {
    unpack(&pack(g))
}

/// `words` as little-endian bytes.
pub fn le_bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// Little-endian bytes as words (a trailing partial word is dropped).
pub fn le_words(bytes: &[u8]) -> Vec<u32> {
    bytes.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect()
}
