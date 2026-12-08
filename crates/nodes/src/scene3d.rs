//! 3D scene nodes: points read from a glTF 2.0 file (the open Khronos format, `.gltf` with its
//! buffers or a single `.glb`), and instancing, which puts a copy of one geometry at every point
//! of another.
//!
//! The reader takes the vertex positions (and colours, when the file has them) of every mesh in
//! the scene, placed by the node hierarchy's transforms. Faces, materials, textures, skins and
//! animation are not read yet; the points feed the geometry and splat nodes.

use std::path::{Component, Path};
use std::sync::Arc;

use serde_json::Value as Json;
use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::value::MAX_POINTS;
use crate::{Cx, Family, NodeDef, Place, Points, Processor, Setup, Value, count, input, pv, set};

/// The largest scene file read.
pub const MAX_FILE: u64 = 256 << 20;
/// The deepest node hierarchy followed.
const MAX_DEPTH: usize = 64;
/// The most node visits one scene makes (a hierarchy may share nodes).
const MAX_VISITS: usize = 100_000;

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    let place = || Place { family: Family::Geometry, workspace: Workspace::Live, clock: Clock::Render };
    v.push(
        NodeDef::new(
            "geometry.gltf",
            "Scene File",
            place(),
            "Reads the meshes of a glTF, FBX, Alembic or USD scene, placed by its node transforms, as their vertices or as points scattered over their faces, coloured by vertex or material colour.",
            gltf_node,
        )
        .o("points", K::Geometry)
        .plog("scale", "Scale", 1.0, 0.0001, 10_000.0)
        .c("points_from", "Points from", 0, &["Vertices", "Faces"])
        .plog("surface_points", "Points on faces", 20_000.0, 1.0, MAX_POINTS as f64)
        .t("file", "Scene file (.gltf, .glb, .fbx, .abc, .usd, .usda, .usdc)", "", false),
    );
    v.push(
        NodeDef::new(
            "geometry.instance",
            "Instance",
            place(),
            "Copies the shape to every point of the points input, sized by their scale attribute, turned by their turn attribute and coloured by either.",
            instance,
        )
        .i("shape", K::Geometry)
        .i("points", K::Geometry)
        .o("points", K::Geometry)
        .plog("scale", "Copy scale", 1.0, 0.0001, 1000.0)
        .c("colour", "Colour from", 0, &["Shape", "Points"]),
    );
}

// --- glTF ---

type M4 = [[f64; 4]; 4];

const IDENTITY: M4 = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];

/// `a * b` (column vectors: a point goes through `b` first).
fn mul(a: &M4, b: &M4) -> M4 {
    let mut m = [[0.0; 4]; 4];
    for (r, row) in m.iter_mut().enumerate() {
        for (c, v) in row.iter_mut().enumerate() {
            *v = (0..4).map(|k| a[r][k] * b[k][c]).sum();
        }
    }
    m
}

fn nums(v: Option<&Json>, n: usize) -> Option<Vec<f64>> {
    let a = v?.as_array()?;
    let out: Vec<f64> = a.iter().take(n).filter_map(Json::as_f64).filter(|v| v.is_finite()).collect();
    (out.len() == n && a.len() == n).then_some(out)
}

/// A node's local transform: its matrix, or translation × rotation × scale.
fn local(node: &Json) -> M4 {
    if let Some(m) = nums(node.get("matrix"), 16) {
        // glTF stores matrices column by column
        let mut out = IDENTITY;
        for (k, v) in m.iter().enumerate() {
            out[k % 4][k / 4] = *v;
        }
        return out;
    }
    let t = nums(node.get("translation"), 3).unwrap_or_else(|| vec![0.0; 3]);
    let q = nums(node.get("rotation"), 4).unwrap_or_else(|| vec![0.0, 0.0, 0.0, 1.0]);
    let s = nums(node.get("scale"), 3).unwrap_or_else(|| vec![1.0; 3]);
    let n = (q.iter().map(|v| v * v).sum::<f64>()).sqrt();
    let (x, y, z, w) = if n > 1e-12 { (q[0] / n, q[1] / n, q[2] / n, q[3] / n) } else { (0.0, 0.0, 0.0, 1.0) };
    let r = [
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - z * w), 2.0 * (x * z + y * w)],
        [2.0 * (x * y + z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - x * w)],
        [2.0 * (x * z - y * w), 2.0 * (y * z + x * w), 1.0 - 2.0 * (x * x + y * y)],
    ];
    let mut out = IDENTITY;
    for ((o, rrow), tv) in out.iter_mut().zip(r).zip(&t) {
        for ((ov, rv), sv) in o.iter_mut().zip(rrow).zip(&s) {
            *ov = rv * sv;
        }
        o[3] = *tv;
    }
    out
}

/// Standard base64, ignoring whitespace.
fn base64(s: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return Err("a data URI is not base64".into()),
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Ok(out)
}

/// The bytes of buffer `i`: the GLB's binary chunk, a data URI, or a file beside the scene.
fn buffer(doc: &Json, i: usize, bin: Option<&[u8]>, dir: &Path) -> Result<Vec<u8>, String> {
    let b = doc.get("buffers").and_then(|v| v.get(i)).ok_or_else(|| format!("buffer {i} is missing"))?;
    match b.get("uri").and_then(Json::as_str) {
        None => bin.map(<[u8]>::to_vec).ok_or_else(|| format!("buffer {i} has no data")),
        Some(uri) if uri.starts_with("data:") => base64(uri.split_once(',').map(|x| x.1).unwrap_or_default()),
        Some(uri) => {
            let rel = Path::new(uri);
            // a scene may only read files beside it or below it
            if rel.components().any(|c| !matches!(c, Component::Normal(_) | Component::CurDir)) {
                return Err(format!("buffer {i} points outside the scene's folder"));
            }
            let path = dir.join(rel);
            let len = std::fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?.len();
            if len > MAX_FILE {
                return Err(format!("{} is too large", path.display()));
            }
            std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))
        }
    }
}

/// The values of accessor `a` as `n`-component floats (normalized integers become 0..1).
fn accessor(doc: &Json, a: usize, buffers: &mut Vec<Option<Vec<u8>>>, bin: Option<&[u8]>, dir: &Path) -> Result<Vec<Vec<f32>>, String> {
    let acc = doc.get("accessors").and_then(|v| v.get(a)).ok_or_else(|| format!("accessor {a} is missing"))?;
    let n = match acc.get("type").and_then(Json::as_str) {
        Some("SCALAR") => 1,
        Some("VEC2") => 2,
        Some("VEC3") => 3,
        Some("VEC4") => 4,
        _ => return Err(format!("accessor {a} has a type this reader does not use")),
    };
    let ctype = acc.get("componentType").and_then(Json::as_u64).unwrap_or(0);
    let size = match ctype {
        5126 => 4,
        5121 => 1,
        5123 => 2,
        _ => return Err(format!("accessor {a}: component type {ctype} is not read")),
    };
    let count = acc.get("count").and_then(Json::as_u64).unwrap_or(0) as usize;
    if count > MAX_POINTS {
        return Err(format!("accessor {a} has more than {MAX_POINTS} items"));
    }
    let Some(view) = acc.get("bufferView").and_then(Json::as_u64) else {
        return Ok(vec![vec![0.0; n]; count]); // all zeros, as the format says
    };
    let bv = doc.get("bufferViews").and_then(|v| v.get(view as usize)).ok_or_else(|| format!("buffer view {view} is missing"))?;
    let bi = bv.get("buffer").and_then(Json::as_u64).unwrap_or(0) as usize;
    if bi >= 1024 {
        return Err("too many buffers".into());
    }
    if buffers.len() <= bi {
        buffers.resize(bi + 1, None);
    }
    if buffers.get(bi).is_some_and(Option::is_none)
        && let Some(slot) = buffers.get_mut(bi)
    {
        *slot = Some(buffer(doc, bi, bin, dir)?);
    }
    let data = buffers.get(bi).and_then(Option::as_ref).ok_or("buffer missing")?;
    let start = bv.get("byteOffset").and_then(Json::as_u64).unwrap_or(0) as usize + acc.get("byteOffset").and_then(Json::as_u64).unwrap_or(0) as usize;
    let stride = bv.get("byteStride").and_then(Json::as_u64).map_or(n * size, |s| s as usize).max(n * size);
    let normalized = acc.get("normalized").and_then(Json::as_bool).unwrap_or(false) || ctype != 5126;
    let mut out = Vec::with_capacity(count);
    for k in 0..count {
        let base = start.checked_add(k.checked_mul(stride).ok_or("accessor overflows")?).ok_or("accessor overflows")?;
        let mut item = Vec::with_capacity(n);
        for c in 0..n {
            let at = base + c * size;
            let bytes = data.get(at..at + size).ok_or_else(|| format!("accessor {a} reads past its buffer"))?;
            let v = match bytes {
                [a, b, c, d] => f32::from_le_bytes([*a, *b, *c, *d]),
                [a, b] => f32::from(u16::from_le_bytes([*a, *b])) / if normalized { 65_535.0 } else { 1.0 },
                [a] => f32::from(*a) / if normalized { 255.0 } else { 1.0 },
                _ => 0.0,
            };
            item.push(if v.is_finite() { v } else { 0.0 });
        }
        out.push(item);
    }
    Ok(out)
}

/// The points of every mesh in a glTF scene. `bytes` is a `.glb` or a `.gltf` (JSON) file; `dir`
/// is where its other files are.
pub fn read_gltf(bytes: &[u8], dir: &Path) -> Result<Points, String> {
    let (json, bin): (&[u8], Option<&[u8]>) = if bytes.get(0..4) == Some(b"glTF") {
        let word = |at: usize| bytes.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
        let jlen = word(12).ok_or("the .glb file is cut short")?;
        let json = bytes.get(20..20 + jlen).ok_or("the .glb file is cut short")?;
        let bin = word(20 + jlen).and_then(|blen| bytes.get(28 + jlen..28 + jlen + blen));
        (json, bin)
    } else {
        (bytes, None)
    };
    let doc: Json = serde_json::from_slice(json).map_err(|e| format!("not a glTF file: {e}"))?;
    let mut buffers: Vec<Option<Vec<u8>>> = Vec::new();
    let mut pts = Points::default();
    // the scene's root nodes, or every mesh when there is no scene
    let scene = doc.get("scene").and_then(Json::as_u64).unwrap_or(0) as usize;
    let roots: Vec<usize> = doc
        .get("scenes")
        .and_then(|s| s.get(scene))
        .and_then(|s| s.get("nodes"))
        .and_then(Json::as_array)
        .map(|a| a.iter().filter_map(Json::as_u64).map(|v| v as usize).collect())
        .unwrap_or_default();
    let mut todo: Vec<(usize, M4, usize)> = roots.into_iter().rev().map(|n| (n, IDENTITY, 0)).collect();
    let mut meshes: Vec<(usize, M4)> = Vec::new();
    let mut visits = 0;
    while let Some((n, parent, depth)) = todo.pop() {
        visits += 1;
        if visits > MAX_VISITS || depth > MAX_DEPTH {
            return Err("the scene's node hierarchy is too deep or loops".into());
        }
        let Some(node) = doc.get("nodes").and_then(|v| v.get(n)) else { continue };
        let world = mul(&parent, &local(node));
        if let Some(m) = node.get("mesh").and_then(Json::as_u64) {
            meshes.push((m as usize, world));
        }
        for c in node.get("children").and_then(Json::as_array).into_iter().flatten().rev().filter_map(Json::as_u64) {
            todo.push((c as usize, world, depth + 1));
        }
    }
    if meshes.is_empty() {
        let n = doc.get("meshes").and_then(Json::as_array).map_or(0, Vec::len);
        meshes = (0..n.min(MAX_VISITS)).map(|m| (m, IDENTITY)).collect();
    }
    for (m, world) in meshes {
        let prims = doc.get("meshes").and_then(|v| v.get(m)).and_then(|v| v.get("primitives")).and_then(Json::as_array).cloned().unwrap_or_default();
        for prim in prims {
            let attrs = prim.get("attributes");
            let Some(pa) = attrs.and_then(|a| a.get("POSITION")).and_then(Json::as_u64) else { continue };
            let pos = accessor(&doc, pa as usize, &mut buffers, bin, dir)?;
            let col = match attrs.and_then(|a| a.get("COLOR_0")).and_then(Json::as_u64) {
                Some(ca) => Some(accessor(&doc, ca as usize, &mut buffers, bin, dir)?),
                None => None,
            };
            for (k, p) in pos.iter().enumerate() {
                if pts.pos.len() >= MAX_POINTS {
                    return Ok(pts);
                }
                let v =
                    [f64::from(p.first().copied().unwrap_or(0.0)), f64::from(p.get(1).copied().unwrap_or(0.0)), f64::from(p.get(2).copied().unwrap_or(0.0))];
                let w: [f32; 3] = std::array::from_fn(|r| (world[r][0] * v[0] + world[r][1] * v[1] + world[r][2] * v[2] + world[r][3]) as f32);
                pts.pos.push(w.map(|x| if x.is_finite() { x } else { 0.0 }));
                let c = col.as_ref().and_then(|c| c.get(k)).map_or([1.0; 4], |c| {
                    [c.first().copied().unwrap_or(1.0), c.get(1).copied().unwrap_or(1.0), c.get(2).copied().unwrap_or(1.0), c.get(3).copied().unwrap_or(1.0)]
                });
                pts.color.push(c);
            }
        }
    }
    if pts.pos.is_empty() {
        return Err("the scene has no mesh points".into());
    }
    Ok(pts)
}

/// The largest number of curve columns an animation gives.
const MAX_ANIM_COLUMNS: usize = 64;

/// The first animation of a glTF file as a key table the Curve node reads: a `#` header naming
/// each column (`node.translation.x`, `node.rotation.w`, `node.weights.0`), then one line per key
/// time, `time v1 v2 …`, every channel sampled at the union of all key times (linear, held for
/// step samplers; cubic-spline samplers give their key values). At most 64 columns and
/// [`crate::curve::MAX_KEYS`] times.
pub fn gltf_animation_table(bytes: &[u8], dir: &Path) -> Result<String, String> {
    let (json, bin) = split_glb(bytes)?;
    let doc: Json = serde_json::from_slice(json).map_err(|e| format!("not a glTF file: {e}"))?;
    let anim = doc.get("animations").and_then(|a| a.get(0)).ok_or("the glTF file has no animation")?;
    let samplers = anim.get("samplers").and_then(Json::as_array).cloned().unwrap_or_default();
    let mut buffers: Vec<Option<Vec<u8>>> = Vec::new();
    // each column: name, key times, values, held
    let mut cols: Vec<(String, Vec<f64>, Vec<f64>, bool)> = Vec::new();
    for ch in anim.get("channels").and_then(Json::as_array).into_iter().flatten() {
        let Some(sampler) = ch.get("sampler").and_then(Json::as_u64).and_then(|i| samplers.get(i as usize)) else { continue };
        let target = ch.get("target");
        let node = target.and_then(|t| t.get("node")).and_then(Json::as_u64);
        let path = target.and_then(|t| t.get("path")).and_then(Json::as_str).unwrap_or("value");
        let node_name = node
            .and_then(|n| doc.get("nodes").and_then(|v| v.get(n as usize)))
            .and_then(|n| n.get("name"))
            .and_then(Json::as_str)
            .map(|s| s.chars().filter(|c| !c.is_whitespace() && !c.is_control()).take(32).collect::<String>())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("node{}", node.unwrap_or(0)));
        let (Some(input), Some(output)) = (sampler.get("input").and_then(Json::as_u64), sampler.get("output").and_then(Json::as_u64)) else { continue };
        let times: Vec<f64> = accessor(&doc, input as usize, &mut buffers, bin, dir)?.iter().map(|t| f64::from(t.first().copied().unwrap_or(0.0))).collect();
        let values = accessor(&doc, output as usize, &mut buffers, bin, dir)?;
        let interp = sampler.get("interpolation").and_then(Json::as_str).unwrap_or("LINEAR");
        let cubic = interp == "CUBICSPLINE";
        let held = interp == "STEP";
        // morph weights pack several values per key into one scalar stream
        let per_key = if times.is_empty() { 0 } else { values.len() / times.len() / if cubic { 3 } else { 1 } };
        let width = values.first().map_or(0, Vec::len);
        let parts: Vec<(String, usize, usize)> = if path == "weights" {
            (0..per_key).map(|w| (format!("{node_name}.weights.{w}"), w, 0)).collect()
        } else {
            let names = ["x", "y", "z", "w"];
            (0..width).map(|c| (format!("{node_name}.{path}.{}", names.get(c).copied().unwrap_or("v")), 0, c)).collect()
        };
        for (name, slot, comp) in parts {
            if cols.len() >= MAX_ANIM_COLUMNS {
                break;
            }
            let stride = per_key.max(1) * if cubic { 3 } else { 1 };
            let vals: Vec<f64> = (0..times.len())
                .map(|k| {
                    let at = k * stride + if cubic { per_key.max(1) } else { 0 } + slot;
                    values.get(at).and_then(|v| v.get(comp)).map_or(0.0, |v| f64::from(*v))
                })
                .collect();
            cols.push((name, times.clone(), vals, held));
        }
    }
    if cols.is_empty() {
        return Err("the glTF animation has no channels this reader uses".into());
    }
    let mut all: Vec<f64> = cols.iter().flat_map(|c| c.1.iter().copied()).filter(|t| t.is_finite()).collect();
    all.sort_by(f64::total_cmp);
    all.dedup_by(|a, b| (*a - *b).abs() < 1.0e-9);
    all.truncate(crate::curve::MAX_KEYS);
    let sample = |times: &[f64], vals: &[f64], held: bool, t: f64| -> f64 {
        let i = times.partition_point(|x| *x <= t);
        match (i.checked_sub(1).and_then(|a| times.get(a).zip(vals.get(a))), times.get(i).zip(vals.get(i))) {
            (Some((ta, va)), Some((tb, vb))) if !held && tb - ta > 1.0e-12 => va + (vb - va) * ((t - ta) / (tb - ta)),
            (Some((_, va)), _) => *va,
            (None, Some((_, vb))) => *vb,
            _ => 0.0,
        }
    };
    let mut out = String::from("# time");
    for c in &cols {
        out.push(' ');
        out.push_str(&c.0);
    }
    out.push('\n');
    for t in all {
        out.push_str(&format!("{t}"));
        for (_, times, vals, held) in &cols {
            out.push_str(&format!(" {}", sample(times, vals, *held, t)));
        }
        out.push('\n');
    }
    Ok(out)
}

/// The JSON and the binary chunk of a `.glb`, or the JSON of a `.gltf`.
fn split_glb(bytes: &[u8]) -> Result<(&[u8], Option<&[u8]>), String> {
    if bytes.get(0..4) == Some(b"glTF") {
        let word = |at: usize| bytes.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
        let jlen = word(12).ok_or("the .glb file is cut short")?;
        let json = bytes.get(20..20 + jlen).ok_or("the .glb file is cut short")?;
        let bin = word(20 + jlen).and_then(|blen| bytes.get(28 + jlen..28 + jlen + blen));
        Ok((json, bin))
    } else {
        Ok((bytes, None))
    }
}

struct Gltf {
    scene: Option<Arc<crate::scene_import::Imported>>,
    /// The points made for (scale, from faces, count).
    made: Option<((f64, bool, usize), Arc<Points>)>,
    problem: Option<String>,
}

fn gltf_node(_: &Setup) -> Box<dyn Processor> {
    Box::new(Gltf { scene: None, made: None, problem: None })
}

/// Reads a scene file for the Scene File node: every format through the shared readers, and
/// glTF files they refuse through the points-only reader above.
pub fn read_scene_file(path: &str) -> Result<crate::scene_import::Imported, String> {
    let len = std::fs::metadata(path).map_err(|e| format!("cannot read {path}: {e}"))?.len();
    if len > MAX_FILE {
        return Err(format!("{path} is larger than {} MB", MAX_FILE >> 20));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {path}: {e}"))?;
    let dir = Path::new(path).parent().unwrap_or(Path::new("."));
    match crate::scene_import::read(Path::new(path), &bytes, dir) {
        Ok(s) => Ok(s),
        Err(e) if crate::scene_import::format_of(Path::new(path), &bytes) == Some(crate::scene_import::Format::Gltf) => read_gltf(&bytes, dir)
            .map(|vertices| crate::scene_import::Imported { vertices, tris: Vec::new(), warnings: vec![format!("faces not read: {e}")] })
            .map_err(|_| e),
        Err(e) => Err(e),
    }
}

impl Processor for Gltf {
    fn process(&mut self, _: &Cx, p: &[f64], _: &[&Value], o: &mut [Value]) {
        let scale = pv(p, 0);
        let faces = pv(p, 1) >= 0.5;
        let n = count(pv(p, 2), MAX_POINTS);
        let Some(scene) = &self.scene else {
            set(o, 0, Value::None);
            return;
        };
        let key = (scale, faces, n);
        if self.made.as_ref().is_none_or(|(k, _)| *k != key) {
            let mut q = if faces { scene.surface(n, 1) } else { scene.vertices.clone() };
            for v in &mut q.pos {
                *v = v.map(|x| x * scale as f32);
            }
            self.made = Some((key, Arc::new(q)));
        }
        if let Some((_, q)) = &self.made {
            set(o, 0, Value::Geometry(q.clone()));
        }
    }

    fn set_texts(&mut self, texts: &[String]) {
        let path = texts.first().map(|s| s.trim()).unwrap_or_default();
        self.made = None;
        (self.scene, self.problem) = if path.is_empty() {
            (None, None)
        } else {
            match read_scene_file(path) {
                Ok(s) => {
                    // a glTF read by the points-only reader says why its faces are missing; the
                    // shared readers' notes are not problems
                    let note = s.warnings.iter().find(|w| w.starts_with("faces not read")).cloned();
                    (Some(Arc::new(s)), note)
                }
                Err(e) => (None, Some(e)),
            }
        };
    }

    fn problem(&self) -> Option<String> {
        self.problem.clone()
    }
}

// --- instancing ---

struct Instance;

fn instance(_: &Setup) -> Box<dyn Processor> {
    Box::new(Instance)
}

impl Processor for Instance {
    fn process(&mut self, _: &Cx, p: &[f64], i: &[&Value], o: &mut [Value]) {
        let (Some(shape), Some(at)) = (input(i, 0).geometry(), input(i, 1).geometry()) else {
            set(o, 0, Value::None);
            return;
        };
        let scale = pv(p, 0) as f32;
        let from_points = count(pv(p, 1), 1) == 1;
        let total = shape.pos.len().saturating_mul(at.pos.len()).min(MAX_POINTS);
        let mut out = Points::new(Vec::with_capacity(total), Vec::with_capacity(total));
        // per-point size and turn (in turns about Y) from the points' own attributes
        let sizes = at.attr("scale");
        let turns = at.attr("turn");
        let fin = |v: f32| if v.is_finite() { v } else { 0.0 };
        // every copy carries its point's attributes, and which point it is
        let mut carried: Vec<(String, Vec<f32>)> = at.attrs.iter().map(|a| (a.name.clone(), Vec::with_capacity(total))).collect();
        let mut copy = Vec::with_capacity(total);
        'all: for (k, c) in at.pos.iter().enumerate() {
            let size = scale * sizes.and_then(|v| v.get(k)).map_or(1.0, |v| fin(*v));
            let (sin, cos) = (turns.and_then(|v| v.get(k)).map_or(0.0, |v| fin(*v)) * std::f32::consts::TAU).sin_cos();
            for (j, s) in shape.pos.iter().enumerate() {
                if out.pos.len() >= MAX_POINTS {
                    break 'all;
                }
                let r = [s[0] * cos + s[2] * sin, s[1], -s[0] * sin + s[2] * cos];
                out.pos.push([c[0] + r[0] * size, c[1] + r[1] * size, c[2] + r[2] * size]);
                let colour = if from_points { at.color.get(k) } else { shape.color.get(j) };
                out.color.push(colour.copied().unwrap_or([1.0; 4]));
                for ((_, vals), a) in carried.iter_mut().zip(&at.attrs) {
                    vals.push(a.values.get(k).copied().unwrap_or(0.0));
                }
                copy.push(k as f32);
            }
        }
        for (name, vals) in carried {
            out.write(&name, vals);
        }
        out.write("copy", copy);
        set(o, 0, Value::Geometry(Arc::new(out)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> Setup {
        Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 1 }
    }

    /// Three float positions as little-endian bytes.
    fn floats(v: &[f32]) -> Vec<u8> {
        v.iter().flat_map(|f| f.to_le_bytes()).collect()
    }

    fn encode64(b: &[u8]) -> String {
        const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut s = String::new();
        for chunk in b.chunks(3) {
            let n = (u32::from(chunk[0]) << 16) | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8) | u32::from(*chunk.get(2).unwrap_or(&0));
            for k in 0..4 {
                if k <= chunk.len() {
                    s.push(A[((n >> (18 - 6 * k)) & 63) as usize] as char);
                } else {
                    s.push('=');
                }
            }
        }
        s
    }

    fn scene_json(uri: Option<&str>, len: usize) -> String {
        let buf = match uri {
            Some(u) => format!(r#"{{"uri":"{u}","byteLength":{len}}}"#),
            None => format!(r#"{{"byteLength":{len}}}"#),
        };
        format!(
            r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0]}}],
            "nodes":[{{"translation":[10,0,0],"children":[1]}},{{"mesh":0,"scale":[2,2,2]}}],
            "meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}}}}]}}],
            "buffers":[{buf}],
            "bufferViews":[{{"buffer":0,"byteLength":{len}}}],
            "accessors":[{{"bufferView":0,"componentType":5126,"count":2,"type":"VEC3"}}]}}"#
        )
    }

    #[test]
    fn a_gltf_with_a_data_uri_is_placed_by_its_hierarchy() {
        let data = floats(&[0.0, 0.0, 0.0, 1.0, 2.0, 3.0]);
        let uri = format!("data:application/octet-stream;base64,{}", encode64(&data));
        let pts = read_gltf(scene_json(Some(&uri), data.len()).as_bytes(), Path::new(".")).unwrap();
        assert_eq!(pts.pos, vec![[10.0, 0.0, 0.0], [12.0, 4.0, 6.0]], "scaled by the child, moved by the parent");
    }

    #[test]
    fn a_glb_carries_its_buffer_and_hostile_files_are_refused() {
        let data = floats(&[0.0, 0.0, 0.0, 1.0, 2.0, 3.0]);
        let mut json = scene_json(None, data.len()).into_bytes();
        while !json.len().is_multiple_of(4) {
            json.push(b' ');
        }
        let mut glb = Vec::new();
        glb.extend(b"glTF");
        glb.extend(2u32.to_le_bytes());
        glb.extend(((28 + json.len() + data.len()) as u32).to_le_bytes());
        glb.extend((json.len() as u32).to_le_bytes());
        glb.extend(b"JSON");
        glb.extend(&json);
        glb.extend((data.len() as u32).to_le_bytes());
        glb.extend(b"BIN\0");
        glb.extend(&data);
        assert_eq!(read_gltf(&glb, Path::new(".")).unwrap().pos.len(), 2);
        // cut short, a buffer outside the folder, an accessor past its buffer, junk
        assert!(read_gltf(&glb[..30], Path::new(".")).is_err());
        assert!(read_gltf(scene_json(Some("../../etc/passwd"), 24).as_bytes(), Path::new(".")).is_err());
        assert!(read_gltf(scene_json(Some("data:;base64,AAAA"), 3).as_bytes(), Path::new(".")).is_err());
        assert!(read_gltf(b"\x00\xff junk", Path::new(".")).is_err());
        // a node that is its own child stops instead of looping
        let looped = scene_json(Some("data:;base64,AAAA"), 3).replace(r#""children":[1]"#, r#""children":[0]"#);
        assert!(read_gltf(looped.as_bytes(), Path::new(".")).is_err());
    }

    #[test]
    fn the_scene_node_reads_a_file_and_instancing_copies_a_shape_to_each_point() {
        let dir = std::env::temp_dir().join(format!("weavecraft-gltf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("pts.bin"), floats(&[0.0, 0.0, 0.0, 1.0, 2.0, 3.0])).unwrap();
        let path = dir.join("scene.gltf");
        std::fs::write(&path, scene_json(Some("pts.bin"), 24)).unwrap();
        let mut n = gltf_node(&setup());
        n.set_texts(&[path.display().to_string()]);
        assert!(n.problem().is_none(), "{:?}", n.problem());
        let mut o = vec![Value::None];
        n.process(&Cx::at(0.0, 0.016, 0), &[0.5], &[], &mut o);
        let scene = o[0].clone();
        assert_eq!(scene.geometry().unwrap().pos[1], [6.0, 2.0, 3.0]);
        let _ = std::fs::remove_dir_all(&dir);

        let mut inst = instance(&setup());
        inst.process(&Cx::at(0.0, 0.016, 0), &[1.0, 0.0], &[&scene, &scene], &mut o);
        let g = o[0].geometry().unwrap();
        assert_eq!(g.pos.len(), 4, "two copies of two points");
        assert_eq!(g.pos[3], [12.0, 4.0, 6.0]);
    }
}
