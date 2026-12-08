//! Faces and heads. `track.ai_faces` ("AI Faces") finds the faces in a picture with a local model
//! (`weavecraft_ai::card::FACE_TRACKING`) and follows each as a layer with a stable id; it gives
//! the followed face's six head landmarks as tracks and its whole surface as points.
//! `track.head` ("Head Tracker") solves a head's pose from six landmark tracks (from AI Faces or
//! any tracker) and gives a head mesh: the generic head deformed by the landmarks, or the face's
//! own surface when AI Faces' surface is wired to it.

use std::sync::Arc;

use weavecraft_ai::{Input, Request};
use weavecraft_core::{Clock, DataKind as K, Workspace};
use weavecraft_vision::camera::{Intrinsics, Pose};
use weavecraft_vision::face::{Face, HeadMesh, HeadTracker, LANDMARKS, head_pose, surface_in_camera};

use crate::ai::{Job, fingerprint, model_param, picture_srgb};
use crate::vis::{pixels, tracks};
use crate::{Cx, Family, NodeDef, Place, Points, Processor, Setup, Value, input, pv, set};

/// The AI Faces node's kind.
pub(crate) const AI_FACES: &str = "track.ai_faces";
/// Points per face in the model's output.
pub(crate) const FACE_POINTS: usize = 478;
/// The face points that are the Head Tracker's six landmarks, in its order: nose tip, chin, the
/// outer eye corner on the picture's left, the one on its right, the mouth corner on the
/// picture's left, the one on its right.
const HEAD_LANDMARKS: [usize; LANDMARKS] = [1, 152, 33, 263, 61, 291];
/// The most faces asked for.
const MAX_FACES: f64 = 4.0;
/// Results a face may be missed in before its layer ends.
const PATIENCE: u32 = 8;
const SKIN: [f32; 4] = [0.9, 0.75, 0.65, 1.0];

const fn place() -> Place {
    Place { family: Family::Track, workspace: Workspace::Track, clock: Clock::Render }
}

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(
            "track.head",
            "Head Tracker",
            place(),
            "Solves a head's position and turn from six landmark tracks (ids 0-5: nose tip, chin, eye corners, mouth corners) and gives a head mesh: a generic head deformed to follow them, or the face's own surface when AI Faces' surface is wired in.",
            head,
        )
        .i("landmarks", K::Track)
        .i("surface", K::Geometry)
        .o("mesh", K::Geometry)
        .o("x", K::Control)
        .o("y", K::Control)
        .o("z", K::Control)
        .o("yaw", K::Control)
        .p("fov", "Field of view (°)", 50.0, 5.0, 150.0)
        .p("width", "Frame width (px)", 1920.0, 16.0, 16384.0)
        .p("height", "Frame height (px)", 1080.0, 16.0, 16384.0),
    );
    let mut faces = NodeDef::new(
        AI_FACES,
        "AI Faces",
        Place { family: Family::Ai, workspace: Workspace::Track, clock: Clock::Ai },
        "Finds the faces in a picture or a live camera with a local model and follows each as a layer: one track point per face, the followed face's six head landmarks for the Head Tracker, its surface as points, and its place, size and turn.",
        ai_faces,
    )
    .i("in", K::Texture)
    .o("faces", K::Track)
    .o("landmarks", K::Track)
    .o("surface", K::Geometry)
    .o("count", K::Control)
    .o("x", K::Control)
    .o("y", K::Control)
    .o("size", K::Control)
    .o("roll", K::Control)
    .p("faces", "Faces to find", 1.0, 1.0, MAX_FACES)
    .p("follow", "Face to follow", 1.0, 1.0, MAX_FACES)
    .p("every", "At most every (s)", 0.0, 0.0, 10.0);
    faces.params.insert(0, model_param(AI_FACES));
    v.push(faces);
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
        // the face's own surface (picture-relative x and y, depth in picture widths), else the
        // generic head following the landmarks
        let surface: Vec<(f64, f64, f64)> = input(i, 1)
            .geometry()
            .map(|g| g.pos.iter().take(100_000).map(|q| (f64::from(q[0]) * w - 0.5, f64::from(q[1]) * h - 0.5, f64::from(q[2]) * w)).collect())
            .unwrap_or_default();
        let cam = if surface.len() >= LANDMARKS {
            surface_in_camera(&surface, &k, &pose)
        } else {
            self.mesh.follow(&lm, &k, &pose, 0.025);
            self.mesh.posed(&pose)
        };
        let pts = Points::new(cam.iter().map(|v| [v.x as f32, v.y as f32, v.z as f32]).collect(), vec![SKIN; cam.len()]);
        set(o, 0, Value::Geometry(Arc::new(pts)));
        let c = pose.t;
        let fwd = pose.r.column(2);
        for (slot, v) in [(1, c.x), (2, c.y), (3, c.z), (4, fwd.x.atan2(-fwd.z).to_degrees())] {
            set(o, slot, Value::Control(v));
        }
    }
}

/// The faces in an AI Face Tracking result: the count, then for each face its score and its
/// points (x, y and depth in picture pixels). A face with a number that is not finite, or short
/// of points, is left out.
pub(crate) fn read_faces(numbers: &[f32]) -> Vec<(f32, Vec<[f32; 3]>)> {
    const PER: usize = 1 + 3 * FACE_POINTS;
    numbers
        .get(1..)
        .unwrap_or_default()
        .as_chunks::<PER>()
        .0
        .iter()
        .take(MAX_FACES as usize)
        .filter(|c| c.iter().all(|v| v.is_finite()))
        .map(|c| (c.first().copied().unwrap_or(0.0).clamp(0.0, 1.0), c.get(1..).unwrap_or_default().as_chunks::<3>().0.to_vec()))
        .collect()
}

/// The box of a face's points: left, top, right, bottom in pixels.
pub(crate) fn face_box(points: &[[f32; 3]]) -> Option<(f64, f64, f64, f64)> {
    let mut b = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for q in points {
        let (x, y) = (f64::from(q[0]), f64::from(q[1]));
        b = (b.0.min(x), b.1.min(y), b.2.max(x), b.3.max(y));
    }
    (b.2 > b.0 && b.3 > b.1).then_some(b)
}

/// One followed face.
struct Layer {
    id: u32,
    score: f32,
    rect: (f64, f64, f64, f64),
    points: Vec<[f32; 3]>,
}

struct AiFaces {
    job: Job,
    tracker: HeadTracker,
    layers: Vec<Layer>,
    /// The size of the pictures sent, which the results' pixels are in.
    size: Option<(u32, u32)>,
}

fn ai_faces(_: &Setup) -> Box<dyn Processor> {
    Box::new(AiFaces::with(Job::new(AI_FACES)))
}

impl AiFaces {
    fn with(job: Job) -> AiFaces {
        AiFaces { job, tracker: HeadTracker::new(PATIENCE), layers: Vec::new(), size: None }
    }

    /// Takes one result: each face is matched to the layer it continues, or starts a new one.
    fn take(&mut self, numbers: &[f32]) {
        let Some((w, h)) = self.size else { return };
        let found = read_faces(numbers);
        let mut faces = Vec::with_capacity(found.len());
        let mut dense = Vec::with_capacity(found.len());
        for (score, points) in found {
            let Some(rect) = face_box(&points) else { continue };
            let landmarks = HEAD_LANDMARKS.iter().filter_map(|i| points.get(*i)).map(|q| (f64::from(q[0]), f64::from(q[1]))).collect();
            faces.push(Face { rect, score, landmarks });
            dense.push(points);
        }
        let k = Intrinsics::pinhole(f64::from(w), f64::from(h), f64::from(w.max(h)));
        self.tracker.update(&faces, &k);
        let mut layers: Vec<Layer> = self
            .tracker
            .tracks
            .iter()
            .filter(|t| t.missing == 0)
            .filter_map(|t| {
                let at = faces.iter().position(|f| f.rect == t.face.rect)?;
                Some(Layer { id: t.id, score: t.face.score, rect: t.face.rect, points: dense.get(at)?.clone() })
            })
            .collect();
        layers.sort_by_key(|l| l.id);
        self.layers = layers;
    }
}

impl Processor for AiFaces {
    fn process(&mut self, cx: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let (choice, want, follow, every) = (pv(p, 0), pv(p, 1).clamp(1.0, MAX_FACES), pv(p, 2), pv(p, 3));
        if let Some(tex) = input(i, 0).texture() {
            let key = fingerprint(tex) ^ want.to_bits().rotate_left(13);
            let mut sent = false;
            self.job.submit(cx, choice, key, every, || {
                sent = true;
                Some(Request::new().with(Input::Picture(picture_srgb(tex)?)).ok()?.param("faces", want))
            });
            if sent {
                self.size = Some((tex.width, tex.height));
            }
        }
        if let Some(frame) = self.job.take()
            && let Some(numbers) = frame.output.vector()
        {
            self.take(numbers);
        }
        let Some((w, h)) = self.size else { return };
        let (wu, hu) = (w as usize, h as usize);
        let centre = |r: &(f64, f64, f64, f64)| ((r.0 + r.2) / 2.0, (r.1 + r.3) / 2.0);
        set(o, 0, tracks(self.layers.iter().map(|l| (l.id, centre(&l.rect).0, centre(&l.rect).1, l.score)), wu, hu));
        set(o, 3, Value::Control(self.layers.len() as f64));
        let pick = if follow.is_finite() { (follow.round().max(1.0) as usize).saturating_sub(1) } else { 0 };
        let Some(face) = self.layers.get(pick) else {
            // no face to follow: no landmarks, rather than old ones
            set(o, 1, tracks(std::iter::empty(), wu, hu));
            return;
        };
        let at = |i: usize| face.points.get(i).map(|q| (f64::from(q[0]), f64::from(q[1])));
        set(o, 1, tracks(HEAD_LANDMARKS.iter().enumerate().filter_map(|(k, i)| at(*i).map(|(x, y)| (k as u32, x, y, face.score))), wu, hu));
        let (wf, hf) = (f64::from(w.max(1)), f64::from(h.max(1)));
        let surface = Points::new(
            face.points.iter().map(|q| [((f64::from(q[0]) + 0.5) / wf) as f32, ((f64::from(q[1]) + 0.5) / hf) as f32, (f64::from(q[2]) / wf) as f32]).collect(),
            vec![SKIN; face.points.len()],
        );
        set(o, 2, Value::Geometry(Arc::new(surface)));
        let (cx_, cy_) = centre(&face.rect);
        let roll = match (at(HEAD_LANDMARKS[2]), at(HEAD_LANDMARKS[3])) {
            (Some(a), Some(b)) => (b.1 - a.1).atan2(b.0 - a.0).to_degrees(),
            _ => 0.0,
        };
        for (slot, v) in [(4, (cx_ + 0.5) / wf), (5, (cy_ + 0.5) / hf), (6, (face.rect.3 - face.rect.1) / hf), (7, roll)] {
            set(o, slot, Value::Control(v));
        }
    }

    fn problem(&self) -> Option<String> {
        self.job.problem()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{Image, TrackPoint, Tracks};
    use nalgebra::Vector3;
    use std::path::PathBuf;
    use weavecraft_ai::card::ModelCard;
    use weavecraft_ai::{AiError, Loaded, Output, RunCx, Runner, runtime};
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
        head(&Setup { sample_rate: 48_000.0, frame_rate: 30.0, seed: 0 }).process(&Cx::at(0.0, 0.03, 0), &p, &[&t, &Value::None], &mut o);
        assert!((o[3].control().unwrap() - 1.0).abs() < 0.01, "{:?}", o[3]);
        assert!(o[0].geometry().is_some_and(|g| g.pos.len() > 100));
    }

    /// A face's points in a picture, as a landmark network gives them: the head landmarks of a
    /// frontal head `scale` pixels to the metre around `(cx, cy)`, the rest on an oval, the nose
    /// nearest the camera.
    pub(crate) fn face_points(cx: f32, cy: f32, scale: f32) -> Vec<[f32; 3]> {
        let mut out: Vec<[f32; 3]> = (0..FACE_POINTS)
            .map(|i| {
                let t = i as f32 / FACE_POINTS as f32 * std::f32::consts::TAU;
                [cx + 0.075 * scale * t.cos(), cy + 0.1 * scale * t.sin(), 0.0]
            })
            .collect();
        for (k, i) in HEAD_LANDMARKS.iter().enumerate() {
            out[*i] = [cx + HEAD[k][0] as f32 * scale, cy + HEAD[k][1] as f32 * scale, (HEAD[k][2] as f32 + 0.06) * scale];
        }
        out
    }

    /// A stand-in face model: one face around the picture's brightest pixel.
    struct BrightFace;

    impl Runner for BrightFace {
        fn card(&self) -> &'static ModelCard {
            &FAKE_FACES
        }
        fn load(&self, _: &[PathBuf]) -> Result<Box<dyn Loaded>, AiError> {
            Ok(Box::new(BrightFace))
        }
        fn needs_files(&self) -> bool {
            false
        }
    }

    impl Loaded for BrightFace {
        fn run(&mut self, request: &Request, _: &RunCx) -> Result<Output, AiError> {
            let p = request.picture().ok_or_else(|| AiError::input("no picture"))?;
            let at = (0..p.rgba.len()).max_by(|a, b| p.rgba[*a][0].total_cmp(&p.rgba[*b][0])).unwrap_or(0);
            let (x, y) = ((at % p.width as usize) as f32, (at / p.width as usize) as f32);
            let mut v = vec![1.0, 0.95];
            v.extend(face_points(x, y, 400.0).iter().flatten());
            Ok(Output::Vector(Arc::from(v)))
        }
    }

    static FAKE_FACES: ModelCard = ModelCard { id: "nodes-fake-faces", nodes: &["test.faces"], ..weavecraft_ai::fake::FAKE };

    /// A dark picture with a light square, large enough to change the picture's fingerprint.
    fn picture_with_light_at(x: usize, y: usize) -> Value {
        let mut img = Image::filled(320, 240, [0.2, 0.2, 0.2, 1.0]);
        for row in y..(y + 20).min(240) {
            for col in x..(x + 20).min(320) {
                img.px[row * 320 + col] = [1.0, 1.0, 1.0, 1.0];
            }
        }
        Value::Texture(Arc::new(img))
    }

    #[test]
    fn faces_found_by_the_model_keep_their_layer_and_drive_the_head_tracker() {
        runtime().register(Arc::new(BrightFace)).unwrap();
        let def = crate::def(AI_FACES).unwrap();
        let p = def.resolve(&Default::default());
        let mut node = AiFaces::with(Job::for_card(AI_FACES, &FAKE_FACES));
        let mut o = vec![Value::None; def.outputs.len()];
        let hp = crate::def("track.head").unwrap().resolve(&[("width".to_string(), 320.0), ("height".to_string(), 240.0)].into());
        let mut head_node = head(&Setup { sample_rate: 48_000.0, frame_rate: 30.0, seed: 0 });
        let mut ho = vec![Value::None; 5];
        let mut xs = Vec::new();
        for (f, x) in [140usize, 150, 160].into_iter().enumerate() {
            let cx = Cx::at(f as f64 / 30.0, 1.0 / 30.0, f);
            node.process(&cx, &p, &[&picture_with_light_at(x, 120)], &mut o);
            node.job.wait();
            node.process(&cx, &p, &[&picture_with_light_at(x, 120)], &mut o);
            assert!(node.problem().is_none(), "{:?}", node.problem());
            let faces = o[0].track().unwrap();
            assert_eq!(faces.points.len(), 1);
            assert_eq!(faces.points[0].id, 0, "the face keeps its layer as it moves");
            xs.push(o[4].control().unwrap());
            let lm = o[1].track().unwrap();
            assert_eq!(lm.points.iter().map(|q| q.id).collect::<Vec<_>>(), vec![0, 1, 2, 3, 4, 5]);
            assert!(lm.points[2].x < lm.points[3].x && lm.points[1].y > lm.points[0].y, "eye corners left to right, the chin below the nose");
            head_node.process(&cx, &hp, &[&o[1], &o[2]], &mut ho);
        }
        assert!(xs.windows(2).all(|w| w[1] > w[0]), "it moved right: {xs:?}");
        // the head tracker places the face's own surface, the nose nearer than the chin
        let mesh = ho[0].geometry().expect("a head mesh");
        assert_eq!(mesh.pos.len(), FACE_POINTS);
        assert!(mesh.pos[1][2] < mesh.pos[152][2], "{:?} {:?}", mesh.pos[1], mesh.pos[152]);
        assert!(ho[3].control().is_some_and(|z| z > 0.0));
    }

    #[test]
    fn odd_results_are_no_faces() {
        let mut one = vec![1.0, 0.9];
        one.extend(face_points(50.0, 50.0, 300.0).iter().flatten());
        assert_eq!(read_faces(&one).len(), 1);
        let mut broken = one.clone();
        broken[40] = f32::NAN;
        assert!(read_faces(&broken).is_empty());
        assert!(read_faces(&one[..100]).is_empty(), "a face short of points");
        assert!(read_faces(&[]).is_empty());
        assert!(face_box(&[[1.0, 1.0, 0.0]]).is_none(), "a single point has no box");
    }

    #[test]
    fn ai_faces_says_what_is_missing() {
        // no engine for the face card is registered in this test process
        let def = crate::def(AI_FACES).unwrap();
        let mut node = def.make(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 });
        let p = def.resolve(&Default::default());
        let mut o = vec![Value::None; def.outputs.len()];
        node.process(&Cx::at(0.0, 1.0 / 60.0, 0), &p, &[&picture_with_light_at(10, 10)], &mut o);
        assert!(node.problem().is_some_and(|e| e.contains("AI")), "{:?}", node.problem());
        assert!(o[0].track().is_none_or(|t| t.points.is_empty()) && o[1].track().is_none_or(|t| t.points.is_empty()), "no faces are made up");
    }
}
