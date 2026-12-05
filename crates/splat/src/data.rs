//! Per-splat properties as numbers, their histograms, and the colour adjustment the edit commands
//! apply: the data behind a splat data panel that shows each property's spread and selects splats
//! by value (`Shape::Range`).

use serde::{Deserialize, Serialize};
use weavecraft_splat_format::SH_C0;

use crate::scene::Object;

/// The most histogram bins.
pub const MAX_BINS: usize = 1024;

/// A property every splat has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Property {
    X,
    Y,
    Z,
    /// The largest of the three scales.
    Size,
    Opacity,
    Red,
    Green,
    Blue,
    /// The colour's luminance.
    Brightness,
}

impl Property {
    pub const ALL: [Property; 9] =
        [Property::X, Property::Y, Property::Z, Property::Size, Property::Opacity, Property::Red, Property::Green, Property::Blue, Property::Brightness];

    /// The English name (the app translates it).
    pub fn label(self) -> &'static str {
        match self {
            Property::X => "Position X",
            Property::Y => "Position Y",
            Property::Z => "Position Z",
            Property::Size => "Size",
            Property::Opacity => "Opacity",
            Property::Red => "Red",
            Property::Green => "Green",
            Property::Blue => "Blue",
            Property::Brightness => "Brightness",
        }
    }

    /// Splat `i`'s value of this property, if it has one.
    pub fn of(self, o: &Object, i: usize) -> Option<f32> {
        let c = &o.cloud;
        let v = match self {
            Property::X => c.pos.get(i)?[0],
            Property::Y => c.pos.get(i)?[1],
            Property::Z => c.pos.get(i)?[2],
            Property::Size => c.scale.get(i)?.iter().fold(0.0f32, |m, v| m.max(*v)),
            Property::Opacity => *c.opacity.get(i)?,
            Property::Red | Property::Green | Property::Blue | Property::Brightness => {
                c.dc.get(i)?;
                let rgb = c.base_color(i);
                match self {
                    Property::Red => rgb[0],
                    Property::Green => rgb[1],
                    Property::Blue => rgb[2],
                    _ => 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2],
                }
            }
        };
        v.is_finite().then_some(v)
    }
}

/// How one property is spread over an object's splats (hidden and locked ones left out).
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Histogram {
    pub min: f32,
    pub max: f32,
    pub counts: Vec<u32>,
}

impl Histogram {
    /// The value range bin `k` covers.
    pub fn range(&self, k: usize) -> (f32, f32) {
        let n = self.counts.len().max(1) as f32;
        let w = (self.max - self.min) / n;
        (self.min + w * k as f32, self.min + w * (k + 1) as f32)
    }
}

/// The histogram of `prop` over the live splats of `o`, in `bins` bins (1..=[`MAX_BINS`]).
pub fn histogram(o: &Object, prop: Property, bins: usize) -> Histogram {
    let bins = bins.clamp(1, MAX_BINS);
    let values: Vec<f32> = (0..o.len()).filter(|i| o.live(*i)).filter_map(|i| prop.of(o, i)).collect();
    let (min, max) = values.iter().fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
    if values.is_empty() {
        return Histogram { min: 0.0, max: 0.0, counts: vec![0; bins] };
    }
    let span = (max - min).max(f32::MIN_POSITIVE);
    let mut counts = vec![0u32; bins];
    for v in values {
        let k = (((v - min) / span) * bins as f32) as usize;
        if let Some(c) = counts.get_mut(k.min(bins - 1)) {
            *c = c.saturating_add(1);
        }
    }
    Histogram { min, max, counts }
}

/// A colour adjustment: brightness and saturation factors, a hue turn and a tint (a factor per
/// channel).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorAdjust {
    pub brightness: f32,
    pub saturation: f32,
    pub hue_deg: f32,
    pub tint: [f32; 3],
}

impl ColorAdjust {
    /// `rgb` adjusted: the hue turns about the grey axis, saturation scales the distance from
    /// grey, then brightness and the tint scale each channel.
    pub fn apply(&self, rgb: [f32; 3]) -> [f32; 3] {
        let y = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
        let d = [rgb[0] - y, rgb[1] - y, rgb[2] - y];
        // Rodrigues' rotation of the chroma about the (1,1,1) axis
        let (s, c) = self.hue_deg.to_radians().sin_cos();
        let k = 1.0 / 3f32.sqrt();
        let dot = (d[0] + d[1] + d[2]) * k;
        let cross = [k * (d[2] - d[1]), k * (d[0] - d[2]), k * (d[1] - d[0])];
        let turned: [f32; 3] = std::array::from_fn(|i| d[i] * c + cross[i] * s + k * dot * (1.0 - c));
        std::array::from_fn(|i| {
            let v = (y + turned[i] * self.saturation) * self.brightness * self.tint[i];
            if v.is_finite() { v.max(0.0) } else { 0.0 }
        })
    }

    /// Adjusts splat `i`'s colour in place: its base colour as above, its view-dependent part
    /// scaled with the brightness and tint.
    pub fn apply_to(&self, o: &mut Object, i: usize) {
        let rgb = o.cloud.base_color(i);
        let out = self.apply(rgb);
        if let Some(dc) = o.cloud.dc.get_mut(i) {
            *dc = std::array::from_fn(|k| ((out[k] - 0.5) / SH_C0).clamp(-1.0e3, 1.0e3));
        }
        let stride = o.cloud.sh_stride();
        if let Some(sh) = o.cloud.sh.get_mut(i * stride..(i + 1) * stride) {
            // coefficients are stored channel by channel
            let per = (stride / 3).max(1);
            for (k, v) in sh.iter_mut().enumerate() {
                *v *= self.brightness * self.tint.get(k / per).copied().unwrap_or(1.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::testing::grid;

    #[test]
    fn a_histogram_counts_every_live_splat_once() {
        let o = Object::new("g", grid(4));
        for p in Property::ALL {
            let h = histogram(&o, p, 8);
            assert_eq!(h.counts.iter().sum::<u32>(), 64, "{p:?}");
            assert!(h.min <= h.max);
        }
        let h = histogram(&o, Property::X, 4);
        assert_eq!(h.counts, vec![16, 16, 16, 16], "x runs 0..3 evenly");
        assert_eq!(h.range(0).0, 0.0);
        assert_eq!(histogram(&Object::new("e", Default::default()), Property::Opacity, 0).counts, vec![0]);
    }

    #[test]
    fn colour_adjustments_keep_grey_grey_and_turn_hue() {
        let grey = ColorAdjust { brightness: 1.0, saturation: 0.0, hue_deg: 120.0, tint: [1.0; 3] };
        let g = grey.apply([0.3, 0.6, 0.9]);
        assert!((g[0] - g[1]).abs() < 1e-5 && (g[1] - g[2]).abs() < 1e-5, "no saturation is grey");
        let turn = ColorAdjust { brightness: 1.0, saturation: 1.0, hue_deg: 120.0, tint: [1.0; 3] };
        let red = turn.apply([1.0, 0.0, 0.0]);
        assert!(red[1] > red[0] && red[1] > red[2], "a third of a turn takes red towards green: {red:?}");
        let none = ColorAdjust { brightness: 1.0, saturation: 1.0, hue_deg: 0.0, tint: [1.0; 3] };
        let same = none.apply([0.2, 0.4, 0.6]);
        assert!(same.iter().zip([0.2, 0.4, 0.6]).all(|(a, b)| (a - b).abs() < 1e-5));
        let bad = ColorAdjust { brightness: f32::NAN, ..none };
        assert_eq!(bad.apply([0.5; 3]), [0.0; 3]);
    }
}
