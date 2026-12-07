//! The Tracks panel: what is being tracked, where the solve stands, and the error browser.
//!
//! **Layers** lists every track output in the graph with its colour in the footage and how many
//! points it holds; its box hides the layer in the footage and its name selects the node.
//! **Solve** says where the camera solve stands. **Errors** lists the tracks of the document's
//! Track Error Browser node (worst first, by mean or by number; optionally only those above the
//! limit) and graphs the chosen track's error over time against the limit, so a bad track is
//! found by looking, then dropped or fixed in the graph. The chosen track is the one picked in
//! the footage, and picking a row marks it there.
//!
//! The error list reads the node's `report` output (JSON text, see `weavecraft_nodes::trackerr`);
//! colours come from the theme palette only.

use egui::{Sense, Stroke, Ui, pos2, vec2};
use serde_json::Value;

use weavecraft_graph::Segment;

use crate::app::WeaveApp;

const KIND: &str = "track.errors";
/// The most rows drawn.
const MAX_ROWS: usize = 200;

/// One row of the report.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub id: u32,
    pub mean: f32,
    pub max: f32,
    pub bad: bool,
    pub series: Vec<Option<f32>>,
}

/// A parsed report: the limit and the rows, worst first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub frames: u64,
    pub limit: f32,
    pub rows: Vec<Row>,
}

/// The order of the error list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    /// By the worst error, largest first (the report's own order).
    #[default]
    Worst,
    /// By the mean error, largest first.
    Mean,
    /// By track number.
    Number,
}

impl Sort {
    pub const ALL: [Sort; 3] = [Sort::Worst, Sort::Mean, Sort::Number];

    pub fn label(self) -> &'static str {
        match self {
            Sort::Worst => "Worst error",
            Sort::Mean => "Mean error",
            Sort::Number => "Track number",
        }
    }
}

/// Reads a report; `None` when the text is not one.
pub fn parse(text: &str) -> Option<Report> {
    let v: Value = serde_json::from_str(text).ok()?;
    let rows = v["tracks"]
        .as_array()?
        .iter()
        .take(MAX_ROWS)
        .map(|t| Row {
            id: t["id"].as_u64().unwrap_or(0) as u32,
            mean: t["mean"].as_f64().unwrap_or(0.0) as f32,
            max: t["max"].as_f64().unwrap_or(0.0) as f32,
            bad: t["bad"].as_bool().unwrap_or(false),
            series: t["series"].as_array().map(|a| a.iter().map(|x| x.as_f64().map(|f| f as f32)).collect()).unwrap_or_default(),
        })
        .collect();
    Some(Report { frames: v["frames"].as_u64().unwrap_or(0), limit: v["limit"].as_f64().unwrap_or(0.0) as f32, rows })
}

/// The rows to list: in `sort` order, only the bad ones when `only_bad`.
pub fn listed(report: &Report, sort: Sort, only_bad: bool) -> Vec<&Row> {
    let mut rows: Vec<&Row> = report.rows.iter().filter(|r| r.bad || !only_bad).collect();
    match sort {
        Sort::Worst => rows.sort_by(|a, b| b.max.total_cmp(&a.max)),
        Sort::Mean => rows.sort_by(|a, b| b.mean.total_cmp(&a.mean)),
        Sort::Number => rows.sort_by_key(|r| r.id),
    }
    rows
}

fn heading(ui: &mut Ui, text: &str, pal: &crate::theme::Palette) {
    ui.add_space(4.0);
    ui.label(egui::RichText::new(text).strong().color(pal.text));
}

/// The panel body.
pub fn show(app: &mut WeaveApp, ui: &mut Ui) {
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        layers(app, ui);
        solve(app, ui);
        errors(app, ui);
    });
}

/// Every track output: a colour swatch, a box that shows or hides it in the footage, its name
/// (which selects the node) and its number of points.
fn layers(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    heading(ui, tl!("Layers"), &pal);
    let all = crate::footage::layers(app);
    if all.is_empty() {
        ui.label(egui::RichText::new(tl!("Track outputs are listed here once the graph runs.")).color(pal.weak));
        return;
    }
    for (k, l) in all.iter().enumerate() {
        ui.horizontal(|ui| {
            let (swatch, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
            ui.painter().circle_filled(swatch.center(), 4.5, crate::footage::layer_colour(&pal, k));
            let mut on = !app.ui.track.hidden.contains(&l.label);
            let cb = ui.add(egui::Checkbox::without_text(&mut on));
            let name = tlf!("Show {layer} in the footage", layer = l.label);
            cb.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, name.clone()));
            if cb.changed() {
                if on {
                    app.ui.track.hidden.remove(&l.label);
                } else {
                    app.ui.track.hidden.insert(l.label.clone());
                }
            }
            let picked = app.selected == Some(l.node);
            if ui.selectable_label(picked, l.label.as_str()).on_hover_text(tl!("Selects the node, so the inspector shows its parameters")).clicked() {
                app.selected = Some(l.node);
            }
            ui.label(egui::RichText::new(tlf!("{count} points", count = l.points.len())).color(pal.weak));
        });
    }
}

fn solve(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    heading(ui, tl!("Solve"), &pal);
    let s = crate::footage::Solve::of(app);
    ui.label(egui::RichText::new(s.status()).color(pal.weak));
    if let Some(id) = s.node
        && ui.button(tl!("Select Camera Solve")).on_hover_text(tl!("Selects the node, so the inspector shows its parameters")).clicked()
    {
        app.selected = Some(id);
    }
}

fn errors(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    heading(ui, tl!("Errors"), &pal);
    let node = app
        .selected
        .filter(|id| app.session.document().graph.node(*id).is_some_and(|n| n.kind == KIND))
        .or_else(|| app.session.document().graph.nodes().find(|n| n.kind == KIND).map(|n| n.id));
    let Some(node) = node else {
        ui.label(egui::RichText::new(tl!("Add a Track Error Browser after a tracker to rank tracks by how badly they jump.")).color(pal.weak));
        if ui.button(tl!("Add Track Error Browser")).clicked() {
            app.add_node(KIND);
        }
        return;
    };
    let report = app.runner.output(node, 1).and_then(|v| v.text()).and_then(parse);
    let Some(report) = report.filter(|r| !r.rows.is_empty()) else {
        ui.label(egui::RichText::new(tl!("No tracks yet. Press Play to run the graph.")).color(pal.weak));
        return;
    };
    let bad = report.rows.iter().filter(|r| r.bad).count();
    let summary = tlf!("{n} tracks, {bad} above the limit of {limit} ‰", n = report.rows.len(), bad = bad, limit = format!("{:.1}", report.limit));
    ui.label(egui::RichText::new(summary).color(pal.text));
    ui.horizontal(|ui| {
        egui::ComboBox::from_label(tl!("Order")).selected_text(tl!(app.ui.track.sort.label())).show_ui(ui, |ui| {
            for s in Sort::ALL {
                ui.selectable_value(&mut app.ui.track.sort, s, tl!(s.label()));
            }
        });
        ui.checkbox(&mut app.ui.track.only_bad, tl!("Only above the limit"));
    });
    ui.add_space(2.0);
    let rows = listed(&report, app.ui.track.sort, app.ui.track.only_bad);
    if rows.is_empty() {
        ui.label(egui::RichText::new(tl!("No track is above the limit.")).color(pal.weak));
        return;
    }
    let chosen = rows.iter().find(|r| Some(r.id) == app.ui.track.pick).or_else(|| rows.first()).map(|r| (*r).clone());
    let mut pick = None;
    let widest = rows.iter().map(|r| r.max).fold(report.limit, f32::max).max(1e-3);
    egui::ScrollArea::vertical().id_salt("track-error-rows").max_height(220.0).auto_shrink([false, true]).show(ui, |ui| {
        for r in &rows {
            // a bad track is marked in words and by a bar past the limit, not by colour alone
            let mark = if r.bad { tl!("above the limit") } else { tl!("within the limit") };
            let text = tlf!(
                "Track {id}: worst {max} ‰, mean {mean} ‰, {mark}",
                id = r.id,
                max = format!("{:.1}", r.max),
                mean = format!("{:.1}", r.mean),
                mark = mark
            );
            let on = chosen.as_ref().is_some_and(|c| c.id == r.id);
            let colour = if r.bad { pal.warn } else { pal.text };
            let row = ui.selectable_label(on, egui::RichText::new(text).color(colour));
            // the worst error as a bar under the row, with the limit as a tick
            let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 3.0), Sense::hover());
            let fill = egui::Rect::from_min_size(bar.min, vec2(bar.width() * (r.max / widest).clamp(0.0, 1.0), bar.height()));
            ui.painter().rect_filled(fill, 1.0, colour.gamma_multiply(0.7));
            let lx = bar.left() + bar.width() * (report.limit / widest).clamp(0.0, 1.0);
            ui.painter().line_segment([pos2(lx, bar.top() - 1.0), pos2(lx, bar.bottom() + 1.0)], Stroke::new(1.0, pal.weak));
            if row.clicked() {
                pick = Some(r.id);
            }
        }
    });
    if let Some(p) = pick {
        app.ui.track.pick = Some(p);
        app.status = tlf!("Track {id} picked", id = p);
    }
    ui.add_space(6.0);
    if let Some(c) = chosen {
        let chain = app.session.document().extras.footage.segments();
        graph(ui, &c, report.limit, &pal, &chain, report.frames);
    }
}

/// The chain frame of point `k` of a series of `n` that ends on frame `frames` of the run, and
/// the clip it is in: the run plays the chain from its first frame.
pub fn chain_place(chain: &[Segment], frames: u64, n: usize, k: usize) -> Option<(u64, String, u32)> {
    let f = frames.checked_sub(n as u64)?.checked_add(k as u64)?;
    let at = weavecraft_graph::Footage::locate(chain, f)?;
    chain.get(at.entry).map(|s| (f, s.name.clone(), at.frame))
}

/// The error of one track over time, with the limit drawn across it and, when the footage is a
/// chain, a mark where each new shot starts; hovering reads the frame, its clip and its error.
fn graph(ui: &mut Ui, row: &Row, limit: f32, pal: &crate::theme::Palette, chain: &[Segment], frames: u64) {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 110.0), Sense::hover());
    let label = tlf!("Error graph of track {id}", id = row.id);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, label.clone()));
    ui.painter().rect_filled(rect, 4.0, pal.sunken);
    let top = row.max.max(limit * 1.25).max(1e-3);
    let y_of = |v: f32| rect.bottom() - 4.0 - (v / top).clamp(0.0, 1.0) * (rect.height() - 8.0);
    let ly = y_of(limit);
    let small = egui::TextStyle::Small.resolve(ui.style());
    ui.painter().line_segment([pos2(rect.left(), ly), pos2(rect.right(), ly)], Stroke::new(1.0, pal.weak));
    ui.painter().text(pos2(rect.right() - 4.0, ly - 2.0), egui::Align2::RIGHT_BOTTOM, tl!("limit"), small.clone(), pal.weak);
    let n = row.series.len();
    if n < 2 {
        return;
    }
    let x_of = |k: usize| rect.left() + 4.0 + k as f32 / (n - 1) as f32 * (rect.width() - 8.0);
    // where the chain cuts to a new shot inside the graph's frames
    for k in 1..n {
        if let Some((f, _, _)) = chain_place(chain, frames, n, k)
            && chain.iter().any(|s| s.cut && s.at == f)
        {
            ui.painter().line_segment([pos2(x_of(k), rect.top()), pos2(x_of(k), rect.bottom())], Stroke::new(1.0, pal.weak));
        }
    }
    // a run of frames with an error is one line; a missing frame breaks it
    let mut run: Vec<egui::Pos2> = Vec::new();
    for (k, e) in row.series.iter().enumerate() {
        match e {
            Some(v) => run.push(pos2(x_of(k), y_of(*v))),
            None => {
                if run.len() > 1 {
                    ui.painter().add(egui::Shape::line(std::mem::take(&mut run), Stroke::new(1.5, pal.accent)));
                }
                run.clear();
            }
        }
    }
    if run.len() > 1 {
        ui.painter().add(egui::Shape::line(run, Stroke::new(1.5, pal.accent)));
    }
    if let Some(p) = resp.hover_pos() {
        let k = (((p.x - rect.left() - 4.0) / (rect.width() - 8.0).max(1.0)) * (n - 1) as f32).round().clamp(0.0, (n - 1) as f32) as usize;
        let x = x_of(k);
        ui.painter().line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], Stroke::new(1.0, pal.line));
        let mut text = match row.series.get(k).copied().flatten() {
            Some(v) => tlf!("Frame {frame}: {error} ‰", frame = k + 1, error = format!("{v:.1}")),
            None => tlf!("Frame {frame}: not tracked", frame = k + 1),
        };
        if let Some((_, clip, f)) = chain_place(chain, frames, n, k) {
            text.push_str(&tlf!(" · {clip} frame {k}", clip = clip, k = f + 1));
        }
        ui.painter().text(rect.left_top() + vec2(6.0, 4.0), egui::Align2::LEFT_TOP, text, small, pal.text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_parses_rows_and_gaps() {
        let r = parse(r#"{"frames":5,"limit":8.0,"tracks":[{"id":3,"mean":1.5,"max":9.25,"bad":true,"series":[0.5,null,9.25]}]}"#).unwrap();
        assert_eq!(r.frames, 5);
        assert_eq!(r.rows.len(), 1);
        assert!(r.rows[0].bad);
        assert_eq!(r.rows[0].series, vec![Some(0.5), None, Some(9.25)]);
    }

    #[test]
    fn a_graph_point_is_placed_in_the_chain_clip_it_came_from() {
        use weavecraft_graph::{ChainEntry, Footage, FootageClip};
        let clip = |name: &str| FootageClip { name: name.into(), path: name.into(), frames: 5, ..FootageClip::default() };
        let f = Footage {
            clips: vec![clip("A"), clip("B")],
            chain: vec![
                ChainEntry { clip: "A".into(), start: 0, end: 4, continues: false },
                ChainEntry { clip: "B".into(), start: 2, end: 4, continues: false },
            ],
        };
        let chain = f.segments();
        // a series of 4 points ending on the run's 7th frame covers chain frames 3 to 6
        assert_eq!(chain_place(&chain, 7, 4, 0).map(|p| (p.1, p.2)), Some(("A".into(), 3)));
        assert_eq!(chain_place(&chain, 7, 4, 2).map(|p| (p.1, p.2)), Some(("B".into(), 2)));
        assert_eq!(chain_place(&chain, 2, 4, 0), None, "a history longer than the run");
        assert_eq!(chain_place(&chain, 100, 4, 0), None, "past the chain");
    }

    #[test]
    fn rubbish_is_not_a_report() {
        assert_eq!(parse("not json"), None);
        assert_eq!(parse("{}"), None);
        assert!(parse(r#"{"tracks":[{"id":"x","series":7}]}"#).is_some());
    }

    #[test]
    fn the_list_can_be_reordered_and_narrowed_to_the_bad_tracks() {
        let row = |id, mean, max, bad| Row { id, mean, max, bad, series: Vec::new() };
        let report = Report { frames: 3, limit: 5.0, rows: vec![row(4, 1.0, 9.0, true), row(2, 3.0, 4.0, false), row(9, 2.0, 6.0, true)] };
        let ids = |sort, only_bad| listed(&report, sort, only_bad).iter().map(|r| r.id).collect::<Vec<_>>();
        assert_eq!(ids(Sort::Worst, false), [4, 9, 2]);
        assert_eq!(ids(Sort::Mean, false), [2, 9, 4]);
        assert_eq!(ids(Sort::Number, false), [2, 4, 9]);
        assert_eq!(ids(Sort::Number, true), [4, 9]);
    }
}
