//! Splat effects: Splat Dissolve breaks a scene into drifting particles under wind, turbulence
//! and gravity, stopped by a ground plane, each splat leaving at its own moment; Splat
//! Cross-dissolve turns one scene into another, splat by splat. Both follow a 0..1 amount, so a
//! curve or the timeline plays them.

use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::{Cx, Family, NodeDef, Place, Processor, Setup, Splat, Splats, Value, ctl, input, pv, set};

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    let place = || Place { family: Family::Splat, workspace: Workspace::Splat, clock: Clock::Render };
    v.push(
        NodeDef::new(
            "splat.dissolve",
            "Splat Dissolve",
            place(),
            "Breaks splats into particles that drift away under wind, turbulence and gravity, stopped by a ground plane, as the amount rises.",
            dissolve,
        )
        .i("splats", K::Splat)
        .i("amount", K::Control)
        .o("splats", K::Splat)
        .p("amount", "Amount", 0.0, 0.0, 1.0)
        .p("spread", "Spread over the amount", 0.6, 0.0, 1.0)
        .p("wind_x", "Wind X", 1.0, -10.0, 10.0)
        .p("wind_y", "Wind Y", 0.5, -10.0, 10.0)
        .p("wind_z", "Wind Z", 0.0, -10.0, 10.0)
        .p("turbulence", "Turbulence", 0.5, 0.0, 10.0)
        .p("gravity", "Gravity", 0.0, -10.0, 10.0)
        .p("ground", "Ground height", -10.0, -100.0, 100.0)
        .p("shrink", "Shrink", 0.7, 0.0, 1.0),
    );
    v.push(
        NodeDef::new(
            "splat.cross",
            "Splat Cross-dissolve",
            place(),
            "Turns scene A into scene B splat by splat, each fading and growing at its own moment.",
            cross,
        )
        .i("a", K::Splat)
        .i("b", K::Splat)
        .i("mix", K::Control)
        .o("splats", K::Splat)
        .p("mix", "Mix (A to B)", 0.0, 0.0, 1.0)
        .p("softness", "Softness", 0.2, 0.01, 1.0),
    );
}

/// A repeatable 0..1 number for splat `k`.
fn hash(k: usize, salt: u64) -> f32 {
    let mut h = (k as u64 ^ salt).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    h ^= h >> 31;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 29;
    (h >> 40) as f32 / (1u64 << 24) as f32
}

/// A smooth, repeatable flow direction at `p` (sums of sines; zero mean).
fn swirl(p: [f32; 3], t: f32) -> [f32; 3] {
    [
        (p[1] * 1.7 + t * 2.1).sin() + (p[2] * 2.3 - t).cos() * 0.5,
        (p[2] * 1.9 + t * 1.3).sin() + (p[0] * 2.9 + t).cos() * 0.5,
        (p[0] * 1.5 - t * 1.7).sin() + (p[1] * 2.1 + t).cos() * 0.5,
    ]
}

fn finite3(p: [f32; 3]) -> [f32; 3] {
    p.map(|v| if v.is_finite() { v.clamp(-1.0e6, 1.0e6) } else { 0.0 })
}

struct Dissolve;

fn dissolve(_: &Setup) -> Box<dyn Processor> {
    Box::new(Dissolve)
}

impl Processor for Dissolve {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(src) = input(i, 0).splats() else {
            set(o, 0, Value::Splat(Arc::new(Splats::default())));
            return;
        };
        let amount = ctl(i, 1, pv(p, 0)).clamp(0.0, 1.0) as f32;
        let spread = pv(p, 1).clamp(0.0, 1.0) as f32;
        let wind = [pv(p, 2) as f32, pv(p, 3) as f32, pv(p, 4) as f32];
        let (turb, gravity, ground, shrink) = (pv(p, 5) as f32, pv(p, 6) as f32, pv(p, 7) as f32, pv(p, 8).clamp(0.0, 1.0) as f32);
        let mut out = Splats { items: Vec::with_capacity(src.items.len()) };
        for (k, s) in src.items.iter().enumerate() {
            // each splat leaves at its own moment within the spread, then flies for the rest
            let start = hash(k, 1) * spread;
            let t = ((amount - start) / (1.0 - start).max(1.0e-3)).clamp(0.0, 1.0);
            let mut n = *s;
            if t > 0.0 {
                let sw = swirl(s.pos, t * 3.0);
                let mut pos = [0.0; 3];
                for (a, ((base, w), q)) in pos.iter_mut().zip(s.pos.iter().zip(wind).zip(sw)) {
                    *a = base + (w * t + turb * q * t * t) * (0.5 + hash(k, 2));
                }
                pos[1] -= 0.5 * gravity * t * t;
                // the ground stops what falls on it
                if s.pos[1] >= ground {
                    pos[1] = pos[1].max(ground);
                }
                n.pos = finite3(pos);
                let keep = 1.0 - shrink * t;
                n.scale = s.scale.map(|v| v * keep);
                n.opacity = s.opacity * (1.0 - t);
            }
            if n.opacity > 0.0 {
                out.items.push(n);
            }
        }
        set(o, 0, Value::Splat(Arc::new(out)));
    }
}

struct Cross;

fn cross(_: &Setup) -> Box<dyn Processor> {
    Box::new(Cross)
}

/// How far splat `k` has gone at `mix`, 0..1, with its own moment in the softness band.
fn phase(k: usize, salt: u64, mix: f32, soft: f32) -> f32 {
    let at = hash(k, salt) * (1.0 - soft);
    ((mix - at) / soft).clamp(0.0, 1.0)
}

fn faded(s: &Splat, w: f32) -> Splat {
    let mut n = *s;
    n.opacity = s.opacity * w;
    n.scale = s.scale.map(|v| v * (0.3 + 0.7 * w));
    n
}

impl Processor for Cross {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let mix = ctl(i, 2, pv(p, 0)).clamp(0.0, 1.0) as f32;
        let soft = pv(p, 1).clamp(0.01, 1.0) as f32;
        let empty = Arc::new(Splats::default());
        let (a, b) = (input(i, 0).splats().unwrap_or(&empty), input(i, 1).splats().unwrap_or(&empty));
        let mut out = Splats { items: Vec::with_capacity((a.items.len() + b.items.len()).min(crate::value::MAX_SPLATS)) };
        for (k, s) in a.items.iter().enumerate() {
            let w = 1.0 - phase(k, 3, mix, soft);
            if w > 0.0 && out.items.len() < crate::value::MAX_SPLATS {
                out.items.push(faded(s, w));
            }
        }
        for (k, s) in b.items.iter().enumerate() {
            let w = phase(k, 4, mix, soft);
            if w > 0.0 && out.items.len() < crate::value::MAX_SPLATS {
                out.items.push(faded(s, w));
            }
        }
        set(o, 0, Value::Splat(Arc::new(out)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cloud(n: usize, y: f32) -> Value {
        let s = Splat { pos: [0.0, y, 0.0], scale: [0.1; 3], rot: [1.0, 0.0, 0.0, 0.0], color: [1.0; 3], opacity: 1.0 };
        Value::Splat(Arc::new(Splats { items: (0..n).map(|k| Splat { pos: [k as f32 * 0.01, y, 0.0], ..s }).collect() }))
    }

    fn run(kind: &str, params: &[(&str, f64)], ins: &[&Value]) -> Arc<Splats> {
        let d = crate::def(kind).unwrap();
        let map = params.iter().map(|(k, v)| (k.to_string(), *v)).collect();
        let mut node = d.make(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        let mut o = vec![Value::None];
        node.process(&Cx::at(0.0, 1.0 / 60.0, 0), &d.resolve(&map), ins, &mut o);
        o[0].splats().unwrap().clone()
    }

    #[test]
    fn a_dissolve_starts_whole_drifts_with_the_wind_and_ends_empty() {
        let c = cloud(200, 0.0);
        assert_eq!(*run("splat.dissolve", &[], &[&c]), **c.splats().unwrap());
        let mid = run("splat.dissolve", &[("amount", 0.5), ("turbulence", 0.0)], &[&c]);
        let mean_x = |s: &Splats| s.items.iter().map(|s| s.pos[0]).sum::<f32>() / s.items.len() as f32;
        assert!(mean_x(&mid) > mean_x(c.splats().unwrap()) + 0.1);
        assert!(run("splat.dissolve", &[("amount", 1.0)], &[&c]).items.is_empty());
        // falling splats come to rest on the ground
        let fall = run("splat.dissolve", &[("amount", 0.9), ("gravity", 10.0), ("ground", -0.5), ("wind_y", 0.0), ("turbulence", 0.0)], &[&c]);
        assert!(fall.items.iter().all(|s| s.pos[1] >= -0.5));
    }

    #[test]
    fn a_cross_dissolve_hands_scene_a_over_to_scene_b() {
        let (a, b) = (cloud(100, 0.0), cloud(50, 5.0));
        let start = run("splat.cross", &[("mix", 0.0)], &[&a, &b]);
        assert!(start.items.iter().all(|s| s.pos[1] == 0.0) && start.items.len() == 100);
        let end = run("splat.cross", &[("mix", 1.0)], &[&a, &b]);
        assert!(end.items.iter().all(|s| s.pos[1] == 5.0) && end.items.len() == 50);
        let mid = run("splat.cross", &[("mix", 0.5)], &[&a, &b]);
        assert!(mid.items.iter().any(|s| s.pos[1] == 0.0) && mid.items.iter().any(|s| s.pos[1] == 5.0));
    }
}
