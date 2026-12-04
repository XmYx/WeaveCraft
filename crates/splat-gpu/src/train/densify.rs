//! Densification: where splats are added and removed while training.
//!
//! - **Adaptive** (the 3D Gaussian Splatting paper's adaptive density control): splats whose
//!   screen-space gradient stays high are cloned when small and split in two when large; faint
//!   and oversized splats are pruned; opacities are reset now and then so floaters can die.
//! - **Relocate** (in the style of "3D Gaussian Splatting as Markov Chain Monte Carlo",
//!   Kheradmand et al. 2024): the count only grows, toward the budget; nearly transparent splats
//!   are moved onto live ones chosen by opacity, sharing that splat's opacity, and training adds
//!   exploration noise to faint splats.
//!
//! Both respect the splat budget, which may change while training runs.

use super::model::{P_OPACITY, P_POS, P_ROT, P_SCALE, STRIDE, logit, quat_mat, sigmoid};

/// Training state on the CPU: parameters, Adam moments and statistics (`[sum, count]` per splat).
pub struct State {
    pub params: Vec<f32>,
    pub m: Vec<f32>,
    pub v: Vec<f32>,
    pub stats: Vec<f32>,
}

impl State {
    pub fn count(&self) -> usize {
        self.params.len() / STRIDE
    }

    fn splat(&self, i: usize) -> &[f32] {
        self.params.get(i * STRIDE..(i + 1) * STRIDE).unwrap_or(&[])
    }

    fn push(&mut self, p: &[f32]) {
        self.params.extend_from_slice(p);
        self.m.extend(std::iter::repeat_n(0.0, STRIDE));
        self.v.extend(std::iter::repeat_n(0.0, STRIDE));
        self.stats.extend([0.0, 0.0]);
    }

    fn retain(&mut self, keep: &[bool]) {
        let mut out = State { params: Vec::new(), m: Vec::new(), v: Vec::new(), stats: Vec::new() };
        for (i, k) in keep.iter().enumerate() {
            if !*k {
                continue;
            }
            let r = i * STRIDE..(i + 1) * STRIDE;
            if let (Some(p), Some(m), Some(v)) = (self.params.get(r.clone()), self.m.get(r.clone()), self.v.get(r)) {
                out.params.extend_from_slice(p);
                out.m.extend_from_slice(m);
                out.v.extend_from_slice(v);
                out.stats.extend(self.stats.get(i * 2..i * 2 + 2).unwrap_or(&[0.0, 0.0]));
            }
        }
        *self = out;
    }

    fn set(&mut self, i: usize, k: usize, v: f32) {
        if let Some(p) = self.params.get_mut(i * STRIDE + k) {
            *p = v;
        }
    }

    fn zero_moments(&mut self, i: usize) {
        for b in [&mut self.m, &mut self.v] {
            if let Some(s) = b.get_mut(i * STRIDE..(i + 1) * STRIDE) {
                for x in s.iter_mut() {
                    *x = 0.0;
                }
            }
        }
    }

    fn zero_stats(&mut self) {
        for x in self.stats.iter_mut() {
            *x = 0.0;
        }
    }
}

/// A small deterministic random source.
pub struct Rng(pub u64);

impl Rng {
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn unit(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }

    pub fn normal(&mut self) -> f32 {
        let u1 = self.unit().max(1e-7);
        let u2 = self.unit();
        (-2.0 * u1.ln()).sqrt() * (std::f32::consts::TAU * u2).cos()
    }
}

/// Adaptive density control settings.
#[derive(Clone, Copy, Debug)]
pub struct Adaptive {
    /// Average screen gradient (normalised device units) above which a splat densifies.
    pub grad_threshold: f32,
    /// Splats smaller than this fraction of the scene are cloned, larger ones split.
    pub dense_fraction: f32,
    pub min_opacity: f32,
    /// Prune splats larger than this fraction of the scene (0 = never).
    pub max_fraction: f32,
}

impl Default for Adaptive {
    fn default() -> Self {
        Adaptive { grad_threshold: 0.0002, dense_fraction: 0.01, min_opacity: 0.005, max_fraction: 0.0 }
    }
}

/// One adaptive density control step; returns (added, removed).
pub fn adaptive(s: &mut State, a: &Adaptive, extent: f32, budget: usize, rng: &mut Rng) -> (usize, usize) {
    let n = s.count();
    let avg: Vec<f32> = (0..n).map(|i| s.stats.get(i * 2).copied().unwrap_or(0.0) / s.stats.get(i * 2 + 1).copied().unwrap_or(0.0).max(1.0)).collect();
    let mut grow: Vec<usize> = (0..n).filter(|&i| avg.get(i).copied().unwrap_or(0.0) > a.grad_threshold).collect();
    // within the budget, the splats that most want to grow go first
    grow.sort_by(|&x, &y| avg.get(y).copied().unwrap_or(0.0).total_cmp(&avg.get(x).copied().unwrap_or(0.0)));
    grow.truncate(budget.saturating_sub(n));
    let mut keep = vec![true; n];
    let mut added = 0;
    for &i in &grow {
        let p = s.splat(i).to_vec();
        let scale = [p.get(P_SCALE).copied().unwrap_or(0.0), p.get(P_SCALE + 1).copied().unwrap_or(0.0), p.get(P_SCALE + 2).copied().unwrap_or(0.0)];
        let biggest = scale.iter().fold(f32::MIN, |m, v| m.max(*v)).exp();
        if biggest <= a.dense_fraction * extent {
            s.push(&p);
            added += 1;
        } else {
            // split: two samples from the Gaussian, each 1.6 times smaller
            let q = [
                p.get(P_ROT).copied().unwrap_or(1.0),
                p.get(P_ROT + 1).copied().unwrap_or(0.0),
                p.get(P_ROT + 2).copied().unwrap_or(0.0),
                p.get(P_ROT + 3).copied().unwrap_or(0.0),
            ];
            let qn = q.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-12);
            let r = quat_mat(q.map(|v| v / qn));
            for _ in 0..2 {
                let z = [rng.normal() * scale[0].exp(), rng.normal() * scale[1].exp(), rng.normal() * scale[2].exp()];
                let mut np = p.clone();
                for (k, row) in r.iter().enumerate() {
                    if let Some(v) = np.get_mut(P_POS + k) {
                        *v += row[0] * z[0] + row[1] * z[1] + row[2] * z[2];
                    }
                }
                for k in 0..3 {
                    if let Some(v) = np.get_mut(P_SCALE + k) {
                        *v -= 1.6f32.ln();
                    }
                }
                s.push(&np);
                added += 1;
            }
            if let Some(k) = keep.get_mut(i) {
                *k = false;
            }
        }
    }
    keep.resize(s.count(), true);
    for (i, k) in keep.iter_mut().enumerate() {
        let p = s.params.get(i * STRIDE..(i + 1) * STRIDE).unwrap_or(&[]);
        let op = sigmoid(p.get(P_OPACITY).copied().unwrap_or(0.0));
        let big = (P_SCALE..P_SCALE + 3).filter_map(|k2| p.get(k2)).fold(f32::MIN, |m, v| m.max(*v)).exp();
        let finite = p.iter().all(|v| v.is_finite());
        if op < a.min_opacity || !finite || (a.max_fraction > 0.0 && big > a.max_fraction * extent) {
            *k = false;
        }
    }
    let before = s.count();
    s.retain(&keep);
    s.zero_stats();
    (added, before - s.count())
}

/// Caps every opacity at `ceiling` (the periodic reset).
pub fn reset_opacity(s: &mut State, ceiling: f32) {
    let l = logit(ceiling);
    for i in 0..s.count() {
        if let Some(v) = s.params.get_mut(i * STRIDE + P_OPACITY) {
            *v = v.min(l);
        }
    }
}

/// One relocation step: faint splats move onto live ones, and the count grows by up to `growth`
/// (a fraction) toward `budget`. Returns (relocated, added).
pub fn relocate(s: &mut State, budget: usize, growth: f32, min_opacity: f32, rng: &mut Rng) -> (usize, usize) {
    let n = s.count();
    let ops: Vec<f32> = (0..n).map(|i| sigmoid(s.splat(i).get(P_OPACITY).copied().unwrap_or(0.0))).collect();
    let alive: Vec<bool> = (0..n).map(|i| ops.get(i).copied().unwrap_or(0.0) > min_opacity && s.splat(i).iter().all(|v| v.is_finite())).collect();
    let live: Vec<usize> = (0..n).filter(|&i| alive.get(i).copied().unwrap_or(false)).collect();
    if live.is_empty() {
        return (0, 0);
    }
    let faint: Vec<usize> = (0..n).filter(|&i| !alive.get(i).copied().unwrap_or(false)).collect();
    // cumulative opacity of the live splats, to pick sources in proportion to it
    let mut cdf = Vec::with_capacity(live.len());
    let mut acc = 0.0f32;
    for &i in &live {
        acc += ops.get(i).copied().unwrap_or(0.0);
        cdf.push(acc);
    }
    let last = live.len() - 1;
    let pick = |rng: &mut Rng| -> usize {
        let x = rng.unit() * acc;
        let k = cdf.partition_point(|&c| c < x).min(last);
        live.get(k).copied().unwrap_or(0)
    };
    let target = budget.min(n + ((n as f32) * growth).ceil() as usize).max(n);
    let adds = target - n;
    let mut moves: Vec<(usize, Option<usize>)> = faint.iter().map(|&d| (pick(rng), Some(d))).collect();
    moves.extend((0..adds).map(|_| (pick(rng), None)));
    // how many copies each source gets, so its opacity is shared among them
    let mut copies = vec![0u32; n];
    for (src, _) in &moves {
        if let Some(c) = copies.get_mut(*src) {
            *c += 1;
        }
    }
    let shared: Vec<f32> =
        (0..n).map(|i| 1.0 - (1.0 - ops.get(i).copied().unwrap_or(0.0)).powf(1.0 / (copies.get(i).copied().unwrap_or(0) + 1) as f32)).collect();
    for (src, dst) in &moves {
        let mut p = s.splat(*src).to_vec();
        if let Some(o) = p.get_mut(P_OPACITY) {
            *o = logit(shared.get(*src).copied().unwrap_or(0.01));
        }
        match dst {
            Some(d) => {
                for (k, v) in p.iter().enumerate() {
                    s.set(*d, k, *v);
                }
                s.zero_moments(*d);
            }
            None => s.push(&p),
        }
    }
    for (i, c) in copies.iter().enumerate() {
        if *c > 0 {
            s.set(i, P_OPACITY, logit(shared.get(i).copied().unwrap_or(0.01)));
        }
    }
    s.zero_stats();
    (faint.len(), adds)
}
