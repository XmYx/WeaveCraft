//! The Spectral workspace's panels: the scrolling spectrogram with its display controls and the
//! loudness readout. The state is in `spectral.rs`; the numbers are in
//! `weavecraft_nodes::analysis`.

use egui::{Align2, Color32, PointerButton, Rect, Sense, Stroke, Ui, pos2, vec2};
use weavecraft_core::DataKind;
use weavecraft_graph::NodeId;
use weavecraft_nodes::analysis::loudness::{self, TARGETS, verdict};
use weavecraft_nodes::analysis::scale::{FreqScale, hz_text};
use weavecraft_nodes::analysis::stft::FFT_SIZES;

use crate::app::WeaveApp;
use crate::theme::Palette;

/// Room left of the picture for the frequency labels, and under it for the time labels.
const AXIS_W: f32 = 52.0;
const AXIS_H: f32 = 18.0;

/// The nodes whose first output is audio: what the view can record.
pub fn audio_sources(app: &WeaveApp) -> Vec<(NodeId, String)> {
    app.session.document().graph.nodes().filter(|n| n.outputs.first().is_some_and(|p| p.kind == DataKind::Audio)).map(|n| (n.id, n.name.clone())).collect()
}

/// The main view: the transport, the display controls and the spectrogram.
pub fn main_view(app: &mut WeaveApp, ui: &mut Ui) {
    crate::panels::transport(app, ui);
    ui.add_space(4.0);
    controls(app, ui);
    ui.add_space(4.0);
    picture(app, ui);
}

fn controls(app: &mut WeaveApp, ui: &mut Ui) {
    let sources = audio_sources(app);
    let mut display = app.spectral.display;
    let mut window = app.spectral.window;
    let mut source = app.spectral.source;
    let mut follow = app.spectral.follow;
    let mut clear = false;
    let full = app.spectral.is_full();
    let pal = app.theme.palette(app.light);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().slider_width = 84.0;
        let shown = match source {
            Some(id) => sources.iter().find(|(s, _)| *s == id).map_or_else(|| tl!("All outputs").to_string(), |(_, n)| n.clone()),
            None => tl!("All outputs").to_string(),
        };
        egui::ComboBox::from_label(tl!("Source")).selected_text(shown).show_ui(ui, |ui| {
            if ui.selectable_label(source.is_none(), tl!("All outputs")).clicked() {
                source = None;
            }
            for (id, name) in &sources {
                if ui.selectable_label(source == Some(*id), name).clicked() {
                    source = Some(*id);
                }
            }
        });
        egui::ComboBox::from_label(tl!("Scale")).selected_text(tl!(display.scale.label())).show_ui(ui, |ui| {
            for s in FreqScale::ALL {
                ui.selectable_value(&mut display.scale, s, tl!(s.label()));
            }
        });
        egui::ComboBox::from_label(tl!("FFT size")).selected_text(display.fft.to_string()).show_ui(ui, |ui| {
            for n in FFT_SIZES {
                ui.selectable_value(&mut display.fft, n, n.to_string());
            }
        });
        ui.add(egui::Slider::new(&mut display.brightness, -40.0..=40.0).suffix(" dB").text(tl!("Brightness")));
        ui.add(egui::Slider::new(&mut display.contrast, 0.4..=3.0).text(tl!("Contrast")));
        ui.add(egui::Slider::new(&mut display.range_db, 30.0..=120.0).suffix(" dB").text(tl!("Range")));
        ui.add(egui::Slider::new(&mut window, 1.0..=60.0).logarithmic(true).suffix(" s").text(tl!("Window")));
        ui.checkbox(&mut follow, tl!("Follow")).on_hover_text(tl!("Keep the newest sound at the right edge"));
        clear = ui.button(tl!("Clear")).on_hover_text(tl!("Forget the recording and start a new one")).clicked();
        if full {
            ui.label(egui::RichText::new(tl!("Recording stopped at two minutes")).color(pal.weak));
        }
    });
    if display != app.spectral.display {
        app.spectral.set_display(display);
    }
    app.spectral.window = window.clamp(1.0, 60.0);
    app.spectral.source = source;
    if follow != app.spectral.follow {
        let (left, _) = app.spectral.visible();
        app.spectral.follow = follow;
        app.spectral.start = left;
    }
    if clear {
        app.spectral.clear();
        app.status = tl!("Spectrogram cleared").to_string();
    }
}

fn picture(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let avail = ui.available_size();
    let (outer, resp) = ui.allocate_exact_size(vec2(avail.x.max(120.0), avail.y.max(80.0)), Sense::click_and_drag());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, tl!("Spectrogram")));
    let img = Rect::from_min_max(outer.min + vec2(AXIS_W, 0.0), outer.max - vec2(0.0, AXIS_H));
    let painter = ui.painter_at(outer);
    painter.rect_filled(img, 2.0, pal.sunken);

    // panning and zooming: scroll moves along the clip, Ctrl+scroll widens or narrows the window,
    // and dragging with the right button pans
    if resp.hovered() {
        let (scroll, zoom) = ui.input(|i| (i.smooth_scroll_delta, i.modifiers.command));
        let (dx, dy) = (scroll.x, scroll.y);
        if zoom && dy != 0.0 {
            app.spectral.window = (app.spectral.window * f64::from((1.0 - dy * 0.002).clamp(0.5, 2.0))).clamp(1.0, 60.0);
        } else if dx != 0.0 || dy != 0.0 {
            pan(app, -(dx + dy) as f64 / f64::from(img.width().max(1.0)));
        }
    }
    if resp.dragged_by(PointerButton::Secondary) {
        pan(app, -f64::from(resp.drag_delta().x) / f64::from(img.width().max(1.0)));
    }
    if resp.double_clicked() {
        app.spectral.follow = true;
    }

    let size = (img.width() as usize, img.height() as usize);
    let (light, ctx) = (app.light, ui.ctx().clone());
    match app.spectral.picture(&ctx, &pal, light, size) {
        Some(tex) if !app.spectral.clip().is_empty() => {
            painter.image(tex, img, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
        _ => {
            let hint = if app.playing { tl!("Listening to the graph...") } else { tl!("Press Play to record what the graph plays.") };
            painter.text(img.center(), Align2::CENTER_CENTER, hint, egui::TextStyle::Body.resolve(ui.style()), pal.weak);
        }
    }
    axes(app, &painter, &pal, img, outer, ui);
    readout(app, &painter, &pal, img, &resp, ui);
}

fn pan(app: &mut WeaveApp, fraction: f64) {
    let (left, _) = app.spectral.visible();
    app.spectral.follow = false;
    let max = (app.spectral.duration() - app.spectral.window).max(0.0);
    app.spectral.start = (left + fraction * app.spectral.window).clamp(0.0, max);
}

/// The frequency labels on the left and the time labels under the picture.
fn axes(app: &WeaveApp, painter: &egui::Painter, pal: &Palette, img: Rect, outer: Rect, ui: &Ui) {
    let small = egui::TextStyle::Small.resolve(ui.style());
    let view = &app.spectral;
    let scale = view.display.scale;
    let (fmin, fmax) = (scale.min_hz(), f64::from(view.sample_rate) / 2.0);
    for hz in scale.ticks(fmin, fmax) {
        let y = img.bottom() - scale.position(hz, fmin, fmax) as f32 * img.height();
        painter.line_segment([pos2(img.left(), y), pos2(img.right(), y)], Stroke::new(1.0, pal.line.gamma_multiply(0.45)));
        painter.text(pos2(img.left() - 6.0, y), Align2::RIGHT_CENTER, hz_text(hz), small.clone(), pal.weak);
    }
    let (start, end) = view.visible();
    let step = nice_step((end - start) / f64::from((img.width() / 96.0).max(1.0)));
    let mut t = (start / step).ceil() * step;
    while t <= end {
        let x = img.left() + ((t - start) / (end - start)) as f32 * img.width();
        painter.line_segment([pos2(x, img.bottom()), pos2(x, img.bottom() + 4.0)], Stroke::new(1.0, pal.weak));
        painter.text(pos2(x, outer.bottom()), Align2::CENTER_BOTTOM, time_text(t, step), small.clone(), pal.weak);
        t += step;
    }
}

/// The time, frequency and level under the pointer.
fn readout(app: &WeaveApp, painter: &egui::Painter, pal: &Palette, img: Rect, resp: &egui::Response, ui: &Ui) {
    let Some(p) = resp.hover_pos().filter(|p| img.contains(*p)) else { return };
    let view = &app.spectral;
    let (start, end) = view.visible();
    let scale = view.display.scale;
    let t = start + f64::from((p.x - img.left()) / img.width()) * (end - start);
    let hz = scale.at(f64::from((img.bottom() - p.y) / img.height()), scale.min_hz(), f64::from(view.sample_rate) / 2.0);
    let db = view.db_at(t, hz).map_or(String::new(), |d| format!("  {d:.0} dB"));
    let text = format!("{}  {}{}", time_text(t, 0.01), hz_text(hz), db);
    painter.line_segment([pos2(img.left(), p.y), pos2(img.right(), p.y)], Stroke::new(1.0, pal.weak.gamma_multiply(0.5)));
    painter.line_segment([pos2(p.x, img.top()), pos2(p.x, img.bottom())], Stroke::new(1.0, pal.weak.gamma_multiply(0.5)));
    let font = egui::TextStyle::Small.resolve(ui.style());
    let galley = painter.layout_no_wrap(text, font, pal.text);
    let at = pos2(img.right() - galley.size().x - 10.0, img.top() + 6.0);
    painter.rect_filled(Rect::from_min_size(at - vec2(4.0, 2.0), galley.size() + vec2(8.0, 4.0)), 3.0, pal.chrome.gamma_multiply(0.85));
    painter.galley(at, galley, pal.text);
}

/// A tick spacing in seconds at least `raw`, from a short list of round ones.
pub fn nice_step(raw: f64) -> f64 {
    const STEPS: [f64; 12] = [0.01, 0.05, 0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0];
    let raw = if raw.is_finite() { raw } else { 1.0 };
    STEPS.into_iter().find(|s| *s >= raw).unwrap_or(60.0)
}

/// A time for a label: `2.5 s`, `1:05`, with enough decimals for the tick spacing.
pub fn time_text(t: f64, step: f64) -> String {
    let t = if t.is_finite() { t.max(0.0) } else { 0.0 };
    if t >= 60.0 && step >= 1.0 {
        format!("{}:{:02}", (t / 60.0) as u64, (t % 60.0).round() as u64 % 60)
    } else if step >= 1.0 {
        format!("{} s", t.round() as u64)
    } else if step >= 0.1 {
        format!("{t:.1} s")
    } else {
        format!("{t:.2} s")
    }
}

/// The loudness readout: the measurements, a bar for the momentary level and how the programme
/// stands against a delivery standard.
pub fn loudness_panel(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let r = app.spectral.reading;
    let mut pick = app.spectral.target;
    let target = *app.spectral.target();
    egui::ComboBox::from_label(tl!("Standard")).selected_text(tl!(target.label)).show_ui(ui, |ui| {
        for (k, t) in TARGETS.iter().enumerate() {
            ui.selectable_value(&mut pick, k, tl!(t.label));
        }
    });
    app.spectral.target = pick.min(TARGETS.len() - 1);
    ui.add_space(6.0);
    egui::Grid::new("loudness-readouts").num_columns(3).spacing(vec2(10.0, 4.0)).show(ui, |ui| {
        let mut row = |name: &str, value: String, unit: &str| {
            ui.label(egui::RichText::new(name).color(pal.weak));
            ui.label(egui::RichText::new(value).monospace().strong().color(pal.text));
            ui.label(egui::RichText::new(unit).color(pal.weak));
            ui.end_row();
        };
        row(tl!("Momentary"), loudness::text(r.momentary), "LUFS");
        row(tl!("Short-term"), loudness::text(r.short_term), "LUFS");
        row(tl!("Integrated"), loudness::text(r.integrated), "LUFS");
        row(tl!("Loudness range"), format!("{:.1}", r.range), "LU");
        row(tl!("True peak"), loudness::text(r.true_peak), "dBTP");
        row(tl!("Sample peak"), loudness::text(r.sample_peak), "dBFS");
    });
    ui.add_space(6.0);
    bar(ui, &pal, r.momentary, target.lufs);
    ui.add_space(6.0);
    let v = verdict(&r, &target);
    let (lufs, tol, limit) = (target.lufs, target.tolerance, target.max_true_peak);
    let line = match v.offset {
        None => tl!("Not enough sound to measure yet.").to_string(),
        Some(_) if v.loudness_ok => tlf!("Within {tolerance} LU of {target} LUFS", tolerance = tol, target = lufs),
        Some(o) if o > 0.0 => tlf!("{amount} LU too loud for {target} LUFS", amount = format!("{o:.1}"), target = lufs),
        Some(o) => tlf!("{amount} LU too quiet for {target} LUFS", amount = format!("{:.1}", -o), target = lufs),
    };
    ui.label(egui::RichText::new(line).color(pal.text));
    if r.true_peak.is_finite() {
        let peak = if v.peak_ok { tlf!("True peak is under {limit} dBTP", limit = limit) } else { tlf!("True peak is over {limit} dBTP", limit = limit) };
        ui.label(egui::RichText::new(peak).color(pal.text));
    }
    ui.add_space(6.0);
    if ui.button(tl!("Reset")).on_hover_text(tl!("Start the programme measurement again from now")).clicked() {
        app.spectral.reset_loudness();
        app.status = tl!("Loudness measurement restarted").to_string();
    }
}

/// A horizontal bar for the momentary loudness from -60 to 0 LUFS, with the target marked.
fn bar(ui: &mut Ui, pal: &Palette, momentary: f64, target: f64) {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width().max(60.0), 14.0), Sense::hover());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, tl!("Momentary loudness bar")));
    let at = |lufs: f64| rect.left() + (((lufs + 60.0) / 60.0).clamp(0.0, 1.0) as f32) * rect.width();
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 3.0, pal.sunken);
    if momentary.is_finite() {
        p.rect_filled(Rect::from_min_max(rect.min, pos2(at(momentary), rect.bottom())), 3.0, pal.accent);
    }
    p.line_segment([pos2(at(target), rect.top()), pos2(at(target), rect.bottom())], Stroke::new(2.0, pal.text));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tick_steps_are_round_and_labels_read_well() {
        assert_eq!(nice_step(0.7), 1.0);
        assert_eq!(nice_step(0.02), 0.05);
        assert_eq!(nice_step(1e9), 60.0);
        assert_eq!(nice_step(f64::NAN), 1.0);
        assert_eq!(time_text(2.5, 0.5), "2.5 s");
        assert_eq!(time_text(65.0, 5.0), "1:05");
        assert_eq!(time_text(12.0, 2.0), "12 s");
        assert_eq!(time_text(f64::NAN, 1.0), "0 s");
        assert_eq!(time_text(1.234, 0.01), "1.23 s");
    }
}
