//! The Tracks panel: the error browser. It lists the tracks of the document's Track Error Browser
//! node worst first, and graphs the chosen track's error over time against the "bad" limit, so a
//! bad track is found by looking, then dropped or fixed in the graph.
//!
//! Everything here reads the node's `report` output (JSON text, see `weavecraft_nodes::trackerr`);
//! colours come from the theme palette only.

use egui::{Sense, Stroke, Ui, pos2, vec2};
use serde_json::Value;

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

/// The panel body.
pub fn show(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    crate::panels::transport(app, ui);
    ui.add_space(6.0);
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
    ui.add_space(4.0);
    let pick_id = ui.scope_id().with("track-pick");
    let mut pick: Option<u32> = ui.data(|d| d.get_temp(pick_id));
    let chosen = report.rows.iter().find(|r| Some(r.id) == pick).or_else(|| report.rows.first()).cloned();
    let list_h = (ui.available_height() - 150.0).max(60.0);
    egui::ScrollArea::vertical().max_height(list_h).auto_shrink([false, false]).show(ui, |ui| {
        for r in &report.rows {
            let text = tlf!("Track {id}: worst {max} ‰, mean {mean} ‰", id = r.id, max = format!("{:.1}", r.max), mean = format!("{:.1}", r.mean));
            let colour = if r.bad { pal.accent } else { pal.text };
            let on = chosen.as_ref().is_some_and(|c| c.id == r.id);
            if ui.selectable_label(on, egui::RichText::new(text).color(colour)).clicked() {
                pick = Some(r.id);
            }
        }
    });
    if let Some(p) = pick {
        ui.data_mut(|d| d.insert_temp(pick_id, p));
    }
    ui.add_space(6.0);
    if let Some(c) = chosen {
        graph(ui, &c, report.limit, &pal);
    }
}

/// The error of one track over time, with the limit drawn across it.
fn graph(ui: &mut Ui, row: &Row, limit: f32, pal: &crate::theme::Palette) {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 110.0), Sense::hover());
    let label = tlf!("Error graph of track {id}", id = row.id);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, label.clone()));
    ui.painter().rect_filled(rect, 4.0, pal.sunken);
    let top = row.max.max(limit * 1.25).max(1e-3);
    let y_of = |v: f32| rect.bottom() - 4.0 - (v / top).clamp(0.0, 1.0) * (rect.height() - 8.0);
    let ly = y_of(limit);
    ui.painter().line_segment([pos2(rect.left(), ly), pos2(rect.right(), ly)], Stroke::new(1.0, pal.weak));
    let n = row.series.len();
    if n < 2 {
        return;
    }
    let x_of = |k: usize| rect.left() + 4.0 + k as f32 / (n - 1) as f32 * (rect.width() - 8.0);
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
    fn rubbish_is_not_a_report() {
        assert_eq!(parse("not json"), None);
        assert_eq!(parse("{}"), None);
        assert!(parse(r#"{"tracks":[{"id":"x","series":7}]}"#).is_some());
    }
}
