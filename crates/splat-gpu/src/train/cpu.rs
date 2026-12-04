//! The CPU reference for training: tile binning, front-to-back compositing and its backward pass,
//! following exactly the rules the GPU trainer follows (same tiles, same depth keys, same order,
//! same thresholds), so the two can be compared, and the gradients can be checked against finite
//! differences.

use super::model::{Proj, ProjCache, ProjGrad, STRIDE, T_MIN, TILE, TrainCamera, alpha_at, depth_key, project, project_backward};

/// A forward pass's results.
pub struct Forward {
    pub color: Vec<[f32; 3]>,
    /// Light left after the last splat, per pixel.
    pub t_final: Vec<f32>,
    /// How many entries of its tile's list each pixel used.
    pub used: Vec<u32>,
    pub proj: Vec<Option<(Proj, ProjCache)>>,
    /// Per tile, the splats that touch it, front to back.
    pub lists: Vec<Vec<u32>>,
}

/// Splats per tile, ordered by (depth key, index): the GPU's sort order.
pub fn bin(proj: &[Option<(Proj, ProjCache)>], cam: &TrainCamera, far: f32) -> Vec<Vec<u32>> {
    let (tx, ty) = cam.tiles();
    let mut lists: Vec<Vec<(u32, u32)>> = vec![Vec::new(); (tx * ty) as usize];
    for (i, p) in proj.iter().enumerate() {
        let Some((p, _)) = p else { continue };
        if p.tile_count() == 0 {
            continue;
        }
        let key = depth_key(p.depth, far);
        for y in p.tiles[1]..=p.tiles[3] {
            for x in p.tiles[0]..=p.tiles[2] {
                if let Some(l) = lists.get_mut((y * tx + x) as usize) {
                    l.push((key, i as u32));
                }
            }
        }
    }
    lists
        .into_iter()
        .map(|mut l| {
            l.sort_unstable();
            l.into_iter().map(|(_, i)| i).collect()
        })
        .collect()
}

pub fn forward(params: &[f32], cam: &TrainCamera, bg: [f32; 3], far: f32) -> Forward {
    let proj: Vec<Option<(Proj, ProjCache)>> = params.as_chunks::<STRIDE>().0.iter().map(|p| project(p, cam)).collect();
    let lists = bin(&proj, cam, far);
    let (w, h) = (cam.width as usize, cam.height as usize);
    let (tx, _) = cam.tiles();
    let mut color = vec![[0.0f32; 3]; w * h];
    let mut t_final = vec![1.0f32; w * h];
    let mut used = vec![0u32; w * h];
    for py in 0..h {
        for px in 0..w {
            let tile = (py as u32 / TILE) * tx + px as u32 / TILE;
            let Some(list) = lists.get(tile as usize) else { continue };
            let (mut t, mut c, mut last) = (1.0f32, [0.0f32; 3], 0u32);
            for (k, &i) in list.iter().enumerate() {
                let Some(Some((p, _))) = proj.get(i as usize) else { continue };
                let Some((alpha, _, _)) = alpha_at(p, px as f32 + 0.5, py as f32 + 0.5) else { continue };
                let next = t * (1.0 - alpha);
                if next < T_MIN {
                    break;
                }
                for (cc, pc) in c.iter_mut().zip(p.color) {
                    *cc += pc * alpha * t;
                }
                t = next;
                last = k as u32 + 1;
            }
            let at = py * w + px;
            if let (Some(o), Some(tf), Some(u)) = (color.get_mut(at), t_final.get_mut(at), used.get_mut(at)) {
                *o = std::array::from_fn(|ch| c[ch] + t * bg[ch]);
                *tf = t;
                *u = last;
            }
        }
    }
    Forward { color, t_final, used, proj, lists }
}

/// Gradients from a backward pass.
pub struct Backward {
    /// `STRIDE` floats per splat.
    pub params: Vec<f32>,
    pub background: [f32; 3],
    /// Per splat, the length of its 2D-mean gradient (what densification looks at).
    pub mean2d: Vec<f32>,
}

/// The gradients of a loss whose gradient with respect to the image is `dl` (per pixel, RGB).
pub fn backward(params: &[f32], cam: &TrainCamera, bg: [f32; 3], fwd: &Forward, dl: &[[f32; 3]]) -> Backward {
    let n = params.len() / STRIDE;
    let mut pg = vec![ProjGrad::default(); n];
    let mut gbg = [0.0f32; 3];
    let (w, h) = (cam.width as usize, cam.height as usize);
    let (tx, _) = cam.tiles();
    for py in 0..h {
        for px in 0..w {
            let at = py * w + px;
            let (Some(&d), Some(&tf), Some(&used)) = (dl.get(at), fwd.t_final.get(at), fwd.used.get(at)) else { continue };
            for ch in 0..3 {
                gbg[ch] += tf * d[ch];
            }
            let tile = (py as u32 / TILE) * tx + px as u32 / TILE;
            let Some(list) = fwd.lists.get(tile as usize) else { continue };
            let bg_dot: f32 = (0..3).map(|ch| bg[ch] * d[ch]).sum();
            let (mut t, mut accum, mut last_alpha, mut last_color) = (tf, [0.0f32; 3], 0.0f32, [0.0f32; 3]);
            for k in (0..used as usize).rev() {
                let Some(&i) = list.get(k) else { continue };
                let Some(Some((p, _))) = fwd.proj.get(i as usize) else { continue };
                let Some((alpha, gauss, dxy)) = alpha_at(p, px as f32 + 0.5, py as f32 + 0.5) else { continue };
                t /= 1.0 - alpha;
                let Some(g) = pg.get_mut(i as usize) else { continue };
                for (gc, dc) in g.color.iter_mut().zip(d) {
                    *gc += alpha * t * dc;
                }
                for ch in 0..3 {
                    accum[ch] = last_alpha * last_color[ch] + (1.0 - last_alpha) * accum[ch];
                }
                let mut dalpha: f32 = (0..3).map(|ch| (p.color[ch] - accum[ch]) * t * d[ch]).sum();
                dalpha += -tf / (1.0 - alpha) * bg_dot;
                last_alpha = alpha;
                last_color = p.color;
                if p.opacity * gauss >= 0.99 {
                    continue;
                }
                g.opacity += gauss * dalpha;
                let dpower = alpha * dalpha;
                let [dx, dy] = dxy;
                g.mean[0] += dpower * (p.conic[0] * dx + p.conic[1] * dy);
                g.mean[1] += dpower * (p.conic[2] * dy + p.conic[1] * dx);
                g.conic[0] += -0.5 * dx * dx * dpower;
                g.conic[2] += -0.5 * dy * dy * dpower;
                g.conic[1] += -dx * dy * dpower;
            }
        }
    }
    let mut out = vec![0.0f32; params.len()];
    let mut mean2d = vec![0.0f32; n];
    for (i, (p, g)) in params.as_chunks::<STRIDE>().0.iter().zip(&pg).enumerate() {
        let Some(Some((proj, cache))) = fwd.proj.get(i) else { continue };
        if let Some(o) = out.get_mut(i * STRIDE..(i + 1) * STRIDE) {
            project_backward(p, cam, proj, cache, g, o);
        }
        if let Some(m) = mean2d.get_mut(i) {
            *m = (g.mean[0] * g.mean[0] + g.mean[1] * g.mean[1]).sqrt();
        }
    }
    Backward { params: out, background: gbg, mean2d }
}
