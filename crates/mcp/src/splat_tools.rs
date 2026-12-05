//! The splat tools an agent has: open a scene, look at it, select, edit, transform, export and
//! render it. They drive the same `weavecraft-splat` commands and undo history as the viewer.

use std::path::{Path, PathBuf};

use craft_mcp_server::{Effect, object, string, text_result, tool};
use serde_json::{Value, json};
use weavecraft_splat::{Command, Mode, OrbitView, Scene, Session, Shape, ToneMap, ViewSettings};

/// The splat scene an agent is working on, with the view it renders through.
#[derive(Debug, Default)]
pub struct SplatState {
    pub session: Session,
    pub settings: ViewSettings,
    pub path: Option<PathBuf>,
}

/// The largest picture `splat_render` makes, per side.
const MAX_SIDE: u64 = 2048;
/// The most frames one `splat_render` call writes.
const MAX_FRAMES: usize = 10_000;

fn ok(v: Value) -> Value {
    text_result(v.to_string(), false)
}

fn err(e: impl std::fmt::Display) -> Value {
    text_result(e.to_string(), true)
}

fn summary(s: &SplatState) -> Value {
    let scene = &s.session.scene;
    let objects: Vec<Value> = scene
        .objects
        .iter()
        .enumerate()
        .map(|(i, o)| {
            json!({
                "index": i,
                "name": o.name,
                "splats": o.len(),
                "sh_degree": o.cloud.sh_degree,
                "visible": o.visible,
                "hidden": o.count(weavecraft_splat::HIDDEN),
                "locked": o.count(weavecraft_splat::LOCKED),
                "selected": o.selected().len(),
            })
        })
        .collect();
    json!({
        "path": s.path.as_ref().map(|p| p.display().to_string()),
        "splats": scene.splat_count(),
        "selected": scene.selected_count(),
        "objects": objects,
        "bounds": scene.bounds().map(|(lo, hi)| json!({"min": lo, "max": hi})),
        "cameras": scene.cameras.len(),
        "history": s.session.history(),
    })
}

pub fn list() -> Vec<Value> {
    let shape = json!({
        "type": "object",
        "description": "What to select, tagged by `kind`: all, none, invert, box {min,max}, sphere {center,radius}, opacity {below}, size {above}, indices {list}, range {property, min, max} (property: x, y, z, size, opacity, red, green, blue, brightness)"
    });
    let n = |d: &str| json!({"type": "number", "description": d});
    let obj = json!({"type": "integer", "description": "Object index (see splat_info)"});
    let vec3 = |d: &str| json!({"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3, "description": d});
    vec![
        tool(
            "splat_open",
            "Open splat scene",
            "Open a PLY, compressed PLY or SPZ file as the working splat scene (unsaved edits are lost).",
            object(json!({"path": string("The file")}), &["path"]),
            Effect::Replaces,
        ),
        tool(
            "splat_info",
            "Splat scene info",
            "The scene's objects (splats, hidden, locked, selected), bounds, cameras and edit history.",
            object(json!({}), &[]),
            Effect::ReadOnly,
        ),
        tool(
            "splat_select",
            "Select splats",
            "Select splats of one object by shape; mode replace (default), add or remove. Hidden and locked splats are never selected. Returns how many are selected.",
            object(json!({"object": obj, "shape": shape, "mode": string("replace, add or remove")}), &["object", "shape"]),
            Effect::Edits,
        ),
        tool(
            "splat_transform",
            "Transform selected splats",
            "Rotate (degrees, X then Y then Z), scale and move the selected splats about their centre; Gaussians and their view-dependent colour turn with them.",
            object(json!({"object": obj, "translate": vec3("Move"), "rotate_deg": vec3("Euler angles"), "scale": n("Uniform scale, default 1")}), &["object"]),
            Effect::Edits,
        ),
        tool(
            "splat_apply",
            "Apply splat command",
            "Apply any splat command, tagged by `cmd`: select, transform, delete, hide {hidden}, lock {locked}, split {name}, duplicate {offset}, remove_object, set_visible, rename, set_opacity {factor}, adjust_color {brightness, saturation, hue_deg, tint}, merge {from, into}, add_camera, remove_camera. One undo step each (selecting is not).",
            object(json!({"command": {"type": "object", "description": "The command"}}), &["command"]),
            Effect::Edits,
        ),
        tool(
            "splat_histogram",
            "Splat property histogram",
            "How one property (x, y, z, size, opacity, red, green, blue or brightness) is spread over an object's splats: its range and a count per bin. Select a bin with splat_select and a range shape.",
            object(json!({"object": obj, "property": string("The property"), "bins": n("Bins, default 32, at most 1024")}), &["object", "property"]),
            Effect::ReadOnly,
        ),
        tool("splat_undo", "Undo splat edit", "Take back the last splat edit.", object(json!({}), &[]), Effect::Edits),
        tool("splat_redo", "Redo splat edit", "Apply the last undone splat edit again.", object(json!({}), &[]), Effect::Edits),
        tool(
            "splat_export",
            "Export splats",
            "Write the drawn splats (visible objects, hidden splats left out), or only the selection, to a .ply, .compressed.ply or .spz file.",
            object(
                json!({"path": string("Where to write; the extension picks the format"), "selection": {"type": "boolean", "description": "Only the selected splats"}}),
                &["path"],
            ),
            Effect::Files,
        ),
        tool(
            "splat_measure",
            "Measure in the splat scene",
            "Distance, path length and (for three points) the angle at the middle point, for points you give, in scene units and in metres once the scene has been scaled.",
            object(
                json!({"points": {"type": "array", "items": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3}, "minItems": 2, "maxItems": 64, "description": "Two or more points [x, y, z]"}}),
                &["points"],
            ),
            Effect::ReadOnly,
        ),
        tool(
            "splat_collision",
            "Export collision voxels",
            "Voxelize the drawn splats and write a .wcvx file with the solid cells and the walkable columns (a standable surface with head room), for walkable published scenes.",
            object(
                json!({"path": string("Where to write (.wcvx)"), "cell": n("Cell size in scene units (metres once scaled), default 0.1"), "agent_height": n("Head room needed, default 1.7"), "min_splats": n("Splats a cell needs to be solid, default 2")}),
                &["path"],
            ),
            Effect::Files,
        ),
        tool(
            "splat_web",
            "Export web viewer",
            "Write a standalone HTML page that views the scene in a browser: orbit, turntable, a tour through the saved cameras, notes as labels, and three levels of detail that load one after the other.",
            object(
                json!({"path": string("Where to write (.html)"), "title": string("The page title"), "max_splats": n("Most splats in the page, default 1000000")}),
                &["path"],
            ),
            Effect::Files,
        ),
        tool(
            "splat_render",
            "Render splat scene",
            "Render the scene to a PNG from an orbit camera framed on the scene (or at the given angles).",
            object(
                json!({
                    "png": string("Where to write the picture"),
                    "width": n("Pixels, default 640, at most 2048"),
                    "height": n("Pixels, default 400, at most 2048"),
                    "orbit_deg": n("Turn about the vertical axis"),
                    "tilt_deg": n("Look down (positive) or up"),
                    "distance": n("Distance from the target; default fits the scene"),
                    "fov_deg": n("Vertical field of view"),
                    "sh_degree": n("Highest spherical-harmonic band, 0 to 3"),
                    "tone": string("linear, reinhard or filmic"),
                    "exposure": n("Stops"),
                    "projection": string("perspective (default) or equirect: a 360° picture from the view's target, width × width/2"),
                    "aperture": n("Lens radius in scene units for depth of field; 0 keeps everything sharp"),
                    "focus": n("Distance from the eye that stays sharp; default the view's target"),
                    "shutter_deg": n("Degrees the orbit turns while the shutter is open, for motion blur"),
                    "samples": n("Lens and shutter samples averaged, default 32, at most 256"),
                    "frames": n("Render a numbered image sequence of this many frames (name_0001.png, …)"),
                    "turn_deg": n("Degrees the orbit turns over the frame range")
                }),
                &["png"],
            ),
            Effect::Files,
        ),
        tool(
            "splat_cameras_import",
            "Import cameras",
            "Add the camera poses of a photogrammetry model in COLMAP text form (a folder holding cameras.txt and images.txt) to the splat scene, one camera per image.",
            object(json!({"folder": string("The folder holding cameras.txt and images.txt")}), &["folder"]),
            Effect::Edits,
        ),
    ]
}

/// The most cameras one import adds.
const MAX_IMPORT: usize = 10_000;

/// A rotation matrix (rows) as a unit quaternion (w, x, y, z).
fn quaternion(m: [[f64; 3]; 3]) -> [f32; 4] {
    let tr = m[0][0] + m[1][1] + m[2][2];
    let q = if tr > 0.0 {
        let s = (tr + 1.0).sqrt() * 2.0;
        [0.25 * s, (m[2][1] - m[1][2]) / s, (m[0][2] - m[2][0]) / s, (m[1][0] - m[0][1]) / s]
    } else if m[0][0] > m[1][1] && m[0][0] > m[2][2] {
        let s = (1.0 + m[0][0] - m[1][1] - m[2][2]).sqrt() * 2.0;
        [(m[2][1] - m[1][2]) / s, 0.25 * s, (m[0][1] + m[1][0]) / s, (m[0][2] + m[2][0]) / s]
    } else if m[1][1] > m[2][2] {
        let s = (1.0 + m[1][1] - m[0][0] - m[2][2]).sqrt() * 2.0;
        [(m[0][2] - m[2][0]) / s, (m[0][1] + m[1][0]) / s, 0.25 * s, (m[1][2] + m[2][1]) / s]
    } else {
        let s = (1.0 + m[2][2] - m[0][0] - m[1][1]).sqrt() * 2.0;
        [(m[1][0] - m[0][1]) / s, (m[0][2] + m[2][0]) / s, (m[1][2] + m[2][1]) / s, 0.25 * s]
    };
    q.map(|v| if v.is_finite() { v as f32 } else { 0.0 })
}

/// The cameras of a COLMAP text model as Add Camera commands: each image's camera centre
/// (-Rᵀt), its world-from-camera turn (Rᵀ; the camera looks along +Z) and its vertical field of
/// view from the intrinsics. Also how many lines the reader skipped.
fn colmap_cameras(folder: &Path) -> Result<(Vec<Command>, usize), String> {
    let read = |name: &str| -> Result<String, String> {
        let p = folder.join(name);
        let len = std::fs::metadata(&p).map_err(|e| format!("{}: {e}", p.display()))?.len();
        if len > 256 << 20 {
            return Err(format!("{} is larger than 256 MB", p.display()));
        }
        std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))
    };
    let (parsed, warnings) = weavecraft_vision::colmap::parse(&read("cameras.txt")?, &read("images.txt")?);
    if parsed.images.is_empty() {
        return Err("the model has no image poses".into());
    }
    let mut cmds = Vec::new();
    for (_, cam, name, pose) in parsed.images.iter().take(MAX_IMPORT) {
        let rt = pose.r.transpose();
        let c = -(rt * pose.t);
        let m = [[rt[(0, 0)], rt[(0, 1)], rt[(0, 2)]], [rt[(1, 0)], rt[(1, 1)], rt[(1, 2)]], [rt[(2, 0)], rt[(2, 1)], rt[(2, 2)]]];
        let fov = parsed.cameras.get(cam).map_or(50.0, |k| 2.0 * (k.height / 2.0 / (k.focal * k.aspect).max(1.0e-6)).atan().to_degrees());
        let pos = [c.x as f32, c.y as f32, c.z as f32];
        cmds.push(Command::AddCamera { name: name.clone(), pos, rot: quaternion(m), fov_deg: fov as f32 });
    }
    Ok((cmds, warnings))
}

fn index(args: &Value) -> Result<usize, String> {
    args.get("object").and_then(Value::as_u64).map(|v| v as usize).ok_or_else(|| "`object` must be a whole number".to_string())
}

fn run(s: &mut SplatState, cmd: Command) -> Value {
    match s.session.apply(&cmd) {
        Ok(a) => ok(json!({"changed": a.changed, "object": a.object})),
        Err(e) => err(e),
    }
}

/// Handles a splat tool call, or `None` when `name` is not one of them.
pub fn call(s: &mut SplatState, name: &str, args: &Value) -> Option<Value> {
    Some(match name {
        "splat_open" => {
            let path = Path::new(args.get("path").and_then(Value::as_str).unwrap_or_default());
            match weavecraft_splat::open(path) {
                Ok(scene) => {
                    s.session.replace(scene);
                    s.path = Some(path.to_path_buf());
                    ok(summary(s))
                }
                Err(e) => err(e),
            }
        }
        "splat_sample" => {
            s.session.replace(weavecraft_splat::demo::scene());
            s.path = None;
            ok(summary(s))
        }
        "splat_info" => ok(summary(s)),
        "splat_cameras_import" => {
            let folder = Path::new(args.get("folder").and_then(Value::as_str).unwrap_or_default());
            match colmap_cameras(folder) {
                Ok((cmds, warnings)) => {
                    let mut added = 0;
                    for cmd in cmds {
                        if let Err(e) = s.session.apply(&cmd) {
                            return Some(err(format!("{added} cameras added, then: {e}")));
                        }
                        added += 1;
                    }
                    ok(json!({"cameras": added, "skipped_lines": warnings}))
                }
                Err(e) => err(e),
            }
        }
        "splat_select" => {
            let object = match index(args) {
                Ok(o) => o,
                Err(e) => return Some(err(e)),
            };
            let shape: Shape = match serde_json::from_value(args.get("shape").cloned().unwrap_or(Value::Null)) {
                Ok(v) => v,
                Err(e) => return Some(err(format!("not a shape: {e}"))),
            };
            let mode: Mode = match args.get("mode") {
                None | Some(Value::Null) => Mode::Replace,
                Some(v) => match serde_json::from_value(v.clone()) {
                    Ok(m) => m,
                    Err(_) => return Some(err("mode is replace, add or remove")),
                },
            };
            run(s, Command::Select { object, shape, mode })
        }
        "splat_transform" => {
            let mut c = args.clone();
            if let Some(o) = c.as_object_mut() {
                o.insert("cmd".into(), json!("transform"));
            }
            match serde_json::from_value::<Command>(c) {
                Ok(cmd) => run(s, cmd),
                Err(e) => err(format!("not a transform: {e}")),
            }
        }
        "splat_apply" => match serde_json::from_value::<Command>(args.get("command").cloned().unwrap_or(Value::Null)) {
            Ok(cmd) => run(s, cmd),
            Err(e) => err(format!("not a splat command: {e}")),
        },
        "splat_histogram" => {
            let object = match index(args) {
                Ok(o) => o,
                Err(e) => return Some(err(e)),
            };
            let property: weavecraft_splat::data::Property = match serde_json::from_value(args.get("property").cloned().unwrap_or(Value::Null)) {
                Ok(p) => p,
                Err(_) => return Some(err("property is x, y, z, size, opacity, red, green, blue or brightness")),
            };
            let bins = args.get("bins").and_then(Value::as_u64).map_or(32, |b| b as usize);
            match s.session.scene.object(object) {
                Ok(o) => ok(json!(weavecraft_splat::data::histogram(o, property, bins))),
                Err(e) => err(e),
            }
        }
        "splat_undo" => s.session.undo().map_or_else(|| err("nothing to undo"), |l| ok(json!({"undone": l}))),
        "splat_redo" => s.session.redo().map_or_else(|| err("nothing to redo"), |l| ok(json!({"redone": l}))),
        "splat_export" => {
            let path = Path::new(args.get("path").and_then(Value::as_str).unwrap_or_default());
            let r = if args.get("selection").and_then(Value::as_bool).unwrap_or(false) {
                weavecraft_splat::export_selection(&s.session.scene, path)
            } else {
                weavecraft_splat::export(&s.session.scene, path)
            };
            match r {
                Ok(f) => ok(json!({"written": path.display().to_string(), "format": f.label()})),
                Err(e) => err(e),
            }
        }
        "splat_render" => render(s, args),
        "splat_measure" => measure(s, args),
        "splat_collision" => collision(s, args),
        "splat_web" => web(s, args),
        _ => return None,
    })
}

fn point(v: &Value) -> Option<[f32; 3]> {
    let a = v.as_array()?;
    let p: Vec<f32> = a.iter().filter_map(Value::as_f64).filter(|x| x.is_finite()).map(|x| x as f32).collect();
    (a.len() == 3 && p.len() == 3).then(|| [p[0], p[1], p[2]])
}

fn measure(s: &mut SplatState, args: &Value) -> Value {
    let points: Option<Vec<[f32; 3]>> =
        args.get("points").and_then(Value::as_array).filter(|a| (2..=64).contains(&a.len())).and_then(|a| a.iter().map(point).collect());
    let Some(points) = points else { return err("`points` needs 2 to 64 points, each [x, y, z]") };
    let metres = s.session.scene.in_metres;
    let total = weavecraft_splat::measure::path_length(&points);
    let angle = (points.len() == 3).then(|| weavecraft_splat::measure::angle_deg(points[0], points[1], points[2])).flatten();
    ok(json!({
        "length": total,
        "text": weavecraft_splat::measure::format_length(total, metres),
        "in_metres": metres,
        "segments": points.windows(2).map(|w| weavecraft_splat::measure::distance(w[0], w[1])).collect::<Vec<_>>(),
        "angle_deg": angle,
    }))
}

fn collision(s: &mut SplatState, args: &Value) -> Value {
    let Some(path) = args.get("path").and_then(Value::as_str) else { return err("`path` is required") };
    let num = |k: &str| args.get(k).and_then(Value::as_f64).filter(|v| v.is_finite());
    let mut o = weavecraft_splat::voxel::Options::default();
    if let Some(v) = num("cell") {
        o.cell = v as f32;
    }
    if let Some(v) = num("agent_height") {
        o.agent_height = v as f32;
    }
    if let Some(v) = num("min_splats") {
        o.min_splats = v.clamp(1.0, 255.0) as u32;
    }
    match weavecraft_splat::voxel::export(&s.session.scene, &o, Path::new(path)) {
        Ok(d) => ok(json!({"written": path, "dims": d.dims, "solid_cells": d.solid, "walkable_columns": d.walkable, "cell": o.cell})),
        Err(e) => err(e),
    }
}

fn web(s: &mut SplatState, args: &Value) -> Value {
    let Some(path) = args.get("path").and_then(Value::as_str) else { return err("`path` is required") };
    let mut o = weavecraft_splat::web::WebOptions::default();
    if let Some(t) = args.get("title").and_then(Value::as_str) {
        o.title = t.chars().take(120).collect();
    }
    if let Some(n) = args.get("max_splats").and_then(Value::as_u64) {
        o.max_splats = n as usize;
    }
    match weavecraft_splat::web::export(&s.session.scene, &o, Path::new(path)) {
        Ok(bytes) => ok(json!({"written": path, "bytes": bytes})),
        Err(e) => err(e),
    }
}

fn render(s: &mut SplatState, args: &Value) -> Value {
    let Some(png) = args.get("png").and_then(Value::as_str) else { return err("`png` is required") };
    let num = |k: &str| args.get(k).and_then(Value::as_f64).filter(|v| v.is_finite());
    let side = |k: &str, d: u64| num(k).map_or(d, |v| (v as u64).clamp(1, MAX_SIDE));
    let (w, h) = (side("width", 640) as u32, side("height", 400) as u32);
    let mut settings = s.settings.clone();
    if let Some(v) = num("fov_deg") {
        settings.fov_deg = v as f32;
    }
    if let Some(v) = num("sh_degree") {
        settings.sh_degree = v.clamp(0.0, 3.0) as u8;
    }
    if let Some(v) = num("exposure") {
        settings.exposure = v as f32;
    }
    if let Some(t) = args.get("tone").and_then(Value::as_str) {
        settings.tone = match t {
            "linear" => ToneMap::Linear,
            "reinhard" => ToneMap::Reinhard,
            "filmic" => ToneMap::Filmic,
            _ => return err("tone is linear, reinhard or filmic"),
        };
    }
    let scene: &Scene = &s.session.scene;
    let mut view: OrbitView = weavecraft_splat::frame(scene.bounds(), settings.fov_deg);
    if let Some(v) = num("orbit_deg") {
        view.orbit = (v as f32).to_radians();
    }
    if let Some(v) = num("tilt_deg") {
        view.tilt = (v as f32).to_radians();
    }
    if let Some(v) = num("distance") {
        view.distance = v as f32;
    }
    let equirect = match args.get("projection").and_then(Value::as_str).unwrap_or("perspective") {
        "perspective" => false,
        "equirect" => true,
        _ => return err("projection is perspective or equirect"),
    };
    let lens = weavecraft_splat::still::Lens {
        aperture: num("aperture").unwrap_or(0.0).max(0.0) as f32,
        focus: num("focus").unwrap_or(0.0) as f32,
        shutter_orbit: num("shutter_deg").unwrap_or(0.0).clamp(-360.0, 360.0).to_radians() as f32,
        samples: num("samples").map_or(32, |v| v.clamp(1.0, f64::from(weavecraft_splat::still::MAX_SAMPLES)) as u32),
    };
    let frames = num("frames").map_or(1, |v| v.clamp(1.0, MAX_FRAMES as f64) as usize);
    let turn = num("turn_deg").unwrap_or(0.0).clamp(-3600.0, 3600.0).to_radians() as f32;
    let path = Path::new(png);
    let mut written = Vec::new();
    let mut mean = [0.0f32; 4];
    let (mut ow, mut oh) = (w, h);
    for f in 0..frames {
        let mut v = view;
        v.orbit += turn * f as f32 / frames as f32;
        let img = if equirect {
            // from the middle of the framed view; the width sets the size
            weavecraft_splat::still::render_equirect(scene, &settings, v.target, w)
        } else {
            weavecraft_splat::still::render_lens(scene, &settings, &v, w, h, &lens)
        };
        let mut bytes = Vec::new();
        if let Err(e) = craft_png::write_8bit(&mut bytes, img.width, img.height, craft_png::Layout::Rgba, &img.to_rgba8()) {
            return err(e);
        }
        // a frame range is a numbered image sequence: name_0001.png, name_0002.png, …
        let file = if frames == 1 {
            path.to_path_buf()
        } else {
            let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "frame".into());
            path.with_file_name(format!("{stem}_{:04}.png", f + 1))
        };
        if let Err(e) = craft_atomic::atomic_write(&file, &bytes) {
            return err(format!("{}: {e}", file.display()));
        }
        written.push(file.display().to_string());
        mean = img.mean();
        (ow, oh) = (img.width, img.height);
    }
    ok(json!({"png": png, "files": written, "width": ow, "height": oh, "mean_rgb": &mean[..3]}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_splat::Cloud;

    fn state() -> SplatState {
        let mut cloud = Cloud::new(0);
        for x in 0..4 {
            for y in 0..4 {
                cloud.push([x as f32, y as f32, 0.0], [0.2; 3], [1.0, 0.0, 0.0, 0.0], 0.9, [0.5, 0.2, -0.3], &[]);
            }
        }
        SplatState { session: Session::new(Scene::from_cloud("grid", cloud)), ..SplatState::default() }
    }

    fn parsed(v: &Value) -> Value {
        serde_json::from_str(v["content"][0]["text"].as_str().unwrap_or("null")).unwrap_or(Value::Null)
    }

    fn failed(v: &Value) -> bool {
        v["isError"].as_bool().unwrap_or(false)
    }

    #[test]
    fn an_agent_selects_edits_undoes_and_exports() {
        let mut s = state();
        let r = call(&mut s, "splat_select", &json!({"object": 0, "shape": {"kind": "box", "min": [0, 0, -1], "max": [1, 3, 1]}})).unwrap();
        assert_eq!(parsed(&r)["changed"], 8, "{r}");
        let r = call(&mut s, "splat_transform", &json!({"object": 0, "translate": [0, 0, 5]})).unwrap();
        assert!(!failed(&r), "{r}");
        assert_eq!(s.session.scene.objects[0].cloud.pos[0][2], 5.0);
        let info = parsed(&call(&mut s, "splat_info", &json!({})).unwrap());
        assert_eq!(info["splats"], 16);
        assert_eq!(info["objects"][0]["selected"], 8);
        assert_eq!(info["history"], json!(["Transform Splats"]));
        let r = call(&mut s, "splat_apply", &json!({"command": {"cmd": "split", "object": 0, "name": "Wall"}})).unwrap();
        assert_eq!(parsed(&r)["object"], 1);
        assert!(!failed(&call(&mut s, "splat_undo", &json!({})).unwrap()));
        assert_eq!(s.session.scene.objects.len(), 1);
        let path = std::env::temp_dir().join(format!("weavecraft-mcp-splat-{}.spz", std::process::id()));
        let r = call(&mut s, "splat_export", &json!({"path": path.display().to_string()})).unwrap();
        assert_eq!(parsed(&r)["format"], "SPZ", "{r}");
        let r = call(&mut s, "splat_open", &json!({"path": path.display().to_string()})).unwrap();
        assert_eq!(parsed(&r)["splats"], 16, "{r}");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn an_agent_reads_a_histogram_selects_a_bin_recolours_and_merges() {
        let mut s = state();
        let h = parsed(&call(&mut s, "splat_histogram", &json!({"object": 0, "property": "x", "bins": 4})).unwrap());
        let counts: Vec<u64> = h["counts"].as_array().unwrap().iter().filter_map(Value::as_u64).collect();
        assert_eq!(counts.iter().sum::<u64>(), 16, "{h}");
        let (lo, hi) = (h["min"].as_f64().unwrap(), h["max"].as_f64().unwrap());
        let r = call(&mut s, "splat_select", &json!({"object": 0, "shape": {"kind": "range", "property": "x", "min": lo, "max": hi}})).unwrap();
        assert_eq!(parsed(&r)["changed"], 16, "{r}");
        let r = call(&mut s, "splat_apply", &json!({"command": {"cmd": "adjust_color", "object": 0, "saturation": 0.0}})).unwrap();
        assert_eq!(parsed(&r)["changed"], 16, "{r}");
        call(&mut s, "splat_apply", &json!({"command": {"cmd": "duplicate", "object": 0}})).unwrap();
        let r = call(&mut s, "splat_apply", &json!({"command": {"cmd": "merge", "from": 1, "into": 0}})).unwrap();
        assert!(!failed(&r), "{r}");
        assert_eq!(s.session.scene.objects.len(), 1);
        assert_eq!(s.session.scene.objects[0].len(), 32);
        assert!(failed(&call(&mut s, "splat_histogram", &json!({"object": 0, "property": "weight"})).unwrap()));
        assert!(failed(&call(&mut s, "splat_histogram", &json!({"object": 7, "property": "x"})).unwrap()));
    }

    #[test]
    fn the_sample_scene_loads_without_a_file() {
        let mut s = SplatState::default();
        let r = parsed(&call(&mut s, "splat_sample", &json!({})).unwrap());
        assert!(r["splats"].as_u64().unwrap() > 9000);
        assert!(r["path"].is_null());
    }

    #[test]
    fn an_agent_measures_aligns_and_publishes() {
        let mut s = state();
        let r = parsed(&call(&mut s, "splat_measure", &json!({"points": [[0, 0, 0], [3, 4, 0]]})).unwrap());
        assert_eq!((r["length"].as_f64(), r["in_metres"].as_bool()), (Some(5.0), Some(false)));
        let r = parsed(&call(&mut s, "splat_measure", &json!({"points": [[1, 0, 0], [0, 0, 0], [0, 1, 0]]})).unwrap());
        assert!((r["angle_deg"].as_f64().unwrap() - 90.0).abs() < 1e-3);
        call(&mut s, "splat_apply", &json!({"command": {"cmd": "set_scale", "from": [0, 0, 0], "to": [1, 0, 0], "length": 2.5}})).unwrap();
        call(&mut s, "splat_apply", &json!({"command": {"cmd": "add_note", "pos": [1, 1, 0], "text": "Window"}})).unwrap();
        let r = parsed(&call(&mut s, "splat_measure", &json!({"points": [[0, 0, 0], [1, 0, 0]]})).unwrap());
        assert_eq!(r["text"], "1.00 m");
        let dir = std::env::temp_dir();
        let html = dir.join(format!("weavecraft-mcp-web-{}.html", std::process::id()));
        let r = call(&mut s, "splat_web", &json!({"path": html.display().to_string(), "title": "Hall"})).unwrap();
        assert!(!failed(&r), "{r}");
        assert!(std::fs::read_to_string(&html).unwrap().contains("<title>Hall</title>"));
        let vox = dir.join(format!("weavecraft-mcp-vox-{}.wcvx", std::process::id()));
        let r = call(&mut s, "splat_collision", &json!({"path": vox.display().to_string(), "cell": 0.5, "min_splats": 1})).unwrap();
        assert!(parsed(&r)["solid_cells"].as_u64().unwrap() > 0, "{r}");
        std::fs::remove_file(&html).unwrap();
        std::fs::remove_file(&vox).unwrap();
    }

    #[test]
    fn an_agent_renders_the_scene_and_bad_input_is_an_error() {
        let mut s = state();
        let png = std::env::temp_dir().join(format!("weavecraft-mcp-splat-{}.png", std::process::id()));
        let r = call(&mut s, "splat_render", &json!({"png": png.display().to_string(), "width": 96, "height": 64, "tone": "filmic"})).unwrap();
        assert!(!failed(&r), "{r}");
        assert!(std::fs::metadata(&png).unwrap().len() > 100);
        std::fs::remove_file(&png).unwrap();
        // a 360° picture is twice as wide as it is high
        let r = call(&mut s, "splat_render", &json!({"png": png.display().to_string(), "width": 64, "projection": "equirect"})).unwrap();
        assert!(!failed(&r), "{r}");
        let v: Value = serde_json::from_str(r["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!((v["width"].as_u64(), v["height"].as_u64()), (Some(64), Some(32)));
        // a frame range with depth of field writes a numbered sequence
        let seq = std::env::temp_dir().join(format!("weavecraft-mcp-seq-{}", std::process::id()));
        std::fs::create_dir_all(&seq).unwrap();
        let first = seq.join("turn.png");
        let args = json!({"png": first.display().to_string(), "width": 32, "height": 24, "frames": 3, "turn_deg": 90, "aperture": 0.05, "samples": 4});
        let r = call(&mut s, "splat_render", &args).unwrap();
        assert!(!failed(&r), "{r}");
        for k in 1..=3 {
            assert!(seq.join(format!("turn_{k:04}.png")).exists());
        }
        let _ = std::fs::remove_dir_all(&seq);
        let _ = std::fs::remove_file(&png);
        let r = call(&mut s, "splat_render", &json!({"png": png.display().to_string(), "projection": "fisheye"})).unwrap();
        assert!(failed(&r));
        for (tool, args) in [
            ("splat_select", json!({"object": 9, "shape": {"kind": "all"}})),
            ("splat_select", json!({"object": 0, "shape": {"kind": "blob"}})),
            ("splat_select", json!({"shape": {"kind": "all"}})),
            ("splat_transform", json!({"object": 0, "scale": 0})),
            ("splat_apply", json!({"command": {"cmd": "explode"}})),
            ("splat_render", json!({"png": "/nonexistent-dir/x.png", "tone": "sepia"})),
            ("splat_export", json!({"path": "/nonexistent-dir/x.ply"})),
            ("splat_open", json!({"path": "/nonexistent.ply"})),
            ("splat_undo", json!({})),
            ("splat_measure", json!({"points": [[0, 0, 0]]})),
            ("splat_measure", json!({"points": [[0, 0, 0], [1, "x", 0]]})),
            ("splat_collision", json!({"path": "/nonexistent-dir/x.wcvx"})),
            ("splat_collision", json!({"path": "/tmp/x.wcvx", "cell": 0})),
            ("splat_web", json!({"path": "/nonexistent-dir/x.html"})),
        ] {
            assert!(failed(&call(&mut s, tool, &args).unwrap()), "{tool} {args}");
        }
        assert!(call(&mut s, "nope", &json!({})).is_none());
        assert!(list().len() >= 9);
    }

    #[test]
    fn photogrammetry_cameras_are_imported() {
        let dir = std::env::temp_dir().join(format!("weavecraft-colmap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("cameras.txt"), "# cameras\n1 PINHOLE 640 480 500 500 320 240\n").unwrap();
        // identity turn, camera 5 in front of the origin; then one turned a quarter about Y
        std::fs::write(dir.join("images.txt"), "1 1 0 0 0 0 0 5 1 a.png\n\n2 0.70710678 0 0.70710678 0 0 0 5 1 b.png\n\n").unwrap();
        let mut s = state();
        let r = call(&mut s, "splat_cameras_import", &json!({"folder": dir.display().to_string()})).unwrap();
        assert!(!failed(&r), "{r}");
        assert_eq!(parsed(&r)["cameras"], 2);
        let cams = &s.session.scene.cameras;
        assert_eq!(cams[0].pos, [0.0, 0.0, -5.0]);
        assert!((cams[0].fov_deg - 51.28).abs() < 0.1);
        // the turned camera stands off to the side, still 5 from the origin
        let p = cams[1].pos;
        assert!(((p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt() - 5.0).abs() < 1.0e-4 && p[0].abs() > 4.9);
        assert!(failed(&call(&mut s, "splat_cameras_import", &json!({"folder": "/nonexistent"})).unwrap()));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
