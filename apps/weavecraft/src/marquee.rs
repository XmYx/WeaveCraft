//! A line of text that keeps to its room. Text that fits is drawn as a label. Text that is too
//! long is clipped to the room it has and slides sideways: it rests, slides until its end shows,
//! rests, and starts again. The whole text is its accessible name and its tooltip, and it holds
//! still under the pointer, so nothing is lost to a reader who does not wait for it.

use std::time::Duration;

use egui::{Color32, Id, Response, Role, Sense, TextStyle, Ui, WidgetInfo, vec2};

/// Seconds the text rests at its start and at its end.
const REST: f64 = 1.5;
/// Points a second.
const SPEED: f32 = 45.0;

/// How far the text is slid to the left `t` seconds after it appeared, when it is `over` points
/// longer than its room.
pub fn slide(over: f32, t: f64) -> f32 {
    if over.is_nan() || over <= 0.0 || !t.is_finite() {
        return 0.0;
    }
    let travel = f64::from(over / SPEED);
    let at = t.max(0.0) % (REST + travel + REST);
    (((at - REST) / travel).clamp(0.0, 1.0) as f32) * over
}

/// Shows `text` in the width that is left in `ui`, sliding it when it is longer than that.
pub fn show(ui: &mut Ui, text: &str, color: Color32) -> Response {
    let font = TextStyle::Body.resolve(ui.style());
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, color);
    let room = ui.available_width().max(0.0);
    let over = galley.size().x - room;
    let (rect, response) = ui.allocate_exact_size(vec2(galley.size().x.min(room), galley.size().y), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, ui.is_enabled(), text));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    if over <= 0.5 {
        ui.painter().galley(rect.min, galley, color);
        return response;
    }
    // the slide starts over when the text changes
    let now = ui.input(|i| i.time);
    let key = egui::util::hash(text);
    let since = ui.data_mut(|d| {
        let kept = d.get_temp_mut_or_insert_with(Id::unique("weavecraft-marquee").with(ui.scope_id()), || (key, now));
        if kept.0 != key {
            *kept = (key, now);
        }
        kept.1
    });
    let by = if response.hovered() { 0.0 } else { slide(over, now - since) };
    ui.painter_at(rect).galley(rect.min - vec2(by, 0.0), galley, color);
    // a slide is a slow thing: thirty pictures a second, and none at all once the text fits
    ui.ctx().request_repaint_after(Duration::from_millis(33));
    response.on_hover_text(text)
}

#[cfg(test)]
mod tests {
    use egui::vec2;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;
    use crate::Cli;
    use crate::app::WeaveApp;

    #[test]
    fn a_long_text_rests_slides_to_its_end_rests_and_starts_again() {
        let over = 300.0;
        assert_eq!(slide(over, 0.0), 0.0);
        assert_eq!(slide(over, REST * 0.9), 0.0, "it rests first, so its start can be read");
        let travel = f64::from(over / SPEED);
        let (early, late) = (slide(over, REST + travel * 0.25), slide(over, REST + travel * 0.75));
        assert!(0.0 < early && early < late && late < over, "{early} then {late}");
        assert_eq!(slide(over, REST + travel + REST * 0.5), over, "it rests at its end");
        assert_eq!(slide(over, REST + travel + REST + REST * 0.5), 0.0, "and starts again");
        // text that fits never moves, and odd numbers move nothing
        for (o, t) in [(0.0, 5.0), (-20.0, 5.0), (f32::NAN, 5.0), (300.0, f64::NAN), (300.0, f64::INFINITY), (300.0, -4.0)] {
            assert_eq!(slide(o, t), 0.0, "{o} {t}");
        }
    }

    fn app(width: f32) -> Harness<'static, WeaveApp> {
        let app = WeaveApp::with_context(&egui::Context::default(), Cli::default());
        let mut h = crate::framework::kittest()
            .with_size(vec2(width, 800.0))
            .with_accessibility_check(true)
            .with_max_steps(8)
            .build_ui_state(|ui, app: &mut WeaveApp| app.draw(ui), app);
        h.run();
        h
    }

    #[test]
    fn a_long_status_keeps_clear_of_the_figures_beside_it_and_can_still_be_read_whole() {
        let mut h = app(1200.0);
        let long = ["A status line that says a great deal more than the bar has room for."; 6].join(" ");
        h.state_mut().status = long.clone();
        // the app comes to rest with it: sliding does not keep every frame busy
        h.run();
        let status = h.get_by_label(&long).rect();
        let figures = h.get_by_label_contains("Engine stopped").rect();
        assert!(status.right() <= figures.left(), "the status {status:?} runs into the figures {figures:?}");
        assert!(status.left() >= 0.0 && status.width() > 200.0, "it has the room that is left: {status:?}");
        // a short status is where it was, at the left, and takes only its own width
        h.state_mut().status = "A short status".to_string();
        h.run();
        let short = h.get_by_label("A short status").rect();
        assert!(short.left() < 40.0 && short.width() < 200.0 && short.right() < figures.left(), "{short:?}");
    }
}
