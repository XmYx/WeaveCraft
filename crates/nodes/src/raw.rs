//! Camera raw pictures (DNG and the camera makers' formats craft-raw reads) developed into a
//! linear-light texture: the sensor samples are demosaiced (or binned, for a picture larger than
//! a texture can be), balanced to the white the camera recorded, taken through the camera's own
//! colour matrix and put on sRGB primaries. No tone curve, sharpening or noise reduction: this is
//! the scene-linear picture for the graph to grade.

use craft_develop::raster::Rgb32f;
use craft_develop::sensor::{Method, RawDevelopExt, color};
use craft_raw::{Limits, Orientation};

use crate::value::{Image, MAX_TEXTURE_SIDE};

/// The most sensor samples one raw file may declare (a 100-megapixel sensor fits).
pub const MAX_SAMPLES: usize = 1 << 27;
/// The file extensions read as camera raw.
pub const EXT: [&str; 19] =
    ["dng", "arw", "cr2", "cr3", "crw", "nef", "nrw", "raf", "orf", "rw2", "pef", "srw", "erf", "mef", "mrw", "3fr", "fff", "dcr", "kdc"];

/// Linear Rec.2020 to linear Rec.709 (sRGB primaries), D65 (ITU-R BT.2087).
const TO_709: [[f64; 3]; 3] = [[1.6605, -0.5876, -0.0728], [-0.1246, 1.1329, -0.0083], [-0.0182, -0.1006, 1.1187]];

/// Whether `ext` (without the dot, any case) names a camera raw file.
pub fn is_raw_ext(ext: &str) -> bool {
    EXT.contains(&ext.to_ascii_lowercase().as_str())
}

/// Develops one camera raw file's bytes into a linear-light texture, upright.
pub fn from_bytes(bytes: &[u8]) -> Result<Image, String> {
    develop(bytes, MAX_TEXTURE_SIDE as usize)
}

fn develop(bytes: &[u8], side: usize) -> Result<Image, String> {
    let side = side.clamp(1, MAX_TEXTURE_SIDE as usize);
    let mut limits = Limits::default();
    limits.max_samples = MAX_SAMPLES;
    let raw = craft_raw::decode_with(bytes, &limits).map_err(|e| e.to_string())?;
    raw.validate().map_err(|e| e.to_string())?;
    let crop = raw.develop_crop(raw.active_area.width, raw.active_area.height);
    let k = crop.width.max(crop.height).max(1).div_ceil(side);
    let camera = if k <= 1 {
        raw.develop(Method::Ppg).map_err(|e| e.to_string())?
    } else {
        // too large for a texture: average blocks of the mosaic instead of demosaicing and shrinking
        let block = (k..k.saturating_add(6)).find(|&c| raw.can_bin(c));
        match block.map(|c| raw.develop_binned(c, 1.0)) {
            Some(Ok(Some(img))) => img,
            Some(Err(e)) => return Err(e.to_string()),
            _ => raw.develop(Method::Bilinear).map_err(|e| e.to_string())?,
        }
    };
    let camera = shrunk(camera, side);
    if camera.width == 0 || camera.height == 0 || camera.data.len() != camera.width * camera.height {
        return Err("the developed picture is empty".into());
    }
    let t = color::camera_transform(&raw, color::as_shot_white_xy(&raw));
    let gain = if t.baseline_exposure.is_finite() { 2f64.powf(t.baseline_exposure.clamp(-4.0, 4.0)) } else { 1.0 };
    let px: Vec<[f32; 4]> = camera
        .data
        .iter()
        .map(|c| {
            // a clipped channel stays at white after balancing, so highlights come out neutral
            let b: [f64; 3] = std::array::from_fn(|i| {
                let v = f64::from(c[i]) * f64::from(t.wb[i]);
                if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }
            });
            let wide = t.matrix.apply(b);
            let out: [f32; 3] = std::array::from_fn(|i| {
                let v = (TO_709[i][0] * wide[0] + TO_709[i][1] * wide[1] + TO_709[i][2] * wide[2]) * gain;
                if v.is_finite() { v.clamp(0.0, 64.0) as f32 } else { 0.0 }
            });
            [out[0], out[1], out[2], 1.0]
        })
        .collect();
    upright(camera.width, camera.height, &px, raw.orientation)
}

/// `img` reduced by whole blocks until neither side is over `side`.
fn shrunk(img: Rgb32f, side: usize) -> Rgb32f {
    let k = img.width.max(img.height).div_ceil(side.max(1));
    if k <= 1 || img.data.len() != img.width * img.height {
        return img;
    }
    let (w, h) = ((img.width / k).max(1), (img.height / k).max(1));
    let mut data = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let (mut sum, mut n) = ([0.0f32; 3], 0.0f32);
            for sy in (y * k)..((y + 1) * k).min(img.height) {
                for sx in (x * k)..((x + 1) * k).min(img.width) {
                    if let Some(p) = img.data.get(sy * img.width + sx) {
                        sum = [sum[0] + p[0], sum[1] + p[1], sum[2] + p[2]];
                        n += 1.0;
                    }
                }
            }
            data.push(sum.map(|v| v / n.max(1.0)));
        }
    }
    Rgb32f { width: w, height: h, data }
}

/// The picture turned the way the camera was held.
fn upright(w: usize, h: usize, px: &[[f32; 4]], o: Orientation) -> Result<Image, String> {
    let turned = matches!(o, Orientation::Transpose | Orientation::Rotate90 | Orientation::Transverse | Orientation::Rotate270);
    let (ow, oh) = if turned { (h, w) } else { (w, h) };
    let limit = MAX_TEXTURE_SIDE as usize;
    if w == 0 || h == 0 || ow > limit || oh > limit || px.len() != w * h {
        return Err(format!("{ow}×{oh} is not a size a texture can be ({MAX_TEXTURE_SIDE} a side at most)"));
    }
    let mut out = Image::new(ow as u32, oh as u32);
    for y in 0..oh {
        for x in 0..ow {
            let (sx, sy) = match o {
                Orientation::Normal => (x, y),
                Orientation::FlipH => (w - 1 - x, y),
                Orientation::Rotate180 => (w - 1 - x, h - 1 - y),
                Orientation::FlipV => (x, h - 1 - y),
                Orientation::Transpose => (y, x),
                Orientation::Rotate90 => (y, h - 1 - x),
                Orientation::Transverse => (w - 1 - y, h - 1 - x),
                Orientation::Rotate270 => (w - 1 - y, x),
            };
            if let (Some(d), Some(s)) = (out.px.get_mut(y * ow + x), px.get(sy * w + sx)) {
                *d = *s;
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use craft_raw::{BlackLevel, Cfa, ColorData, DngWriteOptions, OpcodeLists, RawData, RawFormat, RawImage, RawNotices, Rect, write_dng};

    /// A DNG of a Bayer sensor: the left half lit red, the right half lit evenly.
    pub(crate) fn test_dng(w: usize, h: usize) -> Vec<u8> {
        let cfa = Cfa::bayer("RGGB").unwrap();
        let data: Vec<u16> = (0..w * h)
            .map(|i| {
                let (x, y) = (i % w, i / w);
                let c = cfa.color_at(x, y);
                if x < w / 2 { if c == 0 { 12000 } else { 600 } } else { 8000 }
            })
            .collect();
        let full = Rect::new(0, 0, w, h);
        let raw = RawImage {
            format: RawFormat::Dng,
            width: w,
            height: h,
            cpp: 1,
            data: RawData::U16(data),
            cfa: Some(cfa),
            bits: 14,
            black: BlackLevel::uniform(0.0),
            white: vec![16383.0],
            active_area: full,
            crop: full,
            orientation: Orientation::Normal,
            color: ColorData::default(),
            wb_multipliers: None,
            linearized: false,
            linearization_table: None,
            pixel_aspect: 1.0,
            opcodes: OpcodeLists::default(),
            camera: Default::default(),
            cinema: Default::default(),
            lens_metadata: Default::default(),
            level_sources: Default::default(),
            notices: RawNotices::default(),
        };
        write_dng(&raw, &DngWriteOptions::default()).unwrap()
    }

    #[test]
    fn a_raw_file_develops_to_a_picture_with_the_sensors_colours_in_place() {
        let img = from_bytes(&test_dng(64, 48)).unwrap();
        assert!(img.width > 32 && img.width <= 64 && img.height > 24 && img.height <= 48);
        let at = |fx: f32, fy: f32| img.px[(fy * img.height as f32) as usize * img.width as usize + (fx * img.width as f32) as usize];
        let (red, grey) = (at(0.25, 0.5), at(0.75, 0.5));
        assert!(red[0] > red[1] * 2.0 && red[0] > red[2] * 2.0, "the red half is red: {red:?}");
        let (lo, hi) = (grey[0].min(grey[1]).min(grey[2]), grey[0].max(grey[1]).max(grey[2]));
        assert!(lo > 0.05 && hi < lo * 1.5, "the even half has no strong cast: {grey:?}");
        assert!(img.px.iter().all(|p| p.iter().all(|v| v.is_finite() && *v >= 0.0)));
    }

    #[test]
    fn a_picture_larger_than_the_limit_is_reduced_and_keeps_its_shape() {
        let img = develop(&test_dng(96, 64), 24).unwrap();
        assert!(img.width <= 24 && img.height <= 24 && img.width > img.height);
        let left = img.px[(img.height as usize / 2) * img.width as usize + img.width as usize / 5];
        assert!(left[0] > left[2] * 2.0, "still red on the left: {left:?}");
    }

    #[test]
    fn a_picture_shot_on_its_side_is_turned_upright() {
        // two wide, one high: left pixel marked
        let px = [[1.0, 0.0, 0.0, 1.0], [0.0, 0.0, 1.0, 1.0]];
        let cw = upright(2, 1, &px, Orientation::Rotate90).unwrap();
        assert_eq!((cw.width, cw.height), (1, 2));
        assert_eq!(cw.px[0][0], 1.0, "the left edge is at the top after a clockwise turn");
        let ccw = upright(2, 1, &px, Orientation::Rotate270).unwrap();
        assert_eq!((ccw.width, ccw.height), (1, 2));
        assert_eq!(ccw.px[1][0], 1.0, "and at the bottom after the other turn");
        let flipped = upright(2, 1, &px, Orientation::FlipH).unwrap();
        assert_eq!(flipped.px[1][0], 1.0);
    }

    #[test]
    fn broken_raw_files_are_errors_not_crashes() {
        let good = test_dng(32, 32);
        assert!(from_bytes(&[]).is_err());
        assert!(from_bytes(b"not a camera raw file at all").is_err());
        for cut in [8, 64, good.len() / 3, good.len() / 2, good.len() - 7] {
            let _ = from_bytes(&good[..cut.min(good.len())]);
        }
        // every byte of the header damaged in turn: an error or a picture, never a panic
        for i in (0..good.len().min(400)).step_by(3) {
            let mut bad = good.clone();
            bad[i] ^= 0xff;
            if let Ok(img) = from_bytes(&bad) {
                assert!(img.width <= MAX_TEXTURE_SIDE && img.height <= MAX_TEXTURE_SIDE);
            }
        }
    }
}
