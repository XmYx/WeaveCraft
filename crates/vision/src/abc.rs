//! A solve as an Alembic file (the openly specified, BSD-licensed scene cache format) in its
//! Ogawa container: an Xform with one matrix per solved frame and a Camera under it with its focal
//! length and film back per frame, and the solved points as a static Points object.
//!
//! The Ogawa container is a tree of groups (a child count, then 64-bit child offsets) and data
//! blocks (a 64-bit size, then bytes); an offset with its top bit set is data. Alembic lays its
//! objects and properties out on that tree: an object's group holds its property compound, its
//! child objects and a block of child headers; a compound holds its properties and a block of
//! property headers; a property holds its samples, each prefixed by a 16-byte digest.
//!
//! Alembic is Y up with cameras looking down -Z, like the USD export, so the frames go out as the
//! other exports compute them.

use nalgebra::Vector3;

use crate::export::{ExportOptions, flip, frames};
use crate::solve::Solution;

/// The most points written.
pub const MAX_POINTS: usize = 2_000_000;

/// The top bit of a child offset marks data.
const DATA: u64 = 1 << 63;

/// The container's version and the library version the layout follows (1.7.x).
const FILE_VERSION: i32 = 0;
const LIBRARY_VERSION: i32 = 10_709;

/// Plain data types, by their number in the format.
#[derive(Clone, Copy)]
enum Pod {
    Bool = 0,
    U8 = 1,
    U32 = 5,
    U64 = 7,
    F32 = 10,
    F64 = 11,
}

/// A property and its samples.
enum Prop {
    Compound {
        name: &'static str,
        meta: String,
        props: Vec<Prop>,
    },
    /// `count` samples on time sampling `ts`; when `samples` holds one, it stands for all of them.
    Scalar {
        name: &'static str,
        meta: &'static str,
        pod: Pod,
        extent: u8,
        ts: u32,
        count: u32,
        samples: Vec<Vec<u8>>,
    },
    /// One sample of `points` elements on time sampling 0.
    Array {
        name: &'static str,
        meta: &'static str,
        pod: Pod,
        extent: u8,
        points: usize,
        bytes: Vec<u8>,
    },
}

/// An object, its properties and its children.
struct Obj {
    name: &'static str,
    meta: String,
    props: Vec<Prop>,
    children: Vec<Obj>,
}

/// The Ogawa file being built; children are written before the groups that list them.
struct Ogawa {
    buf: Vec<u8>,
}

impl Ogawa {
    fn data(&mut self, bytes: &[u8]) -> u64 {
        if bytes.is_empty() {
            return DATA;
        }
        let at = self.buf.len() as u64;
        self.buf.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        self.buf.extend_from_slice(bytes);
        at | DATA
    }

    fn group(&mut self, children: &[u64]) -> u64 {
        if children.is_empty() {
            return 0;
        }
        let at = self.buf.len() as u64;
        self.buf.extend_from_slice(&(children.len() as u64).to_le_bytes());
        for c in children {
            self.buf.extend_from_slice(&c.to_le_bytes());
        }
        at
    }

    /// A sample: its digest, then its bytes.
    fn sample(&mut self, bytes: &[u8]) -> u64 {
        let mut b = digest(bytes).to_vec();
        b.extend_from_slice(bytes);
        self.data(&b)
    }

    /// Writes a compound's properties; the compound's group.
    fn compound(&mut self, props: &[Prop]) -> u64 {
        let mut children = Vec::with_capacity(props.len() + 1);
        let mut headers = Vec::new();
        for p in props {
            children.push(self.property(p));
            header(&mut headers, p);
        }
        if !headers.is_empty() {
            children.push(self.data(&headers));
        }
        self.group(&children)
    }

    fn property(&mut self, p: &Prop) -> u64 {
        match p {
            Prop::Compound { props, .. } => self.compound(props),
            Prop::Scalar { samples, .. } => {
                let children: Vec<u64> = samples.iter().map(|s| self.sample(s)).collect();
                self.group(&children)
            }
            Prop::Array { bytes, .. } => {
                // the sample, then its dimensions (none for a plain one-dimensional array)
                let at = self.sample(bytes);
                self.group(&[at, DATA])
            }
        }
    }

    /// Writes an object; its group.
    fn object(&mut self, o: &Obj) -> u64 {
        let mut children = vec![self.compound(&o.props)];
        let mut headers = Vec::new();
        for c in &o.children {
            children.push(self.object(c));
            headers.extend_from_slice(&(c.name.len() as u32).to_le_bytes());
            headers.extend_from_slice(c.name.as_bytes());
            if c.meta.is_empty() {
                headers.push(0);
            } else {
                headers.push(0xff);
                headers.extend_from_slice(&(c.meta.len() as u32).to_le_bytes());
                headers.extend_from_slice(c.meta.as_bytes());
            }
        }
        // the property and child hashes (left zero: readers do not check them)
        headers.extend_from_slice(&[0; 32]);
        children.push(self.data(&headers));
        self.group(&children)
    }
}

/// A 128-bit digest of a sample, so equal samples share a digest and different ones do not.
fn digest(bytes: &[u8]) -> [u8; 16] {
    let mut a: u64 = 0xcbf2_9ce4_8422_2325;
    let mut b: u64 = 0x6c62_272e_07bb_0142 ^ bytes.len() as u64;
    for &x in bytes {
        a = (a ^ u64::from(x)).wrapping_mul(0x0000_0100_0000_01b3);
        b = (b ^ u64::from(x)).wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(29);
    }
    let mut out = [0; 16];
    out[..8].copy_from_slice(&a.to_le_bytes());
    out[8..].copy_from_slice(&b.to_le_bytes());
    out
}

/// `v` in 1, 2 or 4 bytes by the size hint.
fn push_hint(out: &mut Vec<u8>, v: u32, hint: u32) {
    let b = v.to_le_bytes();
    match hint {
        0 => out.push(b[0]),
        1 => out.extend_from_slice(&b[..2]),
        _ => out.extend_from_slice(&b),
    }
}

/// Appends `p`'s header to a compound's header block.
fn header(out: &mut Vec<u8>, p: &Prop) {
    // (property type, scalar-like, data type, extent, time sampling, samples, samples written)
    let (name, meta, kind): (&str, &str, _) = match p {
        Prop::Compound { name, meta, .. } => (name, meta.as_str(), None),
        Prop::Scalar { name, meta, pod, extent, ts, count, samples } => (name, meta, Some((1, true, *pod, *extent, *ts, *count, samples.len()))),
        Prop::Array { name, meta, pod, extent, points, .. } => (name, meta, Some((2, *points == 1, *pod, *extent, 0, 1, 1))),
    };
    let (count, ts) = kind.map_or((0, 0), |k| (k.5, k.4));
    let widest = u32::try_from(meta.len().max(name.len())).unwrap_or(u32::MAX).max(count).max(ts);
    let hint = match widest {
        0..=255 => 0,
        256..=65535 => 1,
        _ => 2,
    };
    // metadata is written inline (index 0xff) or is empty (index 0)
    let mut info = (hint << 2) | if meta.is_empty() { 0 } else { 0xff << 20 };
    match kind {
        None => push_hint(out, info, 2),
        Some((ptype, scalar_like, pod, extent, ts, count, written)) => {
            info |= ptype | u32::from(scalar_like) | ((pod as u32) << 4) | (u32::from(extent) << 12);
            if ts != 0 {
                info |= 0x100;
            }
            // one written sample stands for all of them; otherwise every sample is written
            if written <= 1 {
                info |= 0x800;
            }
            info |= 0x400; // every sample has the same size
            push_hint(out, info, 2);
            push_hint(out, count, hint);
            if ts != 0 {
                push_hint(out, ts, hint);
            }
        }
    }
    push_hint(out, u32::try_from(name.len()).unwrap_or(0), hint);
    out.extend_from_slice(name.as_bytes());
    if !meta.is_empty() {
        push_hint(out, u32::try_from(meta.len()).unwrap_or(0), hint);
        out.extend_from_slice(meta.as_bytes());
    }
}

fn f64s(v: &[f64]) -> Vec<u8> {
    v.iter().flat_map(|x| if x.is_finite() { *x } else { 0.0 }.to_le_bytes()).collect()
}

fn scalar(name: &'static str, meta: &'static str, pod: Pod, extent: u8, ts: u32, count: u32, samples: Vec<Vec<u8>>) -> Prop {
    Prop::Scalar { name, meta, pod, extent, ts, count, samples }
}

/// The file for `sol`; `None` when nothing was solved.
pub fn to_abc(sol: &Solution, o: &ExportOptions) -> Option<Vec<u8>> {
    let all = frames(sol, o);
    let first = all.first()?.0;
    let k = sol.camera_of(first)?;
    let n = u32::try_from(all.len()).ok()?;
    let fps = o.fps();
    let mm = o.sensor() / k.width.max(1.0);
    let back = o.sensor() * k.height / k.width.max(1.0) / k.aspect.max(1e-6);

    // the transform: one 4x4 matrix per frame, row vectors (each row is where an axis points)
    let matrices: Vec<Vec<u8>> = all
        .iter()
        .map(|(_, r, c, _)| {
            let mut m = [0.0; 16];
            for j in 0..3 {
                for i in 0..3 {
                    m[j * 4 + i] = r[(i, j)];
                }
            }
            m[12..15].copy_from_slice(&[c.x, c.y, c.z]);
            m[15] = 1.0;
            f64s(&m)
        })
        .collect();
    let first_m = matrices.first().cloned().unwrap_or_default();
    let anim: Vec<u32> = (0..16u32)
        .filter(|i| matrices.iter().any(|m| m.get(*i as usize * 8..*i as usize * 8 + 8) != first_m.get(*i as usize * 8..*i as usize * 8 + 8)))
        .collect();
    let mut xform = vec![
        scalar(".inherits", "", Pod::Bool, 1, 1, n, vec![vec![1]]),
        // one op: a whole matrix
        scalar(".ops", "", Pod::U8, 1, 0, 1, vec![vec![0x30]]),
        scalar(".vals", "", Pod::F64, 16, 1, n, matrices),
        scalar("isNotConstantIdentity", "", Pod::Bool, 1, 0, 1, vec![vec![1]]),
    ];
    if !anim.is_empty() {
        xform.push(Prop::Array {
            name: ".animChans",
            meta: "",
            pod: Pod::U32,
            extent: 1,
            points: anim.len(),
            bytes: anim.iter().flat_map(|a| a.to_le_bytes()).collect(),
        });
    }

    // the camera: 16 numbers per frame (focal length in mm, apertures and offsets in cm)
    let cores: Vec<Vec<u8>> = all
        .iter()
        .map(|(_, _, _, focal)| {
            f64s(&[
                *focal,
                o.sensor() / 10.0,
                (k.cx - k.width / 2.0) * mm / 10.0,
                back / 10.0,
                -(k.cy - k.height / 2.0) * mm / 10.0,
                1.0,
                0.0,
                0.0,
                0.0,
                0.0,
                5.6,
                5.0,
                0.0,
                1.0 / (2.0 * fps),
                0.1,
                100_000.0,
            ])
        })
        .collect();
    let camera = Obj {
        name: "SolvedCameraShape",
        meta: "schema=AbcGeom_Camera_v1;schemaObjTitle=AbcGeom_Camera_v1:.geom".into(),
        props: vec![Prop::Compound { name: ".geom", meta: "schema=AbcGeom_Camera_v1".into(), props: vec![scalar(".core", "", Pod::F64, 16, 1, n, cores)] }],
        children: Vec::new(),
    };
    let xform_meta = || "schema=AbcGeom_Xform_v3;schemaObjTitle=AbcGeom_Xform_v3:.xform".to_string();
    let mut top = vec![Obj {
        name: "SolvedCamera",
        meta: xform_meta(),
        props: vec![Prop::Compound { name: ".xform", meta: "schema=AbcGeom_Xform_v3".into(), props: xform }],
        children: vec![camera],
    }];

    // the points, static
    let f = flip();
    let pts: Vec<Vector3<f64>> = sol.points.values().filter(|q| q.iter().all(|v| v.is_finite())).take(MAX_POINTS).map(|q| f * q).collect();
    if !pts.is_empty() {
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        for q in &pts {
            for a in 0..3 {
                lo[a] = lo[a].min(q[a]);
                hi[a] = hi[a].max(q[a]);
            }
        }
        let geom = vec![
            scalar(".selfBnds", "interpretation=box", Pod::F64, 6, 0, 1, vec![f64s(&[lo[0], lo[1], lo[2], hi[0], hi[1], hi[2]])]),
            Prop::Array {
                name: "P",
                meta: "geoScope=var;interpretation=point",
                pod: Pod::F32,
                extent: 3,
                points: pts.len(),
                bytes: pts.iter().flat_map(|q| [q.x as f32, q.y as f32, q.z as f32]).flat_map(f32::to_le_bytes).collect(),
            },
            Prop::Array {
                name: ".pointIds",
                meta: "",
                pod: Pod::U64,
                extent: 1,
                points: pts.len(),
                bytes: (0..pts.len() as u64).flat_map(u64::to_le_bytes).collect(),
            },
        ];
        top.push(Obj {
            name: "TrackPoints",
            meta: xform_meta(),
            props: vec![Prop::Compound {
                name: ".xform",
                meta: "schema=AbcGeom_Xform_v3".into(),
                props: vec![scalar(".inherits", "", Pod::Bool, 1, 0, 1, vec![vec![1]])],
            }],
            children: vec![Obj {
                name: "TrackPointsShape",
                meta: "schema=AbcGeom_Points_v1;schemaBaseType=AbcGeom_GeomBase_v1;schemaObjTitle=AbcGeom_Points_v1:.geom".into(),
                props: vec![Prop::Compound { name: ".geom", meta: "schema=AbcGeom_Points_v1;schemaBaseType=AbcGeom_GeomBase_v1".into(), props: geom }],
                children: Vec::new(),
            }],
        });
    }
    let root = Obj { name: "ABC", meta: String::new(), props: Vec::new(), children: top };

    // time samplings: 0 is the default (one sample at 0); 1 is the solved frames' times
    let mut times = Vec::new();
    times.extend_from_slice(&1u32.to_le_bytes());
    times.extend_from_slice(&1.0f64.to_le_bytes());
    times.extend_from_slice(&1u32.to_le_bytes());
    times.extend_from_slice(&0.0f64.to_le_bytes());
    times.extend_from_slice(&n.to_le_bytes());
    times.extend_from_slice(&(f64::MAX / 32.0).to_le_bytes()); // acyclic: each time is listed
    times.extend_from_slice(&n.to_le_bytes());
    for (v, ..) in &all {
        times.extend_from_slice(&((*v + 1) as f64 / fps).to_le_bytes());
    }

    let mut w = Ogawa { buf: Vec::new() };
    w.buf.extend_from_slice(b"Ogawa");
    w.buf.extend_from_slice(&[0xff, 0, 1]);
    w.buf.extend_from_slice(&[0; 8]);
    let version = w.data(&FILE_VERSION.to_le_bytes());
    let library = w.data(&LIBRARY_VERSION.to_le_bytes());
    let objects = w.object(&root);
    let meta = w.data(b"_ai_Application=WeaveCraft camera solve");
    let sampling = w.data(&times);
    let top_group = w.group(&[version, library, objects, meta, sampling, DATA]);
    w.buf.get_mut(8..16)?.copy_from_slice(&top_group.to_le_bytes());
    Some(w.buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::{Intrinsics, Pose};
    use nalgebra::Matrix3;

    /// A tiny reader: a child of a group is a group or a data block.
    #[derive(Debug)]
    enum Node {
        Group(Vec<Node>),
        Data(Vec<u8>),
    }

    fn u64_at(b: &[u8], at: usize) -> u64 {
        u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
    }

    fn read(b: &[u8], off: u64, depth: usize) -> Node {
        assert!(depth < 32);
        if off & DATA != 0 {
            let at = (off & !DATA) as usize;
            if at == 0 {
                return Node::Data(Vec::new());
            }
            let len = u64_at(b, at) as usize;
            return Node::Data(b[at + 8..at + 8 + len].to_vec());
        }
        if off == 0 {
            return Node::Group(Vec::new());
        }
        let at = off as usize;
        let count = u64_at(b, at) as usize;
        Node::Group((0..count).map(|i| read(b, u64_at(b, at + 8 + i * 8), depth + 1)).collect())
    }

    fn group(n: &Node) -> &[Node] {
        match n {
            Node::Group(g) => g,
            Node::Data(_) => panic!("expected a group, got data"),
        }
    }

    fn data(n: &Node) -> &[u8] {
        match n {
            Node::Data(d) => d,
            Node::Group(_) => panic!("expected data, got a group"),
        }
    }

    /// The child object names in an object's header block.
    fn child_names(obj: &[Node]) -> Vec<String> {
        let d = data(obj.last().unwrap());
        let d = &d[..d.len() - 32];
        let mut pos = 0;
        let mut out = Vec::new();
        while pos < d.len() {
            let len = u32::from_le_bytes(d[pos..pos + 4].try_into().unwrap()) as usize;
            out.push(String::from_utf8(d[pos + 4..pos + 4 + len].to_vec()).unwrap());
            pos += 4 + len;
            if d[pos] == 0xff {
                let m = u32::from_le_bytes(d[pos + 1..pos + 5].try_into().unwrap()) as usize;
                pos += 5 + m;
            } else {
                pos += 1;
            }
        }
        out
    }

    /// (name, sample count) of each property in a compound's header block.
    fn props(compound: &[Node]) -> Vec<(String, u32)> {
        let d = data(compound.last().unwrap());
        let mut pos = 0;
        let mut out = Vec::new();
        let get = |pos: &mut usize, hint: u32| -> u32 {
            let w = [1, 2, 4][hint as usize];
            let mut b = [0u8; 4];
            b[..w].copy_from_slice(&d[*pos..*pos + w]);
            *pos += w;
            u32::from_le_bytes(b)
        };
        while pos < d.len() {
            let info = get(&mut pos, 2);
            let hint = (info >> 2) & 3;
            let mut count = 0;
            if info & 3 != 0 {
                count = get(&mut pos, hint);
                if info & 0x200 != 0 {
                    get(&mut pos, hint);
                    get(&mut pos, hint);
                }
                if info & 0x100 != 0 {
                    get(&mut pos, hint);
                }
            }
            let len = get(&mut pos, hint) as usize;
            out.push((String::from_utf8(d[pos..pos + len].to_vec()).unwrap(), count));
            pos += len;
            if (info >> 20) & 0xff == 0xff {
                let m = get(&mut pos, hint) as usize;
                pos += m;
            }
        }
        out
    }

    fn shot(views: usize) -> Solution {
        let k = Intrinsics::pinhole(1920.0, 1080.0, 1920.0);
        let mut sol = Solution { cameras: vec![k], view_camera: vec![0; views], ..Solution::default() };
        sol.poses = (0..views).map(|v| if v == 1 { None } else { Some(Pose { r: Matrix3::identity(), t: Vector3::new(-(v as f64), 0.0, 5.0) }) }).collect();
        sol.points.insert(7, Vector3::new(0.0, 2.0, 1.0));
        sol
    }

    #[test]
    fn the_groups_parse_back_with_one_sample_per_solved_frame() {
        let sol = shot(6);
        let b = to_abc(&sol, &ExportOptions::default()).unwrap();
        assert!(b.starts_with(b"Ogawa"));
        let root = read(&b, u64_at(&b, 8), 0);
        let root = group(&root);
        assert!(root.len() >= 6);
        let top = group(&root[2]);
        assert_eq!(child_names(top), ["SolvedCamera", "TrackPoints"]);
        let cam_xform = group(&top[1]);
        assert_eq!(child_names(cam_xform), ["SolvedCameraShape"]);
        let xform = group(&group(&cam_xform[0])[0]);
        let solved = sol.solved_views() as u32;
        assert!(props(xform).contains(&(".vals".into(), solved)), "{:?}", props(xform));
        let vals = group(&xform[2]);
        assert_eq!(vals.len(), solved as usize, "a matrix is written for each solved frame");
        assert!(vals.iter().all(|v| data(v).len() == 16 + 16 * 8));
        let shape = group(&cam_xform[1]);
        let geom = group(&group(&shape[0])[0]);
        assert_eq!(props(geom), [(".core".into(), solved)]);
        // the time sampling block lists a time for each solved frame
        let times = data(&root[4]);
        assert_eq!(times.len(), (4 + 8 + 4 + 8) + (4 + 8 + 4 + 8 * solved as usize));
    }

    #[test]
    fn the_camera_matrix_carries_its_position_in_the_last_row() {
        let sol = shot(3);
        let b = to_abc(&sol, &ExportOptions::default()).unwrap();
        let root = read(&b, u64_at(&b, 8), 0);
        let top = group(&group(&root)[2]);
        let xform = group(&group(&group(&top[1])[0])[0]);
        let vals = group(&xform[2]);
        let row = |s: &[u8], i: usize| f64::from_le_bytes(s[16 + i * 8..24 + i * 8].try_into().unwrap());
        let (a, z) = (data(&vals[0]), data(&vals[1]));
        // view 2 sits two units right of view 0, at the same depth
        assert!(row(z, 12) > row(a, 12));
        assert!((row(z, 14) - row(a, 14)).abs() < 1e-12);
        assert!((row(a, 15) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn nothing_solved_writes_nothing_and_hostile_numbers_stay_finite() {
        assert!(to_abc(&Solution::default(), &ExportOptions::default()).is_none());
        let mut sol = shot(2);
        sol.points.insert(9, Vector3::new(f64::NAN, 0.0, 0.0));
        sol.poses[0] = Some(Pose { r: Matrix3::identity(), t: Vector3::new(f64::NAN, 0.0, 1.0) });
        let b = to_abc(&sol, &ExportOptions { fps: -3.0, sensor_width_mm: f64::INFINITY }).unwrap();
        let root = read(&b, u64_at(&b, 8), 0);
        assert!(group(&root).len() >= 6);
    }
}
