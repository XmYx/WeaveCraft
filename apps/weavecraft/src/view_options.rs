//! How the output picture is shown: fitted, filling the view or at its real size; on black, on
//! a checkerboard (so transparency shows) or on the panel colour; with framing guides and a line
//! of facts about the picture. The choices are view state, not part of the document.

use egui::{Color32, Rect, Stroke, Ui, Vec2, pos2, vec2};

use crate::theme::Palette;

/// How the picture is sized in its view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fit {
    /// All of it, as large as fits.
    #[default]
    Whole,
    /// The view is covered; the picture's edges may be cut.
    Fill,
    /// One picture pixel per screen point.
    Actual,
}

impl Fit {
    pub const ALL: [Fit; 3] = [Fit::Whole, Fit::Fill, Fit::Actual];

    pub fn label(self) -> &'static str {
        match self {
            Fit::Whole => "Fit Picture",
            Fit::Fill => "Fill View",
            Fit::Actual => "Actual Pixels",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Fit::Whole => "frame_placeholder",
            Fit::Fill => "crop",
            Fit::Actual => "scan",
        }
    }
}

/// What is behind the picture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Backing {
    #[default]
    Black,
    Checker,
    Panel,
}

impl Backing {
    pub const ALL: [Backing; 3] = [Backing::Black, Backing::Checker, Backing::Panel];

    pub fn label(self) -> &'static str {
        match self {
            Backing::Black => "Black",
            Backing::Checker => "Checkerboard",
            Backing::Panel => "Panel Colour",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewOptions {
    pub fit: Fit,
    pub backing: Backing,
    /// Thirds and the safe frames over the picture.
    pub guides: bool,
    /// The picture's size and frame number, in its corner.
    pub info: bool,
    /// The scope under the picture (the Output panel).
    pub scope: bool,
}

impl Default for ViewOptions {
    fn default() -> Self {
        ViewOptions { fit: Fit::Whole, backing: Backing::Black, guides: false, info: false, scope: true }
    }
}

impl ViewOptions {
    /// Where a picture of `size` is drawn in `area`, centred.
    pub fn image_rect(&self, area: Rect, size: Vec2) -> Rect {
        if size.x <= 0.0 || size.y <= 0.0 {
            return Rect::from_center_size(area.center(), Vec2::ZERO);
        }
        let (fx, fy) = (area.width() / size.x, area.height() / size.y);
        let scale = match self.fit {
            Fit::Whole => fx.min(fy),
            Fit::Fill => fx.max(fy),
            Fit::Actual => 1.0,
        };
        Rect::from_center_size(area.center(), size * scale.max(0.0))
    }
}

/// Fills `rect` with what is behind the picture.
pub fn paint_backing(painter: &egui::Painter, rect: Rect, backing: Backing, pal: &Palette) {
    match backing {
        Backing::Black => {
            painter.rect_filled(rect, 4.0, Color32::BLACK);
        }
        Backing::Panel => {
            painter.rect_filled(rect, 4.0, pal.sunken);
        }
        Backing::Checker => {
            painter.rect_filled(rect, 4.0, pal.sunken);
            let cell = 12.0;
            let (cols, rows) = ((rect.width() / cell).ceil() as usize, (rect.height() / cell).ceil() as usize);
            // never more squares than a large screen needs
            for row in 0..rows.min(400) {
                for col in (row % 2..cols.min(600)).step_by(2) {
                    let min = rect.min + vec2(col as f32 * cell, row as f32 * cell);
                    painter.rect_filled(Rect::from_min_size(min, vec2(cell, cell)).intersect(rect), 0.0, pal.raised);
                }
            }
        }
    }
}

/// Thirds, the action-safe and title-safe frames (90 % and 80 %) and a centre cross over the
/// picture drawn in `r`.
pub fn paint_guides(painter: &egui::Painter, r: Rect, pal: &Palette) {
    let line = Stroke::new(1.0, pal.text.gamma_multiply(0.55));
    for k in [1.0f32 / 3.0, 2.0 / 3.0] {
        let (x, y) = (r.left() + r.width() * k, r.top() + r.height() * k);
        painter.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], line);
        painter.line_segment([pos2(r.left(), y), pos2(r.right(), y)], line);
    }
    for share in [0.9f32, 0.8] {
        painter.rect_stroke(Rect::from_center_size(r.center(), r.size() * share), 0.0, line, egui::StrokeKind::Inside);
    }
    let c = r.center();
    painter.line_segment([c - vec2(8.0, 0.0), c + vec2(8.0, 0.0)], line);
    painter.line_segment([c - vec2(0.0, 8.0), c + vec2(0.0, 8.0)], line);
}

/// The view choices as menu rows (the picture's context menu).
pub fn menu(view: &mut ViewOptions, ui: &mut Ui) {
    for f in Fit::ALL {
        if ui.radio(view.fit == f, tl!(f.label())).clicked() {
            view.fit = f;
            ui.close();
        }
    }
    ui.separator();
    ui.menu_button(tl!("Background"), |ui| {
        for b in Backing::ALL {
            if ui.radio(view.backing == b, tl!(b.label())).clicked() {
                view.backing = b;
                ui.close();
            }
        }
    });
    let guides = ui.checkbox(&mut view.guides, tl!("Framing Guides")).changed();
    let info = ui.checkbox(&mut view.info, tl!("Picture Info")).changed();
    if guides || info {
        ui.close();
    }
}

/// The view choices as a strip of icon buttons (the Output panel's header).
pub fn strip(view: &mut ViewOptions, ui: &mut Ui, pal: &Palette) {
    crate::toolbar::bar(ui, pal.panel, |ui| {
        for (f, salt) in Fit::ALL.into_iter().zip(["view-fit", "view-fill", "view-actual"]) {
            if crate::toolbar::icon_toggle(ui, salt, f.icon(), tl!(f.label()), tl!(f.label()), view.fit == f) {
                view.fit = f;
            }
        }
        crate::toolbar::rule(ui);
        let next = match view.backing {
            Backing::Black => Backing::Checker,
            Backing::Checker => Backing::Panel,
            Backing::Panel => Backing::Black,
        };
        let name = tlf!("Background: {kind}", kind = tl!(view.backing.label()));
        if crate::toolbar::icon_button(ui, "view-backing", "contrast", &name, tl!("Behind the picture: black, a checkerboard or the panel colour")) {
            view.backing = next;
        }
        let tip = tl!("Thirds, the safe frames and the centre over the picture");
        if crate::toolbar::icon_toggle(ui, "view-guides", "crop_overlay_thirds", tl!("Framing Guides"), tip, view.guides) {
            view.guides = !view.guides;
        }
        if crate::toolbar::icon_toggle(ui, "view-info", "info", tl!("Picture Info"), tl!("The picture's size and frame number"), view.info) {
            view.info = !view.info;
        }
        if crate::toolbar::icon_toggle(ui, "view-scope", "chart_line", tl!("Show Scope"), tl!("The audio that played last, under the picture"), view.scope) {
            view.scope = !view.scope;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_shows_all_fill_covers_and_actual_keeps_the_size() {
        let area = Rect::from_min_size(pos2(10.0, 20.0), vec2(400.0, 200.0));
        let size = vec2(100.0, 100.0);
        let fit = ViewOptions { fit: Fit::Whole, ..Default::default() }.image_rect(area, size);
        assert!(area.contains_rect(fit), "{fit:?}");
        let fill = ViewOptions { fit: Fit::Fill, ..Default::default() }.image_rect(area, size);
        assert!(fill.contains_rect(area), "{fill:?}");
        let actual = ViewOptions { fit: Fit::Actual, ..Default::default() }.image_rect(area, size);
        assert_eq!(actual.size(), size);
        for r in [fit, fill, actual] {
            assert_eq!(r.center(), area.center());
        }
        // a picture with no size draws nothing, and nothing divides by zero
        assert_eq!(ViewOptions::default().image_rect(area, Vec2::ZERO).size(), Vec2::ZERO);
    }
}
