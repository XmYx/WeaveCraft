//! Real spherical harmonics up to degree 3, in the convention splat files use: band 0 is the
//! constant [`SH_C0`], bands 1 to 3 follow the usual real basis with the Condon–Shortley sign.
//! Colour is `0.5 + Σ coefficient × basis(direction)`, clamped at zero.
//!
//! Rotating a splat must turn its view-dependent colour with it; [`ShRotation`] finds each band's
//! rotation matrix numerically (fitting the rotated basis on sample directions), which is exact
//! up to rounding because every band is closed under rotation.

use crate::{SH_C0, sh_rest};

const C1: f32 = 0.488_602_5;
const C2: [f32; 5] = [1.092_548_4, -1.092_548_4, 0.315_391_57, -1.092_548_4, 0.546_274_2];
const C3: [f32; 7] = [-0.590_043_6, 2.890_611_4, -0.457_045_8, 0.373_176_33, -0.457_045_8, 1.445_305_7, -0.590_043_6];

/// The 16 basis functions at `dir` (made unit length): index 0 is band 0, 1 to 3 band 1, 4 to 8
/// band 2, 9 to 15 band 3.
pub fn basis(dir: [f32; 3]) -> [f32; 16] {
    let n = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
    let [x, y, z] = if n.is_finite() && n > 1e-12 { dir.map(|v| v / n) } else { [0.0, 0.0, 1.0] };
    let (xx, yy, zz, xy, yz, xz) = (x * x, y * y, z * z, x * y, y * z, x * z);
    [
        SH_C0,
        -C1 * y,
        C1 * z,
        -C1 * x,
        C2[0] * xy,
        C2[1] * yz,
        C2[2] * (2.0 * zz - xx - yy),
        C2[3] * xz,
        C2[4] * (xx - yy),
        C3[0] * y * (3.0 * xx - yy),
        C3[1] * xy * z,
        C3[2] * y * (4.0 * zz - xx - yy),
        C3[3] * z * (2.0 * zz - 3.0 * xx - 3.0 * yy),
        C3[4] * x * (4.0 * zz - xx - yy),
        C3[5] * z * (xx - yy),
        C3[6] * x * (xx - 3.0 * yy),
    ]
}

/// The colour (linear, at least zero) a splat shows when seen along `dir` (from the camera to
/// the splat). `rest` holds `data_degree`'s coefficients channel by channel; only bands up to
/// `use_degree` count.
pub fn color(dc: [f32; 3], rest: &[f32], data_degree: u8, use_degree: u8, dir: [f32; 3]) -> [f32; 3] {
    let k = sh_rest(data_degree);
    let used = sh_rest(use_degree.min(data_degree));
    let b = basis(dir);
    std::array::from_fn(|c| {
        let mut v = SH_C0 * dc[c] + 0.5;
        for j in 0..used {
            v += rest.get(c * k + j).copied().unwrap_or(0.0) * b.get(j + 1).copied().unwrap_or(0.0);
        }
        v.max(0.0)
    })
}

/// A rotation of the view-dependent part of a splat's colour.
#[derive(Clone, Debug)]
pub struct ShRotation {
    degree: u8,
    /// Per band 1..=3: the square matrix, row-major, of size 3, 5 or 7.
    bands: Vec<Vec<f64>>,
}

/// Where band `l`'s coefficients sit among the extra coefficients.
const fn band_range(l: usize) -> (usize, usize) {
    match l {
        1 => (0, 3),
        2 => (3, 8),
        _ => (8, 15),
    }
}

impl ShRotation {
    /// The rotation matching a rotation of the splat by `r` (row-major 3×3, a pure rotation).
    pub fn new(r: [[f32; 3]; 3], degree: u8) -> ShRotation {
        let degree = degree.min(3);
        let dirs: Vec<[f32; 3]> = (0..32)
            .map(|i| {
                let t = (i as f32 + 0.5) / 32.0;
                let (phi, z) = (i as f32 * 2.399_963, 1.0 - 2.0 * t);
                let s = (1.0 - z * z).max(0.0).sqrt();
                [s * phi.cos(), s * phi.sin(), z]
            })
            .collect();
        // R^T d
        let back = |d: [f32; 3]| -> [f32; 3] { std::array::from_fn(|i| r[0][i] * d[0] + r[1][i] * d[1] + r[2][i] * d[2]) };
        let a: Vec<[f32; 16]> = dirs.iter().map(|d| basis(*d)).collect();
        let b: Vec<[f32; 16]> = dirs.iter().map(|d| basis(back(*d))).collect();
        let mut bands = Vec::new();
        for l in 1..=usize::from(degree) {
            let (lo, hi) = band_range(l);
            let n = hi - lo;
            // normal equations (AᵀA) X = AᵀB, with X = Tᵀ
            let mut m = vec![0.0f64; n * n];
            let mut rhs = vec![0.0f64; n * n];
            for (ar, br) in a.iter().zip(&b) {
                for p in 0..n {
                    for q in 0..n {
                        m[p * n + q] += f64::from(ar[lo + 1 + p]) * f64::from(ar[lo + 1 + q]);
                        rhs[p * n + q] += f64::from(ar[lo + 1 + p]) * f64::from(br[lo + 1 + q]);
                    }
                }
            }
            let x = solve(&mut m, &mut rhs, n);
            // c'_k = Σ_m c_m T[m][k] = Σ_m c_m X[k][m]
            bands.push(x.unwrap_or_else(|| (0..n * n).map(|i| if i / n == i % n { 1.0 } else { 0.0 }).collect()));
        }
        ShRotation { degree, bands }
    }

    /// Rotates one splat's extra coefficients (channel-major, `3 × sh_rest(degree)` long).
    pub fn apply(&self, rest: &mut [f32]) {
        let k = sh_rest(self.degree);
        for c in 0..3 {
            for (bi, x) in self.bands.iter().enumerate() {
                let (lo, hi) = band_range(bi + 1);
                let n = hi - lo;
                let old: Vec<f64> = (lo..hi).map(|j| f64::from(rest.get(c * k + j).copied().unwrap_or(0.0))).collect();
                for kk in 0..n {
                    let v: f64 = (0..n).map(|mm| old[mm] * x[kk * n + mm]).sum();
                    if let Some(slot) = rest.get_mut(c * k + lo + kk) {
                        *slot = v as f32;
                    }
                }
            }
        }
    }
}

/// Solves `m · x = rhs` for an n×n system with partial pivoting; `None` when singular.
fn solve(m: &mut [f64], rhs: &mut [f64], n: usize) -> Option<Vec<f64>> {
    for col in 0..n {
        let piv = (col..n).max_by(|a, b| m[a * n + col].abs().total_cmp(&m[b * n + col].abs()))?;
        if m[piv * n + col].abs() < 1e-12 {
            return None;
        }
        if piv != col {
            for j in 0..n {
                m.swap(col * n + j, piv * n + j);
                rhs.swap(col * n + j, piv * n + j);
            }
        }
        let d = m[col * n + col];
        for r in 0..n {
            if r != col {
                let f = m[r * n + col] / d;
                if f != 0.0 {
                    for j in 0..n {
                        m[r * n + j] -= f * m[col * n + j];
                        rhs[r * n + j] -= f * rhs[col * n + j];
                    }
                }
            }
        }
    }
    Some((0..n * n).map(|i| rhs[i] / m[(i / n) * n + i / n]).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rot_axis(axis: [f32; 3], angle: f32) -> [[f32; 3]; 3] {
        let n = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt();
        let [x, y, z] = axis.map(|v| v / n);
        let (s, c) = angle.sin_cos();
        let t = 1.0 - c;
        [
            [t * x * x + c, t * x * y - s * z, t * x * z + s * y],
            [t * x * y + s * z, t * y * y + c, t * y * z - s * x],
            [t * x * z - s * y, t * y * z + s * x, t * z * z + c],
        ]
    }

    #[test]
    fn band_zero_is_constant_and_the_basis_is_orthonormal() {
        let b = basis([0.3, -0.5, 0.8]);
        assert!((b[0] - SH_C0).abs() < 1e-6);
        // integrate B_i B_j over the sphere with a fine grid
        let mut gram = [[0.0f64; 16]; 16];
        let (nt, np) = (200, 400);
        for i in 0..nt {
            let th = (i as f32 + 0.5) / nt as f32 * std::f32::consts::PI;
            for j in 0..np {
                let ph = (j as f32 + 0.5) / np as f32 * std::f32::consts::TAU;
                let bb = basis([th.sin() * ph.cos(), th.sin() * ph.sin(), th.cos()]);
                let w = f64::from(th.sin()) * (std::f64::consts::PI / nt as f64) * (std::f64::consts::TAU / np as f64);
                for p in 0..16 {
                    for q in 0..16 {
                        gram[p][q] += f64::from(bb[p]) * f64::from(bb[q]) * w;
                    }
                }
            }
        }
        for (p, row) in gram.iter().enumerate() {
            for (q, v) in row.iter().enumerate() {
                let want = if p == q { 1.0 } else { 0.0 };
                assert!((v - want).abs() < 0.01, "{p} {q}: {v}");
            }
        }
    }

    #[test]
    fn colour_uses_only_the_bands_asked_for() {
        let rest: Vec<f32> = (0..45).map(|i| (i as f32 * 0.37).sin() * 0.3).collect();
        let d = [0.2, 0.7, -0.4];
        let c0 = color([0.5; 3], &rest, 3, 0, d);
        let c1 = color([0.5; 3], &rest, 3, 1, d);
        let c3 = color([0.5; 3], &rest, 3, 3, d);
        assert!((c0[0] - (0.5 + SH_C0 * 0.5)).abs() < 1e-6);
        assert!(c0 != c1 && c1 != c3);
    }

    #[test]
    fn rotating_the_coefficients_rotates_the_colour_field() {
        let rest: Vec<f32> = (0..45).map(|i| (i as f32 * 1.3).cos() * 0.2).collect();
        for r in [rot_axis([0.0, 0.0, 1.0], 1.5707964), rot_axis([1.0, 2.0, -0.5], 0.9), rot_axis([0.3, -1.0, 0.2], 2.6)] {
            let mut turned = rest.clone();
            ShRotation::new(r, 3).apply(&mut turned);
            for d in [[0.1, 0.9, 0.3], [-0.7, 0.2, 0.5], [0.0, 0.0, 1.0], [0.6, -0.6, -0.5]] {
                // the new field at d equals the old field at Rᵀ d
                let back: [f32; 3] = std::array::from_fn(|i| r[0][i] * d[0] + r[1][i] * d[1] + r[2][i] * d[2]);
                let want = color([0.0; 3], &rest, 3, 3, back);
                let got = color([0.0; 3], &turned, 3, 3, d);
                for c in 0..3 {
                    // colours are clamped at zero, so compare only where both are positive
                    if want[c] > 0.0 && got[c] > 0.0 {
                        assert!((want[c] - got[c]).abs() < 1e-3, "{r:?} {d:?}: {want:?} {got:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_identity_rotation_changes_nothing() {
        let rest: Vec<f32> = (0..24).map(|i| i as f32 * 0.01).collect();
        let mut same = rest.clone();
        ShRotation::new([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], 2).apply(&mut same);
        assert!(rest.iter().zip(&same).all(|(a, b)| (a - b).abs() < 1e-4));
    }
}
