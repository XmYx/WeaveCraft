//! Physics nodes on the fixed 120 Hz physics clock: a bouncing body that reports its contacts as
//! events (the first link in the Live → Foley flow) and a particle emitter that outputs points.

use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::{Cx, Event, Family, NodeDef, Place, Points, Processor, Rng, Setup, Value, count, ctl, input, pv, set};

const fn place() -> Place {
    Place { family: Family::Physics, workspace: Workspace::Live, clock: Clock::Physics }
}

/// The most particles one emitter keeps alive.
const MAX_PARTICLES: usize = 20_000;
const EMITTERS: &[&str] = &["Point", "Line", "Disc", "Sphere", "Input points"];

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "physics.bounce",
            "Bouncing Ball",
            place(),
            "A ball dropped under gravity; each landing is a contact event whose value is the impact speed (0..1).",
            bounce,
        )
        .o("height", K::Control)
        .o("contact", K::Events)
        .p("height", "Drop height (m)", 1.5, 0.01, 100.0)
        .p("gravity", "Gravity (m/s²)", 9.81, 0.1, 100.0)
        .p("restitution", "Bounciness", 0.7, 0.0, 0.99)
        .c("again", "Drop again", 1, &["Off", "On"]),
    );
    v.push(
        NodeDef::new(
            "physics.particles",
            "Particles",
            place(),
            "Emits particles from a point, a line, a disc, a sphere or input points, steadily or in bursts; gravity, wind, drag, turbulence and an attractor move them, and they change colour and fade over their life.",
            particles,
        )
        .i("rate", K::Control)
        .i("burst", K::Events)
        .i("emitter", K::Geometry)
        .o("points", K::Geometry)
        .p("rate", "Rate (per s)", 400.0, 0.0, 20_000.0)
        .p("speed", "Speed", 2.0, 0.0, 100.0)
        .p("spread", "Spread", 0.4, 0.0, 1.0)
        .p("gravity", "Gravity", 2.0, -50.0, 50.0)
        .p("life", "Life (s)", 2.0, 0.05, 30.0)
        .c("shape", "Emitter", 0, EMITTERS)
        .p("size", "Emitter size", 0.5, 0.0, 100.0)
        .p("wind_x", "Wind X", 0.0, -50.0, 50.0)
        .p("wind_z", "Wind Z", 0.0, -50.0, 50.0)
        .p("drag", "Drag", 0.0, 0.0, 20.0)
        .p("turbulence", "Turbulence", 0.0, 0.0, 50.0)
        .plog("turb_scale", "Turbulence scale", 1.0, 0.01, 100.0)
        .p("attract", "Attractor pull", 0.0, -100.0, 100.0)
        .p("ax", "Attractor X", 0.0, -100.0, 100.0)
        .p("ay", "Attractor Y", 0.5, -100.0, 100.0)
        .p("az", "Attractor Z", 0.0, -100.0, 100.0)
        .p("burst", "Burst count", 200.0, 0.0, 20_000.0)
        .c("colours", "Colour", 0, &["Fire", "From and to"])
        .p("r0", "Start red", 1.0, 0.0, 1.0)
        .p("g0", "Start green", 0.9, 0.0, 1.0)
        .p("b0", "Start blue", 0.4, 0.0, 1.0)
        .p("r1", "End red", 0.2, 0.0, 1.0)
        .p("g1", "End green", 0.3, 0.0, 1.0)
        .p("b1", "End blue", 1.0, 0.0, 1.0),
    );
}

struct Bounce {
    y: f64,
    vy: f64,
    started: bool,
}

fn bounce(_: &Setup) -> Box<dyn Processor> {
    Box::new(Bounce { y: 0.0, vy: 0.0, started: false })
}

impl Processor for Bounce {
    fn process(&mut self, cx: &Cx, p: &[f64], _: &[&Value], o: &mut [Value]) {
        let (h, g, e, again) = (pv(p, 0), pv(p, 1), pv(p, 2), pv(p, 3) >= 0.5);
        if !self.started {
            self.started = true;
            self.y = h;
            self.vy = 0.0;
        }
        let dt = cx.dt.clamp(0.0, 0.1);
        self.vy -= g * dt;
        self.y += self.vy * dt;
        let mut events = Vec::new();
        if self.y <= 0.0 && self.vy < 0.0 {
            let full = (2.0 * g * h).sqrt().max(1e-6);
            let speed = -self.vy;
            events.push(Event { at: cx.time + dt, value: (speed / full).clamp(0.0, 1.0) });
            self.y = 0.0;
            self.vy = speed * e;
            if self.vy < full * 0.08 {
                self.vy = 0.0;
                if again {
                    self.y = h;
                }
            }
        }
        if !self.y.is_finite() || !self.vy.is_finite() {
            self.y = h;
            self.vy = 0.0;
        }
        set(o, 0, Value::Control(self.y.max(0.0)));
        set(o, 1, Value::Events(events));
    }
}

#[derive(Clone, Copy)]
struct Particle {
    pos: [f32; 3],
    vel: [f32; 3],
    age: f32,
}

struct Particles {
    list: Vec<Particle>,
    owed: f64,
    rng: Rng,
}

fn particles(s: &Setup) -> Box<dyn Processor> {
    Box::new(Particles { list: Vec::new(), owed: 0.0, rng: Rng::new(s.seed ^ 0x9a7) })
}

impl Particles {
    /// Where a new particle starts: on the emitter of `shape` and `size` around (0, -1, 0), or on
    /// one of the `emitter` points.
    fn start(&mut self, shape: usize, size: f32, emitter: Option<&Points>) -> [f32; 3] {
        let r = |rng: &mut Rng| rng.signed() as f32;
        let base = [0.0, -1.0, 0.0];
        match shape {
            1 => [r(&mut self.rng) * size, -1.0, 0.0],
            2 => {
                let (a, d) = (self.rng.unit() as f32 * std::f32::consts::TAU, (self.rng.unit() as f32).sqrt() * size);
                [a.cos() * d, -1.0, a.sin() * d]
            }
            3 => {
                // a point on the sphere's surface: a normalised random direction
                let mut d = [r(&mut self.rng), r(&mut self.rng), r(&mut self.rng)];
                let n = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1e-6);
                d = d.map(|c| c / n * size);
                [d[0], d[1] - 1.0, d[2]]
            }
            4 => match emitter.filter(|e| !e.pos.is_empty()) {
                Some(e) => {
                    let k = (self.rng.next_u64() % e.pos.len() as u64) as usize;
                    e.pos.get(k).copied().unwrap_or(base)
                }
                None => base,
            },
            _ => base,
        }
    }
}

impl Processor for Particles {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let rate = ctl(i, 0, pv(p, 0)).clamp(0.0, 20_000.0);
        let (speed, spread, gravity, life) = (pv(p, 1) as f32, pv(p, 2) as f32, pv(p, 3) as f32, pv(p, 4) as f32);
        let shape = count(pv(p, 5), EMITTERS.len() - 1);
        let size = pv(p, 6).clamp(0.0, 100.0) as f32;
        let wind = [pv(p, 7) as f32, 0.0, pv(p, 8) as f32];
        let drag = pv(p, 9).clamp(0.0, 20.0) as f32;
        let turbulence = pv(p, 10).clamp(0.0, 50.0) as f32;
        let turb_scale = pv(p, 11).clamp(0.01, 100.0) as f32;
        let pull = pv(p, 12).clamp(-100.0, 100.0) as f32;
        let at = [pv(p, 13) as f32, pv(p, 14) as f32, pv(p, 15) as f32];
        let dt = cx.dt.clamp(0.0, 0.1) as f32;
        let time = if cx.time.is_finite() { (cx.time % 4096.0) as f32 } else { 0.0 };
        self.owed = (self.owed + rate * f64::from(dt)).min(MAX_PARTICLES as f64);
        if input(i, 1).events().iter().any(crate::control::is_trigger) {
            self.owed = (self.owed + pv(p, 16).clamp(0.0, 20_000.0)).min(MAX_PARTICLES as f64);
        }
        let emitter = input(i, 2).geometry().map(Arc::clone);
        while self.owed >= 1.0 && self.list.len() < MAX_PARTICLES {
            self.owed -= 1.0;
            let d = [self.rng.signed() as f32 * spread, 1.0, self.rng.signed() as f32 * spread];
            let n = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1e-6);
            let s = speed * (0.7 + 0.3 * self.rng.unit() as f32);
            let pos = self.start(shape, size, emitter.as_deref());
            self.list.push(Particle { pos, vel: d.map(|c| c / n * s), age: 0.0 });
        }
        let flow = crate::noise::Spec::new(1.0, 0.0, 2.0, 0.5, 2.0, 7.0);
        let keep = (1.0 - drag * dt).max(0.0);
        for q in self.list.iter_mut() {
            let mut force = [wind[0], wind[1] - gravity, wind[2]];
            if turbulence > 0.0 {
                // three samples of one noise field, far apart, as a force in x, y and z
                let c = q.pos.map(|v| v * turb_scale);
                for (axis, f) in force.iter_mut().enumerate() {
                    let off = axis as f32 * 31.7;
                    *f += turbulence * (crate::noise::sample(&flow, c[0] + off, c[1] - off, c[2] + time * 0.5) * 2.0 - 1.0);
                }
            }
            if pull != 0.0 {
                let d = [at[0] - q.pos[0], at[1] - q.pos[1], at[2] - q.pos[2]];
                let n = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(0.05);
                for (f, c) in force.iter_mut().zip(d) {
                    *f += pull * c / n;
                }
            }
            for (v, f) in q.vel.iter_mut().zip(force) {
                *v = (*v + f * dt) * keep;
            }
            for (x, v) in q.pos.iter_mut().zip(q.vel) {
                *x += v * dt;
            }
            q.age += dt;
        }
        self.list.retain(|q| q.age < life && q.pos.iter().all(|v| v.is_finite() && v.abs() < 1.0e6));
        let from_to = pv(p, 17) >= 0.5;
        let start = [pv(p, 18) as f32, pv(p, 19) as f32, pv(p, 20) as f32];
        let end = [pv(p, 21) as f32, pv(p, 22) as f32, pv(p, 23) as f32];
        let pts = Points {
            pos: self.list.iter().map(|q| q.pos).collect(),
            color: self
                .list
                .iter()
                .map(|q| {
                    let t = (q.age / life).clamp(0.0, 1.0);
                    let f = 1.0 - t;
                    if from_to {
                        let mix = |a: f32, b: f32| a + (b - a) * t;
                        [mix(start[0], end[0]), mix(start[1], end[1]), mix(start[2], end[2]), f]
                    } else {
                        [f, 0.4 + 0.5 * f, 0.2 + 0.8 * t * f, f]
                    }
                })
                .collect(),
            attrs: vec![crate::value::Attr { name: "age".into(), values: self.list.iter().map(|q| q.age).collect() }],
        };
        set(o, 0, Value::Geometry(Arc::new(pts)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dropped_ball_lands_on_time_and_bounces_lower() {
        let mut b = bounce(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 0 });
        let mut contacts = Vec::new();
        for k in 0..240 {
            let mut o = vec![Value::None, Value::None];
            b.process(&Cx::at(f64::from(k) / 120.0, 1.0 / 120.0, 0), &[1.0, 9.81, 0.5, 0.0], &[], &mut o);
            contacts.extend(o[1].events().iter().copied());
        }
        // t = sqrt(2h/g) ≈ 0.45 s
        let first = contacts.first().copied().unwrap();
        assert!((first.at - 0.45).abs() < 0.03, "{first:?}");
        assert!(first.value > 0.9);
        assert!(contacts.get(1).is_some_and(|c| c.value < first.value));
    }

    /// Particles with `set` over the defaults, run `ticks` physics ticks; `inputs` per tick.
    fn swarm(set: &[(&str, f64)], ticks: u32, inputs: impl Fn(u32) -> Vec<Value>) -> Points {
        let d = crate::def("physics.particles").unwrap();
        let params = d.resolve(&set.iter().map(|(k, v)| (k.to_string(), *v)).collect());
        let mut p = particles(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 0 });
        let mut o = vec![Value::None];
        for k in 0..ticks {
            let ins = inputs(k);
            let refs: Vec<&Value> = ins.iter().collect();
            p.process(&Cx::at(f64::from(k) / 120.0, 1.0 / 120.0, 0), &params, &refs, &mut o);
        }
        o[0].geometry().map(|g| Points::clone(g)).unwrap_or_default()
    }

    fn centre(p: &Points) -> [f32; 3] {
        let n = p.pos.len().max(1) as f32;
        let s = p.pos.iter().fold([0.0f32; 3], |a, q| [a[0] + q[0], a[1] + q[1], a[2] + q[2]]);
        s.map(|c| c / n)
    }

    #[test]
    fn emitter_shapes_spread_the_birth_places() {
        let birth = |shape: f64| swarm(&[("shape", shape), ("speed", 0.0), ("gravity", 0.0), ("size", 1.0)], 30, |_| vec![]);
        let point = birth(0.0);
        assert!(point.pos.iter().all(|q| q[0] == 0.0 && q[2] == 0.0), "a point emitter");
        let line = birth(1.0);
        assert!(line.pos.iter().all(|q| q[2] == 0.0) && line.pos.iter().any(|q| q[0].abs() > 0.5), "a line along x");
        let disc = birth(2.0);
        assert!(disc.pos.iter().all(|q| (q[0] * q[0] + q[2] * q[2]).sqrt() <= 1.0 + 1e-4 && (q[1] + 1.0).abs() < 1e-4));
        let sphere = birth(3.0);
        assert!(sphere.pos.iter().all(|q| ((q[0] * q[0] + (q[1] + 1.0).powi(2) + q[2] * q[2]).sqrt() - 1.0).abs() < 1e-3), "on the sphere");
        let pts = Value::Geometry(Arc::new(Points { pos: vec![[5.0, 5.0, 5.0]], color: vec![[1.0; 4]] }));
        let from = swarm(&[("shape", 4.0), ("speed", 0.0), ("gravity", 0.0)], 30, |_| vec![Value::None, Value::None, pts.clone()]);
        assert!(!from.pos.is_empty() && from.pos.iter().all(|q| *q == [5.0, 5.0, 5.0]), "born on the input points");
    }

    #[test]
    fn forces_move_the_swarm() {
        let calm = swarm(&[("gravity", 0.0)], 120, |_| vec![]);
        let windy = swarm(&[("gravity", 0.0), ("wind_x", 5.0)], 120, |_| vec![]);
        assert!(centre(&windy)[0] > centre(&calm)[0] + 0.5, "wind pushes along x");
        let dragged = swarm(&[("gravity", 0.0), ("drag", 5.0)], 120, |_| vec![]);
        assert!(centre(&dragged)[1] < centre(&calm)[1], "drag slows them");
        let pulled = swarm(&[("gravity", 0.0), ("speed", 0.0), ("attract", 20.0), ("ax", 3.0), ("ay", -1.0)], 60, |_| vec![]);
        assert!(centre(&pulled)[0] > 0.5, "the attractor draws them in");
        let stirred = swarm(&[("gravity", 0.0), ("speed", 0.0), ("turbulence", 10.0)], 60, |_| vec![]);
        assert!(stirred.pos.iter().any(|q| q[0].abs() > 0.05), "turbulence scatters them");
    }

    #[test]
    fn bursts_add_particles_and_colours_run_from_start_to_end() {
        let hit = Value::Events(vec![Event { at: 0.0, value: 1.0 }]);
        let burst = swarm(&[("rate", 0.0), ("burst", 300.0)], 10, |k| vec![Value::None, if k == 0 { hit.clone() } else { Value::None }]);
        assert_eq!(burst.pos.len(), 300);
        let quiet = swarm(&[("rate", 0.0)], 10, |_| vec![]);
        assert!(quiet.pos.is_empty());
        let cols = swarm(&[("colours", 1.0), ("rate", 200.0), ("life", 1.0)], 110, |_| vec![]);
        // the youngest are near the start colour, the oldest near the end colour
        let (young, old) = (cols.color.last().copied().unwrap(), cols.color.first().copied().unwrap());
        assert!(young[0] > old[0] && young[2] < old[2], "{young:?} {old:?}");
        let huge = swarm(&[("rate", 0.0), ("burst", 20_000.0)], 3, |_| vec![Value::None, hit.clone()]);
        assert!(huge.pos.len() <= MAX_PARTICLES, "bursts stay within the limit");
    }

    #[test]
    fn particles_are_emitted_and_expire() {
        let mut p = particles(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 0 });
        let mut o = vec![Value::None];
        for k in 0..120 {
            p.process(&Cx::at(f64::from(k) / 120.0, 1.0 / 120.0, 0), &[100.0, 1.0, 0.3, 1.0, 0.5], &[], &mut o);
        }
        let n = o[0].geometry().map_or(0, |g| g.pos.len());
        assert!((40..=60).contains(&n), "{n}");
    }
}
