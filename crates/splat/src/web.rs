//! A standalone web viewer: one HTML file with the scene inside it and a small WebGL 2 viewer
//! (orbit, pan and zoom with the mouse, a turntable, and a tour through the scene's camera
//! poses). Nothing is fetched, so the page works from disk or any static host.
//!
//! The splats are ordered by how much they matter (opacity times size) and cut into three levels
//! of detail: the page draws the first level as soon as it is decoded and adds the next two as it
//! goes, so a large scene appears at once and sharpens. Each splat is 32 bytes: centre and
//! scale as floats, orientation as four bytes, colour and opacity as four bytes. Spherical
//! harmonics are left out (the page shows each splat's base colour).
//!
//! For web delivery the levels can also be files beside the page ([`export_streamed`]): the
//! page fetches them coarse to fine, so the first picture comes after the smallest file. The
//! same page and files go into one zip with [`export_zip`]. Those forms need a web server (a
//! browser does not fetch files next to a page opened from disk); the single-file form does not.
//!
//! The viewer script in `web/viewer.html` is an export template, original to this project, not
//! part of the app's interface; it is written to match the app's orbit view and the reference
//! renderer's splatting maths.

use crate::SplatError;
use crate::math;
use crate::scene::Scene;

const TEMPLATE: &str = include_str!("web/viewer.html");

/// Splats per level of detail, as fractions of the total (cumulative).
const LEVELS: [f32; 3] = [0.15, 0.6, 1.0];

#[derive(Clone, Debug, PartialEq)]
pub struct WebOptions {
    pub title: String,
    /// The most splats put in the page (the least important are left out).
    pub max_splats: usize,
    /// Start with the turntable running.
    pub turntable: bool,
}

impl Default for WebOptions {
    fn default() -> Self {
        WebOptions { title: "Splat scene".to_string(), max_splats: 1_000_000, turntable: true }
    }
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(c.get(1).copied().unwrap_or(0)) << 8) | u32::from(c.get(2).copied().unwrap_or(0));
        for k in 0..4 {
            if k <= c.len() {
                out.push(char::from(B64[((n >> (18 - 6 * k)) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn escape_html(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect::<String>().replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The JSON as text safe to put inside a script element.
fn json_for_script(v: &serde_json::Value) -> String {
    v.to_string().replace('<', "\\u003c").replace('>', "\\u003e").replace('&', "\\u0026").replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029")
}

/// The page for the drawn splats of `scene`, every level inside it.
pub fn export_html(scene: &Scene, o: &WebOptions) -> Result<String, SplatError> {
    let (mut data, levels) = payload(scene, o)?;
    data["chunks"] = serde_json::json!(levels.iter().map(|b| base64(b)).collect::<Vec<_>>());
    page(o, &data)
}

/// The page with its levels as files named `files` (relative to the page).
/// Files written beside the page: (file name, bytes).
type Files = Vec<(String, Vec<u8>)>;

fn streamed_page(scene: &Scene, o: &WebOptions, stem: &str) -> Result<(String, Files), SplatError> {
    let (mut data, levels) = payload(scene, o)?;
    let files: Vec<(String, Vec<u8>)> = levels.into_iter().enumerate().map(|(k, b)| (format!("{stem}.lod{k}.bin"), b)).collect();
    data["files"] = serde_json::json!(files.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>());
    Ok((page(o, &data)?, files))
}

/// A safe file-name stem for the level files.
fn stem_of(path: &std::path::Path) -> String {
    let raw = path.file_stem().and_then(|s| s.to_str()).unwrap_or("scene");
    let clean: String = raw.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).take(64).collect();
    if clean.is_empty() { "scene".into() } else { clean }
}

/// Writes the page to `path` and its levels of detail beside it (`<name>.lod0.bin`, …, coarse to
/// fine); returns every file written. Serve the folder from a web server.
pub fn export_streamed(scene: &Scene, o: &WebOptions, path: &std::path::Path) -> Result<Vec<std::path::PathBuf>, SplatError> {
    let (html, files) = streamed_page(scene, o, &stem_of(path))?;
    let mut written = Vec::new();
    for (name, bytes) in &files {
        let p = path.with_file_name(name);
        craft_atomic::atomic_write(&p, bytes).map_err(|e| SplatError::Io(format!("{}: {e}", p.display())))?;
        written.push(p);
    }
    craft_atomic::atomic_write(path, html.as_bytes()).map_err(|e| SplatError::Io(format!("{}: {e}", path.display())))?;
    written.push(path.to_path_buf());
    Ok(written)
}

/// Writes one zip holding `index.html` and its level files; returns its size in bytes.
pub fn export_zip(scene: &Scene, o: &WebOptions, path: &std::path::Path) -> Result<usize, SplatError> {
    let (html, files) = streamed_page(scene, o, "scene")?;
    let mut zip = craft_zip::Writer::new();
    let io = |e: craft_zip::Error| SplatError::Io(e.to_string());
    zip.add("index.html", html.as_bytes(), craft_zip::Compression::Deflated).map_err(io)?;
    for (name, bytes) in &files {
        zip.add(name, bytes, craft_zip::Compression::Deflated).map_err(io)?;
    }
    let bytes = zip.finish().map_err(io)?;
    craft_atomic::atomic_write(path, &bytes).map_err(|e| SplatError::Io(format!("{}: {e}", path.display())))?;
    Ok(bytes.len())
}

fn page(o: &WebOptions, data: &serde_json::Value) -> Result<String, SplatError> {
    // the text put in is never searched again for the other marker
    let (head, rest) = TEMPLATE.split_once("__TITLE__").ok_or(SplatError::Invalid("the page template is damaged"))?;
    let (middle, tail) = rest.split_once("__DATA__").ok_or(SplatError::Invalid("the page template is damaged"))?;
    Ok(format!("{head}{}{middle}{}{tail}", escape_html(&o.title), json_for_script(data)))
}

/// The page's data (without the levels) and the levels' bytes, most important splats first.
fn payload(scene: &Scene, o: &WebOptions) -> Result<(serde_json::Value, Vec<Vec<u8>>), SplatError> {
    let mut order: Vec<(f32, usize, usize)> = Vec::new();
    for (oi, obj) in scene.objects.iter().enumerate().filter(|(_, obj)| obj.visible) {
        for i in obj.shown() {
            let (Some(s), Some(a)) = (obj.cloud.scale.get(i), obj.cloud.opacity.get(i)) else { continue };
            let size = (s[0] * s[1] * s[2]).abs().cbrt();
            order.push((a * size, oi, i));
        }
    }
    if order.is_empty() {
        return Err(SplatError::Invalid("there are no splats to export"));
    }
    order.sort_by(|a, b| b.0.total_cmp(&a.0));
    order.truncate(o.max_splats.clamp(1, 4_000_000));
    let total = order.len();
    let mut cuts: Vec<usize> = LEVELS.iter().map(|f| ((total as f32 * f).ceil() as usize).clamp(1, total)).collect();
    cuts.dedup();
    let mut chunks = Vec::new();
    let mut counts = Vec::new();
    let mut start = 0;
    for end in cuts {
        let mut bytes = Vec::with_capacity((end - start) * 32);
        for &(_, oi, i) in order.get(start..end).unwrap_or(&[]) {
            let Ok(obj) = scene.object(oi) else { continue };
            let (Some(p), Some(s), Some(q), Some(a)) = (obj.cloud.pos.get(i), obj.cloud.scale.get(i), obj.cloud.rot.get(i), obj.cloud.opacity.get(i)) else {
                continue;
            };
            p.iter().chain(s.iter()).for_each(|v| bytes.extend_from_slice(&v.to_le_bytes()));
            bytes.extend(q.iter().map(|v| (v * 127.5 + 127.5).round().clamp(0.0, 255.0) as u8));
            let c = obj.cloud.base_color(i);
            bytes.extend(c.iter().map(|v| (v * 255.0).round().clamp(0.0, 255.0) as u8));
            bytes.push((a * 255.0).round().clamp(0.0, 255.0) as u8);
        }
        counts.push(bytes.len() / 32);
        chunks.push(bytes);
        start = end;
    }
    let bounds = scene.bounds();
    let view = crate::view::frame(bounds, 50.0);
    let data = serde_json::json!({
        "count": counts.iter().sum::<usize>(),
        "lods": counts,
        "view": {"orbit": view.orbit, "tilt": view.tilt, "target": view.target, "distance": view.distance, "fov": view.fov_deg},
        "annotations": scene.annotations.iter().map(|a| serde_json::json!({"pos": a.pos, "text": a.text})).collect::<Vec<_>>(),
        "cameras": scene.cameras.iter().map(|c| serde_json::json!({"name": c.name, "pos": math::fin3(c.pos)})).collect::<Vec<_>>(),
        "turntable": o.turntable,
        "bg": 0.08,
    });
    Ok((data, chunks))
}

/// Writes the page to `path`; returns its size in bytes.
pub fn export(scene: &Scene, o: &WebOptions, path: &std::path::Path) -> Result<usize, SplatError> {
    let html = export_html(scene, o)?;
    std::fs::write(path, &html).map_err(|e| SplatError::Io(format!("{}: {e}", path.display())))?;
    Ok(html.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{Annotation, testing::grid};

    fn unb64(s: &str) -> Vec<u8> {
        let val = |c: u8| B64.iter().position(|b| *b == c).unwrap_or(0) as u32;
        s.as_bytes()
            .chunks(4)
            .flat_map(|q| {
                let n = (val(q[0]) << 18) | (val(q[1]) << 12) | (val(q[2]) << 6) | val(q[3]);
                let keep = 3 - q.iter().filter(|c| **c == b'=').count();
                [(n >> 16) as u8, (n >> 8) as u8, n as u8].into_iter().take(keep).collect::<Vec<_>>()
            })
            .collect()
    }

    fn data_of(html: &str) -> serde_json::Value {
        let start = html.find("id=\"scene\">").unwrap() + "id=\"scene\">".len();
        let end = html[start..].find("</script>").unwrap() + start;
        serde_json::from_str(&html[start..end]).unwrap()
    }

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(unb64(&base64(&(0..=255).collect::<Vec<u8>>())), (0..=255).collect::<Vec<u8>>());
    }

    #[test]
    fn the_page_holds_every_splat_in_three_levels_most_important_first() {
        let mut scene = Scene::from_cloud("g", grid(10));
        scene.annotations.push(Annotation { pos: [1.0, 2.0, 3.0], text: "</script><b>x".into() });
        let html = export_html(&scene, &WebOptions { title: "A <b>\"room\"</b>".into(), ..WebOptions::default() }).unwrap();
        assert!(html.contains("<title>A &lt;b&gt;&quot;room&quot;&lt;/b&gt;</title>"));
        let tricky = export_html(&scene, &WebOptions { title: "__DATA__".into(), ..WebOptions::default() }).unwrap();
        assert_eq!(data_of(&tricky)["count"], 1000, "a title cannot take the data's place");
        assert!(!html.contains("__DATA__") && !html.contains("__TITLE__"));
        assert_eq!(html.matches("</script>").count(), 2, "the data block and the viewer: a note cannot close the script");
        let d = data_of(&html);
        assert_eq!(d["count"], 1000);
        let lods: Vec<u64> = d["lods"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap()).collect();
        assert_eq!(lods, vec![150, 450, 400]);
        assert_eq!(d["annotations"][0]["text"], "</script><b>x");
        // the first splat of the first level is the most important: the biggest opacity (all sizes tie)
        let first = unb64(d["chunks"][0].as_str().unwrap());
        assert_eq!(first.len(), 150 * 32);
        let alpha = |k: usize| f32::from(first[k * 32 + 31]) / 255.0;
        assert!(alpha(0) >= alpha(149), "{} {}", alpha(0), alpha(149));
        assert!((alpha(0) - 0.95).abs() < 0.01);
        let pos0 = [f32::from_le_bytes(first[0..4].try_into().unwrap()), f32::from_le_bytes(first[4..8].try_into().unwrap())];
        assert!(pos0[0] >= 0.0 && pos0[0] <= 9.0 && pos0[1] >= 0.0);
        assert!(d["view"]["distance"].as_f64().unwrap() > 1.0);
    }

    #[test]
    fn streamed_levels_go_beside_the_page_or_into_one_zip() {
        let scene = Scene::from_cloud("g", grid(10));
        let dir = std::env::temp_dir().join(format!("weavecraft-web-stream-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let files = export_streamed(&scene, &WebOptions::default(), &dir.join("my room.html")).unwrap();
        assert_eq!(files.len(), 4, "three levels and the page");
        let html = std::fs::read_to_string(dir.join("my room.html")).unwrap();
        let d = data_of(&html);
        assert!(d.get("chunks").is_none(), "the levels are not inside the page");
        assert_eq!(d["files"][0], "my_room.lod0.bin");
        let sizes: Vec<u64> = (0..3).map(|k| std::fs::metadata(dir.join(format!("my_room.lod{k}.bin"))).unwrap().len()).collect();
        let lods: Vec<u64> = d["lods"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() * 32).collect();
        assert_eq!(sizes, lods, "each file holds its level's splats");
        let zip = dir.join("room.zip");
        assert!(export_zip(&scene, &WebOptions::default(), &zip).unwrap() > 100);
        let bytes = std::fs::read(&zip).unwrap();
        assert!(bytes.windows(10).any(|w| w == b"index.html") && bytes.windows(14).any(|w| w == b"scene.lod2.bin"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn limits_and_empty_scenes() {
        let scene = Scene::from_cloud("g", grid(10));
        let d = data_of(&export_html(&scene, &WebOptions { max_splats: 100, ..WebOptions::default() }).unwrap());
        assert_eq!(d["count"], 100);
        let mut hidden = scene.clone();
        hidden.object_mut(0).unwrap().visible = false;
        assert!(export_html(&hidden, &WebOptions::default()).is_err());
        let one = Scene::from_cloud("one", grid(1));
        assert_eq!(data_of(&export_html(&one, &WebOptions::default()).unwrap())["lods"], serde_json::json!([1]));
        let path = std::env::temp_dir().join(format!("weavecraft-web-{}.html", std::process::id()));
        assert!(export(&scene, &WebOptions::default(), &path).unwrap() > 1000);
        std::fs::remove_file(&path).unwrap();
    }
}
