//! Choosing and varying a lens model, on the shared [`Lens`] the solver and the lens node use.
//!
//! * [`choose`] fits every candidate model to pairs of ideal and observed points (a grid shot's
//!   corners, or solved points and their tracks) by linear least squares and picks the one with
//!   the lowest Bayesian information criterion, so an extra coefficient must earn its place.
//! * [`LensMap`] holds coefficients measured at several zoom (focal length) and focus settings and
//!   gives the lens between them: linear in focal length, and in 1/focus distance at each focal
//!   length, exact at every measured row.

use crate::lens::{Lens, Model};

/// The most point pairs [`choose`] reads.
pub const MAX_PAIRS: usize = 100_000;
/// The most rows a [`LensMap`] holds.
pub const MAX_ROWS: usize = 256;

/// One fitted candidate.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub name: &'static str,
    pub lens: Lens,
    /// Root-mean-square error over every coordinate, in the pairs' units.
    pub rms: f64,
    /// The Bayesian information criterion: lower is better.
    pub score: f64,
}

/// What [`choose`] found: the best candidate and every one it tried, best first.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub best: Candidate,
    pub all: Vec<Candidate>,
}

/// Columns of the design matrix for candidate `c` at ideal `(x, y)` with observed radius² `rd2`.
fn columns(c: usize, x: f64, y: f64, rd2: f64) -> (Vec<f64>, Vec<f64>) {
    let r2 = x * x + y * y;
    match c {
        1 => (vec![x * r2], vec![y * r2]),
        2 => (vec![x * r2, x * r2 * r2], vec![y * r2, y * r2 * r2]),
        3 => (vec![x * r2, x * r2 * r2, x * r2 * r2 * r2], vec![y * r2, y * r2 * r2, y * r2 * r2 * r2]),
        4 => (
            vec![x * r2, x * r2 * r2, x * r2 * r2 * r2, 2.0 * x * y, r2 + 2.0 * x * x],
            vec![y * r2, y * r2 * r2, y * r2 * r2 * r2, r2 + 2.0 * y * y, 2.0 * x * y],
        ),
        5 => (vec![x * rd2], vec![y * rd2]),
        6 => (vec![x * rd2, x * rd2 * rd2], vec![y * rd2, y * rd2 * rd2]),
        _ => (Vec::new(), Vec::new()),
    }
}

const NAMES: [&str; 7] = ["none", "radial (k1)", "radial (k1, k2)", "radial (k1, k2, k3)", "full Brown-Conrady", "division (k1)", "division (k1, k2)"];

/// Solves `a x = b` for a small square system; `None` when it is singular.
fn solve(mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> Option<Vec<f64>> {
    let n = b.len();
    for col in 0..n {
        let pivot = (col..n).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
        if a[pivot][col].abs() < 1.0e-18 {
            return None;
        }
        a.swap(col, pivot);
        b.swap(col, pivot);
        let (top, rest) = a.split_at_mut(col + 1);
        let (btop, brest) = b.split_at_mut(col + 1);
        let (prow, pb) = (&top[col], btop[col]);
        for (r, rb) in rest.iter_mut().zip(brest.iter_mut()) {
            let f = r[col] / prow[col];
            for (v, t) in r.iter_mut().zip(prow).skip(col) {
                *v -= f * t;
            }
            *rb -= f * pb;
        }
    }
    let mut x = vec![0.0; n];
    for row in (0..n).rev() {
        let s: f64 = a[row].iter().zip(&x).skip(row + 1).map(|(p, q)| p * q).sum();
        x[row] = (b[row] - s) / a[row][row];
    }
    x.iter().all(|v| v.is_finite()).then_some(x)
}

fn lens_of(c: usize, k: &[f64]) -> Lens {
    let g = |i: usize| k.get(i).copied().unwrap_or(0.0);
    match c {
        4 => Lens { model: Model::BrownConrady, k1: g(0), k2: g(1), k3: g(2), p1: g(3), p2: g(4) },
        5 | 6 => Lens { model: Model::Division, k1: g(0), k2: g(1), ..Lens::default() },
        _ => Lens { model: Model::BrownConrady, k1: g(0), k2: g(1), k3: g(2), ..Lens::default() },
    }
}

/// Fits each candidate to `pairs` of (ideal point, observed point), both in normalized image
/// coordinates (centred on the principal point, in units of the focal length). `None` with fewer
/// than six usable pairs.
pub fn choose(pairs: &[([f64; 2], [f64; 2])]) -> Option<Choice> {
    let pairs: Vec<([f64; 2], [f64; 2])> =
        pairs.iter().take(MAX_PAIRS).filter(|(i, o)| i.iter().chain(o).all(|v| v.is_finite() && v.abs() < 100.0)).copied().collect();
    if pairs.len() < 6 {
        return None;
    }
    let n = (pairs.len() * 2) as f64;
    let mut all = Vec::new();
    for (c, name) in NAMES.iter().enumerate() {
        let p = columns(c, 1.0, 1.0, 1.0).0.len();
        let mut ata = vec![vec![0.0; p]; p];
        let mut atb = vec![0.0; p];
        let rows = |&([x, y], [xd, yd]): &([f64; 2], [f64; 2])| {
            let (cx, cy) = columns(c, x, y, xd * xd + yd * yd);
            [(cx, xd - x), (cy, yd - y)]
        };
        for pair in &pairs {
            for (row, target) in rows(pair) {
                for (i, ri) in row.iter().enumerate() {
                    atb[i] += ri * target;
                    for (j, rj) in row.iter().enumerate() {
                        ata[i][j] += ri * rj;
                    }
                }
            }
        }
        let k = if p == 0 {
            Vec::new()
        } else {
            match solve(ata, atb) {
                Some(k) => k,
                None => continue,
            }
        };
        let mut rss = 0.0;
        for pair in &pairs {
            for (row, target) in rows(pair) {
                let fit: f64 = row.iter().zip(&k).map(|(a, b)| a * b).sum();
                rss += (target - fit).powi(2);
            }
        }
        // a floor for exact data, so rounding noise never buys a coefficient
        let floor = n * 1.0e-16;
        let score = n * (rss.max(floor) / n).ln() + p as f64 * n.ln();
        all.push(Candidate { name, lens: lens_of(c, &k), rms: (rss / n).sqrt(), score });
    }
    all.sort_by(|a, b| a.score.total_cmp(&b.score));
    Some(Choice { best: all.first()?.clone(), all })
}

/// Lens coefficients measured at several zoom and focus settings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LensMap {
    /// `(focal length in mm, focus distance in m, lens)`, sorted by focal length then focus.
    pub rows: Vec<(f64, f64, Lens)>,
}

impl LensMap {
    /// Reads lines of `focal focus k1 k2 k3 p1 p2` (missing coefficients are 0; `#` starts a
    /// comment) for `model`. Returns the map and how many lines were skipped as unreadable.
    pub fn parse(text: &str, model: Model) -> (LensMap, usize) {
        let mut rows = Vec::new();
        let mut skipped = 0;
        for line in text.lines().take(10_000) {
            let line = line.split('#').next().unwrap_or_default().trim();
            if line.is_empty() {
                continue;
            }
            let v: Vec<f64> = line.split(|c: char| c.is_whitespace() || c == ',').filter(|s| !s.is_empty()).map_while(|s| s.parse::<f64>().ok()).collect();
            let g = |i: usize| v.get(i).copied().unwrap_or(0.0);
            let usable = v.len() >= 3 && g(0).is_finite() && g(0) > 0.0 && g(1) > 0.0;
            if !usable || rows.len() >= MAX_ROWS {
                skipped += 1;
                continue;
            }
            rows.push((g(0), g(1), Lens { model, k1: g(2), k2: g(3), k3: g(4), p1: g(5), p2: g(6) }.sanitized()));
        }
        rows.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
        (LensMap { rows }, skipped)
    }

    /// The lens at `focal` mm focused at `focus` m (held to the measured range).
    pub fn at(&self, focal: f64, focus: f64) -> Lens {
        let mut stations: Vec<f64> = self.rows.iter().map(|r| r.0).collect();
        stations.dedup();
        let Some((&first, &last)) = stations.first().zip(stations.last()) else { return Lens::default() };
        let f = if focal.is_finite() { focal.clamp(first, last) } else { first };
        let hi = stations.iter().position(|&s| s >= f).unwrap_or(0);
        let lo = hi.saturating_sub(1);
        let (a, b) = (stations[lo], stations[hi]);
        let t = if b > a { (f - a) / (b - a) } else { 0.0 };
        blend(&self.at_station(a, focus), &self.at_station(b, focus), t)
    }

    fn at_station(&self, focal: f64, focus: f64) -> Lens {
        let rows: Vec<&(f64, f64, Lens)> = self.rows.iter().filter(|r| r.0 == focal).collect();
        // in 1/distance, which spreads near focus out and puts infinity at 0
        let inv = |d: f64| 1.0 / d.max(1.0e-3);
        let x = if focus.is_finite() && focus > 0.0 { inv(focus) } else { 0.0 };
        let mut by: Vec<(f64, Lens)> = rows.iter().map(|r| (inv(r.1), r.2)).collect();
        by.sort_by(|p, q| p.0.total_cmp(&q.0));
        let Some(((x0, l0), (x1, l1))) = by.first().zip(by.last()) else { return Lens::default() };
        if x <= *x0 {
            return *l0;
        }
        if x >= *x1 {
            return *l1;
        }
        let hi = by.iter().position(|p| p.0 >= x).unwrap_or(0);
        let (pa, pb) = (by[hi.saturating_sub(1)], by[hi]);
        let t = if pb.0 > pa.0 { (x - pa.0) / (pb.0 - pa.0) } else { 0.0 };
        blend(&pa.1, &pb.1, t)
    }
}

fn blend(a: &Lens, b: &Lens, t: f64) -> Lens {
    let m = |p: f64, q: f64| p + (q - p) * t;
    Lens { model: a.model, k1: m(a.k1, b.k1), k2: m(a.k2, b.k2), k3: m(a.k3, b.k3), p1: m(a.p1, b.p1), p2: m(a.p2, b.p2) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(lens: &Lens, noise: f64) -> Vec<([f64; 2], [f64; 2])> {
        let mut seed = 0x2545_f491u64;
        let mut rnd = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % 2001) as f64 / 1000.0 - 1.0
        };
        let mut v = Vec::new();
        for i in 0..11 {
            for j in 0..9 {
                let (x, y) = (-0.8 + 0.16 * i as f64, -0.6 + 0.15 * j as f64);
                let (xd, yd) = lens.distort(x, y);
                v.push(([x, y], [xd + noise * rnd(), yd + noise * rnd()]));
            }
        }
        v
    }

    #[test]
    fn the_simplest_model_that_fits_is_chosen() {
        let barrel = Lens { model: Model::BrownConrady, k1: -0.2, k2: 0.05, ..Lens::default() };
        let c = choose(&grid(&barrel, 1.0e-4)).unwrap();
        assert_eq!(c.best.name, "radial (k1, k2)", "{:?}", c.all.iter().map(|c| (c.name, c.score)).collect::<Vec<_>>());
        assert!((c.best.lens.k1 + 0.2).abs() < 0.01);
        assert_eq!(choose(&grid(&Lens::default(), 1.0e-4)).unwrap().best.name, "none");
        let tangential = Lens { model: Model::BrownConrady, k1: -0.1, p1: 0.01, p2: -0.008, ..Lens::default() };
        assert_eq!(choose(&grid(&tangential, 1.0e-4)).unwrap().best.name, "full Brown-Conrady");
        let wide = Lens { model: Model::Division, k1: -0.3, ..Lens::default() };
        let c = choose(&grid(&wide, 1.0e-4)).unwrap();
        assert_eq!(c.best.lens.model, Model::Division, "{:?}", c.all.iter().map(|c| (c.name, c.rms)).collect::<Vec<_>>());
        assert!(choose(&[([0.0, 0.0], [f64::NAN, 0.0]); 20]).is_none());
    }

    #[test]
    fn a_lens_map_is_exact_at_its_rows_and_blends_between() {
        let (m, skipped) = LensMap::parse("# focal focus k1\n24 1 -0.2\n24 10 -0.1\n70 1 0.0\n70 10 0.1\nbad line\n", Model::BrownConrady);
        assert_eq!((m.rows.len(), skipped), (4, 1));
        assert!((m.at(24.0, 1.0).k1 + 0.2).abs() < 1.0e-12);
        assert!((m.at(70.0, 10.0).k1 - 0.1).abs() < 1.0e-12);
        // half way in focal length, and between the focus rows in 1/distance
        let mid = m.at(47.0, 1.0).k1;
        assert!((mid + 0.1).abs() < 1.0e-12);
        let k = m.at(24.0, 2.0).k1;
        assert!(k > -0.2 && k < -0.1);
        // outside the measured range it holds the edge
        assert_eq!(m.at(500.0, 1.0e6).k1, m.at(70.0, 10.0).k1);
        assert_eq!(LensMap::default().at(50.0, 2.0), Lens::default());
    }
}
