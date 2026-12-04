//! Head tracking from six landmark tracks (nose tip, chin, outer eye corners, mouth corners):
//! the head's pose against a generic head and a head mesh that deforms with the landmarks.
//! The landmarks come from any tracker; an AI face detector plugs in through
//! `weavecraft_vision::face::FaceDetector` when one is installed.

use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};
use weavecraft_vision::camera::{Intrinsics, Pose};
use weavecraft_vision::face::{HeadMesh, LANDMARKS, head_pose};

use crate::vis::pixels;
use crate::{Cx, Family, NodeDef, Place, Points, Processor, Setup, Value, input, pv, set};

const fn place() -> Place {
    Place { family: Family::Track, workspace: Workspace::Track, clock: Clock::Render }
}

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new("track.head", "Head Tracker", place(), "Solves a head's position and turn from six landmark tracks (ids 0-5: nose tip, chin, eye corners, mouth corners) and deforms a head mesh to follow them.", head)
            .i("landmarks", K::Track)
            .o("mesh", K::Geometry)
            .o("x", K::Control)
            .o("y", K::Control)
            .o("z", K::Control)
            .o("yaw", K::Control)
            .p("fov", "Field of view (°)", 50.0, 5.0, 150.0)
            .p("width", "Frame width (px)", 1920.0, 16.0, 16384.0)
            .p("height", "Frame height (px)", 1080.0, 16.0, 16384.0),
    );
}

struct Head {
    pose: Option<Pose>,
    mesh: HeadMesh,
}

fn head(_: &Setup) -> Box<dyn Processor> {
    Box::new(Head { pose: None, mesh: HeadMesh::generic(10, 16) })
}

impl Processor for Head {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let Some(t) = input(i, 0).track() else { return };
        let (w, h) = (pv(p, 1).max(16.0), pv(p, 2).max(16.0));
        let k = Intrinsics::pinhole(w, h, w * 0.5 / (pv(p, 0).clamp(5.0, 150.0).to_radians() * 0.5).tan());
        let px = pixels(t, w as usize, h as usize);
        let mut lm = vec![(f64::NAN, f64::NAN); LANDMARKS];
        for (id, x, y, s) in px {
            if s > 0.0
                && let Some(slot) = lm.get_mut(id as usize)
            {
                *slot = (x, y);
            }
        }
        self.pose = head_pose(&lm, &k, self.pose);
        let Some(pose) = self.pose else { return };
        self.mesh.follow(&lm, &k, &pose, 0.025);
        let cam = self.mesh.posed(&pose);
        let pts = Points { pos: cam.iter().map(|v| [v.x as f32, v.y as f32, v.z as f32]).collect(), color: vec![[0.9, 0.75, 0.65, 1.0]; cam.len()] };
        set(o, 0, Value::Geometry(Arc::new(pts)));
        let c = pose.t;
        let fwd = pose.r.column(2);
        for (slot, v) in [(1, c.x), (2, c.y), (3, c.z), (4, fwd.x.atan2(-fwd.z).to_degrees())] {
            set(o, slot, Value::Control(v));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TrackPoint, Tracks};
    use nalgebra::Vector3;
    use weavecraft_vision::face::HEAD;

    #[test]
    fn six_landmarks_give_a_head_pose() {
        let k = Intrinsics::pinhole(1920.0, 1080.0, 1920.0 * 0.5 / (50f64.to_radians() * 0.5).tan());
        let truth = Pose::from_axis_angle(Vector3::new(0.0, 0.3, 0.0), Vector3::new(0.05, 0.0, 1.0));
        let points = HEAD.iter().enumerate().map(|(id, h)| {
            let (u, v) = k.project(&truth.apply(&Vector3::new(h[0], h[1], h[2]))).unwrap();
            TrackPoint { id: id as u32, x: ((u + 0.5) / 1920.0) as f32, y: ((v + 0.5) / 1080.0) as f32, score: 1.0 }
        });
        let t = Value::Track(Arc::new(Tracks { points: points.collect() }));
        let mut o = vec![Value::None; 5];
        let p = crate::def("track.head").unwrap().resolve(&Default::default());
        head(&Setup { sample_rate: 48_000.0, frame_rate: 30.0, seed: 0 }).process(&Cx::at(0.0, 0.03, 0), &p, &[&t], &mut o);
        assert!((o[3].control().unwrap() - 1.0).abs() < 0.01, "{:?}", o[3]);
        assert!(o[0].geometry().is_some_and(|g| g.pos.len() > 100));
    }
}
