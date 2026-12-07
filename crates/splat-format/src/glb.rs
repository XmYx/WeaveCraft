//! Binary glTF (`.glb`) with the ratified Khronos `KHR_gaussian_splatting` extension, the form game
//! engines and geospatial viewers read: one primitive in POINTS mode whose attributes are the
//! splats' position, rotation (x, y, z, w), linear scale, linear opacity and spherical-harmonic
//! coefficients, plus a `COLOR_0` fallback for viewers that only draw points. Written and read
//! from the extension's public specification; float32 attributes only.

use crate::{Cloud, FormatError, MAX_SPLATS, Result, le_u32, sh_rest, take};

const EXT: &str = "KHR_gaussian_splatting";
/// The largest JSON chunk read.
const MAX_JSON: usize = 16 << 20;

fn attr(name: &str) -> String {
    format!("{EXT}:{name}")
}

fn sh_name(degree: usize, coef: usize) -> String {
    attr(&format!("SH_DEGREE_{degree}_COEF_{coef}"))
}

/// sRGB-encoded 0..1 to linear (the fallback colour is linear).
fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

/// The bytes of `cloud` as a `.glb` file.
pub fn write_glb(cloud: &Cloud) -> Result<Vec<u8>> {
    let n = cloud.len();
    if n == 0 {
        return Err(FormatError::Unsupported("an empty scene"));
    }
    if n > MAX_SPLATS {
        return Err(FormatError::TooMany(n));
    }
    let rest = sh_rest(cloud.sh_degree);
    // every attribute: (name, components, values)
    let mut attrs: Vec<(String, usize, Vec<f32>)> = Vec::new();
    attrs.push(("POSITION".into(), 3, cloud.pos.iter().flatten().copied().collect()));
    attrs.push((attr("ROTATION"), 4, cloud.rot.iter().flat_map(|q| [q[1], q[2], q[3], q[0]]).collect()));
    attrs.push((attr("SCALE"), 3, cloud.scale.iter().flat_map(|s| s.map(f32::abs)).collect()));
    attrs.push((attr("OPACITY"), 1, cloud.opacity.iter().map(|a| a.clamp(0.0, 1.0)).collect()));
    attrs.push((sh_name(0, 0), 3, cloud.dc.iter().flatten().copied().collect()));
    for degree in 1..=usize::from(cloud.sh_degree.min(3)) {
        for coef in 0..(2 * degree + 1) {
            let j = degree * degree - 1 + coef;
            let values = (0..n).flat_map(|i| {
                let s = cloud.sh_of(i);
                [0, 1, 2].map(|c| s.get(c * rest + j).copied().unwrap_or(0.0))
            });
            attrs.push((sh_name(degree, coef), 3, values.collect()));
        }
    }
    let colour = (0..n).flat_map(|i| {
        let c = cloud.base_color(i).map(srgb_to_linear);
        [c[0], c[1], c[2], cloud.opacity.get(i).copied().unwrap_or(1.0).clamp(0.0, 1.0)]
    });
    attrs.push(("COLOR_0".into(), 4, colour.collect()));

    let mut bin: Vec<u8> = Vec::new();
    let mut views = Vec::new();
    let mut accessors = Vec::new();
    let mut attributes = Vec::new();
    for (k, (name, comps, values)) in attrs.iter().enumerate() {
        let offset = bin.len();
        for v in values {
            bin.extend_from_slice(&(if v.is_finite() { *v } else { 0.0 }).to_le_bytes());
        }
        views.push(format!(r#"{{"buffer":0,"byteOffset":{offset},"byteLength":{}}}"#, values.len() * 4));
        let ty = match comps {
            1 => "SCALAR",
            3 => "VEC3",
            _ => "VEC4",
        };
        let bounds = if name == "POSITION" {
            let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
            for p in &cloud.pos {
                for c in 0..3 {
                    lo[c] = lo[c].min(p[c]);
                    hi[c] = hi[c].max(p[c]);
                }
            }
            format!(r#","min":[{},{},{}],"max":[{},{},{}]"#, lo[0], lo[1], lo[2], hi[0], hi[1], hi[2])
        } else {
            String::new()
        };
        accessors.push(format!(r#"{{"bufferView":{k},"componentType":5126,"count":{n},"type":"{ty}"{bounds}}}"#));
        attributes.push(format!(r#""{name}":{k}"#));
    }
    let json = format!(
        r#"{{"asset":{{"version":"2.0","generator":"WeaveCraft"}},"extensionsUsed":["{EXT}"],"scene":0,"scenes":[{{"nodes":[0]}}],"nodes":[{{"mesh":0}}],"meshes":[{{"primitives":[{{"mode":0,"attributes":{{{}}},"extensions":{{"{EXT}":{{"kernel":"ellipse","colorSpace":"srgb_rec709_display"}}}}}}]}}],"buffers":[{{"byteLength":{}}}],"bufferViews":[{}],"accessors":[{}]}}"#,
        attributes.join(","),
        bin.len(),
        views.join(","),
        accessors.join(",")
    );
    let mut json = json.into_bytes();
    while json.len() % 4 != 0 {
        json.push(b' ');
    }
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    let total = 12 + 8 + json.len() + 8 + bin.len();
    let total = u32::try_from(total).map_err(|_| FormatError::Unsupported("a scene larger than 4 GB as glTF"))?;
    let mut out = Vec::with_capacity(total as usize);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&total.to_le_bytes());
    out.extend_from_slice(&(json.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&json);
    out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    out.extend_from_slice(b"BIN\0");
    out.extend_from_slice(&bin);
    Ok(out)
}

fn float_attr(doc: &serde_json::Value, bin: &[u8], index: u64, comps: usize, n: usize) -> Result<Vec<f32>> {
    let acc = doc["accessors"].get(index as usize).ok_or(FormatError::Damaged("a glTF accessor is missing"))?;
    if acc["componentType"].as_u64() != Some(5126) {
        return Err(FormatError::Unsupported("glTF splat attributes other than 32-bit floats"));
    }
    let want = match comps {
        1 => "SCALAR",
        3 => "VEC3",
        _ => "VEC4",
    };
    if acc["type"].as_str() != Some(want) || acc["count"].as_u64() != Some(n as u64) {
        return Err(FormatError::Damaged("a glTF accessor is not usable"));
    }
    let view_i = acc["bufferView"].as_u64().ok_or(FormatError::Unsupported("sparse glTF accessors"))?;
    let view = doc["bufferViews"].get(view_i as usize).ok_or(FormatError::Damaged("a glTF buffer view is missing"))?;
    if view["buffer"].as_u64().unwrap_or(0) != 0 || view.get("byteStride").and_then(serde_json::Value::as_u64).is_some_and(|s| s != (comps * 4) as u64) {
        return Err(FormatError::Unsupported("glTF splats in more than one buffer or interleaved"));
    }
    let start = (view["byteOffset"].as_u64().unwrap_or(0)).saturating_add(acc["byteOffset"].as_u64().unwrap_or(0));
    let start = usize::try_from(start).map_err(|_| FormatError::Damaged("a glTF offset"))?;
    let len = n.checked_mul(comps * 4).ok_or(FormatError::TooMany(n))?;
    let bytes = take(bin, start, len)?;
    Ok(bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
}

/// Reads the first `KHR_gaussian_splatting` primitive of a `.glb` file.
pub fn read_glb(bytes: &[u8]) -> Result<Cloud> {
    if !bytes.starts_with(b"glTF") || le_u32(bytes, 4)? != 2 {
        return Err(FormatError::NotSplats("not a binary glTF 2.0 file"));
    }
    let json_len = le_u32(bytes, 12)? as usize;
    if take(bytes, 16, 4)? != b"JSON" || json_len > MAX_JSON {
        return Err(FormatError::Damaged("the glTF JSON chunk"));
    }
    let doc: serde_json::Value = serde_json::from_slice(take(bytes, 20, json_len)?).map_err(|_| FormatError::Damaged("the glTF JSON"))?;
    let bin_at = 20 + json_len;
    let bin_len = le_u32(bytes, bin_at)? as usize;
    if take(bytes, bin_at + 4, 4)? != b"BIN\0" {
        return Err(FormatError::Damaged("the glTF has no binary chunk"));
    }
    let bin = take(bytes, bin_at + 8, bin_len)?;
    let prim = doc["meshes"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|m| m["primitives"].as_array().into_iter().flatten())
        .find(|p| p["extensions"].get(EXT).is_some())
        .ok_or(FormatError::NotSplats("the glTF has no Gaussian splats"))?;
    let at = |name: &str| prim["attributes"].get(name).and_then(serde_json::Value::as_u64);
    let pos_i = at("POSITION").ok_or(FormatError::Damaged("splats without positions"))?;
    let count = doc["accessors"].get(pos_i as usize).and_then(|a| a["count"].as_u64()).ok_or(FormatError::Damaged("splats without a count"))?;
    let n = usize::try_from(count).map_err(|_| FormatError::Damaged("the splat count"))?;
    if n > MAX_SPLATS {
        return Err(FormatError::TooMany(n));
    }
    let need = |name: &str, comps: usize| -> Result<Vec<f32>> {
        let i = at(name).ok_or(FormatError::Damaged("a required splat attribute is missing"))?;
        float_attr(&doc, bin, i, comps, n)
    };
    let pos = need("POSITION", 3)?;
    let rot = need(&attr("ROTATION"), 4)?;
    let scale = need(&attr("SCALE"), 3)?;
    let opacity = need(&attr("OPACITY"), 1)?;
    let dc = need(&sh_name(0, 0), 3)?;
    // the highest degree whose coefficients are all there
    let mut degree = 0u8;
    let mut bands: Vec<Vec<f32>> = Vec::new();
    'deg: for d in 1..=3usize {
        let mut these = Vec::new();
        for coef in 0..(2 * d + 1) {
            match at(&sh_name(d, coef)) {
                Some(i) => these.push(float_attr(&doc, bin, i, 3, n)?),
                None => break 'deg,
            }
        }
        bands.extend(these);
        degree = d as u8;
    }
    let mut cloud = Cloud::new(degree);
    let rest = sh_rest(degree);
    let mut sh = vec![0.0f32; 3 * rest];
    let v3 = |a: &[f32], i: usize| [0, 1, 2].map(|c| a.get(3 * i + c).copied().unwrap_or(0.0));
    for i in 0..n {
        for (j, band) in bands.iter().enumerate() {
            for c in 0..3 {
                if let Some(slot) = sh.get_mut(c * rest + j) {
                    *slot = band.get(3 * i + c).copied().unwrap_or(0.0);
                }
            }
        }
        let r = |k: usize| rot.get(4 * i + k).copied().unwrap_or(0.0);
        cloud.push(v3(&pos, i), v3(&scale, i), [r(3), r(0), r(1), r(2)], opacity.get(i).copied().unwrap_or(0.0), v3(&dc, i), &sh);
    }
    Ok(cloud)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cloud_round_trips_through_glb_with_its_view_dependent_colour() {
        let mut c = Cloud::new(2);
        for k in 0..5 {
            let f = k as f32;
            let sh: Vec<f32> = (0..24).map(|j| (j as f32 + f) * 0.01).collect();
            c.push([f, -f, 2.0 * f], [0.1, 0.2, 0.3], [0.5, 0.5, 0.5, 0.5], 0.25 + 0.1 * f, [0.3, -0.2, 0.1], &sh);
        }
        let bytes = write_glb(&c).unwrap();
        assert!(bytes.starts_with(b"glTF") && bytes.len() % 4 == 0);
        let back = crate::read(&bytes).unwrap();
        assert_eq!(back.sh_degree, 2);
        assert_eq!(back.len(), 5);
        for i in 0..5 {
            assert_eq!(back.pos[i], c.pos[i]);
            assert_eq!(back.rot[i], c.rot[i], "rotation order survives");
            assert!((back.opacity[i] - c.opacity[i]).abs() < 1e-6);
            assert_eq!(back.sh_of(i), c.sh_of(i));
        }
        assert!(write_glb(&Cloud::new(0)).is_err());
        let short = &bytes[..bytes.len() - 16];
        assert!(crate::read(short).is_err(), "a short file is an error");
    }
}
