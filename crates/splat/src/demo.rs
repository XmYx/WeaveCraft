//! A small procedural scene for trying the viewer without a file: a glossy knot of ribbon, a
//! round ground and four pillars, all original and deterministic. The knot carries first-band
//! spherical harmonics so its colour shifts as the camera moves.

use weavecraft_splat_format::{Cloud, normalize};

use crate::scene::{Object, Scene};

/// A tiny deterministic generator (no dependency, same scene every run).
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 40) as f32) / (1u64 << 24) as f32
    }

    fn signed(&mut self) -> f32 {
        self.next() * 2.0 - 1.0
    }
}

/// A colour around the hue wheel.
fn hue(t: f32) -> [f32; 3] {
    let t = t.rem_euclid(1.0) * 6.0;
    let f = |k: f32| ((t + k).rem_euclid(6.0) - 3.0).abs().clamp(1.0, 2.0) - 1.0;
    [f(0.0), f(4.0), f(2.0)]
}

/// DC coefficient for a linear colour.
fn dc(c: [f32; 3]) -> [f32; 3] {
    c.map(|v| (v - 0.5) / weavecraft_splat_format::SH_C0)
}

/// The sample cloud with about `n` splats on the knot (the ground and pillars come on top).
pub fn cloud(n: usize) -> Cloud {
    let n = n.clamp(100, 200_000);
    let mut r = Lcg(0x5eed_1234);
    let mut c = Cloud::new(1);
    // a (2,3) torus knot, as a ribbon of splats
    for k in 0..n {
        let t = k as f32 / n as f32 * std::f32::consts::TAU * 2.0;
        let (p, q) = (2.0, 3.0);
        let radius = 1.0 + 0.4 * (q * t / p).cos();
        let centre = [radius * t.cos(), 0.9 + 0.4 * (q * t / p).sin(), radius * t.sin()];
        let spread = 0.07 + 0.03 * r.next();
        let pos = [centre[0] + spread * r.signed(), centre[1] + spread * r.signed(), centre[2] + spread * r.signed()];
        let col = hue(t / (std::f32::consts::TAU * 2.0) + 0.05);
        let size = 0.022 + 0.012 * r.next();
        // the first band tints the splat by the direction it is seen from: a soft sheen
        let sheen = [0.25, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.2];
        c.push(pos, [size * 1.6, size, size], normalize([r.signed(), r.signed(), r.signed(), r.signed()]), 0.85, dc(col), &sheen);
    }
    // a round ground that fades to the edge
    let ground = (n / 3).max(60);
    for _ in 0..ground {
        let a = r.next() * std::f32::consts::TAU;
        let d = 2.6 * r.next().sqrt();
        let pos = [d * a.cos(), 0.01 * r.signed(), d * a.sin()];
        let shade = 0.28 + 0.08 * (d * 4.0).sin().abs() + 0.05 * r.next();
        let size = 0.05 + 0.03 * r.next();
        c.push(pos, [size, size * 0.15, size], [1.0, 0.0, 0.0, 0.0], (1.0 - d / 2.8).clamp(0.2, 0.95), dc([shade, shade * 1.05, shade * 1.2]), &[]);
    }
    // four pillars
    let per = (n / 40).max(20);
    for (i, (x, z)) in [(-2.0f32, -2.0f32), (2.0, -2.0), (2.0, 2.0), (-2.0, 2.0)].into_iter().enumerate() {
        for k in 0..per {
            let y = 1.6 * k as f32 / per as f32;
            let a = r.next() * std::f32::consts::TAU;
            let pos = [x + 0.12 * a.cos(), y, z + 0.12 * a.sin()];
            let col = hue(0.1 + 0.2 * i as f32 + 0.1 * y);
            c.push(pos, [0.03; 3], [1.0, 0.0, 0.0, 0.0], 0.9, dc(col.map(|v| 0.35 + 0.5 * v)), &[]);
        }
    }
    c
}

/// The sample scene: one object.
pub fn scene() -> Scene {
    let mut s = Scene::default();
    s.objects.push(std::sync::Arc::new(Object::new("Sample", cloud(9000))));
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sample_is_deterministic_finite_and_sizeable() {
        let (a, b) = (cloud(2000), cloud(2000));
        assert_eq!(a, b);
        assert!(a.len() > 2800 && a.len() < 3200, "{}", a.len());
        assert!(a.pos.iter().flatten().all(|v| v.is_finite()));
        assert!(a.opacity.iter().all(|v| (0.0..=1.0).contains(v)));
        assert!(scene().object(0).unwrap().len() > 9000);
    }
}
