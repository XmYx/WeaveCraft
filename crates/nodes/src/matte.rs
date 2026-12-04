//! `track.matte_layers`: gathers up to four mattes into named layers. Each layer is its matte in
//! its own colour (the matte as alpha), and the `colour` output shows them together, one colour
//! per layer. The CLI writes the layers as one multi-layer EXR (`matte1.R`, `matte1.G`, …).

use std::sync::Arc;

use weavecraft_core::{Clock, DataKind as K, Workspace};

use crate::{Cx, Family, Image, NodeDef, Place, Processor, Setup, Value, input, set};

const fn place() -> Place {
    Place { family: Family::Track, workspace: Workspace::Track, clock: Clock::Render }
}

/// The node type the exporter looks for.
pub const KIND: &str = "track.matte_layers";
/// How many layers one node holds.
pub const LAYERS: usize = 4;
/// The layer names, as EXR layer names.
pub const NAMES: [&str; LAYERS] = ["matte1", "matte2", "matte3", "matte4"];
/// One colour per layer (linear RGB): red, green, blue, yellow.
pub const COLOURS: [[f32; 3]; LAYERS] = [[1.0, 0.1, 0.1], [0.1, 1.0, 0.1], [0.15, 0.3, 1.0], [1.0, 0.85, 0.1]];

pub(crate) fn defs(v: &mut Vec<NodeDef>) {
    v.push(
        NodeDef::new(KIND, "Matte Layers", place(), "Gathers up to four mattes into layers, one colour each, ready to export as one multi-layer EXR.", layers)
            .i("matte1", K::Texture)
            .i("matte2", K::Texture)
            .i("matte3", K::Texture)
            .i("matte4", K::Texture)
            .o("matte1", K::Texture)
            .o("matte2", K::Texture)
            .o("matte3", K::Texture)
            .o("matte4", K::Texture)
            .o("colour", K::Texture),
    );
}

/// How much of a pixel a matte covers: its luminance times its alpha.
pub fn matte_value(p: [f32; 4]) -> f32 {
    let l = 0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2];
    let v = l * p[3];
    if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }
}

/// `matte` as a layer: layer colour in RGB, the matte in alpha.
pub fn layer_image(matte: &Image, layer: usize) -> Image {
    let c = COLOURS.get(layer).copied().unwrap_or([1.0; 3]);
    let mut out = Image::new(matte.width, matte.height);
    for (d, s) in out.px.iter_mut().zip(&matte.px) {
        *d = [c[0], c[1], c[2], matte_value(*s)];
    }
    out
}

struct Layers;

fn layers(_: &Setup) -> Box<dyn Processor> {
    Box::new(Layers)
}

impl Processor for Layers {
    fn process(&mut self, _: &Cx, _: &[f64], i: &[&Value], o: &mut [Value]) {
        let mut made: Vec<Option<Image>> = Vec::with_capacity(LAYERS);
        for k in 0..LAYERS {
            made.push(input(i, k).texture().map(|m| layer_image(m, k)));
        }
        let Some((w, h)) = made.iter().flatten().next().map(|m| (m.width, m.height)) else { return };
        let mut colour = Image::filled(w, h, [0.0, 0.0, 0.0, 1.0]);
        for layer in made.iter().flatten().filter(|l| l.width == w && l.height == h) {
            for (d, s) in colour.px.iter_mut().zip(&layer.px) {
                for (dc, sc) in d.iter_mut().zip(s).take(3) {
                    *dc = (*dc + sc * s[3]).min(1.0);
                }
            }
        }
        for (k, m) in made.into_iter().enumerate() {
            if let Some(m) = m {
                set(o, k, Value::Texture(Arc::new(m)));
            }
        }
        set(o, LAYERS, Value::Texture(Arc::new(colour)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn white_left_half(w: u32, h: u32) -> Image {
        let mut m = Image::new(w, h);
        for (k, p) in m.px.iter_mut().enumerate() {
            *p = if (k as u32 % w) < w / 2 { [1.0; 4] } else { [0.0, 0.0, 0.0, 1.0] };
        }
        m
    }

    #[test]
    fn a_layer_is_its_colour_with_the_matte_in_alpha() {
        let l = layer_image(&white_left_half(8, 2), 1);
        assert_eq!(l.get(0, 0), [COLOURS[1][0], COLOURS[1][1], COLOURS[1][2], 1.0]);
        assert_eq!(l.get(7, 0)[3], 0.0);
    }

    #[test]
    fn the_colour_output_shows_one_colour_per_layer() {
        let mut n = layers(&Setup { sample_rate: 48_000.0, frame_rate: 60.0, seed: 0 });
        let a = Value::Texture(Arc::new(white_left_half(8, 2)));
        let mut right = white_left_half(8, 2);
        for row in right.px.chunks_mut(8) {
            row.reverse();
        }
        let b = Value::Texture(Arc::new(right));
        let mut o = vec![Value::None; 5];
        n.process(&Cx::at(0.0, 0.016, 0), &[], &[&a, &b, &Value::None, &Value::None], &mut o);
        let c = o[4].texture().map(|t| t.get(0, 0)).unwrap_or_default();
        let d = o[4].texture().map(|t| t.get(7, 0)).unwrap_or_default();
        assert!(c[0] > 0.9 && c[1] < 0.2, "{c:?}");
        assert!(d[1] > 0.9 && d[0] < 0.2, "{d:?}");
        assert!(o[2].texture().is_none(), "an unconnected layer stays empty");
    }

    #[test]
    fn hostile_pixels_are_zero_coverage() {
        assert_eq!(matte_value([f32::NAN, 1.0, 1.0, 1.0]), 0.0);
        assert_eq!(matte_value([9.0, 9.0, 9.0, 9.0]), 1.0);
    }
}
