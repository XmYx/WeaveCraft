//! Physics nodes on the fixed 120 Hz physics clock: a bouncing body that reports its contacts as
//! events (the first link in the Live → Foley flow) and a particle emitter that outputs points.

use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::{Cx, Event, Family, NodeDef, Place, Points, Processor, Rng, Setup, Value, ctl, pv, set};

const fn place() -> Place {
    Place { family: Family::Physics, workspace: Workspace::Live, clock: Clock::Physics }
}

/// The most particles one emitter keeps alive.
const MAX_PARTICLES: usize = 20_000;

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
        NodeDef::new("physics.particles", "Particles", place(), "Emits particles that fly, fall and fade.", particles)
            .i("rate", K::Control)
            .o("points", K::Geometry)
            .p("rate", "Rate (per s)", 400.0, 0.0, 20_000.0)
            .p("speed", "Speed", 2.0, 0.0, 100.0)
            .p("spread", "Spread", 0.4, 0.0, 1.0)
            .p("gravity", "Gravity", 2.0, -50.0, 50.0)
            .p("life", "Life (s)", 2.0, 0.05, 30.0),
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

impl Processor for Particles {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let rate = ctl(i, 0, pv(p, 0)).clamp(0.0, 20_000.0);
        let (speed, spread, gravity, life) = (pv(p, 1) as f32, pv(p, 2) as f32, pv(p, 3) as f32, pv(p, 4) as f32);
        let dt = cx.dt.clamp(0.0, 0.1) as f32;
        self.owed = (self.owed + rate * f64::from(dt)).min(MAX_PARTICLES as f64);
        while self.owed >= 1.0 && self.list.len() < MAX_PARTICLES {
            self.owed -= 1.0;
            let d = [self.rng.signed() as f32 * spread, 1.0, self.rng.signed() as f32 * spread];
            let n = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1e-6);
            let s = speed * (0.7 + 0.3 * self.rng.unit() as f32);
            self.list.push(Particle { pos: [0.0, -1.0, 0.0], vel: d.map(|c| c / n * s), age: 0.0 });
        }
        for q in self.list.iter_mut() {
            q.vel[1] -= gravity * dt;
            for (x, v) in q.pos.iter_mut().zip(q.vel) {
                *x += v * dt;
            }
            q.age += dt;
        }
        self.list.retain(|q| q.age < life && q.pos.iter().all(|v| v.is_finite()));
        let pts = Points {
            pos: self.list.iter().map(|q| q.pos).collect(),
            color: self
                .list
                .iter()
                .map(|q| {
                    let t = (q.age / life).clamp(0.0, 1.0);
                    let f = 1.0 - t;
                    [f, 0.4 + 0.5 * f, 0.2 + 0.8 * t * f, f]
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
