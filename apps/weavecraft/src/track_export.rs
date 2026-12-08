//! The Track page's **Export Shot** menu: one place for everything a shot gives other apps, each
//! a preset written into `<document>-export/` next to the saved document. The camera presets read
//! the Camera Solve's model; the cloud is the solve's point output (dense when Dense depth is on);
//! the ST-map comes from a Lens Distortion node and the mattes from a Matte Layers node.

use egui::Ui;
use weavecraft_nodes::Value;
use weavecraft_vision::export::{ExportOptions, after_effects_jsx, blender_script, from_colmap, maya_ascii, nuke_camera};

use crate::app::WeaveApp;

/// What an export writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    /// A Python script that builds the camera and points in Blender, with the USD layer beside it.
    Blender,
    /// The animated camera and points as a USD text layer.
    Usd,
    /// A camera node for a Nuke script.
    Nuke,
    /// The animated camera and points as a binary FBX file.
    Fbx,
    /// The animated camera and points as an Alembic file.
    Alembic,
    /// The animated camera as a Maya ASCII scene.
    Maya,
    /// A script that builds the camera in an After Effects composition.
    AfterEffects,
    /// The COLMAP text model, for training splats.
    Colmap,
    /// The solve's point cloud as PLY.
    Points,
    /// The Lens Distortion node's ST-map as EXR.
    StMap,
    /// The Matte Layers node's layers as one multi-layer EXR.
    Mattes,
}

impl Preset {
    pub const ALL: [Preset; 11] = [
        Preset::Blender,
        Preset::Usd,
        Preset::Fbx,
        Preset::Alembic,
        Preset::Maya,
        Preset::Nuke,
        Preset::AfterEffects,
        Preset::Colmap,
        Preset::Points,
        Preset::StMap,
        Preset::Mattes,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Preset::Blender => "Blender (script and USD)",
            Preset::Usd => "USD camera and points",
            Preset::Nuke => "Nuke camera",
            Preset::Fbx => "FBX camera and points",
            Preset::Alembic => "Alembic camera and points",
            Preset::Maya => "Maya camera (.ma)",
            Preset::AfterEffects => "After Effects camera (script)",
            Preset::Colmap => "COLMAP model (for splats)",
            Preset::Points => "Point cloud (PLY)",
            Preset::StMap => "ST-map (EXR)",
            Preset::Mattes => "Matte layers (EXR)",
        }
    }

    fn needs_solve(self) -> bool {
        !matches!(self, Preset::StMap | Preset::Mattes)
    }
}

/// The node of `kind` in the graph, if any.
fn node_of(app: &WeaveApp, kind: &str) -> Option<weavecraft_graph::NodeId> {
    app.session.document().graph.nodes().find(|n| n.kind == kind).map(|n| n.id)
}

/// The solve's points as an ASCII PLY, Y up like the camera exports.
fn cloud_ply(p: &weavecraft_nodes::Points) -> String {
    use std::fmt::Write as _;
    let n = p.pos.len().min(p.color.len()).min(2_000_000);
    let mut s = format!(
        "ply\nformat ascii 1.0\ncomment WeaveCraft camera solve points\nelement vertex {n}\nproperty float x\nproperty float y\nproperty float z\nproperty uchar red\nproperty uchar green\nproperty uchar blue\nend_header\n"
    );
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    for (x, c) in p.pos.iter().zip(&p.color).take(n) {
        let v = |f: f32| if f.is_finite() { f + 0.0 } else { 0.0 };
        let _ = writeln!(s, "{} {} {} {} {} {}", v(x[0]), v(-x[1]), v(-x[2]), q(c[0]), q(c[1]), q(c[2]));
    }
    s
}

/// Writes `preset` next to the saved document; the status line to show.
pub fn export(app: &WeaveApp, preset: Preset) -> String {
    let Some(doc) = app.session.path() else {
        return tl!("Save the document first; exports are written next to it.").to_string();
    };
    let stem = doc.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "shot".into());
    let dir = doc.with_file_name(format!("{stem}-export"));
    let solve = crate::footage::Solve::of(app);
    if preset.needs_solve() && !solve.ready() {
        return tl!("Nothing to export yet: the camera is not solved.").to_string();
    }
    let model = solve.model.unwrap_or_default();
    let files = crate::footage::split(&model);
    let file = |name: &str| files.iter().find(|f| f.0 == name).map(|f| f.1.as_str()).unwrap_or("");
    let (sol, _) = from_colmap(file("cameras.txt"), file("images.txt"), file("points3D.txt"));
    let o = ExportOptions { fps: app.session.document().transport.frame_rate, sensor_width_mm: app.ui.track.sensor_mm };
    let usd = || weavecraft_vision::usd::to_usda(&sol, &weavecraft_vision::usd::UsdOptions { fps: o.fps, sensor_width_mm: o.sensor_width_mm });
    let mut texts: Vec<(String, String)> = Vec::new();
    let mut binary: Vec<(String, Vec<u8>)> = Vec::new();
    match preset {
        Preset::Blender => {
            texts.extend(blender_script(&sol, &o).map(|t| (format!("{stem}_blender.py"), t)));
            texts.extend(usd().map(|t| (format!("{stem}.usda"), t)));
        }
        Preset::Usd => texts.extend(usd().map(|t| (format!("{stem}.usda"), t))),
        Preset::Nuke => texts.extend(nuke_camera(&sol, &o).map(|t| (format!("{stem}_camera.nk"), t))),
        Preset::Fbx => binary.extend(weavecraft_vision::fbx::to_fbx(&sol, &o).map(|b| (format!("{stem}.fbx"), b))),
        Preset::Alembic => binary.extend(weavecraft_vision::abc::to_abc(&sol, &o).map(|b| (format!("{stem}.abc"), b))),
        Preset::Maya => texts.extend(maya_ascii(&sol, &o).map(|t| (format!("{stem}_camera.ma"), t))),
        Preset::AfterEffects => texts.extend(after_effects_jsx(&sol, &o).map(|t| (format!("{stem}_camera.jsx"), t))),
        Preset::Colmap => return crate::footage::export_model(app, &model),
        Preset::Points => {
            let cloud = solve.node.and_then(|id| app.runner.output(id, 1)).and_then(|v| match v {
                Value::Geometry(g) => Some(cloud_ply(g)),
                _ => None,
            });
            texts.extend(cloud.map(|t| (format!("{stem}_points.ply"), t)));
        }
        Preset::StMap | Preset::Mattes => {}
    }
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return tlf!("Could not export: {reason}", reason = e.to_string());
    }
    match preset {
        Preset::StMap => {
            let map = node_of(app, "track.lens").and_then(|id| app.runner.output(id, 1)).and_then(Value::texture).cloned();
            let Some(map) = map else { return tl!("Add a Lens Distortion node with a frame wired in, and press Play, to export its ST-map.").to_string() };
            let path = dir.join(format!("{stem}_stmap.exr"));
            return match weavecraft_mcp::batch::write_layers_exr(&path, &[("", map.as_ref())]) {
                Ok(_) => tlf!("Exported to {path}", path = path.display().to_string()),
                Err(e) => tlf!("Could not export: {reason}", reason = e),
            };
        }
        Preset::Mattes => {
            use weavecraft_nodes::matte;
            let images: Vec<(&str, std::sync::Arc<weavecraft_nodes::Image>)> = node_of(app, matte::KIND)
                .map(|id| {
                    (0..matte::LAYERS)
                        .filter_map(|k| app.runner.output(id, k).and_then(Value::texture).map(|t| (matte::NAMES.get(k).copied().unwrap_or("matte"), t.clone())))
                        .collect()
                })
                .unwrap_or_default();
            if images.is_empty() {
                return tl!("Add a Matte Layers node with mattes wired in, and press Play, to export them.").to_string();
            }
            let layers: Vec<(&str, &weavecraft_nodes::Image)> = images.iter().map(|(n, i)| (*n, i.as_ref())).collect();
            let path = dir.join(format!("{stem}_mattes.exr"));
            return match weavecraft_mcp::batch::write_layers_exr(&path, &layers) {
                Ok(n) => tlf!("Exported {n} matte layers to {path}", n = n, path = path.display().to_string()),
                Err(e) => tlf!("Could not export: {reason}", reason = e),
            };
        }
        _ => {}
    }
    binary.extend(texts.into_iter().map(|(name, body)| (name, body.into_bytes())));
    if binary.is_empty() {
        return tl!("Nothing to export yet: the camera is not solved.").to_string();
    }
    for (name, body) in &binary {
        if let Err(e) = craft_atomic::atomic_write(&dir.join(name), body) {
            return tlf!("Could not export: {reason}", reason = e.to_string());
        }
    }
    tlf!("Exported to {folder}", folder = dir.display().to_string())
}

/// The Export Shot menu's content.
pub fn menu(app: &mut WeaveApp, ui: &mut Ui) {
    ui.label(tl!("Written next to the saved document, in a folder named after it."));
    ui.horizontal(|ui| {
        let l = ui.label(tl!("Sensor width (mm)")).id;
        ui.add(egui::DragValue::new(&mut app.ui.track.sensor_mm).range(1.0..=100.0).speed(0.1)).labelled_by(l);
    });
    let ready = crate::footage::Solve::of(app).ready();
    for p in Preset::ALL {
        let on = ready || !p.needs_solve();
        if ui.add_enabled(on, egui::Button::new(tl!(p.label()))).clicked() {
            app.status = export(app, p);
            ui.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cloud_is_written_y_up_with_a_header_that_counts_it() {
        let p = weavecraft_nodes::Points {
            pos: vec![[1.0, 2.0, 3.0], [f32::NAN, 0.0, 0.0]],
            color: vec![[1.0, 0.0, 0.5, 1.0], [0.0, 0.0, 0.0, 1.0]],
            attrs: Vec::new(),
        };
        let s = cloud_ply(&p);
        assert!(s.contains("element vertex 2\n") && s.contains("1 -2 -3 255 0 128\n") && s.contains("0 0 0 0 0 0\n"), "{s}");
    }
}
