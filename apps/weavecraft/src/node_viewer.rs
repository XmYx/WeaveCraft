//! The live viewer under every node (View ▸ Node Viewers, V over the editor): a small strip
//! that shows the node's first output while the graph runs. A texture shows as a thumbnail,
//! audio as its waveform, points from above, and every other value as its number with a
//! sparkline of its recent history. Each viewer is an image in the accessibility tree whose name
//! says the node and the value.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use egui::{Color32, Painter, Pos2, Rect, Sense, Shape, Stroke, Ui, pos2, vec2};
use weavecraft_graph::NodeId;
use weavecraft_nodes::{Image, Value};

use crate::app::WeaveApp;
use crate::theme::Palette;

/// The viewer's height and its gap below the node, in editor units.
pub const HEIGHT: f32 = 38.0;
pub const GAP: f32 = 3.0;
/// How many past values a sparkline shows.
const HISTORY: usize = 96;
/// The widest thumbnail made, in pixels.
const THUMB_W: u32 = 96;

/// What the viewers remember between frames.
#[derive(Default)]
pub struct State {
    /// Recent values of each node's first output, and the engine time of the newest.
    history: BTreeMap<NodeId, (f64, VecDeque<f32>)>,
    /// Each texture node's thumbnail and the picture it was made from.
    thumbs: BTreeMap<NodeId, (usize, egui::TextureHandle)>,
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("State").field("history", &self.history.len()).field("thumbs", &self.thumbs.len()).finish()
    }
}

impl State {
    /// Forgets nodes that are gone.
    pub fn prune(&mut self, alive: impl Fn(NodeId) -> bool) {
        self.history.retain(|id, _| alive(*id));
        self.thumbs.retain(|id, _| alive(*id));
    }

    /// The sparkline values of `node`, oldest first.
    pub fn history(&self, node: NodeId) -> Vec<f32> {
        self.history.get(&node).map(|(_, h)| h.iter().copied().collect()).unwrap_or_default()
    }
}

/// The rect of the viewer under a node drawn at `node` with zoom `z`.
pub fn rect_under(node: Rect, z: f32) -> Rect {
    Rect::from_min_size(node.left_bottom() + vec2(0.0, GAP * z), vec2(node.width(), HEIGHT * z))
}

/// Which node a viewer is for and where that node is drawn.
pub struct Spot<'a> {
    pub node: NodeId,
    pub name: &'a str,
    /// The node's rect on screen.
    pub at: Rect,
    pub zoom: f32,
}

/// Draws the viewer under `spot`'s node and records its value.
pub fn draw(app: &mut WeaveApp, ui: &Ui, painter: &Painter, pal: &Palette, spot: &Spot) {
    let Spot { node, name, at, zoom: z } = *spot;
    let r = rect_under(at, z);
    let time = app.runner.time();
    let value = app.runner.output(node, 0).cloned();
    // the history moves on only when the engine did
    if let Some(s) = value.as_ref().and_then(Value::scalar) {
        let (last, h) = app.graph.viewer.history.entry(node).or_insert_with(|| (f64::NEG_INFINITY, VecDeque::new()));
        if time != *last {
            *last = time;
            if h.len() >= HISTORY {
                h.pop_front();
            }
            h.push_back(s as f32);
        }
    }
    let radius = 4.0 * z;
    painter.rect_filled(r, radius, pal.sunken);
    painter.rect_stroke(r, radius, Stroke::new(1.0, pal.line), egui::StrokeKind::Inside);
    let inner = r.shrink(3.0 * z);
    let small = egui::FontId::proportional((10.0 * z).clamp(7.0, 13.0));
    let said = match &value {
        None | Some(Value::None) => {
            painter.text(inner.center(), egui::Align2::CENTER_CENTER, "–", small, pal.weak);
            crate::tl!("no output yet").to_string()
        }
        Some(Value::Texture(t)) => {
            thumbnail(app, ui, painter, node, t, inner);
            format!("{}×{}", t.width, t.height)
        }
        Some(Value::Audio(a)) => {
            waveform(painter, a, inner, pal.accent);
            value_text(value.as_ref())
        }
        Some(Value::Geometry(g)) => {
            scatter(painter, &g.pos, inner, pal.accent);
            let text = value_text(value.as_ref());
            painter.text(inner.right_top(), egui::Align2::RIGHT_TOP, &text, small, pal.weak);
            text
        }
        Some(v) => {
            let text = value_text(Some(v));
            let h = app.graph.viewer.history(node);
            sparkline(painter, &h, inner, pal.accent);
            painter.text(inner.left_top(), egui::Align2::LEFT_TOP, &text, small, pal.text);
            text
        }
    };
    let resp = ui.interact(r, ui.scope_id().with(("node viewer", node.0)), Sense::hover());
    let label = crate::tlf!("{node} viewer: {value}", node = name, value = said);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, label.clone()));
}

/// A value in a few characters: a number for a control value, else its description.
fn value_text(v: Option<&Value>) -> String {
    match v {
        Some(Value::Control(c)) => format!("{c:.3}"),
        Some(v) => v.describe(),
        None => "–".into(),
    }
}

/// The points of `values` drawn as a line across `r`, scaled to their own range.
pub fn sparkline_points(values: &[f32], r: Rect) -> Vec<Pos2> {
    let finite: Vec<f32> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if finite.len() < 2 {
        return Vec::new();
    }
    let lo = finite.iter().copied().fold(f32::INFINITY, f32::min);
    let hi = finite.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let span = (hi - lo).max(1e-9);
    let n = (finite.len() - 1) as f32;
    finite.iter().enumerate().map(|(k, v)| pos2(r.left() + r.width() * k as f32 / n, r.bottom() - r.height() * (v - lo) / span)).collect()
}

fn sparkline(painter: &Painter, values: &[f32], r: Rect, colour: Color32) {
    let line = Rect::from_min_max(pos2(r.left(), r.top() + r.height() * 0.4), r.max);
    let pts = sparkline_points(values, line);
    if pts.len() >= 2 {
        painter.add(Shape::line(pts, Stroke::new(1.25, colour)));
    }
}

fn waveform(painter: &Painter, block: &[f32], r: Rect, colour: Color32) {
    if block.is_empty() {
        return;
    }
    let cols = (r.width().max(2.0) as usize).min(128);
    let mid = r.center().y;
    let half = r.height() * 0.5;
    let per = block.len().div_ceil(cols).max(1);
    for (c, chunk) in block.chunks(per).enumerate() {
        let peak = chunk.iter().fold(0.0f32, |m, s| if s.is_finite() { m.max(s.abs()) } else { m }).min(1.0);
        let x = r.left() + r.width() * c as f32 / cols as f32;
        painter.line_segment([pos2(x, mid - peak * half), pos2(x, mid + peak * half)], Stroke::new(1.0, colour));
    }
}

fn scatter(painter: &Painter, pos: &[[f32; 3]], r: Rect, colour: Color32) {
    if pos.is_empty() {
        return;
    }
    let step = pos.len().div_ceil(400).max(1);
    let ok = |p: &&[f32; 3]| p[0].is_finite() && p[2].is_finite();
    let (mut lo, mut hi) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
    for p in pos.iter().step_by(step).filter(ok) {
        lo = [lo[0].min(p[0]), lo[1].min(p[2])];
        hi = [hi[0].max(p[0]), hi[1].max(p[2])];
    }
    let span = (hi[0] - lo[0]).max(hi[1] - lo[1]).max(1e-6);
    let side = r.height().min(r.width());
    let area = Rect::from_center_size(r.center(), vec2(side, side));
    for p in pos.iter().step_by(step).filter(ok) {
        let at = pos2(area.left() + area.width() * (p[0] - lo[0]) / span, area.top() + area.height() * (p[2] - lo[1]) / span);
        painter.circle_filled(at, 1.0, colour);
    }
}

/// A small copy of `img`, at most `THUMB_W` wide, as 8-bit colour.
pub fn shrink(img: &Image) -> egui::ColorImage {
    let w = img.width.min(THUMB_W).max(1);
    let w = img.width.clamp(1, THUMB_W);
    let h = ((img.height as f32 * w as f32 / img.width.max(1) as f32).round() as u32).clamp(1, THUMB_W);
    let mut small = Image::new(w, h);
    let ww = w as usize;
    for (k, px) in small.px.iter_mut().enumerate() {
        let (x, y) = ((k % ww) as f32 + 0.5, (k / ww) as f32 + 0.5);
        *px = img.sample(x / w as f32, y / h as f32);
    }
    egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &small.to_rgba8())
}

fn thumbnail(app: &mut WeaveApp, ui: &Ui, painter: &Painter, node: NodeId, img: &Arc<Image>, r: Rect) {
    let key = Arc::as_ptr(img) as usize;
    let fresh = app.graph.viewer.thumbs.get(&node).is_none_or(|(k, _)| *k != key);
    if fresh {
        let small = shrink(img);
        match app.graph.viewer.thumbs.get_mut(&node) {
            Some((k, tex)) => {
                *k = key;
                tex.set(small, egui::TextureOptions::LINEAR);
            }
            None => {
                let tex = ui.ctx().load_texture(format!("weavecraft-viewer-{}", node.0), small, egui::TextureOptions::LINEAR);
                app.graph.viewer.thumbs.insert(node, (key, tex));
            }
        }
    }
    if let Some((_, tex)) = app.graph.viewer.thumbs.get(&node) {
        let aspect = (img.width as f32 / img.height.max(1) as f32).max(1e-3);
        let w = (r.height() * aspect).min(r.width());
        let shown = Rect::from_center_size(r.center(), vec2(w, w / aspect));
        painter.image(tex.id(), shown, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sparkline_spans_its_box_and_skips_bad_values() {
        let r = Rect::from_min_size(pos2(10.0, 10.0), vec2(100.0, 20.0));
        let pts = sparkline_points(&[0.0, f32::NAN, 1.0, 0.5], r);
        assert_eq!(pts.len(), 3);
        assert!(pts.iter().all(|p| r.expand(0.01).contains(*p)));
        assert!(pts[1].y < pts[0].y, "a higher value is drawn higher");
        assert!(sparkline_points(&[1.0], r).is_empty());
    }

    #[test]
    fn thumbnails_are_small_and_keep_the_shape() {
        let big = Image::filled(1920, 1080, [1.0, 0.0, 0.0, 1.0]);
        let t = shrink(&big);
        assert!(t.size[0] <= THUMB_W as usize && t.size[0] > t.size[1]);
    }
}
