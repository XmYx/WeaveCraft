//! The Track workspace's main view: the footage with every track in the graph drawn over it —
//! feature tracks, plane corners, mesh vertices, roto shapes and the solved 3D points — and the
//! camera export for training splats.

use egui::{Color32, Rect, Sense, Stroke, Ui, pos2, vec2};
use weavecraft_core::DataKind;
use weavecraft_nodes::Value;
use weavecraft_nodes::track_solve::COLMAP_FILES;

use crate::app::WeaveApp;

/// How a layer's points are drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Style {
    /// Crosses, dimmed while hidden.
    Points,
    /// A closed outline through the points in id order (plane corners).
    Quad,
    /// Outlines per shape (`id / 10000`).
    Shapes,
    /// Rings: solved 3D points seen from the solved camera.
    Solved,
}

fn style(kind: &str, port: &str) -> Style {
    match (kind, port) {
        ("track.plane", _) => Style::Quad,
        ("track.roto", "shapes") => Style::Shapes,
        ("track.solve", "solved") => Style::Solved,
        _ => Style::Points,
    }
}

/// One track output to draw: its label, how to draw it and its points `(id, x, y, score)`.
type Layer = (String, Style, Vec<(u32, f32, f32, f32)>);

/// The footage with the tracks over it.
pub fn footage(app: &mut WeaveApp, ui: &mut Ui) {
    crate::panels::transport(app, ui);
    let pal = app.theme.palette(app.light);
    // every track output in the graph, as a layer
    let layers: Vec<Layer> = app
        .session
        .document()
        .graph
        .nodes()
        .flat_map(|n| {
            n.outputs.iter().enumerate().filter(|(_, p)| p.kind == DataKind::Track).map(move |(i, p)| (n.id, n.kind.clone(), n.name.clone(), i, p.name.clone()))
        })
        .filter_map(|(id, kind, name, i, port)| match app.runner.output(id, i) {
            Some(Value::Track(t)) => {
                Some((format!("{name} · {port}"), style(&kind, &port), t.points.iter().take(50_000).map(|p| (p.id, p.x, p.y, p.score)).collect()))
            }
            _ => None,
        })
        .collect();
    let solve = app.session.document().graph.nodes().find(|n| n.kind == "track.solve").map(|n| n.id);
    let model = solve.and_then(|id| match app.runner.output(id, 12) {
        Some(Value::Data(s)) => Some(s.clone()),
        _ => None,
    });
    let error = solve.and_then(|id| app.runner.output(id, 11).and_then(Value::control));
    ui.horizontal(|ui| {
        ui.checkbox(&mut app.footage_overlay, tl!("Show tracks"));
        let status = match (&model, error) {
            (Some(m), _) if m.starts_with("error:") => tlf!("Solve failed: {reason}", reason = m.trim_start_matches("error:").trim()),
            (_, Some(e)) if e >= 0.0 => tlf!("Solved: {error} px average error", error = format!("{e:.2}")),
            (_, _) if solve.is_some() => tl!("Collecting the shot for the solve…").to_string(),
            _ => tl!("Add a Camera Solve node to solve the camera.").to_string(),
        };
        ui.label(egui::RichText::new(status).color(pal.weak));
        let ready = model.as_ref().is_some_and(|m| !m.starts_with("error:"));
        if ui
            .add_enabled(ready, egui::Button::new(tl!("Export cameras")))
            .on_hover_text(tl!("Writes the solved cameras and points as a COLMAP text model next to the document, for training splats."))
            .clicked()
            && let Some(m) = &model
        {
            app.status = export(app, m);
        }
    });
    let rect = ui.available_rect_before_wrap();
    let resp = ui.allocate_rect(rect, Sense::hover());
    let shown = layers.iter().map(|l| l.2.len()).sum::<usize>();
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, tlf!("Footage with {count} tracked points", count = shown)));
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, Color32::BLACK);
    let Some((tex, size)) = app.preview_texture(ui.ctx()) else {
        let hint = if app.playing { tl!("Nothing on a Texture Out node yet.") } else { tl!("Press Play to run the graph.") };
        painter.text(rect.center(), egui::Align2::CENTER_CENTER, hint, egui::TextStyle::Body.resolve(ui.style()), pal.weak);
        return;
    };
    let scale = (rect.width() / size.x).min(rect.height() / size.y).max(0.0);
    let r = Rect::from_center_size(rect.center(), size * scale);
    painter.image(tex, r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    if !app.footage_overlay {
        return;
    }
    let at = |x: f32, y: f32| pos2(r.left() + x * r.width(), r.top() + y * r.height());
    for (k, (label, st, pts)) in layers.iter().enumerate() {
        let c = pal.clocks.get(k % 5).copied().unwrap_or(pal.accent);
        match st {
            Style::Points => {
                for &(_, x, y, s) in pts {
                    let col = if s > 0.0 { c } else { c.gamma_multiply(0.4) };
                    let p = at(x, y);
                    painter.line_segment([p - vec2(3.0, 0.0), p + vec2(3.0, 0.0)], Stroke::new(1.0, col));
                    painter.line_segment([p - vec2(0.0, 3.0), p + vec2(0.0, 3.0)], Stroke::new(1.0, col));
                }
            }
            Style::Quad => {
                let poly: Vec<egui::Pos2> = pts.iter().map(|q| at(q.1, q.2)).collect();
                painter.add(egui::Shape::closed_line(poly, Stroke::new(1.5, c)));
            }
            Style::Shapes => {
                let mut start = 0;
                while start < pts.len() {
                    let shape = pts[start].0 / 10_000;
                    let end = pts[start..].iter().position(|q| q.0 / 10_000 != shape).map_or(pts.len(), |e| start + e);
                    let poly: Vec<egui::Pos2> = pts[start..end].iter().map(|q| at(q.1, q.2)).collect();
                    painter.add(egui::Shape::closed_line(poly, Stroke::new(1.5, c)));
                    start = end;
                }
            }
            Style::Solved => {
                for &(_, x, y, _) in pts {
                    painter.circle_stroke(at(x, y), 3.0, Stroke::new(1.0, c));
                }
            }
        }
        // a small legend, top left
        painter.text(pos2(r.left() + 6.0, r.top() + 6.0 + 14.0 * k as f32), egui::Align2::LEFT_TOP, label, egui::TextStyle::Small.resolve(ui.style()), c);
    }
}

/// Writes the solve's COLMAP model into `<document>-cameras/` next to the saved document.
fn export(app: &WeaveApp, model: &str) -> String {
    let Some(doc) = app.session.path() else {
        return tl!("Save the document first; the cameras are written next to it.").to_string();
    };
    let stem = doc.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "shot".into());
    let dir = doc.with_file_name(format!("{stem}-cameras"));
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return tlf!("Could not export the cameras: {reason}", reason = e.to_string());
    }
    for (name, body) in split(model) {
        if let Err(e) = craft_atomic::atomic_write(&dir.join(name), body.as_bytes()) {
            return tlf!("Could not export the cameras: {reason}", reason = e.to_string());
        }
    }
    tlf!("Cameras exported to {folder}", folder = dir.display().to_string())
}

/// The files in the solve node's model text (sections start with `#@ <file name>`).
fn split(model: &str) -> Vec<(&'static str, String)> {
    let mut out: Vec<(&'static str, String)> = Vec::new();
    // lines under an unknown heading are dropped, not added to the file before it
    let mut open = false;
    for line in model.lines() {
        if let Some(name) = line.strip_prefix("#@ ") {
            open = match COLMAP_FILES.iter().find(|f| **f == name.trim()) {
                Some(n) if !out.iter().any(|o| o.0 == *n) => {
                    out.push((n, String::new()));
                    true
                }
                _ => false,
            };
            continue;
        }
        if open && let Some(last) = out.last_mut() {
            last.1.push_str(line);
            last.1.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_model_text_splits_into_its_files() {
        let files = split("#@ cameras.txt\n1 PINHOLE 2 2 1 1 1 1\n#@ images.txt\n\n#@ evil/../../x\nnope\n#@ points3D.txt\n");
        let names: Vec<&str> = files.iter().map(|f| f.0).collect();
        assert_eq!(names, ["cameras.txt", "images.txt", "points3D.txt"]);
        assert_eq!(files[0].1, "1 PINHOLE 2 2 1 1 1 1\n");
        assert_eq!(files[1].1, "\n");
    }
}
