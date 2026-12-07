//! Coherent noise the generator nodes share: value, gradient (Perlin-style), simplex-style and
//! cellular (Worley-style) noise in three dimensions, layered as fractal sums.
//!
//! Written from the published descriptions (Perlin 1985 and 2002, Gustavson's "Simplex noise
//! demystified", Worley 1996); every function is pure, repeatable for a seed and returns a finite
//! value for any input, so a texture, a control channel and a 3D field built on it are the same
//! noise sampled in different places.

/// The noise kinds, in the order of the nodes' Kind choice.
pub(crate) const KINDS: &[&str] = &["Value", "Gradient", "Simplex", "Cellular", "Cell edges"];
/// How octaves are layered, in the order of the nodes' Layering choice.
pub(crate) const LAYERINGS: &[&str] = &["Smooth (fBm)", "Ridged", "Turbulence"];
/// The most octaves a sample sums.
pub(crate) const MAX_OCTAVES: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Value,
    Gradient,
    Simplex,
    Cellular,
    CellEdges,
}

impl Kind {
    pub(crate) fn from_param(v: f64) -> Kind {
        match crate::count(v, KINDS.len() - 1) {
            0 => Kind::Value,
            1 => Kind::Gradient,
            2 => Kind::Simplex,
            3 => Kind::Cellular,
            _ => Kind::CellEdges,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Layering {
    Fbm,
    Ridged,
    Turbulence,
}

impl Layering {
    pub(crate) fn from_param(v: f64) -> Layering {
        match crate::count(v, LAYERINGS.len() - 1) {
            0 => Layering::Fbm,
            1 => Layering::Ridged,
            _ => Layering::Turbulence,
        }
    }
}

/// Everything a fractal sample needs besides the position.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Spec {
    pub kind: Kind,
    pub layering: Layering,
    /// 1..=[`MAX_OCTAVES`].
    pub octaves: usize,
    /// How much each octave keeps of the last one's amplitude (0..1).
    pub roughness: f32,
    /// How much each octave's frequency grows (1..4).
    pub lacunarity: f32,
    pub seed: u64,
}

impl Spec {
    /// A spec from raw parameter values, every one held to its range.
    pub(crate) fn new(kind: f64, layering: f64, octaves: f64, roughness: f64, lacunarity: f64, seed: f64) -> Spec {
        let roughness = if roughness.is_finite() { roughness.clamp(0.0, 1.0) as f32 } else { 0.5 };
        let lacunarity = if lacunarity.is_finite() { lacunarity.clamp(1.0, 4.0) as f32 } else { 2.0 };
        Spec {
            kind: Kind::from_param(kind),
            layering: Layering::from_param(layering),
            octaves: crate::count(octaves, MAX_OCTAVES).max(1),
            roughness,
            lacunarity,
            seed: if seed.is_finite() { seed.clamp(0.0, 1.0e12) as u64 } else { 0 },
        }
    }
}

/// A coordinate held to a range where `f32` still has sub-cell precision; NaN reads as 0.
fn clean(v: f32) -> f32 {
    if v.is_finite() { v.clamp(-1.0e5, 1.0e5) } else { 0.0 }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Mixes three lattice coordinates and a seed (the first rounds of a 64-bit finaliser).
fn mix(x: i64, y: i64, z: i64, seed: u64) -> u64 {
    let mut h =
        (x as u64).wrapping_mul(0x9E37_79B1_85EB_CA87) ^ (y as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F) ^ (z as u64).wrapping_mul(0x1656_67B1_9E37_79F9) ^ seed;
    h ^= h >> 33;
    h = h.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    h ^ (h >> 33)
}

/// A well-mixed 64-bit hash of three lattice coordinates and a seed.
fn hash(x: i64, y: i64, z: i64, seed: u64) -> u64 {
    let h = mix(x, y, z, seed).wrapping_mul(0xC4CE_B9FE_1A85_EC53);
    h ^ (h >> 33)
}

/// A hash of three lattice coordinates to 0..1, as the original value noise had it: documents
/// made with it keep their look.
pub(crate) fn hash3(x: i64, y: i64, z: i64, seed: u64) -> f32 {
    (mix(x, y, z, seed) >> 40) as f32 / (1u64 << 24) as f32
}

fn smoothstep(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

/// The quintic fade of improved gradient noise: zero first and second derivatives at 0 and 1.
fn fade(t: f32) -> f32 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

/// Smooth value noise in 0..1.
pub(crate) fn value_noise(x: f32, y: f32, z: f32, seed: u64) -> f32 {
    let (x, y, z) = (clean(x), clean(y), clean(z));
    let (fx, fy, fz) = (x.floor(), y.floor(), z.floor());
    let (tx, ty, tz) = (smoothstep(x - fx), smoothstep(y - fy), smoothstep(z - fz));
    let (ix, iy, iz) = (fx as i64, fy as i64, fz as i64);
    let c = |dx, dy, dz| hash3(ix + dx, iy + dy, iz + dz, seed);
    let x00 = lerp(c(0, 0, 0), c(1, 0, 0), tx);
    let x10 = lerp(c(0, 1, 0), c(1, 1, 0), tx);
    let x01 = lerp(c(0, 0, 1), c(1, 0, 1), tx);
    let x11 = lerp(c(0, 1, 1), c(1, 1, 1), tx);
    lerp(lerp(x00, x10, ty), lerp(x01, x11, ty), tz)
}

/// The fractal value noise the first texture and displace nodes used, in 0..1: octaves scale x and
/// y only. Kept so their documents look as they did.
pub(crate) fn fractal(x: f32, y: f32, z: f32, octaves: usize, seed: u64) -> f32 {
    let (mut sum, mut amp, mut freq, mut norm) = (0.0, 0.5, 1.0, 0.0);
    for o in 0..octaves.clamp(1, MAX_OCTAVES) {
        sum += value_noise(x * freq, y * freq, z, seed.wrapping_add(o as u64)) * amp;
        norm += amp;
        amp *= 0.5;
        freq *= 2.0;
    }
    sum / norm
}

/// The twelve edge midpoints of a cube: improved gradient noise's gradient set.
const GRAD: [[f32; 3]; 12] = [
    [1.0, 1.0, 0.0],
    [-1.0, 1.0, 0.0],
    [1.0, -1.0, 0.0],
    [-1.0, -1.0, 0.0],
    [1.0, 0.0, 1.0],
    [-1.0, 0.0, 1.0],
    [1.0, 0.0, -1.0],
    [-1.0, 0.0, -1.0],
    [0.0, 1.0, 1.0],
    [0.0, -1.0, 1.0],
    [0.0, 1.0, -1.0],
    [0.0, -1.0, -1.0],
];

fn grad(ix: i64, iy: i64, iz: i64, seed: u64) -> [f32; 3] {
    GRAD[(hash(ix, iy, iz, seed) % 12) as usize]
}

fn dot(g: [f32; 3], x: f32, y: f32, z: f32) -> f32 {
    g[0] * x + g[1] * y + g[2] * z
}

/// Gradient (Perlin-style) noise, roughly in -1..1.
pub(crate) fn gradient_noise(x: f32, y: f32, z: f32, seed: u64) -> f32 {
    let (x, y, z) = (clean(x), clean(y), clean(z));
    let (fx, fy, fz) = (x.floor(), y.floor(), z.floor());
    let (rx, ry, rz) = (x - fx, y - fy, z - fz);
    let (ix, iy, iz) = (fx as i64, fy as i64, fz as i64);
    let c = |dx: i64, dy: i64, dz: i64| dot(grad(ix + dx, iy + dy, iz + dz, seed), rx - dx as f32, ry - dy as f32, rz - dz as f32);
    let (u, v, w) = (fade(rx), fade(ry), fade(rz));
    let x00 = lerp(c(0, 0, 0), c(1, 0, 0), u);
    let x10 = lerp(c(0, 1, 0), c(1, 1, 0), u);
    let x01 = lerp(c(0, 0, 1), c(1, 0, 1), u);
    let x11 = lerp(c(0, 1, 1), c(1, 1, 1), u);
    lerp(lerp(x00, x10, v), lerp(x01, x11, v), w).clamp(-1.0, 1.0)
}

/// Simplex-style noise on the tetrahedral lattice, roughly in -1..1.
pub(crate) fn simplex_noise(x: f32, y: f32, z: f32, seed: u64) -> f32 {
    const F3: f32 = 1.0 / 3.0;
    const G3: f32 = 1.0 / 6.0;
    let (x, y, z) = (clean(x), clean(y), clean(z));
    // skew into the cube lattice to find the cell
    let s = (x + y + z) * F3;
    let (i, j, k) = ((x + s).floor(), (y + s).floor(), (z + s).floor());
    let t = (i + j + k) * G3;
    let (x0, y0, z0) = (x - (i - t), y - (j - t), z - (k - t));
    // which of the six tetrahedra of the cell holds the point
    let (o1, o2): ([i64; 3], [i64; 3]) = if x0 >= y0 {
        if y0 >= z0 {
            ([1, 0, 0], [1, 1, 0])
        } else if x0 >= z0 {
            ([1, 0, 0], [1, 0, 1])
        } else {
            ([0, 0, 1], [1, 0, 1])
        }
    } else if y0 < z0 {
        ([0, 0, 1], [0, 1, 1])
    } else if x0 < z0 {
        ([0, 1, 0], [0, 1, 1])
    } else {
        ([0, 1, 0], [1, 1, 0])
    };
    let (ii, jj, kk) = (i as i64, j as i64, k as i64);
    let corner = |o: [i64; 3], g: f32| [x0 - o[0] as f32 + g, y0 - o[1] as f32 + g, z0 - o[2] as f32 + g];
    let corners = [([0i64, 0, 0], corner([0, 0, 0], 0.0)), (o1, corner(o1, G3)), (o2, corner(o2, 2.0 * G3)), ([1, 1, 1], corner([1, 1, 1], 3.0 * G3))];
    let mut sum = 0.0;
    for (o, d) in corners {
        let r = 0.6 - d[0] * d[0] - d[1] * d[1] - d[2] * d[2];
        if r > 0.0 {
            let r2 = r * r;
            sum += r2 * r2 * dot(grad(ii + o[0], jj + o[1], kk + o[2], seed), d[0], d[1], d[2]);
        }
    }
    (32.0 * sum).clamp(-1.0, 1.0)
}

/// Cellular (Worley-style) noise: the distances to the nearest and second-nearest of one random
/// feature point per lattice cell, each held to 0..1.
pub(crate) fn cellular(x: f32, y: f32, z: f32, seed: u64) -> (f32, f32) {
    let (x, y, z) = (clean(x), clean(y), clean(z));
    let (fx, fy, fz) = (x.floor(), y.floor(), z.floor());
    let (ix, iy, iz) = (fx as i64, fy as i64, fz as i64);
    let (mut f1, mut f2) = (f32::MAX, f32::MAX);
    for dz in -1..=1 {
        for dy in -1..=1 {
            for dx in -1..=1 {
                let h = hash(ix + dx, iy + dy, iz + dz, seed);
                let jitter = |shift: u32| ((h >> shift) & 0xFFFF) as f32 / 65_535.0;
                let px = (fx + dx as f32) + jitter(0);
                let py = (fy + dy as f32) + jitter(16);
                let pz = (fz + dz as f32) + jitter(32);
                let d = ((px - x).powi(2) + (py - y).powi(2) + (pz - z).powi(2)).sqrt();
                if d < f1 {
                    f2 = f1;
                    f1 = d;
                } else if d < f2 {
                    f2 = d;
                }
            }
        }
    }
    (f1.clamp(0.0, 1.0), f2.clamp(0.0, 1.0))
}

/// One octave of `kind`, in -1..1.
pub(crate) fn signed(kind: Kind, x: f32, y: f32, z: f32, seed: u64) -> f32 {
    match kind {
        Kind::Value => value_noise(x, y, z, seed) * 2.0 - 1.0,
        Kind::Gradient => gradient_noise(x, y, z, seed),
        Kind::Simplex => simplex_noise(x, y, z, seed),
        Kind::Cellular => cellular(x, y, z, seed).0 * 2.0 - 1.0,
        Kind::CellEdges => {
            let (f1, f2) = cellular(x, y, z, seed);
            ((f2 - f1) * 4.0).clamp(0.0, 1.0) * 2.0 - 1.0
        }
    }
}

/// The fractal sum of `spec` at a point, in 0..1.
pub(crate) fn sample(spec: &Spec, x: f32, y: f32, z: f32) -> f32 {
    let (mut sum, mut amp, mut freq, mut norm) = (0.0f32, 1.0f32, 1.0f32, 0.0f32);
    for o in 0..spec.octaves.clamp(1, MAX_OCTAVES) {
        let n = signed(spec.kind, x * freq, y * freq, z * freq, spec.seed.wrapping_add(o as u64 * 0x51));
        let v = match spec.layering {
            Layering::Fbm => n * 0.5 + 0.5,
            Layering::Ridged => {
                let r = 1.0 - n.abs();
                r * r
            }
            Layering::Turbulence => n.abs(),
        };
        sum += v * amp;
        norm += amp;
        amp *= spec.roughness;
        freq *= spec.lacunarity;
    }
    let v = if norm > 0.0 { sum / norm } else { 0.0 };
    if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(kind: Kind, layering: Layering) -> Spec {
        Spec { kind, layering, octaves: 4, roughness: 0.5, lacunarity: 2.0, seed: 3 }
    }

    const ALL: [Kind; 5] = [Kind::Value, Kind::Gradient, Kind::Simplex, Kind::Cellular, Kind::CellEdges];

    #[test]
    fn every_kind_stays_in_range_and_varies() {
        for kind in ALL {
            for layering in [Layering::Fbm, Layering::Ridged, Layering::Turbulence] {
                let s = spec(kind, layering);
                let (mut lo, mut hi) = (f32::MAX, f32::MIN);
                for k in 0..2000 {
                    let t = k as f32 * 0.173;
                    let v = sample(&s, t, t * 0.61 + 3.0, t * 0.29 - 1.0);
                    assert!((0.0..=1.0).contains(&v), "{kind:?} {layering:?} gave {v}");
                    lo = lo.min(v);
                    hi = hi.max(v);
                }
                assert!(hi - lo > 0.2, "{kind:?} {layering:?} barely varies: {lo}..{hi}");
            }
        }
    }

    #[test]
    fn noise_is_repeatable_and_seeded() {
        for kind in ALL {
            let a = spec(kind, Layering::Fbm);
            let b = Spec { seed: 99, ..a };
            assert_eq!(sample(&a, 1.3, 2.7, 0.4), sample(&a, 1.3, 2.7, 0.4));
            let differs = (0..50).any(|k| {
                let t = k as f32 * 0.37;
                (sample(&a, t, 0.5, 0.2) - sample(&b, t, 0.5, 0.2)).abs() > 1e-3
            });
            assert!(differs, "{kind:?} ignores its seed");
        }
    }

    #[test]
    fn smooth_kinds_are_continuous() {
        // a tiny step moves the value a tiny amount: no seams at cell borders
        for kind in [Kind::Value, Kind::Gradient, Kind::Simplex, Kind::Cellular] {
            let s = Spec { octaves: 1, ..spec(kind, Layering::Fbm) };
            for k in 0..400 {
                let x = k as f32 * 0.05 - 10.0;
                let d = (sample(&s, x, 0.31, 0.77) - sample(&s, x + 1e-3, 0.31, 0.77)).abs();
                assert!(d < 0.05, "{kind:?} jumps by {d} at {x}");
            }
        }
    }

    #[test]
    fn gradient_noise_is_zero_on_the_lattice() {
        for k in -5..5 {
            assert!(gradient_noise(k as f32, 2.0, -3.0, 7).abs() < 1e-6);
        }
    }

    #[test]
    fn hostile_coordinates_give_finite_values() {
        for kind in ALL {
            let s = spec(kind, Layering::Ridged);
            for v in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1.0e30, -1.0e30, f32::MIN_POSITIVE] {
                let n = sample(&s, v, v, v);
                assert!(n.is_finite() && (0.0..=1.0).contains(&n), "{kind:?} at {v}: {n}");
            }
        }
        let wild = Spec::new(f64::NAN, 1e9, f64::INFINITY, -5.0, f64::NAN, -1.0);
        assert!((1..=MAX_OCTAVES).contains(&wild.octaves));
        assert!(sample(&wild, 0.5, 0.5, 0.5).is_finite());
    }
}
