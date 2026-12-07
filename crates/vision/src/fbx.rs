//! A solve as a binary FBX 7.4 file: the animated camera (translation, rotation and focal length
//! keyed per solved frame) and the solved points as a vertex-only mesh, in a Y-up, metre-scaled
//! scene.
//!
//! Written from the publicly described binary layout: a 27-byte header, then node records (end
//! offset, property count, property bytes, name, typed properties, nested records closed by a
//! 13-byte null record), a null record after the top level and a footer. Arrays are stored
//! uncompressed. FBX cameras look down their local +X with Y up, so each camera's rotation is
//! turned a quarter turn about Y from the Y-up, -Z-looking camera the other exports write.

use nalgebra::{Matrix3, Vector3};

use crate::export::{ExportOptions, euler_track, euler_xyz, flip, frames};
use crate::solve::Solution;

/// The most points written into the point mesh.
pub const MAX_POINTS: usize = 100_000;

/// FBX time units per second.
const KTIME_PER_SECOND: f64 = 46_186_158_000.0;

/// The file format version written.
const VERSION: u32 = 7400;

/// One typed property of a node record.
enum Prop {
    Bool(bool),
    I32(i32),
    I64(i64),
    F64(f64),
    Str(String),
    Raw(Vec<u8>),
    F64s(Vec<f64>),
    F32s(Vec<f32>),
    I32s(Vec<i32>),
    I64s(Vec<i64>),
}

/// One node record.
struct Node {
    name: &'static str,
    props: Vec<Prop>,
    children: Vec<Node>,
}

fn node(name: &'static str, props: Vec<Prop>, children: Vec<Node>) -> Node {
    Node { name, props, children }
}

fn s(v: &str) -> Prop {
    Prop::Str(v.to_string())
}

/// An object's name and class as FBX stores them: `name\0\x01Class`.
fn named(name: &str, class: &str) -> Prop {
    Prop::Str(format!("{name}\u{0}\u{1}{class}"))
}

/// One `P` entry of a `Properties70` block.
fn p(name: &str, kind: &str, kind2: &str, flags: &str, values: Vec<Prop>) -> Node {
    let mut props = vec![s(name), s(kind), s(kind2), s(flags)];
    props.extend(values);
    node("P", props, Vec::new())
}

fn props70(ps: Vec<Node>) -> Node {
    node("Properties70", Vec::new(), ps)
}

/// A finite number (FBX readers take NaN badly).
fn fin(v: f64) -> f64 {
    if v.is_finite() { v } else { 0.0 }
}

fn put_u32(out: &mut Vec<u8>, v: usize) -> Option<()> {
    out.extend_from_slice(&u32::try_from(v).ok()?.to_le_bytes());
    Some(())
}

fn put_array(out: &mut Vec<u8>, code: u8, count: usize, bytes: impl Iterator<Item = u8>) -> Option<()> {
    out.push(code);
    put_u32(out, count)?;
    put_u32(out, 0)?; // not compressed
    let at = out.len();
    put_u32(out, 0)?;
    let start = out.len();
    out.extend(bytes);
    let len = u32::try_from(out.len() - start).ok()?;
    out.get_mut(at..at + 4)?.copy_from_slice(&len.to_le_bytes());
    Some(())
}

fn put_prop(out: &mut Vec<u8>, prop: &Prop) -> Option<()> {
    match prop {
        Prop::Bool(b) => out.extend_from_slice(&[b'C', u8::from(*b)]),
        Prop::I32(v) => {
            out.push(b'I');
            out.extend_from_slice(&v.to_le_bytes());
        }
        Prop::I64(v) => {
            out.push(b'L');
            out.extend_from_slice(&v.to_le_bytes());
        }
        Prop::F64(v) => {
            out.push(b'D');
            out.extend_from_slice(&fin(*v).to_le_bytes());
        }
        Prop::Str(v) => {
            out.push(b'S');
            put_u32(out, v.len())?;
            out.extend_from_slice(v.as_bytes());
        }
        Prop::Raw(v) => {
            out.push(b'R');
            put_u32(out, v.len())?;
            out.extend_from_slice(v);
        }
        Prop::F64s(v) => put_array(out, b'd', v.len(), v.iter().flat_map(|x| fin(*x).to_le_bytes()))?,
        Prop::F32s(v) => put_array(out, b'f', v.len(), v.iter().flat_map(|x| if x.is_finite() { *x } else { 0.0 }.to_le_bytes()))?,
        Prop::I32s(v) => put_array(out, b'i', v.len(), v.iter().flat_map(|x| x.to_le_bytes()))?,
        Prop::I64s(v) => put_array(out, b'l', v.len(), v.iter().flat_map(|x| x.to_le_bytes()))?,
    }
    Some(())
}

/// Writes `n` as a record; `None` when the file would outgrow the 32-bit offsets.
fn put_node(out: &mut Vec<u8>, n: &Node) -> Option<()> {
    let start = out.len();
    out.extend_from_slice(&[0; 12]);
    out.push(u8::try_from(n.name.len()).ok()?);
    out.extend_from_slice(n.name.as_bytes());
    let props = out.len();
    for prop in &n.props {
        put_prop(out, prop)?;
    }
    let props_len = out.len() - props;
    for c in &n.children {
        put_node(out, c)?;
    }
    if !n.children.is_empty() || n.props.is_empty() {
        out.extend_from_slice(&[0; 13]);
    }
    let end = u32::try_from(out.len()).ok()?;
    let head = out.get_mut(start..start + 12)?;
    head[0..4].copy_from_slice(&end.to_le_bytes());
    head[4..8].copy_from_slice(&u32::try_from(n.props.len()).ok()?.to_le_bytes());
    head[8..12].copy_from_slice(&u32::try_from(props_len).ok()?.to_le_bytes());
    Some(())
}

/// One animation curve object with linear keys.
fn curve(id: i64, times: &[i64], values: &[f64]) -> Node {
    let n = i32::try_from(times.len()).unwrap_or(i32::MAX);
    node(
        "AnimationCurve",
        vec![Prop::I64(id), named("", "AnimCurve"), s("")],
        vec![
            node("Default", vec![Prop::F64(values.first().copied().unwrap_or(0.0))], Vec::new()),
            node("KeyVer", vec![Prop::I32(4009)], Vec::new()),
            node("KeyTime", vec![Prop::I64s(times.to_vec())], Vec::new()),
            node("KeyValueFloat", vec![Prop::F32s(values.iter().map(|v| *v as f32).collect())], Vec::new()),
            // one attribute shared by every key: linear interpolation
            node("KeyAttrFlags", vec![Prop::I32s(vec![0x0000_0004])], Vec::new()),
            node("KeyAttrDataFloat", vec![Prop::F32s(vec![0.0; 4])], Vec::new()),
            node("KeyAttrRefCount", vec![Prop::I32s(vec![n])], Vec::new()),
        ],
    )
}

/// A curve node object with one channel per name.
fn curve_node(id: i64, name: &str, channels: &[(&str, f64)]) -> Node {
    let ps = channels.iter().map(|(c, v)| p(&format!("d|{c}"), "Number", "", "A", vec![Prop::F64(*v)])).collect();
    node("AnimationCurveNode", vec![Prop::I64(id), named(name, "AnimCurveNode"), s("")], vec![props70(ps)])
}

fn connect(kind: &str, child: i64, parent: i64, prop: Option<&str>) -> Node {
    let mut props = vec![s(kind), Prop::I64(child), Prop::I64(parent)];
    props.extend(prop.map(s));
    node("C", props, Vec::new())
}

/// The file for `sol`; `None` when nothing was solved.
pub fn to_fbx(sol: &Solution, o: &ExportOptions) -> Option<Vec<u8>> {
    let all = frames(sol, o);
    let (first, last) = (all.first()?.0, all.last()?.0);
    let k = sol.camera_of(first)?;
    let fps = o.fps();
    let tick = |frame: usize| (frame as f64 / fps * KTIME_PER_SECOND).round() as i64;
    // time 0 is the first frame of the importing app (view 0)
    let times: Vec<i64> = all.iter().map(|f| tick(f.0)).collect();
    // a quarter turn about Y takes the camera's +X (FBX's view axis) to -Z
    let quarter = Matrix3::new(0.0, 0.0, 1.0, 0.0, 1.0, 0.0, -1.0, 0.0, 0.0);
    let rots: Vec<Matrix3<f64>> = all.iter().map(|f| f.1 * quarter).collect();
    let eul = euler_track(&rots, euler_xyz);
    let inch = 25.4;
    let mm = o.sensor() / k.width.max(1.0);
    let back = o.sensor() * k.height / k.width.max(1.0) / k.aspect.max(1e-6);
    let (start, stop) = (tick(first), tick(last));

    let (attr, model, stack, layer, cn_t, cn_r, cn_f, geo, pts) =
        (1_000_001, 1_000_002, 1_000_003, 1_000_004, 1_000_005, 1_000_006, 1_000_007, 1_000_008, 1_000_009);
    let mut objects = Vec::new();
    let mut links = vec![connect("OO", model, 0, None), connect("OO", attr, model, None)];
    objects.push(node(
        "NodeAttribute",
        vec![Prop::I64(attr), named("SolvedCamera", "NodeAttribute"), s("Camera")],
        vec![
            props70(vec![
                p("FilmWidth", "double", "Number", "", vec![Prop::F64(o.sensor() / inch)]),
                p("FilmHeight", "double", "Number", "", vec![Prop::F64(back / inch)]),
                p("FilmAspectRatio", "double", "Number", "", vec![Prop::F64(o.sensor() / back.max(1e-9))]),
                p("FilmOffsetX", "Number", "", "A", vec![Prop::F64((k.cx - k.width / 2.0) * mm / inch)]),
                p("FilmOffsetY", "Number", "", "A", vec![Prop::F64(-(k.cy - k.height / 2.0) * mm / inch)]),
                p("ApertureMode", "enum", "", "", vec![Prop::I32(3)]),
                p("FocalLength", "Number", "", "A", vec![Prop::F64(all[0].3)]),
                p("AspectWidth", "double", "Number", "", vec![Prop::F64(k.width)]),
                p("AspectHeight", "double", "Number", "", vec![Prop::F64(k.height)]),
            ]),
            node("TypeFlags", vec![s("Camera")], Vec::new()),
            node("GeometryVersion", vec![Prop::I32(124)], Vec::new()),
        ],
    ));
    let c0 = all[0].2;
    objects.push(node(
        "Model",
        vec![Prop::I64(model), named("SolvedCamera", "Model"), s("Camera")],
        vec![
            node("Version", vec![Prop::I32(232)], Vec::new()),
            props70(vec![
                p("Lcl Translation", "Lcl Translation", "", "A", vec![Prop::F64(c0.x), Prop::F64(c0.y), Prop::F64(c0.z)]),
                p("Lcl Rotation", "Lcl Rotation", "", "A", eul[0].iter().map(|v| Prop::F64(*v)).collect()),
                p("DefaultAttributeIndex", "int", "Integer", "", vec![Prop::I32(0)]),
            ]),
            node("Shading", vec![Prop::Bool(true)], Vec::new()),
            node("Culling", vec![s("CullingOff")], Vec::new()),
        ],
    ));

    // animation: stack -> layer -> curve nodes -> curves
    let ktime = |name: &str, v: i64| p(name, "KTime", "Time", "", vec![Prop::I64(v)]);
    objects.push(node(
        "AnimationStack",
        vec![Prop::I64(stack), named("SolvedCamera", "AnimStack"), s("")],
        vec![props70(vec![ktime("LocalStart", start), ktime("LocalStop", stop), ktime("ReferenceStart", start), ktime("ReferenceStop", stop)])],
    ));
    objects.push(node("AnimationLayer", vec![Prop::I64(layer), named("BaseLayer", "AnimLayer"), s("")], Vec::new()));
    links.push(connect("OO", layer, stack, None));
    objects.push(curve_node(cn_t, "T", &[("X", c0.x), ("Y", c0.y), ("Z", c0.z)]));
    objects.push(curve_node(cn_r, "R", &[("X", eul[0][0]), ("Y", eul[0][1]), ("Z", eul[0][2])]));
    objects.push(curve_node(cn_f, "FocalLength", &[("FocalLength", all[0].3)]));
    for (cn, target, prop) in [(cn_t, model, "Lcl Translation"), (cn_r, model, "Lcl Rotation"), (cn_f, attr, "FocalLength")] {
        links.push(connect("OO", cn, layer, None));
        links.push(connect("OP", cn, target, Some(prop)));
    }
    let mut id = 2_000_000;
    let channels: [(i64, &str, Vec<f64>); 7] = [
        (cn_t, "d|X", all.iter().map(|f| f.2.x).collect()),
        (cn_t, "d|Y", all.iter().map(|f| f.2.y).collect()),
        (cn_t, "d|Z", all.iter().map(|f| f.2.z).collect()),
        (cn_r, "d|X", eul.iter().map(|e| e[0]).collect()),
        (cn_r, "d|Y", eul.iter().map(|e| e[1]).collect()),
        (cn_r, "d|Z", eul.iter().map(|e| e[2]).collect()),
        (cn_f, "d|FocalLength", all.iter().map(|f| f.3).collect()),
    ];
    for (cn, prop, values) in &channels {
        id += 1;
        objects.push(curve(id, &times, values));
        links.push(connect("OP", id, *cn, Some(prop)));
    }

    // the points, as a mesh with vertices and no faces
    let f = flip();
    let cloud: Vec<f64> = sol
        .points
        .values()
        .filter(|q| q.iter().all(|v| v.is_finite()))
        .take(MAX_POINTS)
        .flat_map(|q| {
            let y: Vector3<f64> = f * q;
            [y.x, y.y, y.z]
        })
        .collect();
    let has_points = !cloud.is_empty();
    if has_points {
        objects.push(node(
            "Geometry",
            vec![Prop::I64(geo), named("TrackPoints", "Geometry"), s("Mesh")],
            vec![
                node("GeometryVersion", vec![Prop::I32(124)], Vec::new()),
                node("Vertices", vec![Prop::F64s(cloud)], Vec::new()),
                node("PolygonVertexIndex", vec![Prop::I32s(Vec::new())], Vec::new()),
            ],
        ));
        objects.push(node(
            "Model",
            vec![Prop::I64(pts), named("TrackPoints", "Model"), s("Mesh")],
            vec![node("Version", vec![Prop::I32(232)], Vec::new()), props70(Vec::new())],
        ));
        links.push(connect("OO", pts, 0, None));
        links.push(connect("OO", geo, pts, None));
    }

    let count = |name: &str, c: i32| node("ObjectType", vec![s(name)], vec![node("Count", vec![Prop::I32(c)], Vec::new())]);
    let models = if has_points { 2 } else { 1 };
    let types = [
        count("GlobalSettings", 1),
        count("Model", models),
        count("NodeAttribute", 1),
        count("Geometry", i32::from(has_points)),
        count("AnimationStack", 1),
        count("AnimationLayer", 1),
        count("AnimationCurveNode", 3),
        count("AnimationCurve", 7),
    ];
    let total = 1 + models + 1 + i32::from(has_points) + 1 + 1 + 3 + 7;
    let mut defs = vec![node("Version", vec![Prop::I32(100)], Vec::new()), node("Count", vec![Prop::I32(total)], Vec::new())];
    defs.extend(types);

    let int = |name: &str, v: i32| p(name, "int", "Integer", "", vec![Prop::I32(v)]);
    let dbl = |name: &str, v: f64| p(name, "double", "Number", "", vec![Prop::F64(v)]);
    let top = vec![
        node(
            "FBXHeaderExtension",
            Vec::new(),
            vec![
                node("FBXHeaderVersion", vec![Prop::I32(1003)], Vec::new()),
                node("FBXVersion", vec![Prop::I32(VERSION as i32)], Vec::new()),
                node("Creator", vec![s("WeaveCraft")], Vec::new()),
            ],
        ),
        node("FileId", vec![Prop::Raw(FILE_ID.to_vec())], Vec::new()),
        node("CreationTime", vec![s("1970-01-01 10:00:00:000")], Vec::new()),
        node("Creator", vec![s("WeaveCraft")], Vec::new()),
        node(
            "GlobalSettings",
            Vec::new(),
            vec![
                node("Version", vec![Prop::I32(1000)], Vec::new()),
                props70(vec![
                    int("UpAxis", 1),
                    int("UpAxisSign", 1),
                    int("FrontAxis", 2),
                    int("FrontAxisSign", 1),
                    int("CoordAxis", 0),
                    int("CoordAxisSign", 1),
                    int("OriginalUpAxis", 1),
                    int("OriginalUpAxisSign", 1),
                    // one unit is a metre (100 cm)
                    dbl("UnitScaleFactor", 100.0),
                    dbl("OriginalUnitScaleFactor", 100.0),
                    p("TimeMode", "enum", "", "", vec![Prop::I32(14)]),
                    ktime("TimeSpanStart", start),
                    ktime("TimeSpanStop", stop),
                    dbl("CustomFrameRate", fps),
                ]),
            ],
        ),
        node("Definitions", Vec::new(), defs),
        node("Objects", Vec::new(), objects),
        node("Connections", Vec::new(), links),
        node("Takes", Vec::new(), vec![node("Current", vec![s("")], Vec::new())]),
    ];

    let mut out = Vec::new();
    out.extend_from_slice(b"Kaydara FBX Binary  \0\x1a\0");
    out.extend_from_slice(&VERSION.to_le_bytes());
    for n in &top {
        put_node(&mut out, n)?;
    }
    out.extend_from_slice(&[0; 13]);
    out.extend_from_slice(&FOOTER_ID);
    let pad = match out.len() % 16 {
        0 => 16,
        r => 16 - r,
    };
    out.extend(std::iter::repeat_n(0u8, pad));
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&[0; 120]);
    out.extend_from_slice(&FOOTER_MAGIC);
    Some(out)
}

/// The file id, creation-time stamp and footer bytes every writer of the format puts in files
/// written at the fixed creation time above.
const FILE_ID: [u8; 16] = [0x28, 0xb3, 0x2a, 0xeb, 0xb6, 0x24, 0xcc, 0xc2, 0xbf, 0xc8, 0xb0, 0x2a, 0xa9, 0x2b, 0xfc, 0xf1];
const FOOTER_ID: [u8; 16] = [0xfa, 0xbc, 0xab, 0x09, 0xd0, 0xc8, 0xd4, 0x66, 0xb1, 0x76, 0xfb, 0x83, 0x1c, 0xf7, 0x26, 0x7e];
const FOOTER_MAGIC: [u8; 16] = [0xf8, 0x5a, 0x8c, 0x6a, 0xde, 0xf5, 0xd9, 0x7e, 0xec, 0xe9, 0x0c, 0xe3, 0x75, 0x8f, 0x29, 0x0b];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::{Intrinsics, Pose};

    /// A node record read back: name, the property type codes, array lengths and children.
    #[derive(Debug)]
    struct Read {
        name: String,
        codes: Vec<u8>,
        arrays: Vec<usize>,
        strings: Vec<String>,
        ints: Vec<i64>,
        children: Vec<Read>,
    }

    fn u32_at(b: &[u8], at: usize) -> usize {
        u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as usize
    }

    /// Reads one record at `at`; `None` for the null record. Checks every offset lands inside.
    fn read(b: &[u8], at: usize) -> (Option<Read>, usize) {
        let end = u32_at(b, at);
        let nprops = u32_at(b, at + 4);
        let plen = u32_at(b, at + 8);
        let nlen = b[at + 12] as usize;
        if end == 0 {
            assert_eq!((nprops, plen, nlen), (0, 0, 0), "a null record is all zero");
            return (None, at + 13);
        }
        assert!(end <= b.len() && end > at);
        let name = String::from_utf8(b[at + 13..at + 13 + nlen].to_vec()).unwrap();
        let mut pos = at + 13 + nlen;
        let props_end = pos + plen;
        let (mut codes, mut arrays, mut strings, mut ints) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for _ in 0..nprops {
            let c = b[pos];
            codes.push(c);
            pos += 1;
            pos += match c {
                b'C' => 1,
                b'Y' => 2,
                b'I' | b'F' => 4,
                b'L' => {
                    ints.push(i64::from_le_bytes(b[pos..pos + 8].try_into().unwrap()));
                    8
                }
                b'D' => 8,
                b'S' | b'R' => {
                    let len = u32_at(b, pos);
                    strings.push(String::from_utf8_lossy(&b[pos + 4..pos + 4 + len]).into_owned());
                    4 + len
                }
                b'd' | b'f' | b'i' | b'l' => {
                    let (count, enc, len) = (u32_at(b, pos), u32_at(b, pos + 4), u32_at(b, pos + 8));
                    assert_eq!(enc, 0);
                    let size = if matches!(c, b'd' | b'l') { 8 } else { 4 };
                    assert_eq!(len, count * size, "an array's byte length matches its count");
                    arrays.push(count);
                    12 + len
                }
                other => panic!("unknown property type {other}"),
            };
        }
        assert_eq!(pos, props_end, "the property list length matches the properties");
        let mut children = Vec::new();
        while pos < end {
            let (c, next) = read(b, pos);
            pos = next;
            match c {
                Some(c) => children.push(c),
                None => break,
            }
        }
        assert_eq!(pos, end, "{name} ends where its record says");
        (Some(Read { name, codes, arrays, strings, ints, children }), end)
    }

    fn top(b: &[u8]) -> Vec<Read> {
        assert!(b.starts_with(b"Kaydara FBX Binary  \0"));
        assert_eq!(u32_at(b, 23) as u32, VERSION);
        let mut pos = 27;
        let mut out = Vec::new();
        loop {
            let (n, next) = read(b, pos);
            pos = next;
            match n {
                Some(n) => out.push(n),
                None => break,
            }
        }
        assert!(b.ends_with(&FOOTER_MAGIC));
        out
    }

    fn walk<'a>(n: &'a [Read], name: &str, out: &mut Vec<&'a Read>) {
        for r in n {
            if r.name == name {
                out.push(r);
            }
            walk(&r.children, name, out);
        }
    }

    fn shot(views: usize) -> Solution {
        let k = Intrinsics::pinhole(1920.0, 1080.0, 1920.0);
        let mut sol = Solution { cameras: vec![k], view_camera: vec![0; views], ..Solution::default() };
        sol.poses = (0..views).map(|v| if v == 1 { None } else { Some(Pose { r: Matrix3::identity(), t: Vector3::new(-(v as f64), 0.0, 5.0) }) }).collect();
        sol.points.insert(7, Vector3::new(0.0, 2.0, 1.0));
        sol.points.insert(8, Vector3::new(1.0, 2.0, 3.0));
        sol
    }

    #[test]
    fn the_records_parse_back_with_one_key_per_solved_frame() {
        let sol = shot(5);
        let b = to_fbx(&sol, &ExportOptions::default()).unwrap();
        let nodes = top(&b);
        let mut times = Vec::new();
        walk(&nodes, "KeyTime", &mut times);
        assert_eq!(times.len(), 7, "translation, rotation and focal length channels");
        assert!(times.iter().all(|t| t.arrays == vec![sol.solved_views()]), "a key for each solved frame and none for the lost one");
        let mut models = Vec::new();
        walk(&nodes, "Model", &mut models);
        assert!(models.iter().any(|m| m.strings.iter().any(|s| s == "Camera")));
        let mut verts = Vec::new();
        walk(&nodes, "Vertices", &mut verts);
        assert_eq!(verts[0].arrays, vec![sol.points.len() * 3]);
        // every connection joins objects the file defines (or the scene root, 0)
        let mut ids = vec![0];
        for r in nodes.iter().filter(|r| r.name == "Objects") {
            assert!(r.children.iter().all(|o| o.codes.first() == Some(&b'L')), "every object starts with its id");
            ids.extend(r.children.iter().filter_map(|o| o.ints.first().copied()));
        }
        let mut links = Vec::new();
        walk(&nodes, "C", &mut links);
        assert!(links.iter().all(|c| c.ints.len() == 2 && c.ints.iter().all(|i| ids.contains(i))), "{links:?}");
        let curves = ids.len() - 1 - nodes.iter().filter(|r| r.name == "Objects").flat_map(|r| &r.children).filter(|o| o.name != "AnimationCurve").count();
        let into_curve_nodes =
            links.iter().filter(|c| c.strings.first().is_some_and(|k| k == "OP") && c.strings.get(1).is_some_and(|p| p.starts_with("d|"))).count();
        assert_eq!(into_curve_nodes, curves, "every curve drives a channel");
    }

    #[test]
    fn an_unturned_camera_is_keyed_a_quarter_turn_about_y() {
        // an FBX camera looks down its own +X: an unturned solve camera (looking down Y-up -Z)
        // is a Y rotation and nothing else
        let sol = shot(2);
        let all = frames(&sol, &ExportOptions::default());
        let quarter = Matrix3::new(0.0, 0.0, 1.0, 0.0, 1.0, 0.0, -1.0, 0.0, 0.0);
        let e = euler_xyz(&(all[0].1 * quarter));
        assert!(e[0].abs() < 1e-9 && e[2].abs() < 1e-9 && (e[1].abs() - 90.0).abs() < 1e-9, "{e:?}");
        let view = all[0].1 * quarter * Vector3::x();
        assert!((view - Vector3::new(0.0, 0.0, -1.0)).norm() < 1e-9, "an unturned camera looks down -Z, {view:?}");
    }

    #[test]
    fn nothing_solved_writes_nothing() {
        assert!(to_fbx(&Solution::default(), &ExportOptions::default()).is_none());
        let mut sol = shot(2);
        sol.points.clear();
        sol.poses[0] = Some(Pose { r: Matrix3::identity(), t: Vector3::new(f64::NAN, 0.0, f64::INFINITY) });
        let b = to_fbx(&sol, &ExportOptions { fps: f64::NAN, sensor_width_mm: -1.0 }).unwrap();
        let mut verts = Vec::new();
        let nodes = top(&b);
        walk(&nodes, "Vertices", &mut verts);
        assert!(verts.is_empty(), "no point mesh without points");
    }
}
