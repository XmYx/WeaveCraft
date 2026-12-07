//! What the Camera Solve node adds around the solver: the survey text the user writes (known
//! positions and measured distances) and the per-track reprojection report.
//!
//! **Survey text**, one entry per line, `#` starts a comment:
//! - `point <track> <x> <y> <z> [accuracy]`: the track's known world position;
//! - `distance <track a> <track b> <length>`: a measured distance between two tracks.
//!
//! **Report** (the `report` output) is the Track Error Browser's JSON with `"unit":"px"`:
//! `{"frames":n,"limit":l,"unit":"px","tracks":[{"id","mean","max","bad","series":[…]}]}`, worst
//! first, each series one entry per view (`null` where the track was not seen or was dropped).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use weavecraft_vision::solve::{Input, Solution};
pub use weavecraft_vision::solve::{Measure, Survey};

/// The most survey lines read.
pub const MAX_SURVEY: usize = 256;
/// The most tracks a report lists.
const MAX_REPORTED: usize = 200;
/// The most entries a track's series holds; longer shots are shown as the worst of each bucket.
const MAX_SERIES: usize = 1000;
/// Coordinates and lengths beyond this are refused.
const MAX_COORD: f64 = 1e6;

/// A parsed survey and the lines that could not be read (1-based line numbers).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SurveyText {
    pub points: Vec<Survey>,
    pub distances: Vec<Measure>,
    pub bad_lines: Vec<usize>,
}

fn coord(s: &str) -> Option<f64> {
    s.parse::<f64>().ok().filter(|v| v.is_finite() && v.abs() <= MAX_COORD)
}

/// Reads the survey text (see the module docs).
pub fn parse_survey(text: &str) -> SurveyText {
    let mut out = SurveyText::default();
    for (n, line) in text.lines().enumerate().take(MAX_SURVEY) {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let w: Vec<&str> = line.split_whitespace().collect();
        let ok = match w.as_slice() {
            ["point", t, x, y, z, rest @ ..] if rest.len() <= 1 => {
                let sigma = rest.first().map_or(Some(0.01), |s| coord(s).filter(|v| *v > 0.0));
                match (t.parse::<u32>(), coord(x), coord(y), coord(z), sigma) {
                    (Ok(track), Some(x), Some(y), Some(z), Some(sigma)) => {
                        out.points.push(Survey { track, xyz: [x, y, z], sigma });
                        true
                    }
                    _ => false,
                }
            }
            ["distance", a, b, l] => match (a.parse::<u32>(), b.parse::<u32>(), coord(l)) {
                (Ok(a), Ok(b), Some(length)) if a != b && length > 0.0 => {
                    out.distances.push(Measure { a, b, length });
                    true
                }
                _ => false,
            },
            _ => false,
        };
        if !ok {
            out.bad_lines.push(n + 1);
        }
    }
    out
}

/// Writes a survey back as text, one line per entry.
pub fn survey_text(points: &[Survey], distances: &[Measure]) -> String {
    let mut s = String::new();
    for p in points {
        let _ = writeln!(s, "point {} {} {} {} {}", p.track, p.xyz[0], p.xyz[1], p.xyz[2], p.sigma);
    }
    for d in distances {
        let _ = writeln!(s, "distance {} {} {}", d.a, d.b, d.length);
    }
    s
}

/// The survey a printed marker gives: the corners of the lowest-numbered marker seen whole in two
/// or more views, as a square of side `size` lying on the ground (Y = 0, the solve's up is -Y)
/// centred on the origin, top edge along +X. Corner ids are the Marker Finder's
/// ([`crate::fiducial::CORNER_BASE`] + 4 · marker + corner).
pub fn marker_survey(obs: &[weavecraft_vision::solve::Observation], size: f64) -> Vec<Survey> {
    use crate::fiducial::CORNER_BASE;
    if !(size.is_finite() && size > 0.0) {
        return Vec::new();
    }
    let mut views: BTreeMap<u32, std::collections::BTreeSet<u32>> = BTreeMap::new();
    for o in obs.iter().filter(|o| o.track >= CORNER_BASE) {
        views.entry(o.track).or_default().insert(o.view);
    }
    let seen = |t: u32| views.get(&t).is_some_and(|v| v.len() >= 2);
    let marker = views.keys().map(|t| (t - CORNER_BASE) / 4).find(|m| (0..4).all(|k| seen(CORNER_BASE + m * 4 + k)));
    let Some(m) = marker else { return Vec::new() };
    let h = size / 2.0;
    // seen from above, the marker's top edge runs along +X and its left edge towards -Z
    let at = [[-h, 0.0, h], [h, 0.0, h], [h, 0.0, -h], [-h, 0.0, -h]];
    at.iter().enumerate().map(|(k, xyz)| Survey { track: CORNER_BASE + m * 4 + k as u32, xyz: *xyz, sigma: size * 0.01 }).collect()
}

fn num(v: f64) -> String {
    if v.is_finite() { format!("{v:.3}") } else { "0".into() }
}

/// Each kept observation's reprojection error, by track then view.
pub fn errors(input: &Input, sol: &Solution) -> BTreeMap<u32, BTreeMap<u32, f64>> {
    let mut out: BTreeMap<u32, BTreeMap<u32, f64>> = BTreeMap::new();
    for o in &input.obs {
        if sol.rejected.contains(&(o.track, o.view)) {
            continue;
        }
        let v = o.view as usize;
        let (Some(Some(pose)), Some(k), Some(x)) = (sol.poses.get(v), sol.camera_of(v), sol.points.get(&o.track)) else { continue };
        if let Some((u, w)) = k.project(&pose.apply(x)) {
            let e = ((u - o.x).powi(2) + (w - o.y).powi(2)).sqrt();
            if e.is_finite() {
                out.entry(o.track).or_default().insert(o.view, e);
            }
        }
    }
    out
}

/// The report described in the module docs; `limit` marks a track as bad.
pub fn report(input: &Input, sol: &Solution, limit: f64) -> String {
    let views = sol.poses.len();
    let bucket = views.div_ceil(MAX_SERIES).max(1);
    let mut rows: Vec<(u32, f64, f64, Vec<Option<f64>>)> = errors(input, sol)
        .into_iter()
        .map(|(id, by_view)| {
            let mean = by_view.values().sum::<f64>() / by_view.len().max(1) as f64;
            let max = by_view.values().copied().fold(0.0, f64::max);
            let mut series = vec![None; views.div_ceil(bucket)];
            for (v, e) in by_view {
                if let Some(slot) = series.get_mut(v as usize / bucket) {
                    *slot = Some(slot.map_or(e, |s: f64| s.max(e)));
                }
            }
            (id, mean, max, series)
        })
        .collect();
    rows.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.0.cmp(&b.0)));
    let mut s = format!("{{\"frames\":{},\"limit\":{},\"unit\":\"px\",\"tracks\":[", views.div_ceil(bucket), num(limit));
    for (k, (id, mean, max, series)) in rows.iter().take(MAX_REPORTED).enumerate() {
        if k > 0 {
            s.push(',');
        }
        let _ = write!(s, "{{\"id\":{id},\"mean\":{},\"max\":{},\"bad\":{},\"series\":[", num(*mean), num(*max), *max > limit);
        for (j, e) in series.iter().enumerate() {
            if j > 0 {
                s.push(',');
            }
            s.push_str(&e.map_or_else(|| "null".to_string(), num));
        }
        s.push_str("]}");
    }
    s.push_str("]}");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survey_text_round_trips_and_bad_lines_are_named() {
        let t = parse_survey("# shot 12\npoint 4 0 0 0\npoint 9 1.5 0 -2 0.05\ndistance 4 9 2.5\npoint x 1 2 3\ndistance 3 3 1\npoint 1 1e99 0 0\n");
        assert_eq!(t.points.len(), 2);
        assert_eq!(t.distances.len(), 1);
        assert_eq!(t.bad_lines, vec![5, 6, 7]);
        let again = parse_survey(&survey_text(&t.points, &t.distances));
        assert_eq!((again.points, again.distances), (t.points, t.distances));
    }

    #[test]
    fn a_marker_seen_whole_twice_gives_four_corners_of_its_size() {
        use crate::fiducial::CORNER_BASE;
        use weavecraft_vision::solve::Observation;
        let mut obs = Vec::new();
        for view in 0..2 {
            // marker 3 whole in both views; marker 1 misses a corner
            for k in 0..4 {
                obs.push(Observation { track: CORNER_BASE + 12 + k, view, x: 0.0, y: 0.0 });
            }
            for k in 0..3 {
                obs.push(Observation { track: CORNER_BASE + 4 + k, view, x: 0.0, y: 0.0 });
            }
        }
        let s = marker_survey(&obs, 0.2);
        assert_eq!(s.iter().map(|p| p.track).collect::<Vec<_>>(), (0..4).map(|k| CORNER_BASE + 12 + k).collect::<Vec<_>>());
        let side = ((s[0].xyz[0] - s[1].xyz[0]).powi(2) + (s[0].xyz[2] - s[1].xyz[2]).powi(2)).sqrt();
        assert!((side - 0.2).abs() < 1e-12);
        assert!(marker_survey(&obs, f64::NAN).is_empty() && marker_survey(&obs[..3], 0.2).is_empty());
    }

    #[test]
    fn hostile_survey_text_never_panics_and_stays_bounded() {
        let long = "point 1 1 1 1\n".repeat(MAX_SURVEY * 4);
        assert!(parse_survey(&long).points.len() <= MAX_SURVEY);
        for s in ["point", "distance 1", "point 1 nan inf -inf", "point 4294967296 0 0 0", "\u{0}\n\n#", "point 1 2 3 4 0"] {
            let t = parse_survey(s);
            assert!(t.points.is_empty() && t.distances.is_empty(), "{s}");
        }
    }
}
