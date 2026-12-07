//! Interface language: lookups through `craft-i18n` over the optional craft-i18n catalogs that
//! `build.rs` embeds (`CRAFT_I18N_DIR`). The English source text is the key; every user-visible
//! string goes through [`tl!`] (or [`tlf!`] for `{name}` placeholders). Unset: English only.

use std::cell::Cell;
use std::sync::LazyLock;

include!(concat!(env!("OUT_DIR"), "/craft_i18n.rs"));

/// Languages WeaveCraft offers once it has their catalogs (left-to-right scripts first).
pub const LANGUAGES: &[&str] = &["de", "es", "fr", "it", "ja", "ko", "pt-br", "zh-hans"];

pub static I18N: LazyLock<craft_i18n::I18n> = LazyLock::new(|| {
    let (i18n, problems) = craft_i18n::I18n::new(CRAFT_I18N, LANGUAGES);
    for p in &problems {
        log::warn!("translation catalog: {p}");
    }
    i18n
});

thread_local! {
    pub static CURRENT: Cell<craft_i18n::Lang> = const { Cell::new(craft_i18n::Lang::EN) };
}

pub fn current() -> craft_i18n::Lang {
    CURRENT.get()
}

/// Translate a source text.
#[macro_export]
macro_rules! tl {
    ($s:expr) => {
        $crate::i18n::I18N.t($crate::i18n::current(), $s)
    };
}

/// Translate a source text with `{name}` placeholders: `tlf!("{name} workspace", name = n)`.
#[macro_export]
macro_rules! tlf {
    ($s:expr $(, $k:ident = $v:expr)* $(,)?) => {
        craft_i18n::fmt($crate::tl!($s), &[$((stringify!($k), &$v.to_string())),*])
    };
}

// The generated table names `EmbeddedFace` unqualified (it is empty unless the build embeds craft-fonts).
use craft_fonts_build::EmbeddedFace;
pub static CRAFT_FONTS: &[EmbeddedFace] = include!(concat!(env!("OUT_DIR"), "/craft_fonts.rs"));

/// The craft-fonts faces the build embedded, with the suite's interface face (Inter, as every
/// ArtCraft app) leading the proportional stack; egui's own faces stay behind for other scripts.
pub fn install_fonts(ctx: &egui::Context) {
    install_text_faces();
    if CRAFT_FONTS.is_empty() {
        return;
    }
    let mut fonts = egui::FontDefinitions::default();
    for face in CRAFT_FONTS {
        let name = face.name();
        let mut data = egui::FontData::from_static(face.bytes);
        data.index = face.index;
        fonts.font_data.insert(name.clone(), std::sync::Arc::new(data));
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            fonts.families.entry(family).or_default().push(name.clone());
        }
        if face.family == "Inter" && face.style == "Regular" {
            let list = fonts.families.entry(egui::FontFamily::Proportional).or_default();
            list.retain(|n| *n != name);
            list.insert(0, name.clone());
        }
    }
    ctx.set_fonts(fonts);
}

/// Hands the embedded faces to the Text node, the interface face first so it is the default.
fn install_text_faces() {
    let mut faces: Vec<weavecraft_nodes::text::Face> = CRAFT_FONTS
        .iter()
        .map(|f| weavecraft_nodes::text::Face { name: f.name(), bytes: std::sync::Arc::new(std::borrow::Cow::Borrowed(f.bytes)), index: f.index })
        .collect();
    if let Some(k) = CRAFT_FONTS.iter().position(|f| f.family == "Inter" && f.style == "Regular") {
        faces.swap(0, k);
    }
    weavecraft_nodes::text::install_faces(faces);
}
