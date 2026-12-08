//! Face and head tracking: detected faces become tracked layers with a solved head pose, and a
//! generic head mesh deforms to follow the landmarks.
//!
//! Detection and landmarks come from a [`FaceDetector`]; the learned one runs on the shared
//! model runtime and is plugged in from above this layer. Everything after detection is here:
//! the head pose from six landmarks against a generic head ([`head_pose`], robust resection),
//! frame-to-frame association of faces into layers ([`HeadTracker`]), and a low-polygon head
//! mesh whose vertices follow the landmark residuals by radial-basis interpolation
//! ([`HeadMesh`]), or, when a landmark network gives the face's whole surface, those points
//! placed in camera space by the pose ([`surface_in_camera`]). The generic head is our own rough
//! average in metres, not a scanned model.

use nalgebra::{Vector2, Vector3};

use crate::camera::{Intrinsics, Pose};
use crate::geom::refine_pose;
use crate::image::Rgba;

/// The landmarks used, in order: nose tip, chin, left eye outer corner, right eye outer corner,
/// left mouth corner, right mouth corner (left and right as seen in the picture).
pub const LANDMARKS: usize = 6;

/// The generic head's landmark positions in metres (head space: +X to the picture's right,
/// +Y down, the face looking down −Z towards the camera).
pub const HEAD: [[f64; 3]; LANDMARKS] =
    [[0.0, 0.0, -0.095], [0.0, 0.075, -0.07], [-0.045, -0.035, -0.06], [0.045, -0.035, -0.06], [-0.026, 0.035, -0.075], [0.026, 0.035, -0.075]];

/// One detected face.
#[derive(Clone, Debug, PartialEq)]
pub struct Face {
    /// `(x0, y0, x1, y1)` in pixels.
    pub rect: (f64, f64, f64, f64),
    pub score: f32,
    /// The [`LANDMARKS`] points in pixels, in order.
    pub landmarks: Vec<(f64, f64)>,
}

/// Something that finds faces and their landmarks.
pub trait FaceDetector: Send {
    fn detect(&mut self, image: &Rgba) -> Result<Vec<Face>, String>;
}

/// The head's pose (head space → camera) from its landmarks, starting from `guess` or from a
/// frontal head placed by the eye spacing.
pub fn head_pose(landmarks: &[(f64, f64)], k: &Intrinsics, guess: Option<Pose>) -> Option<Pose> {
    if landmarks.len() < LANDMARKS || landmarks.iter().take(LANDMARKS).any(|p| !p.0.is_finite() || !p.1.is_finite()) {
        return None;
    }
    let world: Vec<Vector3<f64>> = HEAD.iter().map(|p| Vector3::new(p[0], p[1], p[2])).collect();
    let image: Vec<Vector2<f64>> = landmarks
        .iter()
        .take(LANDMARKS)
        .map(|p| {
            let (x, y) = k.normalize(p.0, p.1);
            Vector2::new(x, y)
        })
        .collect();
    let start = guess.filter(Pose::is_finite).unwrap_or_else(|| {
        let eyes = (image[2] - image[3]).norm().max(1e-6);
        let z = 0.09 / eyes;
        let c = image[0] * z;
        Pose { r: nalgebra::Matrix3::identity(), t: Vector3::new(c.x, c.y, z + 0.095) }
    });
    let pose = refine_pose(start, &world, &image, 50, 0.05);
    let err = world.iter().zip(&image).map(|(x, i)| crate::geom::residual2(&pose, x, i)).sum::<f64>() / LANDMARKS as f64;
    (pose.is_finite() && err.sqrt() * k.focal < 0.08 * k.width.max(1.0)).then_some(pose)
}

/// A face followed over frames.
#[derive(Clone, Debug, PartialEq)]
pub struct HeadTrack {
    pub id: u32,
    pub face: Face,
    pub pose: Option<Pose>,
    /// Frames since it was last detected.
    pub missing: u32,
}

/// Associates detections frame to frame into stable layers.
#[derive(Clone, Debug, Default)]
pub struct HeadTracker {
    pub tracks: Vec<HeadTrack>,
    next: u32,
    /// Frames a face may be missed before its layer ends.
    pub patience: u32,
}

fn iou(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)) -> f64 {
    let ix = (a.2.min(b.2) - a.0.max(b.0)).max(0.0);
    let iy = (a.3.min(b.3) - a.1.max(b.1)).max(0.0);
    let inter = ix * iy;
    let area = |r: (f64, f64, f64, f64)| ((r.2 - r.0) * (r.3 - r.1)).max(0.0);
    let u = area(a) + area(b) - inter;
    if u > 0.0 { inter / u } else { 0.0 }
}

impl HeadTracker {
    pub fn new(patience: u32) -> HeadTracker {
        HeadTracker { tracks: Vec::new(), next: 0, patience }
    }

    /// Takes one frame's detections; returns the live tracks.
    pub fn update(&mut self, faces: &[Face], k: &Intrinsics) -> &[HeadTrack] {
        let mut used = vec![false; faces.len()];
        for t in &mut self.tracks {
            let best = faces.iter().enumerate().filter(|(i, _)| !used[*i]).map(|(i, f)| (i, iou(t.face.rect, f.rect))).max_by(|a, b| a.1.total_cmp(&b.1));
            match best {
                Some((i, o)) if o > 0.3 => {
                    used[i] = true;
                    t.pose = head_pose(&faces[i].landmarks, k, t.pose);
                    t.face = faces[i].clone();
                    t.missing = 0;
                }
                _ => t.missing += 1,
            }
        }
        let patience = self.patience;
        self.tracks.retain(|t| t.missing <= patience);
        for (i, f) in faces.iter().enumerate().take(64) {
            if !used[i] {
                let id = self.next;
                self.next = self.next.wrapping_add(1);
                self.tracks.push(HeadTrack { id, face: f.clone(), pose: head_pose(&f.landmarks, k, None), missing: 0 });
            }
        }
        &self.tracks
    }
}

/// A generic low-polygon head that deforms to follow observed landmarks.
#[derive(Clone, Debug, PartialEq)]
pub struct HeadMesh {
    /// Rest vertices in head space (metres).
    pub rest: Vec<Vector3<f64>>,
    /// Current (deformed) vertices in head space.
    pub verts: Vec<Vector3<f64>>,
    /// Triangles as vertex indices.
    pub tris: Vec<[u32; 3]>,
}

impl HeadMesh {
    /// An ellipsoidal head of `rings × segments` quads, the face towards −Z.
    pub fn generic(rings: usize, segments: usize) -> HeadMesh {
        let (rings, segments) = (rings.clamp(3, 64), segments.clamp(3, 128));
        let mut rest = Vec::new();
        for i in 0..=rings {
            let th = std::f64::consts::PI * i as f64 / rings as f64;
            for j in 0..segments {
                let ph = std::f64::consts::TAU * j as f64 / segments as f64;
                rest.push(Vector3::new(0.075 * th.sin() * ph.sin(), -0.11 * th.cos() + 0.01, -0.095 * th.sin() * ph.cos()));
            }
        }
        let mut tris = Vec::new();
        for i in 0..rings {
            for j in 0..segments {
                let a = (i * segments + j) as u32;
                let b = (i * segments + (j + 1) % segments) as u32;
                let c = a + segments as u32;
                let d = b + segments as u32;
                tris.push([a, c, b]);
                tris.push([b, c, d]);
            }
        }
        HeadMesh { verts: rest.clone(), rest, tris }
    }

    /// Deforms the mesh so the landmarks seen at `landmarks` (pixels) are matched, given the
    /// head's pose: each landmark's residual is moved into head space at the landmark's depth
    /// and spread over nearby vertices with Gaussian radial-basis weights of width `radius`.
    pub fn follow(&mut self, landmarks: &[(f64, f64)], k: &Intrinsics, pose: &Pose, radius: f64) {
        self.verts.clone_from(&self.rest);
        if landmarks.len() < LANDMARKS || !pose.is_finite() {
            return;
        }
        let radius = if radius.is_finite() { radius.clamp(0.005, 0.2) } else { 0.03 };
        let to_head = pose.inverse();
        let mut offsets = Vec::with_capacity(LANDMARKS);
        for (i, h) in HEAD.iter().enumerate() {
            let x = Vector3::new(h[0], h[1], h[2]);
            let c = pose.apply(&x);
            let ray = k.unproject(landmarks[i].0, landmarks[i].1);
            // the observed landmark at the model landmark's depth
            let seen = to_head.apply(&(ray * c.z));
            let d = seen - x;
            offsets.push((x, if d.iter().all(|v| v.is_finite()) && d.norm() < 0.05 { d } else { Vector3::zeros() }));
        }
        for v in &mut self.verts {
            let mut acc = Vector3::zeros();
            for (x, d) in &offsets {
                let w = (-(*v - x).norm_squared() / (2.0 * radius * radius)).exp();
                acc += d * w;
            }
            *v += acc;
        }
    }

    /// The mesh in camera space for a pose.
    pub fn posed(&self, pose: &Pose) -> Vec<Vector3<f64>> {
        self.verts.iter().map(|v| pose.apply(v)).collect()
    }
}

/// Points of a face's surface placed in camera space by the head's pose: each point is seen at
/// `(x, y)` (pixels) with a depth `d` (pixels, towards the camera is negative) relative to the
/// head, as a face landmark network gives it. The head's depth turns pixels into metres there.
/// Points with a number that is not finite are left out; a pose behind the camera gives none.
pub fn surface_in_camera(points: &[(f64, f64, f64)], k: &Intrinsics, pose: &Pose) -> Vec<Vector3<f64>> {
    let z = pose.t.z;
    if !pose.is_finite() || z <= 1e-6 || !k.focal.is_finite() || k.focal <= 0.0 {
        return Vec::new();
    }
    let per_pixel = z / k.focal;
    points
        .iter()
        .take(100_000)
        .filter(|p| p.0.is_finite() && p.1.is_finite() && p.2.is_finite())
        .filter_map(|p| {
            let depth = z + p.2 * per_pixel;
            (depth > 1e-6).then(|| k.unproject(p.0, p.1) * depth)
        })
        .filter(|v| v.iter().all(|c| c.is_finite()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn landmarks(k: &Intrinsics, pose: &Pose, smile: f64) -> Vec<(f64, f64)> {
        HEAD.iter()
            .enumerate()
            .map(|(i, h)| {
                let mut x = Vector3::new(h[0], h[1], h[2]);
                if i >= 4 {
                    x.x *= 1.0 + smile;
                }
                k.project(&pose.apply(&x)).unwrap_or((0.0, 0.0))
            })
            .collect()
    }

    #[test]
    fn a_turned_head_is_solved_and_its_mesh_follows_a_smile() {
        let k = Intrinsics::pinhole(1920.0, 1080.0, 1500.0);
        let truth = Pose::from_axis_angle(Vector3::new(0.1, 0.35, -0.05), Vector3::new(0.1, -0.05, 1.2));
        let lm = landmarks(&k, &truth, 0.0);
        let p = head_pose(&lm, &k, None).unwrap();
        assert!((p.t - truth.t).norm() < 1e-4 && (p.r - truth.r).norm() < 1e-4, "{p:?}");
        let mut mesh = HeadMesh::generic(12, 16);
        mesh.follow(&landmarks(&k, &truth, 0.2), &k, &p, 0.02);
        // vertices near the mouth corners moved outwards; the back of the head did not
        let near = |c: [f64; 3]| {
            mesh.rest.iter().enumerate().min_by(|a, b| (a.1 - Vector3::from(c)).norm().total_cmp(&(b.1 - Vector3::from(c)).norm())).map_or(0, |e| e.0)
        };
        let m = near(HEAD[5]);
        assert!(mesh.verts[m].x > mesh.rest[m].x + 0.001, "{:?} {:?}", mesh.verts[m], mesh.rest[m]);
        let back = near([0.0, 0.0, 0.095]);
        assert!((mesh.verts[back] - mesh.rest[back]).norm() < 1e-6);
    }

    #[test]
    fn surface_points_land_where_they_were_seen_at_their_depth() {
        let k = Intrinsics::pinhole(1280.0, 720.0, 1000.0);
        let pose = Pose::from_axis_angle(Vector3::new(0.0, 0.2, 0.0), Vector3::new(0.05, 0.0, 0.8));
        let truth = [Vector3::new(0.05, 0.0, 0.75), Vector3::new(0.06, 0.07, 0.82), Vector3::new(0.0, -0.03, 0.79)];
        let seen: Vec<(f64, f64, f64)> = truth
            .iter()
            .map(|p| {
                let (x, y) = k.project(p).unwrap();
                (x, y, (p.z - pose.t.z) * k.focal / pose.t.z)
            })
            .collect();
        let placed = surface_in_camera(&seen, &k, &pose);
        assert_eq!(placed.len(), truth.len());
        for (got, want) in placed.iter().zip(&truth) {
            assert!((got - want).norm() < 1e-9, "{got:?} for {want:?}");
        }
        assert!(surface_in_camera(&[(f64::NAN, 0.0, 0.0)], &k, &pose).is_empty());
        let behind = Pose { t: Vector3::new(0.0, 0.0, -1.0), ..pose };
        assert!(surface_in_camera(&seen, &k, &behind).is_empty());
    }

    #[test]
    fn faces_keep_their_layer_across_frames() {
        let k = Intrinsics::pinhole(1920.0, 1080.0, 1500.0);
        let pose = Pose::from_axis_angle(Vector3::zeros(), Vector3::new(0.0, 0.0, 1.0));
        let lm = landmarks(&k, &pose, 0.0);
        let face = |dx: f64| Face { rect: (900.0 + dx, 450.0, 1020.0 + dx, 620.0), score: 0.9, landmarks: lm.iter().map(|p| (p.0 + dx, p.1)).collect() };
        let mut t = HeadTracker::new(2);
        t.update(&[face(0.0)], &k);
        t.update(&[face(10.0), face(-600.0)], &k);
        assert_eq!(t.tracks.len(), 2);
        assert_eq!(t.tracks[0].id, 0);
        t.update(&[], &k);
        t.update(&[], &k);
        t.update(&[], &k);
        assert!(t.tracks.is_empty());
        assert!(head_pose(&[(f64::NAN, 0.0); 6], &k, None).is_none());
        assert!(head_pose(&[], &k, None).is_none());
    }
}
