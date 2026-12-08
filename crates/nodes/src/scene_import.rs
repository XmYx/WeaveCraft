//! Scene import for the Scene File node: glTF 2.0 (`.gltf`, `.glb`), FBX (binary and ASCII),
//! Alembic (`.abc`, Ogawa) and USD (`.usda` text, `.usdc` binary) files, read through the shared
//! craft-mesh and craft-usd readers into world-space triangles with a colour per corner.
//!
//! The node feeds point geometry, so a scene comes out either as its mesh vertices or as points
//! scattered over its faces (area-weighted, so every face is covered in proportion to its size).
//! Colours come from vertex colours when the file has them, else from the material's base
//! colour (USD: `primvars:displayColor`). Animation, skinning and textures are not read: the
//! first sample of every mesh is placed by the node hierarchy.
//!
//! Every file is hostile input: sizes, counts and hierarchy depth are capped by the readers'
//! limits and the caps here, and a scene may only read other files beside or below it.

use std::collections::HashMap;
use std::path::{Component, Path};

use craft_mesh::{Limits, Mat4, Scene};
use craft_usd::scene::{Layer, Val};

use crate::Rng;
use crate::scene3d::MAX_FILE;
use crate::value::{MAX_POINTS, Points};

/// The most triangles one scene keeps.
pub const MAX_TRIS: usize = 4_000_000;
/// The deepest USD prim nesting followed.
const MAX_USD_DEPTH: usize = 128;

/// The file formats the Scene File node reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Gltf,
    Fbx,
    Alembic,
    Usd,
}

impl Format {
    pub fn name(self) -> &'static str {
        match self {
            Format::Gltf => "glTF",
            Format::Fbx => "FBX",
            Format::Alembic => "Alembic",
            Format::Usd => "USD",
        }
    }
}

/// The format of `bytes`, by its signature first and the file's extension second.
pub fn format_of(path: &Path, bytes: &[u8]) -> Option<Format> {
    if bytes.starts_with(b"glTF") {
        return Some(Format::Gltf);
    }
    if bytes.starts_with(b"Kaydara FBX Binary") {
        return Some(Format::Fbx);
    }
    if bytes.starts_with(b"Ogawa") || bytes.starts_with(b"\x89HDF\r\n\x1a\n") {
        return Some(Format::Alembic);
    }
    if bytes.starts_with(b"PXR-USDC") || bytes.starts_with(b"#usda") {
        return Some(Format::Usd);
    }
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase)?;
    match ext.as_str() {
        "gltf" | "glb" => Some(Format::Gltf),
        "fbx" => Some(Format::Fbx),
        "abc" => Some(Format::Alembic),
        "usd" | "usda" | "usdc" => Some(Format::Usd),
        _ => None,
    }
}

/// One world-space triangle and the colour at each corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tri {
    pub p: [[f32; 3]; 3],
    pub c: [[f32; 4]; 3],
}

/// A scene read for the node.
#[derive(Clone, Debug, Default)]
pub struct Imported {
    /// Every mesh vertex, placed and coloured.
    pub vertices: Points,
    pub tris: Vec<Tri>,
    /// What was left out or repaired while reading.
    pub warnings: Vec<String>,
}

impl Imported {
    /// `n` points scattered over the faces, area-weighted and repeatable for one `seed`, coloured
    /// by blending the corner colours. The vertices when there are no faces.
    pub fn surface(&self, n: usize, seed: u64) -> Points {
        let n = n.min(MAX_POINTS);
        let mut cum = Vec::with_capacity(self.tris.len());
        let mut total = 0.0f64;
        for t in &self.tris {
            total += area(t);
            cum.push(total);
        }
        if self.tris.is_empty() || total <= 0.0 || !total.is_finite() || n == 0 {
            return self.vertices.clone();
        }
        let mut rng = Rng::new(seed);
        let mut out = Points::new(Vec::with_capacity(n), Vec::with_capacity(n));
        let last = self.tris.len().saturating_sub(1);
        for _ in 0..n {
            let at = rng.unit() * total;
            let k = cum.partition_point(|c| *c < at).min(last);
            let Some(t) = self.tris.get(k) else { break };
            let (mut u, mut v) = (rng.unit() as f32, rng.unit() as f32);
            if u + v > 1.0 {
                (u, v) = (1.0 - u, 1.0 - v);
            }
            let w = 1.0 - u - v;
            let mix3 = |a: [f32; 3], b: [f32; 3], c: [f32; 3]| std::array::from_fn(|i| a[i] * w + b[i] * u + c[i] * v);
            let mix4 = |a: [f32; 4], b: [f32; 4], c: [f32; 4]| std::array::from_fn(|i| a[i] * w + b[i] * u + c[i] * v);
            out.pos.push(mix3(t.p[0], t.p[1], t.p[2]));
            out.color.push(mix4(t.c[0], t.c[1], t.c[2]));
        }
        out
    }
}

fn area(t: &Tri) -> f64 {
    let d = |a: [f32; 3], b: [f32; 3]| [f64::from(b[0] - a[0]), f64::from(b[1] - a[1]), f64::from(b[2] - a[2])];
    let (e1, e2) = (d(t.p[0], t.p[1]), d(t.p[0], t.p[2]));
    let x = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
    let a = 0.5 * (x[0] * x[0] + x[1] * x[1] + x[2] * x[2]).sqrt();
    if a.is_finite() { a } else { 0.0 }
}

fn finite3(p: [f64; 3]) -> [f32; 3] {
    p.map(|x| if x.is_finite() { x as f32 } else { 0.0 })
}

fn limits() -> Limits {
    Limits { max_vertices: MAX_POINTS, max_triangles: MAX_TRIS, max_data_bytes: MAX_FILE as usize * 4, ..Limits::default() }
}

/// Reads a scene file's bytes. `dir` is where the files it names (glTF buffers, FBX textures)
/// are looked for; a name that leaves that folder is refused.
pub fn read(path: &Path, bytes: &[u8], dir: &Path) -> Result<Imported, String> {
    let format = format_of(path, bytes).ok_or("not a glTF, FBX, Alembic or USD file")?;
    let mut resolve = |name: &str| -> Option<Vec<u8>> {
        let name = craft_mesh::gltf::uri_decode(name);
        let rel = Path::new(&name);
        if rel.components().any(|c| !matches!(c, Component::Normal(_) | Component::CurDir)) {
            return None;
        }
        let full = dir.join(rel);
        let len = std::fs::metadata(&full).ok()?.len();
        if len > MAX_FILE {
            return None;
        }
        std::fs::read(&full).ok()
    };
    let lim = limits();
    let scene = match format {
        Format::Gltf => craft_mesh::gltf::read(bytes, &lim, &mut resolve),
        Format::Fbx => craft_mesh::fbx::read(bytes, &lim, &mut resolve),
        Format::Alembic => craft_mesh::abc::read(bytes, &lim),
        Format::Usd => return read_usd(bytes),
    }
    .map_err(|e| format!("{} file: {e}", format.name()))?;
    from_scene(&scene, &lim)
}

/// The placed triangles and vertices of a craft-mesh scene.
fn from_scene(scene: &Scene, lim: &Limits) -> Result<Imported, String> {
    let mut out = Imported { warnings: scene.warnings.clone(), ..Imported::default() };
    let placed = scene.instances(lim).map_err(|e| e.to_string())?;
    for (mi, world) in placed {
        let Some(mesh) = scene.meshes.get(mi) else { continue };
        let first_mat = mesh.parts.first().and_then(|p| p.material).and_then(|m| scene.materials.get(m)).map_or([1.0; 4], |m| m.base_color);
        let world_pos: Vec<[f32; 3]> = mesh.positions.iter().map(|p| finite3(craft_mesh::transform_point(&world, *p))).collect();
        for (k, p) in world_pos.iter().enumerate() {
            if out.vertices.pos.len() >= MAX_POINTS {
                break;
            }
            out.vertices.pos.push(*p);
            out.vertices.color.push(mesh.colors.get(k).copied().unwrap_or(first_mat));
        }
        for part in &mesh.parts {
            let mat = part.material.and_then(|m| scene.materials.get(m)).map_or([1.0; 4], |m| m.base_color);
            for t in part.triangles_in(&mesh.positions) {
                if out.tris.len() >= MAX_TRIS {
                    out.warnings.push(format!("only the first {MAX_TRIS} triangles are kept"));
                    return Ok(out);
                }
                let corner = |i: usize| {
                    let c = t.get(i)?;
                    let p = world_pos.get(c.position as usize).copied()?;
                    Some((p, mesh.colors.get(c.position as usize).copied().unwrap_or(mat)))
                };
                if let (Some(a), Some(b), Some(c)) = (corner(0), corner(1), corner(2)) {
                    out.tris.push(Tri { p: [a.0, b.0, c.0], c: [a.1, b.1, c.1] });
                }
            }
        }
    }
    if out.vertices.pos.is_empty() {
        return Err("the scene has no meshes".into());
    }
    Ok(out)
}

// --- USD ---

/// Column-major `a * b` (a point goes through `b` first).
fn mul(a: &Mat4, b: &Mat4) -> Mat4 {
    craft_mesh::mat_mul(a, b)
}

fn nums(layer: &Layer, prim: usize, name: &str) -> Option<Vec<f64>> {
    match layer.prims.get(prim)?.props.get(name)?.value.as_ref()? {
        Val::Num(v) => Some(v.clone()),
        _ => None,
    }
}

fn toks(layer: &Layer, prim: usize, name: &str) -> Option<Vec<String>> {
    match layer.prims.get(prim)?.props.get(name)?.value.as_ref()? {
        Val::Tok(v) => Some(v.clone()),
        _ => None,
    }
}

fn translate(t: &[f64]) -> Mat4 {
    let mut m = craft_mesh::IDENTITY;
    for (k, v) in t.iter().take(3).enumerate() {
        if let Some(s) = m.get_mut(12 + k) {
            *s = *v;
        }
    }
    m
}

fn scale(s: &[f64]) -> Mat4 {
    let mut m = craft_mesh::IDENTITY;
    for (k, v) in s.iter().take(3).enumerate() {
        if let Some(d) = m.get_mut(k * 5) {
            *d = *v;
        }
    }
    m
}

/// A rotation of `deg` degrees about axis 0 (X), 1 (Y) or 2 (Z), for column vectors.
fn rotate(axis: usize, deg: f64) -> Mat4 {
    let (s, c) = deg.to_radians().sin_cos();
    let (i, j) = match axis {
        0 => (1, 2),
        1 => (2, 0),
        _ => (0, 1),
    };
    // column-major: element (row r, column c) is m[c * 4 + r]
    let mut m = craft_mesh::IDENTITY;
    for (at, v) in [(i * 4 + i, c), (j * 4 + j, c), (i * 4 + j, s), (j * 4 + i, -s)] {
        if let Some(slot) = m.get_mut(at) {
            *slot = v;
        }
    }
    m
}

/// The local transform of a USD prim from its `xformOpOrder` (the first op is outermost).
fn usd_local(layer: &Layer, prim: usize) -> Mat4 {
    let order = toks(layer, prim, "xformOpOrder").unwrap_or_default();
    let mut m = craft_mesh::IDENTITY;
    for op in order.iter().take(32) {
        if op.starts_with("!invert!") {
            continue;
        }
        let v = nums(layer, prim, op).unwrap_or_default();
        let at = |k: usize| v.get(k).copied().unwrap_or(0.0);
        let kind = op.trim_start_matches("xformOp:").split(':').next().unwrap_or_default();
        let step = match kind {
            "translate" if v.len() >= 3 => translate(&v),
            "scale" if v.len() >= 3 => scale(&v),
            "scale" if v.len() == 1 => scale(&[at(0), at(0), at(0)]),
            "rotateX" if !v.is_empty() => rotate(0, at(0)),
            "rotateY" if !v.is_empty() => rotate(1, at(0)),
            "rotateZ" if !v.is_empty() => rotate(2, at(0)),
            "rotateXYZ" if v.len() >= 3 => mul(&mul(&rotate(2, at(2)), &rotate(1, at(1))), &rotate(0, at(0))),
            "rotateZYX" if v.len() >= 3 => mul(&mul(&rotate(0, at(0)), &rotate(1, at(1))), &rotate(2, at(2))),
            // USD matrices are row-major with points as rows (p * M); read column-major, the
            // same sixteen numbers are the matrix for points as columns
            "transform" if v.len() >= 16 => {
                let mut t = craft_mesh::IDENTITY;
                for (slot, x) in t.iter_mut().zip(&v) {
                    *slot = *x;
                }
                t
            }
            _ => craft_mesh::IDENTITY,
        };
        m = mul(&m, &step);
    }
    m
}

/// Reads a `.usda` or `.usdc` layer: every `Mesh` prim's points and faces, placed by the
/// Xform ops above it, coloured by `primvars:displayColor`, turned Y-up and into metres.
pub fn read_usd(bytes: &[u8]) -> Result<Imported, String> {
    let layer = craft_usd::scene::read_layer(bytes).map_err(|e| format!("USD file: {e}"))?;
    let mut out = Imported { warnings: layer.warnings.clone(), ..Imported::default() };
    let mut root = craft_mesh::IDENTITY;
    if let Some(mpu) = layer.meters_per_unit.filter(|v| v.is_finite() && *v > 0.0) {
        root = scale(&[mpu, mpu, mpu]);
    }
    if layer.up_axis.as_deref() == Some("Z") {
        // Z-up to Y-up: (x, y, z) -> (x, z, -y)
        root = mul(&rotate(0, -90.0), &root);
    }
    let mut todo: Vec<(usize, Mat4, usize)> = vec![(0, root, 0)];
    let mut visits = 0usize;
    while let Some((prim, parent, depth)) = todo.pop() {
        visits += 1;
        if depth > MAX_USD_DEPTH || visits > 1_000_000 {
            return Err("the USD prim hierarchy is too deep".into());
        }
        let Some(spec) = layer.prims.get(prim) else { continue };
        if spec.active == Some(false) {
            continue;
        }
        let world = if prim == 0 { parent } else { mul(&parent, &usd_local(&layer, prim)) };
        if spec.type_name == "Mesh" {
            usd_mesh(&layer, prim, &world, &mut out);
            if out.tris.len() >= MAX_TRIS {
                out.warnings.push(format!("only the first {MAX_TRIS} triangles are kept"));
                break;
            }
        }
        for c in spec.children.iter().rev() {
            todo.push((*c, world, depth + 1));
        }
    }
    if out.vertices.pos.is_empty() {
        return Err("the USD file has no mesh points".into());
    }
    Ok(out)
}

fn usd_mesh(layer: &Layer, prim: usize, world: &Mat4, out: &mut Imported) {
    let points = nums(layer, prim, "points").unwrap_or_default();
    let pos: Vec<[f32; 3]> = points.as_chunks::<3>().0.iter().map(|p| finite3(craft_mesh::transform_point(world, *p))).collect();
    let colours: Vec<[f32; 4]> = nums(layer, prim, "primvars:displayColor")
        .unwrap_or_default()
        .as_chunks::<3>()
        .0
        .iter()
        .map(|c| [c[0] as f32, c[1] as f32, c[2] as f32, 1.0])
        .collect();
    let interp = layer.prims.get(prim).and_then(|p| p.props.get("primvars:displayColor")).and_then(|p| p.interpolation.clone());
    let per_vertex = colours.len() == pos.len() && !matches!(interp.as_deref(), Some("constant" | "uniform" | "faceVarying"));
    let constant = colours.first().copied().unwrap_or([1.0; 4]);
    let colour = |i: usize| if per_vertex { colours.get(i).copied().unwrap_or(constant) } else { constant };
    for (k, p) in pos.iter().enumerate() {
        if out.vertices.pos.len() >= MAX_POINTS {
            break;
        }
        out.vertices.pos.push(*p);
        out.vertices.color.push(colour(k));
    }
    let counts = nums(layer, prim, "faceVertexCounts").unwrap_or_default();
    let idx: Vec<usize> = nums(layer, prim, "faceVertexIndices").unwrap_or_default().iter().map(|v| if *v >= 0.0 { *v as usize } else { usize::MAX }).collect();
    let mut at = 0usize;
    let mut memo: HashMap<usize, ([f32; 3], [f32; 4])> = HashMap::new();
    let mut corner = |i: usize| -> Option<([f32; 3], [f32; 4])> {
        if let Some(v) = memo.get(&i) {
            return Some(*v);
        }
        let v = (*pos.get(i)?, colour(i));
        memo.insert(i, v);
        Some(v)
    };
    // a fan per face: USD faces are planar and convex in the files this reads
    for n in counts {
        let n = if n.is_finite() && n >= 0.0 { n as usize } else { 0 };
        let Some(face) = idx.get(at..at.saturating_add(n)) else { break };
        at += n;
        let Some(first) = face.first().and_then(|i| corner(*i)) else { continue };
        for w in face.get(1..).unwrap_or_default().windows(2) {
            if out.tris.len() >= MAX_TRIS {
                return;
            }
            if let (Some(b), Some(c)) = (corner(w[0]), corner(w[1])) {
                out.tris.push(Tri { p: [first.0, b.0, c.0], c: [first.1, b.1, c.1] });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUAD_USDA: &str = r#"#usda 1.0
(
    metersPerUnit = 1
    upAxis = "Y"
)

def Xform "World"
{
    double3 xformOp:translate = (10, 0, 0)
    uniform token[] xformOpOrder = ["xformOp:translate"]

    def Mesh "Quad"
    {
        int[] faceVertexCounts = [4]
        int[] faceVertexIndices = [0, 1, 2, 3]
        point3f[] points = [(0, 0, 0), (1, 0, 0), (1, 1, 0), (0, 1, 0)]
        color3f[] primvars:displayColor = [(1, 0, 0)] (
            interpolation = "constant"
        )
    }
}
"#;

    #[test]
    fn usd_meshes_are_placed_coloured_and_turned_into_triangles() {
        let s = read_usd(QUAD_USDA.as_bytes()).unwrap();
        assert_eq!(s.vertices.pos.len(), 4);
        assert_eq!(s.tris.len(), 2, "a quad is two triangles");
        assert!(s.vertices.pos.iter().all(|p| p[0] >= 10.0 && p[0] <= 11.0), "moved by the parent Xform: {:?}", s.vertices.pos);
        assert!(s.vertices.color.iter().all(|c| c[0] > c[1]), "display colour applied");
    }

    #[test]
    fn surface_points_lie_on_the_faces_and_grow_with_the_count() {
        let s = read_usd(QUAD_USDA.as_bytes()).unwrap();
        let few = s.surface(10, 1);
        let many = s.surface(1000, 1);
        assert!(many.pos.len() > few.pos.len());
        assert!(many.pos.iter().all(|p| (10.0..=11.0).contains(&p[0]) && (0.0..=1.0).contains(&p[1]) && p[2].abs() < 1e-5));
        assert_eq!(s.surface(50, 7), s.surface(50, 7), "repeatable for one seed");
    }

    #[test]
    fn surface_sampling_follows_area() {
        let big = Tri { p: [[0.0; 3], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0]], c: [[1.0; 4]; 3] };
        let small = Tri { p: [[100.0, 0.0, 0.0], [101.0, 0.0, 0.0], [100.0, 1.0, 0.0]], c: [[1.0; 4]; 3] };
        let s = Imported { vertices: Points::default(), tris: vec![big, small], warnings: Vec::new() };
        let pts = s.surface(2000, 3);
        let on_small = pts.pos.iter().filter(|p| p[0] >= 100.0).count();
        assert!(on_small < pts.pos.len() / 20, "the small face takes about 1 %: {on_small}");
        assert!(on_small > 0);
    }

    #[test]
    fn a_z_up_usd_file_is_turned_y_up() {
        let z = QUAD_USDA.replace("upAxis = \"Y\"", "upAxis = \"Z\"").replace("(0, 1, 0)]", "(0, 0, 5)]");
        let s = read_usd(z.as_bytes()).unwrap();
        // the point that was 5 up the Z axis is now 5 up the Y axis
        assert!(s.vertices.pos.iter().any(|p| p[1] > 4.0), "{:?}", s.vertices.pos);
    }

    #[test]
    fn a_gltf_written_by_the_shared_writer_reads_back_with_faces() {
        let mesh = craft_mesh::Mesh {
            name: "tri".into(),
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            parts: vec![craft_mesh::Part {
                corners: (0..3).map(|i| craft_mesh::Corner { position: i, normal: craft_mesh::NONE, uv: craft_mesh::NONE }).collect(),
                ..craft_mesh::Part::default()
            }],
            ..craft_mesh::Mesh::default()
        };
        let glb = craft_mesh::gltf::write_glb(&Scene::from_meshes(vec![mesh], Vec::new()), &Limits::default()).unwrap();
        let s = read(Path::new("t.glb"), &glb, Path::new(".")).unwrap();
        assert_eq!(s.tris.len(), 1);
        assert_eq!(s.vertices.pos.len(), 3);
    }

    #[test]
    fn formats_are_known_by_signature_and_extension() {
        assert_eq!(format_of(Path::new("x.bin"), b"Kaydara FBX Binary  \0"), Some(Format::Fbx));
        assert_eq!(format_of(Path::new("x.bin"), b"Ogawa\xff"), Some(Format::Alembic));
        assert_eq!(format_of(Path::new("x.USDA"), b"anything"), Some(Format::Usd));
        assert_eq!(format_of(Path::new("x.txt"), b"anything"), None);
    }

    #[test]
    fn hostile_bytes_never_panic() {
        let inputs: [&[u8]; 6] = [
            b"",
            b"glTF\x02\0\0\0\xff\xff\xff\xff",
            b"Kaydara FBX Binary  \0\x1a\0",
            b"Ogawa\xff\xff",
            b"PXR-USDC\0\0",
            b"#usda 1.0\n def Mesh \"m\" { int[] faceVertexCounts = [99999999]\n int[] faceVertexIndices = [0, 1, 2]\n point3f[] points = [(0,0,0)] }",
        ];
        for name in ["a.gltf", "a.glb", "a.fbx", "a.abc", "a.usda", "a.usdc"] {
            for bytes in inputs {
                let _ = read(Path::new(name), bytes, Path::new("."));
            }
        }
    }
}
