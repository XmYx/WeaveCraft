//! The small vector and rotation maths the edits share. Orientations are quaternions (w, x, y, z)
//! and rotations are row-major 3×3 matrices.

pub type V3 = [f32; 3];
pub type M3 = [[f32; 3]; 3];

pub const IDENTITY: M3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

pub fn fin(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

pub fn fin3(v: V3) -> V3 {
    v.map(fin)
}

pub fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub fn scale(a: V3, s: f32) -> V3 {
    a.map(|v| v * s)
}

pub fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

pub fn len(a: V3) -> f32 {
    dot(a, a).sqrt()
}

/// `a` made unit length, or `None` when it has no direction.
pub fn unit(a: V3) -> Option<V3> {
    let n = len(a);
    (n.is_finite() && n > 1e-12).then(|| scale(a, 1.0 / n))
}

pub fn mul_vec(m: M3, v: V3) -> V3 {
    [dot(m[0], v), dot(m[1], v), dot(m[2], v)]
}

pub fn mul(a: M3, b: M3) -> M3 {
    std::array::from_fn(|r| std::array::from_fn(|c| a[r][0] * b[0][c] + a[r][1] * b[1][c] + a[r][2] * b[2][c]))
}

/// Rotation by Euler angles in degrees, X then Y then Z (the engine's convention).
pub fn euler_deg(r: V3) -> M3 {
    let [rx, ry, rz] = r.map(|d| fin(d).to_radians());
    let (sx, cx) = rx.sin_cos();
    let (sy, cy) = ry.sin_cos();
    let (sz, cz) = rz.sin_cos();
    [[cz * cy, cz * sy * sx - sz * cx, cz * sy * cx + sz * sx], [sz * cy, sz * sy * sx + cz * cx, sz * sy * cx - cz * sx], [-sy, cy * sx, cy * cx]]
}

/// The shortest rotation taking unit vector `a` to unit vector `b`.
pub fn between(a: V3, b: V3) -> M3 {
    let v = cross(a, b);
    let c = dot(a, b);
    if c > 1.0 - 1e-7 {
        return IDENTITY;
    }
    if c < -1.0 + 1e-7 {
        // half a turn about any axis perpendicular to a
        let axis = unit(if a[0].abs() < 0.9 { cross(a, [1.0, 0.0, 0.0]) } else { cross(a, [0.0, 1.0, 0.0]) }).unwrap_or([0.0, 1.0, 0.0]);
        return std::array::from_fn(|r| std::array::from_fn(|k| 2.0 * axis[r] * axis[k] - if r == k { 1.0 } else { 0.0 }));
    }
    let k = 1.0 / (1.0 + c);
    [
        [v[0] * v[0] * k + c, v[0] * v[1] * k - v[2], v[0] * v[2] * k + v[1]],
        [v[0] * v[1] * k + v[2], v[1] * v[1] * k + c, v[1] * v[2] * k - v[0]],
        [v[0] * v[2] * k - v[1], v[1] * v[2] * k + v[0], v[2] * v[2] * k + c],
    ]
}

pub fn quat_mul(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[0] * b[0] - a[1] * b[1] - a[2] * b[2] - a[3] * b[3],
        a[0] * b[1] + a[1] * b[0] + a[2] * b[3] - a[3] * b[2],
        a[0] * b[2] - a[1] * b[3] + a[2] * b[0] + a[3] * b[1],
        a[0] * b[3] + a[1] * b[2] - a[2] * b[1] + a[3] * b[0],
    ]
}

pub fn quat_to_mat(q: [f32; 4]) -> M3 {
    let [w, x, y, z] = weavecraft_splat_format::normalize(q);
    [
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - w * z), 2.0 * (x * z + w * y)],
        [2.0 * (x * y + w * z), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - w * x)],
        [2.0 * (x * z - w * y), 2.0 * (y * z + w * x), 1.0 - 2.0 * (x * x + y * y)],
    ]
}

/// The orientation of a pure rotation matrix.
pub fn mat_to_quat(m: M3) -> [f32; 4] {
    let tr = m[0][0] + m[1][1] + m[2][2];
    let q = if tr > 0.0 {
        let s = (tr + 1.0).sqrt() * 2.0;
        [0.25 * s, (m[2][1] - m[1][2]) / s, (m[0][2] - m[2][0]) / s, (m[1][0] - m[0][1]) / s]
    } else if m[0][0] > m[1][1] && m[0][0] > m[2][2] {
        let s = (1.0 + m[0][0] - m[1][1] - m[2][2]).max(1e-12).sqrt() * 2.0;
        [(m[2][1] - m[1][2]) / s, 0.25 * s, (m[0][1] + m[1][0]) / s, (m[0][2] + m[2][0]) / s]
    } else if m[1][1] > m[2][2] {
        let s = (1.0 + m[1][1] - m[0][0] - m[2][2]).max(1e-12).sqrt() * 2.0;
        [(m[0][2] - m[2][0]) / s, (m[0][1] + m[1][0]) / s, 0.25 * s, (m[1][2] + m[2][1]) / s]
    } else {
        let s = (1.0 + m[2][2] - m[0][0] - m[1][1]).max(1e-12).sqrt() * 2.0;
        [(m[1][0] - m[0][1]) / s, (m[0][2] + m[2][0]) / s, (m[1][2] + m[2][1]) / s, 0.25 * s]
    };
    weavecraft_splat_format::normalize(q)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quaternions_and_matrices_agree() {
        let r = euler_deg([20.0, -70.0, 130.0]);
        let q = mat_to_quat(r);
        let back = quat_to_mat(q);
        for i in 0..3 {
            for j in 0..3 {
                assert!((r[i][j] - back[i][j]).abs() < 1e-5);
            }
        }
    }

    #[test]
    fn between_turns_one_direction_into_another() {
        for (a, b) in [([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]), ([0.0, 1.0, 0.0], [0.0, -1.0, 0.0]), ([0.3, 0.9, -0.1], [0.0, 1.0, 0.0])] {
            let (a, b) = (unit(a).unwrap(), unit(b).unwrap());
            let out = mul_vec(between(a, b), a);
            assert!(len(sub(out, b)) < 1e-4, "{a:?} {b:?} {out:?}");
        }
    }
}
