//! Measuring and real-world placement: distances, path lengths and angles between picked points,
//! the notes and cameras saved beside a scene file, and the conversion between a geographic
//! anchor (latitude, longitude, height on the WGS84 ellipsoid) and the scene's own axes.
//!
//! Scene axes are right-handed with +Y up: +X is east, +Y up and −Z north.

use serde::{Deserialize, Serialize};

use crate::SplatError;
use crate::math::{self, V3};
use crate::scene::{Annotation, CameraPose, GeoAnchor, MAX_CAMERAS, MAX_NOTES, Scene, clean_name};

/// The distance between two points.
pub fn distance(a: V3, b: V3) -> f32 {
    math::len(math::sub(a, b))
}

/// The length of the path through `points`, in order.
pub fn path_length(points: &[V3]) -> f32 {
    points.windows(2).map(|w| distance(w[0], w[1])).sum()
}

/// The angle at `b` between the lines to `a` and `c`, in degrees (`None` when a line has no length).
pub fn angle_deg(a: V3, b: V3, c: V3) -> Option<f32> {
    let (u, v) = (math::unit(math::sub(a, b))?, math::unit(math::sub(c, b))?);
    Some(math::dot(u, v).clamp(-1.0, 1.0).acos().to_degrees())
}

/// A length for display: centimetres or metres once the scene is in metres, plain units before.
pub fn format_length(len: f32, in_metres: bool) -> String {
    if !len.is_finite() {
        return "-".to_string();
    }
    match (in_metres, len) {
        (true, l) if l.abs() < 1.0 => format!("{:.1} cm", l * 100.0),
        (true, l) => format!("{l:.2} m"),
        (false, l) => format!("{l:.3}"),
    }
}

// --- geographic anchor ---

const WGS84_A: f64 = 6_378_137.0;
const WGS84_E2: f64 = 6.694_379_990_141_3e-3;

fn ecef(lat: f64, lon: f64, alt: f64) -> [f64; 3] {
    let (lat, lon) = (lat.to_radians(), lon.to_radians());
    let n = WGS84_A / (1.0 - WGS84_E2 * lat.sin().powi(2)).sqrt();
    [(n + alt) * lat.cos() * lon.cos(), (n + alt) * lat.cos() * lon.sin(), (n * (1.0 - WGS84_E2) + alt) * lat.sin()]
}

/// East, north and up unit vectors at the anchor, in earth-centred coordinates.
fn enu_axes(a: &GeoAnchor) -> ([f64; 3], [f64; 3], [f64; 3]) {
    let (lat, lon) = (a.lat.to_radians(), a.lon.to_radians());
    let (sl, cl, so, co) = (lat.sin(), lat.cos(), lon.sin(), lon.cos());
    ([-so, co, 0.0], [-sl * co, -sl * so, cl], [cl * co, cl * so, sl])
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Where a place on Earth lies in the scene, in metres from its origin.
pub fn scene_from_geo(anchor: &GeoAnchor, lat: f64, lon: f64, alt: f64) -> V3 {
    let (p0, p) = (ecef(anchor.lat, anchor.lon, anchor.alt), ecef(lat, lon, alt));
    let d = [p[0] - p0[0], p[1] - p0[1], p[2] - p0[2]];
    let (e, n, u) = enu_axes(anchor);
    [dot3(d, e) as f32, dot3(d, u) as f32, -dot3(d, n) as f32]
}

/// The latitude, longitude and height of a point of the scene (in metres from its origin).
pub fn geo_from_scene(anchor: &GeoAnchor, p: V3) -> (f64, f64, f64) {
    let (e, n, u) = enu_axes(anchor);
    let (east, up, north) = (f64::from(p[0]), f64::from(p[1]), -f64::from(p[2]));
    let p0 = ecef(anchor.lat, anchor.lon, anchor.alt);
    let x: [f64; 3] = std::array::from_fn(|i| p0[i] + east * e[i] + north * n[i] + up * u[i]);
    // Bowring's iteration back to geodetic coordinates
    let lon = x[1].atan2(x[0]);
    let r = x[0].hypot(x[1]);
    let mut lat = x[2].atan2(r * (1.0 - WGS84_E2));
    let mut alt = 0.0;
    for _ in 0..6 {
        let n = WGS84_A / (1.0 - WGS84_E2 * lat.sin().powi(2)).sqrt();
        alt = r / lat.cos() - n;
        lat = x[2].atan2(r * (1.0 - WGS84_E2 * n / (n + alt)));
    }
    (lat.to_degrees(), lon.to_degrees(), alt)
}

// --- the file beside the scene ---

#[derive(Serialize, Deserialize)]
struct Sidecar {
    version: u32,
    #[serde(default)]
    annotations: Vec<Annotation>,
    #[serde(default)]
    cameras: Vec<CameraPose>,
    #[serde(default)]
    geo: Option<GeoAnchor>,
    #[serde(default)]
    in_metres: bool,
}

/// The notes, cameras and real-world anchors as JSON, for saving beside the scene file.
pub fn sidecar_json(scene: &Scene) -> String {
    let s = Sidecar { version: 1, annotations: scene.annotations.clone(), cameras: scene.cameras.clone(), geo: scene.geo, in_metres: scene.in_metres };
    serde_json::to_string_pretty(&s).unwrap_or_else(|_| "{}".to_string())
}

/// Reads what [`sidecar_json`] wrote into `scene`; every number is made usable and the lists are
/// held to their limits.
pub fn apply_sidecar(scene: &mut Scene, json: &str) -> Result<(), SplatError> {
    if json.len() > 8 << 20 {
        return Err(SplatError::Invalid("the notes file is too large"));
    }
    let s: Sidecar = serde_json::from_str(json).map_err(|_| SplatError::Invalid("the notes file is not understood"))?;
    scene.annotations = s
        .annotations
        .into_iter()
        .take(MAX_NOTES)
        .map(|a| Annotation { pos: math::fin3(a.pos), text: a.text.chars().filter(|c| !c.is_control() || *c == '\n').take(500).collect() })
        .collect();
    scene.cameras = s
        .cameras
        .into_iter()
        .take(MAX_CAMERAS)
        .map(|c| CameraPose {
            name: clean_name(&c.name),
            pos: math::fin3(c.pos),
            rot: weavecraft_splat_format::normalize(c.rot),
            fov_deg: if c.fov_deg.is_finite() { c.fov_deg.clamp(5.0, 150.0) } else { 50.0 },
        })
        .collect();
    scene.geo = s.geo.filter(|g| g.lat.is_finite() && g.lon.is_finite() && g.alt.is_finite() && g.lat.abs() <= 90.0 && g.lon.abs() <= 180.0);
    scene.in_metres = s.in_metres;
    Ok(())
}

/// Where the notes of the scene file at `path` are kept: `name.ext.notes.json` beside it.
pub fn sidecar_path(path: &std::path::Path) -> std::path::PathBuf {
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(".notes.json");
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distances_paths_and_angles() {
        assert_eq!(distance([0.0; 3], [3.0, 4.0, 0.0]), 5.0);
        assert_eq!(path_length(&[[0.0; 3], [1.0, 0.0, 0.0], [1.0, 2.0, 0.0]]), 3.0);
        assert_eq!(path_length(&[[1.0; 3]]), 0.0);
        let a = angle_deg([1.0, 0.0, 0.0], [0.0; 3], [0.0, 1.0, 0.0]).unwrap();
        assert!((a - 90.0).abs() < 1e-4);
        assert!(angle_deg([0.0; 3], [0.0; 3], [1.0, 0.0, 0.0]).is_none());
        assert_eq!(format_length(2.5, true), "2.50 m");
        assert_eq!(format_length(0.25, true), "25.0 cm");
        assert_eq!(format_length(2.5, false), "2.500");
        assert_eq!(format_length(f32::NAN, true), "-");
    }

    #[test]
    fn geographic_positions_round_trip_and_point_the_right_way() {
        let anchor = GeoAnchor { lat: 47.5, lon: 19.04, alt: 120.0 };
        // a thousandth of a degree north is about 111 m, and north is -Z
        let p = scene_from_geo(&anchor, 47.501, 19.04, 120.0);
        assert!((p[2] + 111.2).abs() < 0.5 && p[0].abs() < 0.5 && p[1].abs() < 0.5, "{p:?}");
        // east is +X, up is +Y
        let e = scene_from_geo(&anchor, 47.5, 19.041, 120.0);
        assert!(e[0] > 70.0 && e[0] < 80.0, "{e:?}");
        let u = scene_from_geo(&anchor, 47.5, 19.04, 150.0);
        assert!((u[1] - 30.0).abs() < 0.05);
        for q in [[10.0, 5.0, -300.0], [-2000.0, 30.0, 1500.0]] {
            let (lat, lon, alt) = geo_from_scene(&anchor, q);
            let back = scene_from_geo(&anchor, lat, lon, alt);
            assert!(math::len(math::sub(back, q)) < 0.01, "{q:?} {back:?}");
        }
    }

    #[test]
    fn the_notes_file_round_trips_and_distrusts_its_content() {
        let mut s = Scene::default();
        s.annotations.push(Annotation { pos: [1.0, 2.0, 3.0], text: "Door".into() });
        s.cameras.push(CameraPose { name: "A".into(), pos: [0.0; 3], rot: [1.0, 0.0, 0.0, 0.0], fov_deg: 60.0 });
        s.geo = Some(GeoAnchor { lat: 10.0, lon: 20.0, alt: 5.0 });
        s.in_metres = true;
        let json = sidecar_json(&s);
        let mut back = Scene::default();
        apply_sidecar(&mut back, &json).unwrap();
        assert_eq!((back.annotations, back.cameras, back.geo, back.in_metres), (s.annotations, s.cameras, s.geo, true));
        let mut bad = Scene::default();
        assert!(apply_sidecar(&mut bad, "[1,2").is_err());
        apply_sidecar(&mut bad, r#"{"version":1,"geo":{"lat":999,"lon":0,"alt":0},"cameras":[{"name":"x","pos":[0,0,0],"rot":[0,0,0,0],"fov_deg":9999}]}"#)
            .unwrap();
        assert!(bad.geo.is_none());
        assert_eq!((bad.cameras[0].rot, bad.cameras[0].fov_deg), ([1.0, 0.0, 0.0, 0.0], 150.0));
        assert_eq!(sidecar_path(std::path::Path::new("/a/b/room.spz")), std::path::PathBuf::from("/a/b/room.spz.notes.json"));
    }
}
