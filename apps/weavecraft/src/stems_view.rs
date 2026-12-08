//! The Stems pane: the clip's separated stems as time-aligned lanes under one spectrogram of the
//! source, each with mute and solo, and a readout that the stems still sum to the source.

use egui::{Color32, ColorImage, Rect, Sense, Stroke, TextureOptions, Ui, pos2, vec2};
use weavecraft_spectral::separate::{Preset, stem_label};
use weavecraft_spectral::stft::Stft;

use crate::app::WeaveApp;
use crate::spectral::Sound;

/// Spectrogram image size.
const SPEC_W: usize = 600;
const SPEC_H: usize = 120;

/// The Stems pane.
pub fn show(app: &mut WeaveApp, ui: &mut Ui) {
    let pal = app.theme.palette(app.light);
    crate::notes_view::clip_bar(app, ui);
    let Some(clip) = app.clip.clip.clone() else {
        ui.label(egui::RichText::new(tl!("Open a clip or the demo clip, then separate it into stems.")).color(pal.weak));
        return;
    };
    let idle = app.clip.busy().is_none();
    ui.horizontal_wrapped(|ui| {
        egui::ComboBox::from_label(tl!("Split into")).selected_text(tl!(app.clip.preset.label())).show_ui(ui, |ui| {
            for p in Preset::ALL {
                ui.selectable_value(&mut app.clip.preset, p, tl!(p.label()));
            }
        });
        if ui.add_enabled(idle, egui::Button::new(tl!("Separate"))).clicked() {
            app.clip.separate();
        }
        ui.add(egui::Slider::new(&mut app.clip.strength, 0.0..=1.0).text(tl!("Dialogue isolation strength")));
        if ui.add_enabled(idle, egui::Button::new(tl!("Isolate dialogue"))).clicked() {
            app.clip.isolate();
        }
    });
    spectrogram(app, ui, &clip);
    let Some(stems) = app.clip.stems.clone() else { return };
    let len = clip.samples.len().max(1);
    let mut play = None;
    ui.horizontal_wrapped(|ui| {
        let p = &app.clip.playback;
        if crate::spectral_ui::play_button(ui, tl!("Play Mix"), tl!("Play Mix"), p.is(Sound::Mix), None) {
            play = Some(Sound::Mix);
        }
        if matches!(p.playing(), Some(Sound::Mix | Sound::Stem(_)))
            && let Some(t) = crate::spectral::playing_text(p)
        {
            ui.label(egui::RichText::new(t).color(pal.text));
        }
    });
    let (mut mix_out, mut stems_out) = (false, false);
    ui.horizontal_wrapped(|ui| {
        crate::spectral_ui::path_field(ui, tl!("Mix file"), tl!("Path of a WAV file"), &mut app.clip.mix_path, crate::browse::Pick::Save);
        mix_out = ui.button(tl!("Export Mix")).on_hover_text(tl!("Write the mix, with mute and solo, as a WAV file")).clicked();
    });
    ui.horizontal_wrapped(|ui| {
        crate::spectral_ui::path_field(ui, tl!("Stems folder"), tl!("Path of a folder"), &mut app.clip.stems_dir, crate::browse::Pick::Folder);
        stems_out = ui.button(tl!("Export Stems")).on_hover_text(tl!("Write each stem into the folder as <stem>.wav")).clicked();
    });
    for (i, s) in stems.stems.iter().enumerate() {
        ui.horizontal(|ui| {
            let name = tl!(stem_label(&s.id)).to_string();
            ui.add_sized(vec2(84.0, 18.0), egui::Label::new(egui::RichText::new(&name).color(pal.text)));
            let playing = app.clip.playback.is(Sound::Stem(i));
            if crate::spectral_ui::play_button(ui, tl!("Play"), &tlf!("Play {stem}", stem = name), playing, None) {
                play = Some(Sound::Stem(i));
            }
            if let Some(m) = app.clip.mute.get_mut(i) {
                ui.checkbox(m, tl!("Mute")).on_hover_text(tlf!("Mute {stem}", stem = name));
            }
            if let Some(so) = app.clip.solo.get_mut(i) {
                ui.checkbox(so, tl!("Solo")).on_hover_text(tlf!("Solo {stem}", stem = name));
            }
            let muted = app.clip.mute.get(i).copied().unwrap_or(false);
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::hover());
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, tlf!("{stem} lane", stem = name)));
            lane(ui, rect, &s.samples, len, if muted { pal.weak } else { pal.accent }, pal.sunken);
        });
    }
    let mix = app.clip.mix();
    ui.horizontal(|ui| {
        ui.add_sized(vec2(84.0, 18.0), egui::Label::new(egui::RichText::new(tl!("Mix")).strong().color(pal.text)));
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::hover());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, tl!("Mix lane")));
        lane(ui, rect, &mix, len, pal.focus, pal.sunken);
    });
    let err = stems.residual(&clip.samples);
    let peak = clip.samples.iter().fold(0.0f32, |m, v| m.max(v.abs())).max(1e-9);
    let db = weavecraft_spectral::db(f64::from(err / peak));
    ui.label(egui::RichText::new(tlf!("The stems sum back to the source within {db} dB of its peak.", db = format!("{db:.0}"))).color(pal.weak));
    if let Some(what) = play {
        crate::notes_view::toggle(app, what);
    }
    if mix_out {
        let r = app.clip.export(Sound::Mix);
        crate::notes_view::exported(app, r);
    }
    if stems_out {
        app.clip.message = match app.clip.export_stems() {
            Ok(files) => tlf!("Wrote {count} stems into {folder}", count = files.len(), folder = app.clip.stems_dir.trim()),
            Err(e) => tlf!("Not exported: {error}", error = e),
        };
    }
}

/// One lane: the signal's peak envelope across the clip's length.
pub(crate) fn lane(ui: &Ui, rect: Rect, x: &[f32], len: usize, fg: Color32, bg: Color32) {
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 3.0, bg);
    let cols = rect.width().max(1.0) as usize;
    let mid = rect.center().y;
    for c in 0..cols {
        let (a, b) = (c * len / cols, ((c + 1) * len / cols).max(c * len / cols + 1));
        let peak = x.get(a.min(x.len())..b.min(x.len())).unwrap_or_default().iter().fold(0.0f32, |m, v| m.max(v.abs())).min(1.0);
        let h = peak * rect.height() * 0.5;
        let xx = rect.left() + c as f32;
        p.line_segment([pos2(xx, mid - h), pos2(xx, mid + h)], Stroke::new(1.0, fg));
    }
}

/// The source's spectrogram (log frequency, theme colours), made once per clip.
fn spectrogram(app: &mut WeaveApp, ui: &mut Ui, clip: &crate::clip::Clip) {
    let pal = app.theme.palette(app.light);
    let key = (clip.samples.as_ptr() as usize, clip.samples.len(), app.light);
    let tex = match &app.clip_spec {
        Some((k, t)) if *k == key => t.clone(),
        _ => {
            let img = image(&clip.samples, clip.sample_rate, pal.sunken, pal.accent, pal.text);
            let t = ui.ctx().load_texture("weavecraft-stems-spectrogram", img, TextureOptions::LINEAR);
            app.clip_spec = Some((key, t.clone()));
            t
        }
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 120.0), Sense::hover());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, tl!("Source spectrogram")));
    ui.painter_at(rect).image(tex.id(), rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    if matches!(app.clip.playback.playing(), Some(Sound::Mix | Sound::Stem(_)))
        && let Some(t) = app.clip.playback.position()
    {
        let x = rect.left() + ((t / clip.seconds().max(1e-6)).clamp(0.0, 1.0) as f32) * rect.width();
        ui.painter_at(rect).line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], Stroke::new(2.0, pal.text));
    }
}

fn image(x: &[f32], sr: u32, low: Color32, mid: Color32, high: Color32) -> ColorImage {
    let stft = Stft::new(2048, 4);
    let spec = stft.analyse(x);
    let mut img = ColorImage::filled([SPEC_W, SPEC_H], low);
    let top = (f64::from(sr) / 2.0).min(16_000.0);
    for col in 0..SPEC_W {
        let t = col * spec.frames.max(1) / SPEC_W;
        for row in 0..SPEC_H {
            // log frequency from 40 Hz at the bottom
            let f = 40.0 * (top / 40.0).powf((SPEC_H - 1 - row) as f64 / (SPEC_H - 1) as f64);
            let m = spec.mag(t, spec.bin(f, sr));
            let db = weavecraft_spectral::db(f64::from(m) * 4.0 / 2048.0);
            let v = ((db + 90.0) / 80.0).clamp(0.0, 1.0) as f32;
            let c = if v < 0.6 { lerp(low, mid, v / 0.6) } else { lerp(mid, high, (v - 0.6) / 0.4) };
            if let Some(px) = img.pixels.get_mut(row * SPEC_W + col) {
                *px = c;
            }
        }
    }
    img
}

fn lerp(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}
