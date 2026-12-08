//! Articulated Solve: a chain of jointed parts (an arm, a door on its hinge, a crane) fitted to
//! the tracks on its parts, every frame, in the solved camera (`weavecraft_vision::kinematic`).
//! The chain is the node's Chain text, edited in the Tracks panel; each frame starts from the
//! last one's answer, so an edit shows on the footage at once (live preview).
//!
//! Chain text, one item per line (`#` starts a comment):
//!
//! ```text
//! joint base parent - at 0 0 0 fixed
//! joint shoulder parent base at 0.5 0 0 hinge 0 1 0 -170 170
//! joint wrist parent shoulder at 1 0 0 ball
//! marker 12 on shoulder at 0.5 0 0
//! ```
//!
//! A joint names its parent (`-` for the root, which moves freely), its place in the parent's
//! space and how it turns: `fixed`, `ball` (any turn) or `hinge` about an axis within limits in
//! degrees. A marker ties a track to a point on a joint's part.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;

use nalgebra::{Matrix3, Vector3};
use weavecraft_core::{Clock, DataKind as K, Workspace};
use weavecraft_vision::camera::{Intrinsics, Pose};
use weavecraft_vision::kinematic::{Chain, Joint, JointKind, Marker, Posture, solve_frame};

use crate::texture::line;
use crate::vis::pixels;
use crate::{Cx, Family, NodeDef, Place, Points, Processor, Setup, Value, input, pv, set};

const fn place() -> Place {
    Place { family: Family::Track, workspace: Workspace::Track, clock: Clock::Render }
}

/// The most joints and markers a chain text holds.
pub const MAX_JOINTS: usize = 64;
pub const MAX_MARKERS: usize = 512;
/// Joint angles given out as control values.
pub const ANGLES: usize = 6;

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    let mut d = NodeDef::new(
        "track.chain",
        "Articulated Solve",
        place(),
        "Fits a chain of jointed parts (hinges and ball joints under a freely moving root) to the tracks on its parts every frame, in the solved camera, and draws it over the footage; the chain is edited in the Tracks panel and an edit shows at once.",
        chain_node,
    )
    .i("tracks", K::Track)
    .i("in", K::Texture)
    .i("x", K::Control)
    .i("y", K::Control)
    .i("z", K::Control)
    .i("pan", K::Control)
    .i("tilt", K::Control)
    .i("roll", K::Control)
    .i("fov", K::Control)
    .o("overlay", K::Texture)
    .o("joints", K::Geometry)
    .o("error", K::Control)
    .o("root_x", K::Control)
    .o("root_y", K::Control)
    .o("root_z", K::Control);
    for name in ["angle_1", "angle_2", "angle_3", "angle_4", "angle_5", "angle_6"] {
        d = d.o(name, K::Control);
    }
    v.push(
        d.o("posture", K::Data)
            .p("fov", "Field of view (°)", 50.0, 5.0, 150.0)
            .p("distance", "Start distance", 5.0, 0.01, 10_000.0)
            .t("chain", "Chain", "", true),
    );
}

/// How a joint turns, as the chain text writes it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Turn {
    Fixed,
    Ball,
    /// About an axis, within limits in degrees.
    Hinge {
        axis: [f64; 3],
        min: f64,
        max: f64,
    },
}

/// One joint line.
#[derive(Clone, Debug, PartialEq)]
pub struct JointLine {
    pub name: String,
    pub parent: Option<String>,
    pub at: [f64; 3],
    pub turn: Turn,
}

/// One marker line.
#[derive(Clone, Debug, PartialEq)]
pub struct MarkerLine {
    pub track: u32,
    pub joint: String,
    pub at: [f64; 3],
}

/// A parsed chain text.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChainText {
    pub joints: Vec<JointLine>,
    pub markers: Vec<MarkerLine>,
    /// 1-based numbers of the lines that were not understood.
    pub bad_lines: Vec<usize>,
}

fn num(s: Option<&str>) -> Option<f64> {
    s?.parse::<f64>().ok().filter(|v| v.is_finite() && v.abs() <= 1e6)
}

fn xyz(w: &mut dyn Iterator<Item = &str>) -> Option<[f64; 3]> {
    Some([num(w.next())?, num(w.next())?, num(w.next())?])
}

/// A name the text can hold: letters, digits, `_` and `-`, at most 32 long.
pub fn clean_name(s: &str) -> Option<String> {
    let n: String = s.chars().filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-').take(32).collect();
    (!n.is_empty() && n != "-").then_some(n)
}

fn joint_line(w: &mut dyn Iterator<Item = &str>) -> Option<JointLine> {
    let name = clean_name(w.next()?)?;
    if w.next()? != "parent" {
        return None;
    }
    let parent = match w.next()? {
        "-" => None,
        p => Some(clean_name(p)?),
    };
    if w.next()? != "at" {
        return None;
    }
    let at = xyz(w)?;
    let turn = match w.next()? {
        "fixed" => Turn::Fixed,
        "ball" => Turn::Ball,
        "hinge" => {
            let axis = xyz(w)?;
            if axis.iter().map(|v| v * v).sum::<f64>() < 1e-12 {
                return None;
            }
            let (a, b) = (num(w.next())?.clamp(-360.0, 360.0), num(w.next())?.clamp(-360.0, 360.0));
            Turn::Hinge { axis, min: a.min(b), max: a.max(b) }
        }
        _ => return None,
    };
    w.next().is_none().then_some(JointLine { name, parent, at, turn })
}

fn marker_line(w: &mut dyn Iterator<Item = &str>) -> Option<MarkerLine> {
    let track = w.next()?.parse::<u32>().ok()?;
    if w.next()? != "on" {
        return None;
    }
    let joint = clean_name(w.next()?)?;
    if w.next()? != "at" {
        return None;
    }
    let at = xyz(w)?;
    w.next().is_none().then_some(MarkerLine { track, joint, at })
}

/// Reads a chain text; lines it does not understand are listed, the rest kept.
pub fn parse_chain(text: &str) -> ChainText {
    let mut out = ChainText::default();
    for (n, raw) in text.lines().take(4096).enumerate() {
        let body = raw.split('#').next().unwrap_or("").trim();
        if body.is_empty() {
            continue;
        }
        let mut w = body.split_whitespace();
        let ok = match w.next() {
            Some("joint") if out.joints.len() < MAX_JOINTS => joint_line(&mut w).map(|j| out.joints.push(j)).is_some(),
            Some("marker") if out.markers.len() < MAX_MARKERS => marker_line(&mut w).map(|m| out.markers.push(m)).is_some(),
            _ => false,
        };
        if !ok {
            out.bad_lines.push(n + 1);
        }
    }
    out
}

/// Writes a chain text back.
pub fn chain_text(c: &ChainText) -> String {
    let mut s = String::new();
    for j in &c.joints {
        let parent = j.parent.as_deref().unwrap_or("-");
        let _ = write!(s, "joint {} parent {} at {} {} {} ", j.name, parent, j.at[0], j.at[1], j.at[2]);
        let _ = match j.turn {
            Turn::Fixed => writeln!(s, "fixed"),
            Turn::Ball => writeln!(s, "ball"),
            Turn::Hinge { axis, min, max } => writeln!(s, "hinge {} {} {} {} {}", axis[0], axis[1], axis[2], min, max),
        };
    }
    for m in &c.markers {
        let _ = writeln!(s, "marker {} on {} at {} {} {}", m.track, m.joint, m.at[0], m.at[1], m.at[2]);
    }
    s
}

/// The chain and markers a text describes; a joint whose parent is not an earlier joint, and a
/// marker on an unknown joint, are why it fails.
pub fn build(c: &ChainText) -> Result<(Chain, Vec<Marker>), String> {
    let mut index: BTreeMap<&str, usize> = BTreeMap::new();
    let mut chain = Chain::default();
    for j in &c.joints {
        let parent = match &j.parent {
            None => None,
            Some(p) => Some(*index.get(p.as_str()).ok_or_else(|| format!("joint {} names parent {p}, which is not a joint above it", j.name))?),
        };
        if index.insert(j.name.as_str(), chain.joints.len()).is_some() {
            return Err(format!("two joints are called {}", j.name));
        }
        let kind = match j.turn {
            Turn::Fixed => JointKind::Fixed,
            Turn::Ball => JointKind::Ball,
            Turn::Hinge { axis, min, max } => JointKind::Revolute { axis, min: min.to_radians(), max: max.to_radians() },
        };
        chain.joints.push(Joint { parent, offset: j.at, kind });
    }
    let mut markers = Vec::with_capacity(c.markers.len());
    for m in &c.markers {
        let joint = *index.get(m.joint.as_str()).ok_or_else(|| format!("track {} is on {}, which is not a joint", m.track, m.joint))?;
        markers.push(Marker { joint, local: m.at, track: m.track });
    }
    Ok((chain, markers))
}

/// The camera from the Camera Solve's control outputs (centre, then pan, tilt and roll in
/// degrees, the same angles it gives out).
pub fn camera_pose(c: [f64; 3], pan: f64, tilt: f64, roll: f64) -> Pose {
    let (p, t, r) = (pan.to_radians(), tilt.to_radians(), roll.to_radians());
    let f = Vector3::new(t.cos() * p.sin(), -t.sin(), t.cos() * p.cos());
    let r0 = Vector3::new(p.cos(), 0.0, -p.sin());
    let b = f.cross(&r0);
    // the right axis's height is sin(roll), as the solve measures roll
    let s = if b.y.abs() > 1e-9 { (r.sin() / b.y).clamp(-1.0, 1.0) } else { 0.0 };
    let right = r0 * (1.0 - s * s).sqrt() + b * s;
    let down = f.cross(&right);
    let cam_to_world = Matrix3::from_columns(&[right, down, f]);
    let rot = cam_to_world.transpose();
    let centre = Vector3::from(c);
    Pose { r: rot, t: -(rot * centre) }
}

struct Articulated {
    text: String,
    built: Result<(Chain, Vec<Marker>), String>,
    posture: Option<Posture>,
}

fn chain_node(_: &Setup) -> Box<dyn Processor> {
    Box::new(Articulated { text: String::new(), built: Err(String::new()), posture: None })
}

impl Processor for Articulated {
    fn set_texts(&mut self, texts: &[String]) {
        let text = texts.first().cloned().unwrap_or_default();
        if text == self.text {
            return;
        }
        let parsed = parse_chain(&text);
        self.built = if parsed.bad_lines.is_empty() {
            build(&parsed)
        } else {
            let lines: Vec<String> = parsed.bad_lines.iter().take(8).map(usize::to_string).collect();
            Err(format!("chain lines not understood: {}", lines.join(", ")))
        };
        // a changed chain keeps its posture where the angles still fit, so the preview stays put
        if let (Ok((chain, _)), Some(p)) = (&self.built, &mut self.posture) {
            p.angles.resize(chain.dof(), 0.0);
        }
        self.text = text;
    }

    fn problem(&self) -> Option<String> {
        match &self.built {
            Err(e) if !e.is_empty() => Some(e.clone()),
            Ok((_, markers)) if markers.is_empty() => Some("the chain has no markers: tie tracks to its joints in the Tracks panel".into()),
            _ => None,
        }
    }

    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let img = input(i, 1).texture();
        let (w, h) = img.map_or((1920.0, 1080.0), |im| (f64::from(im.width), f64::from(im.height)));
        let fov = input(i, 8).control().filter(|f| f.is_finite() && *f > 0.0).unwrap_or(pv(p, 0)).clamp(5.0, 150.0);
        let k = Intrinsics::pinhole(w, h, w * 0.5 / (fov.to_radians() * 0.5).tan());
        let c = |n: usize| input(i, n).control().filter(|v| v.is_finite()).unwrap_or(0.0);
        let cam = camera_pose([c(2), c(3), c(4)], c(5), c(6), c(7));
        let Ok((chain, markers)) = &self.built else { return };
        let start = self.posture.clone().unwrap_or_else(|| {
            // a fresh chain starts in front of the camera
            let mut rest = chain.rest();
            let at = cam.inverse().apply(&Vector3::new(0.0, 0.0, pv(p, 1)));
            rest.root[3..].copy_from_slice(at.as_slice());
            rest
        });
        let seen: BTreeMap<u32, (f64, f64)> = input(i, 0)
            .track()
            .map(|t| pixels(t, w as usize, h as usize).into_iter().filter(|q| q.3 > 0.0).map(|(id, x, y, _)| (id, (x, y))).collect())
            .unwrap_or_default();
        let (posture, rms) = solve_frame(chain, markers, &seen, &k, &cam, &start);
        let posture = if rms.is_finite() { posture } else { start };
        self.posture = Some(posture.clone());
        let frames = chain.forward(&posture);
        let joints: Vec<[f32; 3]> = frames.iter().map(|f| [f.t.x as f32, f.t.y as f32, f.t.z as f32]).collect();
        set(o, 1, Value::Geometry(Arc::new(Points::new(joints.clone(), vec![[1.0, 0.6, 0.2, 1.0]; joints.len()]))));
        set(o, 2, Value::Control(if rms.is_finite() { rms } else { -1.0 }));
        for (slot, v) in [(3, posture.root[3]), (4, posture.root[4]), (5, posture.root[5])] {
            set(o, slot, Value::Control(v));
        }
        for a in 0..ANGLES {
            set(o, 6 + a, Value::Control(posture.angles.get(a).map_or(0.0, |v| v.to_degrees())));
        }
        let angles: Vec<String> = posture.angles.iter().map(|a| format!("{:.4}", a.to_degrees())).collect();
        let json = format!(
            "{{\"error_px\":{},\"root\":[{}],\"angles_deg\":[{}]}}",
            if rms.is_finite() { format!("{rms:.4}") } else { "null".into() },
            posture.root.iter().map(|v| format!("{v:.5}")).collect::<Vec<_>>().join(","),
            angles.join(",")
        );
        set(o, 6 + ANGLES, Value::Data(Arc::from(json)));
        if let Some(img) = img {
            let mut ov = (**img).clone();
            let px = |x: &Vector3<f64>| k.project(&cam.apply(x)).map(|(u, v)| (u as f32, v as f32));
            let bone = [1.0, 0.6, 0.2, 1.0];
            for (j, f) in chain.joints.iter().zip(&frames) {
                let parent = j.parent.and_then(|q| frames.get(q)).map(|pf| pf.t);
                if let (Some(a), Some(b)) = (parent.as_ref().and_then(px), px(&f.t)) {
                    line(&mut ov, a, b, bone);
                }
                if let Some((x, y)) = px(&f.t) {
                    line(&mut ov, (x - 3.0, y), (x + 3.0, y), bone);
                    line(&mut ov, (x, y - 3.0), (x, y + 3.0), bone);
                }
            }
            // each marker: where the chain puts it, joined to where its track is
            let pred = chain.markers(&posture, markers);
            for (m, at) in markers.iter().zip(pred) {
                let (Some(at), Some(obs)) = (at.as_ref().and_then(px), seen.get(&m.track)) else { continue };
                line(&mut ov, at, (obs.0 as f32, obs.1 as f32), [0.2, 1.0, 0.35, 1.0]);
            }
            set(o, 0, Value::Texture(Arc::new(ov)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Image, TrackPoint, Tracks};

    const ARM: &str = "joint base parent - at 0 0 0 fixed\n\
                       joint shoulder parent base at 0.5 0 0 hinge 0 1 0 -170 170\n\
                       joint elbow parent shoulder at 1 0 0 hinge 0 0 1 -120 120\n\
                       marker 0 on base at 0 0 0\nmarker 1 on base at 0 0.3 0\nmarker 2 on base at 0 0 0.3\nmarker 3 on base at 0.3 0 0\n\
                       marker 4 on shoulder at 0.5 0 0\nmarker 5 on shoulder at 1 0 0\nmarker 6 on shoulder at 0.5 0.2 0\n\
                       marker 7 on elbow at 0.5 0 0\nmarker 8 on elbow at 0.8 0 0\nmarker 9 on elbow at 0.4 0.2 0\n";

    #[test]
    fn a_chain_text_reads_back_as_written_and_bad_lines_are_named() {
        let c = parse_chain(ARM);
        assert!(c.bad_lines.is_empty() && c.joints.len() == 3 && c.markers.len() == 10);
        assert_eq!(parse_chain(&chain_text(&c)), c);
        let bad = parse_chain("joint a parent - at 0 0 0 fixed\njoint b parent - at x 0 0 ball\nmarker 1 on a at 0 0 nan\n");
        assert_eq!(bad.bad_lines, vec![2, 3]);
        assert!(build(&parse_chain("joint a parent b at 0 0 0 fixed\njoint b parent - at 0 0 0 fixed")).is_err(), "a parent must come first");
    }

    #[test]
    fn the_camera_from_the_solves_angles_looks_where_the_solve_said() {
        for (pan, tilt, roll) in [(0.0, 0.0, 0.0), (30.0, -10.0, 5.0), (-120.0, 40.0, -20.0)] {
            let pose = camera_pose([1.0, 2.0, 3.0], pan, tilt, roll);
            let m = pose.r.transpose();
            let f = m.column(2);
            assert!((f.x.atan2(f.z).to_degrees() - pan).abs() < 1e-6);
            assert!(((-f.y).asin().to_degrees() - tilt).abs() < 1e-6);
            let right = m.column(0);
            assert!((right.y.atan2((right.x * right.x + right.z * right.z).sqrt()).to_degrees() - roll).abs() < 1e-6);
            assert!((pose.center() - Vector3::new(1.0, 2.0, 3.0)).norm() < 1e-9);
        }
    }

    #[test]
    fn the_arm_follows_its_tracks_and_an_edit_shows_at_once() {
        let (w, h) = (1280.0, 720.0);
        let k = Intrinsics::pinhole(w, h, w * 0.5 / (50f64.to_radians() * 0.5).tan());
        let (chain, markers) = build(&parse_chain(ARM)).unwrap();
        let truth = Posture { root: [0.0, 0.2, 0.0, -0.5, 0.0, 6.0], angles: vec![0.4, -0.6] };
        let pts = chain.markers(&truth, &markers);
        let tracks = Value::Track(Arc::new(Tracks {
            points: markers
                .iter()
                .zip(&pts)
                .filter_map(|(m, x)| {
                    let (u, v) = k.project(x.as_ref()?)?;
                    Some(TrackPoint { id: m.track, x: ((u + 0.5) / w) as f32, y: ((v + 0.5) / h) as f32, score: 1.0 })
                })
                .collect(),
        }));
        let frame = Value::Texture(Arc::new(Image::filled(w as u32, h as u32, [0.1, 0.1, 0.1, 1.0])));
        let params = crate::def("track.chain").unwrap().resolve(&Default::default());
        let mut node = chain_node(&Setup { sample_rate: 48_000.0, frame_rate: 30.0, seed: 0 });
        node.set_texts(&[ARM.to_string()]);
        let mut o = vec![Value::None; 13];
        for _ in 0..10 {
            node.process(&Cx::at(0.0, 0.03, 0), &params, &[&tracks, &frame], &mut o);
        }
        assert!(o[2].control().is_some_and(|e| (0.0..0.5).contains(&e)), "{:?}", o[2]);
        assert!((o[6].control().unwrap() - 0.4f64.to_degrees()).abs() < 1.0, "{:?}", o[6]);
        // a wrong elbow axis cannot fit the tracks: the error says so on the very next frame
        node.set_texts(&[ARM.replace("hinge 0 0 1 -120 120", "hinge 1 0 0 -120 120")]);
        node.process(&Cx::at(0.0, 0.03, 0), &params, &[&tracks, &frame], &mut o);
        assert!(o[2].control().is_some_and(|e| e > 1.0), "{:?}", o[2]);
        assert!(o[0].texture().is_some());
    }
}
