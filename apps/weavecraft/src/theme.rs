//! WeaveCraft's look, from the Craft suite theme. At start the app reads the suite selection
//! (craft-theme-store: the theme and mode the user chose in any ArtCraft app) with WeaveCraft's
//! defaults behind it (`craft.artcraft`, dark, Compact), resolves both modes into tokens
//! (craft-theme) and maps them onto egui. Every colour the app paints comes from those tokens:
//! surfaces and text from `surface.*` and `text.*`, the selection and active workspace from
//! `accent.*`, and the clock colours on ports and wires from the categorical `data.series`,
//! moved to at least 3:1 against the panel (the suite's minimum for marks).

use craft_theme::{
    AppDefaults, AppId, Appearance, ComponentSet, Contrast, Mode, ModeChoice, Rgba, SUITE_DEFAULT, Size, TextSize, ThemeDef, ThemeId, ThemePair, Tokens,
    builtins, ensure_contrast, resolve,
};
use craft_theme_store::{Store, StoreOptions, SuiteDir};
use egui::{Color32, CornerRadius, Stroke, Visuals};
use weavecraft_core::Clock;

/// The app id the theme's `apps.<id>` section is read under.
pub const APP_ID: &str = "weavecraft";

/// The colours the app paints with, for one mode.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    /// Behind documents and canvases (`surface.canvas`).
    pub canvas: Color32,
    /// Panel bodies (`surface.panel`).
    pub panel: Color32,
    /// Fields, buttons and headers (`surface.raised`).
    pub raised: Color32,
    /// Grid gutters and tracks (`surface.sunken`).
    pub sunken: Color32,
    /// Menu bar, top bar and status bar (`surface.chrome`).
    pub chrome: Color32,
    /// 1 px separators (`line.divider`).
    pub line: Color32,
    pub text: Color32,
    pub weak: Color32,
    /// The active workspace and the selection (`accent.solid`).
    pub accent: Color32,
    /// The keyboard focus ring (`line.focus`).
    pub focus: Color32,
    /// Ports and wires by clock, in [`Clock::ALL`] order.
    pub clocks: [Color32; 6],
    /// Errors and marks on a node the engine cannot run (`status.bad`).
    pub bad: Color32,
    /// Cautions (`status.warn`).
    pub warn: Color32,
}

impl Palette {
    pub fn clock(&self, c: Clock) -> Color32 {
        let i = Clock::ALL.iter().position(|k| *k == c).unwrap_or(0);
        self.clocks.get(i).copied().unwrap_or(self.accent)
    }

    fn from_tokens(t: &Tokens) -> Self {
        let c = &t.color;
        let mark = |x: Rgba| c32(ensure_contrast(ensure_contrast(x, c.surface.panel, 3.0), c.surface.sunken, 3.0));
        let s = &c.data.series;
        Palette {
            canvas: c32(c.surface.canvas),
            panel: c32(c.surface.panel),
            raised: c32(c.surface.raised),
            sunken: c32(c.surface.sunken),
            chrome: c32(c.surface.chrome),
            line: c32(c.line.divider),
            text: c32(c.text.normal),
            weak: c32(c.text.muted),
            accent: c32(c.accent.solid),
            focus: c32(c.line.focus),
            clocks: [mark(s[0]), mark(s[1]), mark(s[2]), mark(s[3]), mark(s[4]), mark(c.text.faint)],
            bad: mark(c.status.bad.solid),
            warn: mark(c.status.warn.solid),
        }
    }
}

fn c32(c: Rgba) -> Color32 {
    let [r, g, b, a] = c.0;
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

struct Resolved {
    def: ThemeDef,
    tokens: Box<Tokens>,
    palette: Palette,
}

/// The suite theme as WeaveCraft shows it: both modes resolved, and the mode the selection asks
/// for at start.
pub struct Theme {
    dark: Option<Resolved>,
    light: Option<Resolved>,
    /// The selection asks for light mode.
    pub start_light: bool,
    /// The theme's name, for the status bar.
    pub name: String,
}

fn appearance(light: bool) -> Appearance {
    Appearance {
        mode: if light { Mode::Light } else { Mode::Dark },
        contrast: Contrast::Standard,
        size: Size::Compact,
        text_size: TextSize::default(),
        reduced_motion: false,
    }
}

fn resolved(def: Option<ThemeDef>, light: bool) -> Option<Resolved> {
    let def = def?;
    let app = AppId::parse(APP_ID).ok();
    let tokens = resolve(&def, appearance(light), app.as_ref()).tokens;
    let palette = Palette::from_tokens(&tokens);
    Some(Resolved { def, tokens: Box::new(tokens), palette })
}

fn builtin(id: &str) -> Option<ThemeDef> {
    let all = builtins();
    all.iter().find(|t| t.id.as_str() == id).or_else(|| all.iter().find(|t| t.id.as_str() == SUITE_DEFAULT)).or_else(|| all.first()).cloned()
}

impl Theme {
    /// The suite selection read from the shared theme folder, with WeaveCraft's defaults behind
    /// it. `isolated` (screenshots, tests) reads nothing from disk and shows the defaults;
    /// `pick` (`--theme`) overrides the theme for this run.
    pub fn load(isolated: bool, pick: Option<&str>) -> Theme {
        let dir = if isolated { SuiteDir::memory() } else { SuiteDir::resolve(false) };
        let mut store = Store::open(&dir, StoreOptions::new(concat!("weavecraft ", env!("CARGO_PKG_VERSION"))));
        if let Err(e) = store.load_selection() {
            log::warn!("suite theme selection unreadable, using the defaults: {e:?}");
        }
        let (mut dark, mut light, mut start_light) = (builtin(SUITE_DEFAULT), builtin(SUITE_DEFAULT), false);
        if let Ok(default) = ThemeId::parse(SUITE_DEFAULT) {
            let defaults = AppDefaults {
                theme: ThemePair::same(default),
                mode: ModeChoice::Dark,
                size: Size::Compact,
                sizes: Default::default(),
                set: ComponentSet::Creative,
            };
            let sel = store.accepted().suite.with_defaults(&defaults);
            dark = store.theme(&sel.theme.dark).or(dark);
            light = store.theme(&sel.theme.light).or(light);
            start_light = sel.mode == ModeChoice::Light;
        }
        if let Some(id) = pick {
            let def = ThemeId::parse(id).ok().and_then(|id| store.theme(&id)).or_else(|| builtin(id));
            (dark, light) = (def.clone(), def);
        }
        let name = dark.as_ref().map(|d| d.name.clone()).unwrap_or_default();
        Theme { dark: resolved(dark, false), light: resolved(light, true), start_light, name }
    }

    fn mode(&self, light: bool) -> Option<&Resolved> {
        if light { self.light.as_ref() } else { self.dark.as_ref() }
    }

    /// The theme definition shown in a mode (handed to the framework's components).
    pub fn def(&self, light: bool) -> Option<&ThemeDef> {
        self.mode(light).map(|r| &r.def)
    }

    pub fn palette(&self, light: bool) -> Palette {
        self.mode(light).map(|r| r.palette).unwrap_or_else(|| fallback(light))
    }

    /// Sets egui's visuals and spacing from the tokens of `light` or dark mode.
    pub fn apply(&self, ctx: &egui::Context, light: bool) {
        match self.mode(light) {
            Some(r) => {
                ctx.set_visuals(visuals(&r.tokens, &r.palette, light));
                ctx.all_styles_mut(|s| spacing(s, &r.tokens));
            }
            None => ctx.set_visuals(if light { Visuals::light() } else { Visuals::dark() }),
        }
    }
}

/// egui's own colours, only when no suite theme resolved at all (a build defect craft-theme's
/// tests catch).
fn fallback(light: bool) -> Palette {
    let v = if light { Visuals::light() } else { Visuals::dark() };
    let accent = v.selection.stroke.color;
    Palette {
        canvas: v.extreme_bg_color,
        panel: v.panel_fill,
        raised: v.faint_bg_color,
        sunken: v.extreme_bg_color,
        chrome: v.panel_fill,
        line: v.widgets.noninteractive.bg_stroke.color,
        text: v.text_color(),
        weak: v.text_color(),
        accent,
        focus: accent,
        clocks: [accent; 6],
        bad: v.error_fg_color,
        warn: v.warn_fg_color,
    }
}

fn radius(r: f32) -> CornerRadius {
    CornerRadius::same(if r.is_finite() { r.clamp(0.0, 32.0).round() as u8 } else { 3 })
}

fn visuals(t: &Tokens, p: &Palette, light: bool) -> Visuals {
    let c = &t.color;
    let mut v = if light { Visuals::light() } else { Visuals::dark() };
    v.panel_fill = p.panel;
    v.window_fill = p.raised;
    v.window_stroke = Stroke::new(1.0, c32(c.line.border));
    v.extreme_bg_color = p.sunken;
    v.text_edit_bg_color = Some(p.sunken);
    v.faint_bg_color = c32(c.state.stripe);
    v.code_bg_color = p.sunken;
    v.override_text_color = Some(p.text);
    v.weak_text_color = Some(p.weak);
    v.selection.bg_fill = c32(c.accent.strong);
    v.selection.stroke = Stroke::new(1.0, c32(c.text.on_strong));
    v.hyperlink_color = c32(c.accent.text);
    v.warn_fg_color = c32(c.status.warn.fg);
    v.error_fg_color = c32(c.status.bad.fg);
    let r = radius(t.shape.radius.control);
    for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.corner_radius = r;
        w.expansion = 0.0;
        w.fg_stroke = Stroke::new(1.0, p.text);
    }
    let edge = Stroke::new(1.0, c32(c.line.control_edge));
    v.widgets.noninteractive.bg_fill = p.panel;
    v.widgets.noninteractive.weak_bg_fill = p.panel;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.line);
    v.widgets.inactive.bg_fill = c32(c.state.pressed);
    v.widgets.inactive.weak_bg_fill = c32(c.surface.control);
    v.widgets.inactive.bg_stroke = edge;
    v.widgets.hovered.bg_fill = c32(c.state.hover);
    v.widgets.hovered.weak_bg_fill = c32(c.state.hover);
    v.widgets.hovered.bg_stroke = edge;
    v.widgets.active.bg_fill = c32(c.state.pressed);
    v.widgets.active.weak_bg_fill = c32(c.state.pressed);
    v.widgets.active.bg_stroke = Stroke::new(1.0, p.accent);
    v.widgets.open.bg_fill = c32(c.state.pressed);
    v.widgets.open.weak_bg_fill = c32(c.state.selected);
    v.widgets.open.bg_stroke = edge;
    v.window_corner_radius = radius(t.shape.radius.window);
    v.menu_corner_radius = radius(t.shape.radius.surface);
    let shadow = egui::Shadow { offset: [0, 4], blur: 16, spread: 0, color: c32(c.surface.shadow) };
    v.popup_shadow = shadow;
    v.window_shadow = shadow;
    v.striped = false;
    v
}

fn spacing(s: &mut egui::Style, t: &Tokens) {
    let fin = |v: f32, d: f32, lo: f32, hi: f32| if v.is_finite() { v.clamp(lo, hi) } else { d };
    let gap = &t.space.gap;
    s.spacing.item_spacing = egui::vec2(fin(gap.inline, 6.0, 2.0, 12.0), fin(gap.row, 4.0, 2.0, 10.0));
    s.spacing.button_padding = egui::vec2(fin(t.space.pad.control, 6.0, 2.0, 12.0), 2.0);
    s.spacing.interact_size = egui::vec2(36.0, fin(t.size.control.md, 22.0, 16.0, 32.0));
    s.spacing.menu_margin = egui::Margin::same(4);
    use egui::{FontFamily::Proportional, FontId, TextStyle};
    let ty = &t.typography;
    let size = |v: f32, d: f32| fin(v, d, 11.0, 24.0);
    s.text_styles.insert(TextStyle::Body, FontId::new(size(ty.body.size, 12.0), Proportional));
    s.text_styles.insert(TextStyle::Button, FontId::new(size(ty.label.size, 12.0), Proportional));
    s.text_styles.insert(TextStyle::Small, FontId::new(size(ty.caption.size, 11.0), Proportional));
    s.text_styles.insert(TextStyle::Heading, FontId::new(size(ty.title.size, 15.0), Proportional));
    s.text_styles.insert(TextStyle::Monospace, FontId::new(size(ty.mono.size, 12.0), egui::FontFamily::Monospace));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contrast(a: Color32, b: Color32) -> f64 {
        craft_theme::contrast_ratio(Rgba([a.r(), a.g(), a.b(), 255]), Rgba([b.r(), b.g(), b.b(), 255]))
    }

    #[test]
    fn the_default_is_the_suite_theme_in_dark_mode() {
        let t = Theme::load(true, None);
        assert_eq!(t.def(false).map(|d| d.id.as_str().to_string()), Some(SUITE_DEFAULT.to_string()));
        assert!(!t.start_light);
        assert_ne!(t.palette(false), t.palette(true), "dark and light differ");
    }

    #[test]
    fn text_and_clock_marks_read_in_both_modes() {
        let t = Theme::load(true, None);
        for light in [false, true] {
            let p = t.palette(light);
            assert!(contrast(p.text, p.panel) >= 4.5, "text on panel, light={light}");
            for c in p.clocks {
                assert!(contrast(c, p.panel) >= 2.99, "clock mark on panel, light={light}");
            }
        }
    }

    #[test]
    fn an_unknown_theme_falls_back_to_the_suite_default() {
        let t = Theme::load(true, Some("no.such.theme"));
        assert_eq!(t.def(false).map(|d| d.id.as_str().to_string()), Some(SUITE_DEFAULT.to_string()));
    }
}
