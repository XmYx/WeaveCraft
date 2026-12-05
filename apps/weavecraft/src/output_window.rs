//! The output window: the live output picture in a window of its own, which can go borderless
//! full screen on a chosen display for a show. The windowing layer places it by the display's
//! number (in the system's order); it does not list the displays' names, and a number past the
//! last display is ignored (the window then stays where it is).

use egui::{Rect, Sense, Ui, pos2};

use crate::app::WeaveApp;

/// The highest display number offered.
pub const MAX_DISPLAY: usize = 8;

/// The output window's settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OutputWindowUi {
    pub open: bool,
    pub fullscreen: bool,
    /// The display to fill, 0-based, in the system's order.
    pub display: usize,
}

/// The largest rectangle of `size`'s shape that fits in `area`, centred. Empty or hostile sizes
/// give an empty rectangle at the centre.
pub fn fit(area: Rect, size: egui::Vec2) -> Rect {
    let ok = |v: f32| v.is_finite() && v > 0.0;
    if !(ok(size.x) && ok(size.y) && ok(area.width()) && ok(area.height())) {
        return Rect::from_center_size(area.center(), egui::Vec2::ZERO);
    }
    let scale = (area.width() / size.x).min(area.height() / size.y);
    Rect::from_center_size(area.center(), size * scale)
}

/// Shows the output window while it is open (each pass, from [`WeaveApp::draw`]).
pub fn show(app: &mut WeaveApp, ctx: &egui::Context) {
    if !app.ui.output_window.open {
        return;
    }
    let s = app.ui.output_window;
    let mut builder = egui::ViewportBuilder::default().with_title("WeaveCraft Output").with_inner_size([960.0, 540.0]).with_fullscreen(s.fullscreen);
    if s.fullscreen {
        builder = builder.with_monitor(s.display.min(MAX_DISPLAY - 1));
    }
    let id = egui::ViewportId::from_hash_of("weavecraft-output-window");
    ctx.show_viewport_immediate(id, builder, |ui, _class| body(app, ui));
}

fn body(app: &mut WeaveApp, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    if ctx.input(|i| i.viewport().close_requested()) {
        app.ui.output_window.open = false;
        return;
    }
    if app.ui.output_window.fullscreen && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.ui.output_window.fullscreen = false;
    }
    let pal = app.theme.palette(app.light);
    egui::CentralPanel::default().frame(egui::Frame::NONE.fill(egui::Color32::BLACK)).show(ui, |ui| {
        let area = ui.max_rect();
        let resp = ui.allocate_rect(area, Sense::hover());
        let name = tl!("Output picture, full window");
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, name));
        match app.preview_texture(&ctx) {
            Some((tex, size)) => {
                let r = fit(area, size);
                ui.painter().image(tex, r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), egui::Color32::WHITE);
            }
            None => {
                let text = tl!("No picture yet: press Play, and give the graph a Texture Out node.");
                ui.painter().text(area.center(), egui::Align2::CENTER_CENTER, text, egui::TextStyle::Body.resolve(ui.style()), pal.weak);
            }
        }
    });
}

/// View ▸ Output Window's rows: open it, full screen, and which display.
pub fn menu(app: &mut WeaveApp, ui: &mut Ui) {
    use crate::actions::Action;
    crate::toolbar::menu_entry(app, ui, Action::OutputWindow);
    crate::toolbar::menu_entry(app, ui, Action::OutputFullscreen);
    ui.menu_button(tl!("Output Display"), |ui| {
        for d in 0..MAX_DISPLAY {
            let on = app.ui.output_window.display == d;
            if ui.radio(on, tlf!("Display {number}", number = d + 1)).clicked() {
                app.ui.output_window.display = d;
                ui.close();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picture_fits_inside_keeping_its_shape_and_hostile_sizes_are_empty() {
        let area = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(1920.0, 1080.0));
        for size in [egui::vec2(640.0, 480.0), egui::vec2(4000.0, 500.0), egui::vec2(10.0, 3000.0)] {
            let r = fit(area, size);
            assert!(area.expand(0.01).contains_rect(r), "{size:?}");
            assert!(((r.width() / r.height()) - size.x / size.y).abs() < 1.0e-3, "keeps its shape");
            assert!((r.width() - area.width()).abs() < 0.01 || (r.height() - area.height()).abs() < 0.01, "fills one side");
        }
        for bad in [egui::vec2(0.0, 10.0), egui::vec2(f32::NAN, 1.0), egui::vec2(-4.0, 3.0)] {
            assert_eq!(fit(area, bad).area(), 0.0);
        }
    }
}
