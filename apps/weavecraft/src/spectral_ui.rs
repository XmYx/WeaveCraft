//! The Spectral workspace's panels: the scrolling spectrogram with its display controls and the
//! loudness readout. The state is in `spectral.rs`; the numbers are in
//! `weavecraft_nodes::analysis`.

use egui::{Align2, Color32, PointerButton, Rect, Sense, Stroke, Ui, pos2, vec2};
use weavecraft_core::DataKind;
use weavecraft_graph::NodeId;
use weavecraft_nodes::analysis::loudness::{self, TARGETS, verdict};
use weavecraft_nodes::analysis::module::{self, Param, Values};
use weavecraft_nodes::analysis::scale::{FreqScale, hz_text};
use weavecraft_nodes::analysis::select::Selection;
use weavecraft_nodes::analysis::stft::FFT_SIZES;

use crate::app::WeaveApp;
use crate::spectral::Assistant;
use crate::spectral::{Sound, Tool};
use crate::theme::Palette;
use weavecraft_nodes::analysis::region::{Dab, Shape};

/// Room left of the picture for the frequency labels, and under it for the time labels.
const AXIS_W: f32 = 52.0;
const AXIS_H: f32 = 18.0;

/// The nodes whose first output is audio: what the view can record.
pub fn audio_sources(app: &WeaveApp) -> Vec<(NodeId, String)> {
    app.session.document().graph.nodes().filter(|n| n.outputs.first().is_some_and(|p| p.kind == DataKind::Audio)).map(|n| (n.id, n.name.clone())).collect()
}

/// The main view: the display controls and the spectrogram.
pub fn main_view(app: &mut WeaveApp, ui: &mut Ui) {
    advance_preview(app, ui);
    controls(app, ui);
    ui.add_space(2.0);
    playback_strip(app, ui);
    crate::wide_ui::strip(app, ui);
    ui.add_space(2.0);
    selection_strip(app, ui);
    tools_strip(app, ui);
    layers_strip(app, ui);
    crate::words_ui::strip(app, ui);
    ui.add_space(4.0);
    picture(app, ui);
}

/// The selection tools, and lifting what is selected into a layer.
fn tools_strip(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let (mut cut, mut copy) = (false, false);
    ui.horizontal_wrapped(|ui| {
        ui.label(egui::RichText::new(tl!("Select by")).color(pal.weak));
        for t in Tool::ALL {
            if ui.selectable_label(app.spectral.tool == t, tl!(t.label())).on_hover_text(tl!(t.about())).clicked() {
                app.spectral.tool = t;
            }
        }
        if app.spectral.selection.is_some() {
            crate::toolbar::rule(ui);
            ui.label(egui::RichText::new(tlf!("Selected: {shape}", shape = tl!(app.spectral.shape.label()))).color(pal.text));
            if let Shape::Harmonic { count, cents } = &mut app.spectral.shape {
                ui.add(egui::DragValue::new(count).range(1..=64).prefix(tl!("Overtones ")));
                ui.add(egui::DragValue::new(cents).range(5.0..=300.0).suffix(" ct").prefix(tl!("Width ")));
            }
            if let Shape::Transient { sensitivity } = &mut app.spectral.shape {
                ui.add(egui::Slider::new(sensitivity, 0.5..=10.0).text(tl!("Pickiness")));
            }
            cut = ui.button(tl!("Cut to Layer")).on_hover_text(tl!("Lift the selected sound out of the recording into a layer of its own")).clicked();
            copy = ui.button(tl!("Copy to Layer")).on_hover_text(tl!("Copy the selected sound into a layer; the recording keeps it")).clicked();
        }
    });
    if cut || copy {
        app.status = match app.spectral.lift_to_layer(copy) {
            Ok(i) => tlf!("Made layer {name}", name = app.spectral.layers.get(i).map(|l| l.name.clone()).unwrap_or_default()),
            Err(e) => e,
        };
    }
}

/// The layers lifted out of the recording: hear each alone, mute or solo it in the mix, put it
/// back, or throw it away.
fn layers_strip(app: &mut WeaveApp, ui: &mut Ui) {
    if app.spectral.layers.is_empty() {
        return;
    }
    let pal = app.theme.palette(app.light);
    let (mut play, mut merge, mut delete) = (None, None, None);
    let len = app.spectral.clip().len().max(1);
    for i in 0..app.spectral.layers.len() {
        let playing = app.spectral.playback.is(Sound::Layer(i));
        let Some(l) = app.spectral.layers.get_mut(i) else { continue };
        ui.horizontal(|ui| {
            ui.add_sized(vec2(96.0, 18.0), egui::Label::new(egui::RichText::new(&l.name).color(pal.text)));
            if play_button(ui, tl!("Play"), &tlf!("Play {layer}", layer = l.name), playing, None) {
                play = Some(i);
            }
            ui.checkbox(&mut l.mute, tl!("Mute")).on_hover_text(tlf!("Mute {layer}", layer = l.name));
            ui.checkbox(&mut l.solo, tl!("Solo")).on_hover_text(tlf!("Solo {layer}", layer = l.name));
            if ui.button(tl!("Merge Back")).on_hover_text(tlf!("Put {layer} back into the recording", layer = l.name)).clicked() {
                merge = Some(i);
            }
            if ui.button(tl!("Delete")).on_hover_text(tlf!("Throw {layer} away", layer = l.name)).clicked() {
                delete = Some(i);
            }
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width().max(40.0), 18.0), Sense::hover());
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, tlf!("{layer} lane", layer = l.name)));
            let fg = if l.mute { pal.weak } else { pal.accent };
            crate::stems_view::lane(ui, rect, &l.samples, len, fg, pal.sunken);
        });
    }
    if let Some(i) = play {
        toggle(app, Sound::Layer(i));
    }
    if let Some(i) = merge
        && app.spectral.merge_layer(i)
    {
        app.status = tl!("Layer merged back").to_string();
    }
    if let Some(i) = delete
        && app.spectral.delete_layer(i)
    {
        app.status = tl!("Layer deleted").to_string();
    }
}

/// Where the picture sits and what it shows, so a selection or an overlay can be placed on it:
/// time runs left to right over `start..end` seconds, frequency bottom to top on `scale`.
#[derive(Clone, Copy, Debug)]
pub struct Mapping {
    pub rect: Rect,
    pub start: f64,
    pub end: f64,
    pub scale: FreqScale,
    pub fmax: f64,
}

impl Mapping {
    /// The picture's rectangle inside the whole area the view was given (the axes take the rest).
    pub fn image_rect(outer: Rect) -> Rect {
        Rect::from_min_max(outer.min + vec2(AXIS_W, 0.0), outer.max - vec2(0.0, AXIS_H))
    }

    pub fn x(&self, t: f64) -> f32 {
        self.rect.left() + (((t - self.start) / (self.end - self.start).max(1e-9)) as f32) * self.rect.width()
    }

    pub fn time(&self, x: f32) -> f64 {
        self.start + f64::from((x - self.rect.left()) / self.rect.width().max(1.0)) * (self.end - self.start)
    }

    pub fn y(&self, hz: f64) -> f32 {
        self.rect.bottom() - self.scale.position(hz, self.scale.min_hz(), self.fmax) as f32 * self.rect.height()
    }

    pub fn hz(&self, y: f32) -> f64 {
        self.scale.at(f64::from((self.rect.bottom() - y) / self.rect.height().max(1.0)), self.scale.min_hz(), self.fmax)
    }

    /// The rectangle of a selection (it may reach past the visible time; the painter clips).
    pub fn selection(&self, s: &Selection) -> Rect {
        Rect::from_min_max(pos2(self.x(s.start), self.y(s.high)), pos2(self.x(s.end), self.y(s.low)))
    }
}

/// A Play button that shows (and tells a screen reader) whether its sound is playing; clicking it
/// again stops. `name` is its accessible name and starts with `label`; `why` disables it and
/// says why. Space or Enter on the focused button work as a click.
pub fn play_button(ui: &mut Ui, label: &str, name: &str, playing: bool, why: Option<&str>) -> bool {
    let enabled = why.is_none();
    let r = ui.add_enabled(enabled, egui::Button::new(label).selected(playing));
    let accessible = name.to_string();
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, playing, accessible.clone()));
    let tip = if playing { tl!("Playing; click to stop") } else { tl!("Play it through the audio output") };
    let r = r.on_hover_text(tip);
    let r = match why {
        Some(w) => r.on_disabled_hover_text(w),
        None => r,
    };
    r.clicked()
}

/// A typed path, labelled for a screen reader, as the app's dialogs take paths.
pub fn path_field(ui: &mut Ui, label: &str, hint: &str, value: &mut String, pick: crate::browse::Pick) {
    crate::browse::path_row(ui, label, hint, value, pick);
}

/// Starts `what` in the Spectrogram and Modules panes, or stops it when it is playing.
pub(crate) fn toggle(app: &mut WeaveApp, what: Sound) {
    if app.spectral.playback.is(what) {
        app.spectral.playback.stop();
        app.status = tl!("Playback stopped").to_string();
        return;
    }
    app.clip.playback.stop();
    app.spectral.playback.graph_device = crate::spectral::graph_output(&app.session.document().extras.devices);
    app.status = match app.spectral.play(what) {
        Ok(()) => tl!("Playing").to_string(),
        Err(e) => e,
    };
}

/// Writes `what` to `path` and says where, or why not.
fn export(app: &mut WeaveApp, what: Sound, path: &str) {
    app.status = match app.spectral.export(what, path) {
        Ok(p) => tlf!("Wrote {file}", file = p.display()),
        Err(e) => tlf!("Not exported: {error}", error = e),
    };
}

/// Play the recording or the selection, and write either to a WAV file at a typed path.
fn playback_strip(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let (has_audio, has_sel) = (!app.spectral.clip().is_empty(), app.spectral.selection.is_some());
    let no_audio = (!has_audio).then(|| tl!("Nothing recorded yet"));
    let no_sel = (!has_sel).then(|| tl!("Select some audio first"));
    let (mut play, mut write) = (None, None);
    ui.horizontal_wrapped(|ui| {
        let p = &app.spectral.playback;
        if play_button(ui, tl!("Play Recording"), tl!("Play Recording"), p.is(Sound::Recording), no_audio) {
            play = Some(Sound::Recording);
        }
        if play_button(ui, tl!("Play Selection"), tl!("Play Selection"), p.is(Sound::Selection), no_sel.or(no_audio)) {
            play = Some(Sound::Selection);
        }
        if let Some(t) = crate::spectral::playing_text(p) {
            ui.label(egui::RichText::new(t).color(pal.text));
        }
        crate::toolbar::rule(ui);
        path_field(ui, tl!("Export to"), tl!("Path of a WAV file"), &mut app.spectral.export_path, crate::browse::Pick::Save);
        if ui
            .add_enabled(has_audio, egui::Button::new(tl!("Export Recording")))
            .on_hover_text(tl!("Write the recording as a WAV file at its sample rate"))
            .clicked()
        {
            write = Some(Sound::Recording);
        }
        if ui.add_enabled(has_sel, egui::Button::new(tl!("Export Selection"))).on_hover_text(tl!("Write the selected time as a WAV file")).clicked() {
            write = Some(Sound::Selection);
        }
    });
    if let Some(what) = play {
        toggle(app, what);
    }
    if let Some(what) = write {
        let path = app.spectral.export_path.clone();
        export(app, what, &path);
    }
}

/// The selection's numbers and what can be done with it: fades, saving, finding the same sound.
fn selection_strip(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    let sel = app.spectral.selection.clone();
    let mut fade_in = sel.as_ref().map_or(0.0, |s| s.fade_in * 1000.0);
    let mut fade_out = sel.as_ref().map_or(0.0, |s| s.fade_out * 1000.0);
    let (mut similar, mut save, mut clear, mut load) = (false, false, false, None::<String>);
    ui.horizontal_wrapped(|ui| {
        match &sel {
            Some(s) => {
                let text = format!("{} - {}  ·  {} - {}", time_text(s.start, 0.01), time_text(s.end, 0.01), hz_text(s.low), hz_text(s.high));
                ui.label(egui::RichText::new(text).monospace().color(pal.text));
                let l = ui.label(egui::RichText::new(tl!("Fade in")).color(pal.weak));
                ui.add(egui::DragValue::new(&mut fade_in).range(0.0..=5000.0).suffix(" ms")).labelled_by(l.id);
                let l = ui.label(egui::RichText::new(tl!("Fade out")).color(pal.weak));
                ui.add(egui::DragValue::new(&mut fade_out).range(0.0..=5000.0).suffix(" ms")).labelled_by(l.id);
                let l = ui.label(egui::RichText::new(tl!("Name")).color(pal.weak));
                ui.add(egui::TextEdit::singleline(&mut app.spectral.mods.selection_name).desired_width(90.0)).labelled_by(l.id);
            }
            None => {
                ui.label(egui::RichText::new(tl!("Drag on the spectrogram to select; Esc clears.")).color(pal.weak));
            }
        }
        if !app.spectral.book.items.is_empty() {
            egui::ComboBox::from_label(tl!("Saved selections")).selected_text(tl!("Load...")).show_ui(ui, |ui| {
                for s in &app.spectral.book.items {
                    if ui.selectable_label(false, &s.name).clicked() {
                        load = Some(s.name.clone());
                    }
                }
            });
        }
        if sel.is_some() {
            save = ui.button(tl!("Save Selection")).on_hover_text(tl!("Keep this selection under the name above")).clicked();
            similar = ui.button(tl!("Select Similar")).on_hover_text(tl!("Find the events that look like this one")).clicked();
            clear = ui.button(tl!("Deselect")).clicked();
        }
    });
    if let Some(mut s) = sel {
        let (fi, fo) = (fade_in / 1000.0, fade_out / 1000.0);
        if (fi - s.fade_in).abs() > 1e-9 || (fo - s.fade_out).abs() > 1e-9 {
            s.fade_in = fi;
            s.fade_out = fo;
            let (keep, shape) = (app.spectral.similar.clone(), app.spectral.shape.clone());
            app.spectral.select_shaped(s.clone(), shape);
            app.spectral.similar = keep;
        }
        if save {
            let name = app.spectral.mods.selection_name.clone();
            app.status = match app.spectral.book.save(&name, &s).and_then(|()| app.spectral.save_store()) {
                Ok(()) => tlf!("Saved selection {name}", name = name),
                Err(e) => tl!(e.as_str()).to_string(),
            };
        }
        if similar {
            let n = app.spectral.select_similar();
            app.status = tlf!("{count} similar events found", count = n);
        }
        if clear {
            app.spectral.selection = None;
            app.spectral.similar.clear();
        }
    }
    if let Some(name) = load
        && let Some(s) = app.spectral.book.get(&name).cloned()
    {
        app.spectral.select(s);
        app.status = tlf!("Loaded selection {name}", name = name);
    }
}

fn controls(app: &mut WeaveApp, ui: &mut Ui) {
    let sources = audio_sources(app);
    let mut display = app.spectral.display;
    let mut window = app.spectral.window;
    let mut source = app.spectral.source;
    let mut follow = app.spectral.follow;
    let mut clear = false;
    let mut send_back = false;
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
        if app.spectral.host.is_some() && ui.button(tl!("Send Back")).on_hover_text(tl!("Write the result and tell the host that opened this file")).clicked() {
            send_back = true;
        }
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
    if send_back {
        app.send_back();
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
    let img = Mapping::image_rect(outer);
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
    select_by_dragging(app, &resp, img, ui);
    // the picture's own menu: a right click that does not drag, or the Menu key
    let (mut follow, mut zoom, mut clear) = (app.spectral.follow, 1.0f64, false);
    crate::context_menu::attach(ui, &resp, |ui| {
        if ui.checkbox(&mut follow, tl!("Follow")).on_hover_text(tl!("Keep the newest sound at the right edge")).changed() {
            ui.close();
        }
        if ui.button(tl!("Show Less Time")).clicked() {
            zoom = 0.5;
            ui.close();
        }
        if ui.button(tl!("Show More Time")).clicked() {
            zoom = 2.0;
            ui.close();
        }
        ui.separator();
        if ui.button(tl!("Clear")).on_hover_text(tl!("Forget the recording and start a new one")).clicked() {
            clear = true;
            ui.close();
        }
    });
    if follow != app.spectral.follow {
        let (left, _) = app.spectral.visible();
        app.spectral.follow = follow;
        app.spectral.start = left;
    }
    app.spectral.window = (app.spectral.window * zoom).clamp(1.0, 60.0);
    if clear {
        app.spectral.clear();
        app.status = tl!("Spectrogram cleared").to_string();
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
    overlays(app, &painter, &pal, img);
    playhead(app, &painter, &pal, img);
    readout(app, &painter, &pal, img, &resp, ui);
}

fn mapping(app: &WeaveApp, img: Rect) -> Mapping {
    let (start, end) = app.spectral.visible();
    Mapping { rect: img, start, end, scale: app.spectral.display.scale, fmax: f64::from(app.spectral.sample_rate) / 2.0 }
}

/// Dragging with the primary button selects with the chosen tool; a click or Esc takes the
/// selection away.
fn select_by_dragging(app: &mut WeaveApp, resp: &egui::Response, img: Rect, ui: &Ui) {
    let map = mapping(app, img);
    let at = |p: egui::Pos2| (map.time(p.x), map.hz(p.y.clamp(img.top(), img.bottom())));
    let nyq = f64::from(app.spectral.sample_rate) / 2.0;
    let started = resp.drag_started_by(PointerButton::Primary);
    if started && let Some(p) = resp.interact_pointer_pos() {
        app.spectral.drag_from = Some(at(p));
    }
    if resp.dragged_by(PointerButton::Primary)
        && let (Some((t0, f0)), Some(p)) = (app.spectral.drag_from, resp.interact_pointer_pos())
    {
        let (t1, f1) = at(p);
        let keep = app.spectral.selection.as_ref().map(|s| (s.fade_in, s.fade_out));
        let faded = |mut s: Selection| {
            if let Some((fi, fo)) = keep {
                s.fade_in = fi;
                s.fade_out = fo;
            }
            s
        };
        match app.spectral.tool {
            Tool::Box => app.spectral.select(faded(Selection::new(t0, t1, f0, f1))),
            Tool::Harmonic => {
                let (count, cents) = match &app.spectral.shape {
                    Shape::Harmonic { count, cents } => (*count, *cents),
                    _ => (16, 50.0),
                };
                app.spectral.select_shaped(faded(Selection::new(t0, t1, f0, f1)), Shape::Harmonic { count, cents });
            }
            Tool::Transient => {
                let sensitivity = match &app.spectral.shape {
                    Shape::Transient { sensitivity } => *sensitivity,
                    _ => 2.0,
                };
                app.spectral.select_shaped(faded(Selection::new(t0, t1, f0, f1)), Shape::Transient { sensitivity });
            }
            Tool::Lasso => {
                let mut points = match (&app.spectral.shape, started) {
                    (Shape::Lasso { points, .. }, false) => points.clone(),
                    _ => vec![(t0, f0)],
                };
                if points.len() < weavecraft_nodes::analysis::region::MAX_POINTS {
                    points.push((t1, f1));
                }
                let bound = bounds(points.iter().map(|(t, f)| (*t, *t, *f, *f)));
                app.spectral.select_shaped(faded(bound), Shape::Lasso { points, scale: map.scale });
            }
            Tool::Brush => {
                // a dab is a few pixels each way, in time and frequency
                let r = 6.0f32;
                let dab = Dab { t: t1, rt: (map.time(p.x + r) - t1).abs(), low: map.hz(p.y + r).max(0.0), high: map.hz(p.y - r).min(nyq) };
                let add = ui.input(|i| i.modifiers.shift);
                let mut dabs = match &app.spectral.shape {
                    Shape::Brush { dabs } if add || !started => dabs.clone(),
                    _ => Vec::new(),
                };
                if dabs.len() < weavecraft_nodes::analysis::region::MAX_POINTS {
                    dabs.push(dab);
                }
                let bound = bounds(dabs.iter().map(|d| (d.t - d.rt, d.t + d.rt, d.low, d.high)));
                app.spectral.select_shaped(faded(bound), Shape::Brush { dabs });
            }
        }
    }
    if resp.drag_stopped() {
        app.spectral.drag_from = None;
    }
    if resp.clicked_by(PointerButton::Primary) || (resp.hovered() && ui.input(|i| i.key_pressed(egui::Key::Escape))) {
        app.spectral.selection = None;
        app.spectral.shape = Shape::Box;
        app.spectral.similar.clear();
    }
}

/// The box around (start, end, low, high) extents.
fn bounds(it: impl Iterator<Item = (f64, f64, f64, f64)>) -> Selection {
    let (mut a, mut b, mut lo, mut hi) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for (s, e, l, h) in it {
        a = a.min(s);
        b = b.max(e);
        lo = lo.min(l);
        hi = hi.max(h);
    }
    if a > b { Selection::new(0.0, 0.0, 0.0, 0.0) } else { Selection::new(a, b, lo, hi) }
}

/// The selection, the similar events and the looping preview's playhead over the picture.
fn overlays(app: &WeaveApp, painter: &egui::Painter, pal: &Palette, img: Rect) {
    let map = mapping(app, img);
    let clip = painter.with_clip_rect(img);
    for s in &app.spectral.similar {
        clip.rect_stroke(map.selection(s), 2.0, Stroke::new(1.5, pal.text), egui::StrokeKind::Inside);
    }
    for (t, name) in crate::wide_ui::markers(app) {
        let x = map.x(t);
        clip.line_segment([pos2(x, img.top()), pos2(x, img.bottom())], Stroke::new(1.0, pal.weak));
        clip.text(pos2(x + 3.0, img.top() + 2.0), Align2::LEFT_TOP, name, egui::FontId::proportional(10.0), pal.text);
    }
    if let Some(t) = app.spectral.marker {
        let x = map.x(t);
        clip.line_segment([pos2(x, img.top()), pos2(x, img.bottom())], Stroke::new(1.5, pal.accent));
    }
    let Some(s) = &app.spectral.selection else { return };
    let r = map.selection(s);
    match &app.spectral.shape {
        Shape::Lasso { points, .. } => {
            let line: Vec<egui::Pos2> = points.iter().chain(points.first()).map(|(t, f)| pos2(map.x(*t), map.y(*f))).collect();
            clip.add(egui::Shape::line(line, Stroke::new(1.5, pal.accent)));
        }
        Shape::Brush { dabs } => {
            for d in dabs {
                clip.rect_filled(
                    Rect::from_min_max(pos2(map.x(d.t - d.rt), map.y(d.high)), pos2(map.x(d.t + d.rt), map.y(d.low))),
                    0.0,
                    pal.accent.gamma_multiply(0.3),
                );
            }
        }
        Shape::Harmonic { .. } | Shape::Transient { .. } => {
            clip.text(r.left_top() + vec2(4.0, 2.0), Align2::LEFT_TOP, tl!(app.spectral.shape.label()), egui::FontId::proportional(11.0), pal.text);
        }
        Shape::Box => {}
    }
    clip.rect_filled(r, 2.0, pal.accent.gamma_multiply(0.22));
    clip.rect_stroke(r, 2.0, Stroke::new(1.5, pal.accent), egui::StrokeKind::Inside);
    for (len, from_left) in [(s.fade_in, true), (s.fade_out, false)] {
        if len > 0.0 {
            let w = map.x(map.start + len) - map.x(map.start);
            let (a, b) = if from_left { (r.left_top(), r.left_bottom()) } else { (r.right_top(), r.right_bottom()) };
            let tip = if from_left { pos2(a.x + w, r.top()) } else { pos2(a.x - w, r.top()) };
            clip.line_segment([b, tip], Stroke::new(1.5, pal.text));
        }
    }
}

/// The playhead where the listener is, while the recording, the selection or a preview plays.
fn playhead(app: &WeaveApp, painter: &egui::Painter, pal: &Palette, img: Rect) {
    let Some(t) = app.spectral.playback.position() else { return };
    let map = mapping(app, img);
    let x = map.x(t);
    painter.with_clip_rect(img).line_segment([pos2(x, img.top()), pos2(x, img.bottom())], Stroke::new(2.0, pal.text));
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

/// Keeps the playback current (a changed preview plays from the same place) and the playhead on
/// the heard position.
fn advance_preview(app: &mut WeaveApp, ui: &Ui) {
    app.spectral.playback.graph_device = crate::spectral::graph_output(&app.session.document().extras.devices);
    if let Err(e) = app.spectral.tick() {
        app.status = e;
    }
    if app.spectral.playback.playing().is_some() {
        ui.ctx().request_repaint();
    }
}

pub(crate) fn apply_module(app: &mut WeaveApp) {
    app.status = match app.spectral.apply() {
        Ok((n, secs)) if n > 0 => tlf!("{count} stretches shortened, {seconds} s removed", count = n, seconds = format!("{secs:.2}")),
        Ok(_) => tl!("Applied").to_string(),
        Err(e) => tl!(e.as_str()).to_string(),
    };
}

fn param(ui: &mut Ui, p: &Param, values: &mut Values) {
    let mut v = values.get(&p.key).copied().unwrap_or(p.default);
    let before = v;
    if !p.choices.is_empty() {
        let at = (v.round().max(0.0) as usize).min(p.choices.len() - 1);
        let shown = p.choices.get(at).copied().unwrap_or("");
        egui::ComboBox::from_label(tl!(p.label.as_str())).selected_text(tl!(shown)).show_ui(ui, |ui| {
            for (k, c) in p.choices.iter().enumerate() {
                if ui.selectable_label(k == at, tl!(*c)).clicked() {
                    v = k as f64;
                }
            }
        });
    } else if p.min == 0.0 && p.max == 1.0 && p.unit.is_empty() && p.default.fract() == 0.0 {
        let mut on = v >= 0.5;
        ui.checkbox(&mut on, tl!(p.label.as_str()));
        v = if on { 1.0 } else { 0.0 };
    } else {
        let suffix = if p.unit.is_empty() { String::new() } else { format!(" {}", p.unit) };
        ui.add(egui::Slider::new(&mut v, p.min..=p.max).suffix(suffix).text(tl!(p.label.as_str())));
    }
    if v != before {
        values.insert(p.key.clone(), v);
    }
}

/// The edit modules: search, the module's settings, preview with bypass, delta and a loop,
/// apply and undo, and presets (Shift-click or Alt+Shift+1..9 loads and applies; Alt+1..9 loads).
pub fn modules_panel(app: &mut WeaveApp, ui: &mut Ui) {
    use egui::{Key, KeyboardShortcut, Modifiers};
    let pal = app.theme.palette(app.light);
    advance_preview(app, ui);
    let search = ui.label(tl!("Search")).id;
    ui.add(egui::TextEdit::singleline(&mut app.spectral.mods.query).hint_text(tl!("Module name")).desired_width(f32::INFINITY)).labelled_by(search);
    let mut choose = None;
    let found = module::search(&app.spectral.mods.query);
    for group in module::Group::ALL {
        let of: Vec<&'static module::ModuleDef> = found.iter().copied().filter(|m| m.group == group).collect();
        if of.is_empty() {
            continue;
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(tl!(group.label())).color(pal.weak));
            for m in of {
                if ui.selectable_label(app.spectral.mods.id == m.id, tl!(m.label.as_str())).on_hover_text(tl!(m.about.as_str())).clicked() {
                    choose = Some(m.id.as_str());
                }
            }
        });
    }
    if let Some(id) = choose {
        app.spectral.mods.choose(id);
    }
    let Some(def) = module::module(app.spectral.mods.id) else { return };
    ui.label(egui::RichText::new(tl!(def.about.as_str())).color(pal.weak));
    ui.add_space(4.0);
    for p in &def.params {
        param(ui, p, &mut app.spectral.mods.values);
    }
    if def.reference {
        let names: Vec<String> = app.spectral.book.items.iter().map(|s| s.name.clone()).collect();
        if names.is_empty() {
            ui.label(egui::RichText::new(tl!("Save a selection of the sound to match first; it becomes the reference.")).color(pal.weak));
        } else {
            let shown = if app.spectral.mods.reference.is_empty() { tl!("Choose...").to_string() } else { app.spectral.mods.reference.clone() };
            egui::ComboBox::from_label(tl!("Reference")).selected_text(shown).show_ui(ui, |ui| {
                for n in names {
                    if ui.selectable_label(app.spectral.mods.reference == n, &n).clicked() {
                        app.spectral.mods.reference = n;
                    }
                }
            });
        }
    }
    if def.band {
        ui.label(egui::RichText::new(tl!("Works on the selected time and frequency box.")).color(pal.weak));
    } else {
        ui.checkbox(&mut app.spectral.mods.band, tl!("Only the selected frequencies"))
            .on_hover_text(tl!("Change only the selection's frequency band and leave the rest as it was"));
    }
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.checkbox(&mut app.spectral.mods.bypass, tl!("Bypass")).on_hover_text(tl!("Hear the selection as it was"));
        ui.checkbox(&mut app.spectral.mods.delta, tl!("Listen to removed")).on_hover_text(tl!("Hear exactly what the module takes away"));
        ui.checkbox(&mut app.spectral.mods.looping, tl!("Loop")).on_hover_text(tl!("Loop the preview over the selection"));
    });
    let has_selection = app.spectral.selection.is_some();
    let (mut play, mut write) = (false, false);
    ui.horizontal_wrapped(|ui| {
        let why = (!has_selection).then(|| tl!("Select some audio first"));
        let p = &app.spectral.playback;
        play = play_button(ui, tl!("Play Preview"), tl!("Play Preview"), p.is(Sound::Preview), why);
        if p.is(Sound::Preview)
            && let Some(t) = crate::spectral::playing_text(p)
        {
            ui.label(egui::RichText::new(t).color(pal.text));
        }
    });
    ui.horizontal_wrapped(|ui| {
        path_field(ui, tl!("Result file"), tl!("Path of a WAV file"), &mut app.spectral.result_path, crate::browse::Pick::Save);
        write = ui
            .add_enabled(has_selection, egui::Button::new(tl!("Export Result")))
            .on_hover_text(tl!("Write the module's result on the selection as a WAV file"))
            .clicked();
    });
    if play {
        toggle(app, Sound::Preview);
    }
    if write {
        let path = app.spectral.result_path.clone();
        export(app, Sound::Preview, &path);
    }
    let mut apply = false;
    ui.horizontal(|ui| {
        apply = ui.add_enabled(has_selection, egui::Button::new(tl!("Apply"))).on_hover_text(tl!("Replace the selection with the result")).clicked();
        if ui.add_enabled(app.spectral.can_undo_edit(), egui::Button::new(tl!("Undo Edit"))).clicked() && app.spectral.undo_edit() {
            app.status = tl!("Edit undone").to_string();
        }
    });
    // presets
    let id = app.spectral.mods.id;
    let names: Vec<String> = app.spectral.mods.presets.of(id).iter().map(|p| p.name.clone()).collect();
    let shift = ui.input(|i| i.modifiers.shift);
    let (mut load, mut load_apply) = (None::<String>, false);
    egui::ComboBox::from_label(tl!("Preset")).selected_text(tl!("Choose...")).show_ui(ui, |ui| {
        for (n, name) in names.iter().enumerate() {
            let hint = if n < 9 { format!("Alt+{}", n + 1) } else { String::new() };
            if ui.selectable_label(false, name).on_hover_text(hint).clicked() {
                load = Some(name.clone());
                load_apply = shift;
            }
        }
    });
    let keys = [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9];
    for (n, key) in keys.into_iter().enumerate() {
        let both = ui.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::ALT | Modifiers::SHIFT, key)));
        let only = !both && ui.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::ALT, key)));
        if (both || only)
            && let Some(name) = names.get(n)
        {
            load = Some(name.clone());
            load_apply = both;
        }
    }
    ui.horizontal(|ui| {
        let l = ui.label(egui::RichText::new(tl!("Save as")).color(pal.weak));
        ui.add(egui::TextEdit::singleline(&mut app.spectral.mods.preset_name).desired_width(110.0)).labelled_by(l.id);
        if ui.button(tl!("Save Preset")).clicked() {
            let (name, values) = (app.spectral.mods.preset_name.clone(), app.spectral.mods.values.clone());
            app.status = match app.spectral.mods.presets.save(&name, id, &values).and_then(|()| app.spectral.save_store()) {
                Ok(()) => tlf!("Saved preset {name}", name = name),
                Err(e) => tl!(e.as_str()).to_string(),
            };
        }
        if ui.button(tl!("Delete Preset")).clicked() && app.spectral.mods.presets.remove(id, &app.spectral.mods.preset_name.clone()) {
            app.status = app.spectral.save_store().map_or_else(|e| e, |()| tl!("Preset deleted").to_string());
        }
    });
    if let Some(name) = load
        && app.spectral.mods.load(&name)
    {
        app.status = tlf!("Loaded preset {name}", name = name);
        apply |= load_apply;
    }
    if apply {
        apply_module(app);
    }
    // what the preview is
    ui.add_space(6.0);
    match app.spectral.preview_edit().map(|e| (e.regions, e.gain_db, e.removed.len())) {
        None => {
            ui.label(egui::RichText::new(tl!("Select audio on the spectrogram to preview a module.")).color(pal.weak));
        }
        Some((regions, gain, removed)) => {
            let sr = f64::from(app.spectral.sample_rate);
            let line = if regions > 0 {
                tlf!("{count} stretches shortened, {seconds} s removed", count = regions, seconds = format!("{:.2}", removed as f64 / sr))
            } else if gain != 0.0 {
                tlf!("Gain {db} dB", db = format!("{gain:+.1}"))
            } else {
                tl!("No change").to_string()
            };
            ui.label(egui::RichText::new(line).color(pal.text));
            let what = if app.spectral.mods.bypass {
                tl!("Preview: the selection as it was")
            } else if app.spectral.mods.delta {
                tl!("Preview: what the module removes")
            } else {
                tl!("Preview: the result")
            };
            ui.label(egui::RichText::new(what).color(pal.weak));
            let w = ui.available_width().max(60.0);
            let (rect, resp) = ui.allocate_exact_size(vec2(w, 90.0), Sense::hover());
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, tl!("Preview spectrogram")));
            let (light, ctx) = (app.light, ui.ctx().clone());
            ui.painter().rect_filled(rect, 3.0, pal.sunken);
            if let Some(tex) = app.spectral.thumbnail(&ctx, &pal, light, (rect.width() as usize, rect.height() as usize)) {
                ui.painter().image(tex, rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            }
        }
    }
    ui.add_space(6.0);
    assistant_section(app, ui);
    crate::batch_ui::section(app, ui);
}

/// The repair assistant: looks at the selection (or the whole recording), lists what it finds
/// with a proposed fix for each, and applies the fixes that are switched on as one edit.
fn assistant_section(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    egui::CollapsingHeader::new(tl!("Repair Assistant")).id_salt("repair-assistant").default_open(false).show(ui, |ui| {
        let scope = if app.spectral.selection.is_some() { tl!("Looks at the selection.") } else { tl!("Looks at the whole recording.") };
        ui.label(egui::RichText::new(scope).color(pal.weak));
        let has_audio = !app.spectral.clip().is_empty();
        let (mut diagnose, mut apply, mut open, mut select) = (false, false, None::<usize>, None::<(f64, f64)>);
        ui.horizontal(|ui| {
            diagnose = ui.add_enabled(has_audio, egui::Button::new(tl!("Diagnose"))).on_hover_text(tl!("Find problems and propose a fix for each")).clicked();
            let any_on = app.spectral.assistant.on.iter().any(|o| *o);
            apply = ui
                .add_enabled(any_on && app.spectral.findings_current(), egui::Button::new(tl!("Apply Fixes")))
                .on_hover_text(tl!("Run the switched-on fixes in order, as one edit"))
                .clicked();
        });
        if !app.spectral.findings_current() && !app.spectral.assistant.findings.is_empty() {
            ui.label(egui::RichText::new(tl!("The recording changed: diagnose it again")).color(pal.weak));
        }
        let Assistant { findings, on, .. } = &mut app.spectral.assistant;
        for (k, (f, on)) in findings.iter().zip(on.iter_mut()).enumerate() {
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(on, tl!(f.problem.label()));
                ui.label(egui::RichText::new(tl!(f.detail.as_str())).color(pal.text));
                if let Some(first) = f.regions.first()
                    && ui.button(tl!("Select")).on_hover_text(tl!("Select where it happens first")).clicked()
                {
                    select = Some(*first);
                }
                if module::module(&f.fix.node).is_some()
                    && ui.button(tl!("Open in Modules")).on_hover_text(tl!("Load the fix as a module to preview and tune it")).clicked()
                {
                    open = Some(k);
                }
            });
        }
        if diagnose {
            let n = app.spectral.diagnose();
            app.status = if n == 0 { tl!("No problems found").to_string() } else { tlf!("{count} problems found", count = n) };
        }
        if apply {
            app.status = match app.spectral.apply_assistant() {
                Ok(n) => tlf!("{count} fixes applied", count = n),
                Err(e) => e,
            };
        }
        if let Some((a, b)) = select {
            let nyq = f64::from(app.spectral.sample_rate) / 2.0;
            app.spectral.select(Selection::new(a, b.max(a + 0.01), 0.0, nyq));
        }
        if let Some(k) = open
            && let Some(f) = app.spectral.assistant.findings.get(k).cloned()
        {
            app.spectral.mods.choose(&f.fix.node);
            for (key, v) in f.fix.params {
                app.spectral.mods.values.insert(key, v);
            }
        }
    });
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
    if let Some(sel) = app.spectral.selection_reading() {
        ui.add_space(6.0);
        ui.label(egui::RichText::new(tl!("Selection")).strong().color(pal.text));
        ui.label(
            egui::RichText::new(tlf!(
                "{loudness} LUFS integrated, {peak} dBTP true peak",
                loudness = loudness::text(sel.integrated),
                peak = loudness::text(sel.true_peak)
            ))
            .color(pal.weak),
        );
        let v = verdict(&sel, &target);
        if let Some(o) = v.offset {
            ui.label(egui::RichText::new(tlf!("{amount} LU from {target} LUFS", amount = format!("{o:+.1}"), target = lufs)).color(pal.weak));
        }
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
