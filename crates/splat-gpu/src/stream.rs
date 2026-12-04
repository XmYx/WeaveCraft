//! Streaming scenes larger than GPU memory.
//!
//! A [`StreamScene`] cuts a scene into spatial cells, each with a full level and coarser levels
//! of detail (every coarser level merges the splats of the finer one in eight-times-larger
//! groups). The cells live in a [`CellStore`]: in memory, or in a cache file on disk that is read
//! back on demand, so the scene need not fit in RAM either.
//!
//! Each frame, [`Streamer::frame`] ranks the cells by how large they look, picks a level for each
//! so the whole stays within a GPU splat budget, writes only the cells that changed into free
//! ranges of the GPU's splat pool, and draws. When the device is lost, or a new renderer replaces
//! it, every cell is written again on the next frame.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::pack::{SPLAT_BYTES, pack, unpack};
use crate::{Error, Frame, Gaussian, RenderOptions, Renderer, View};

/// The most splats one cell holds at its finest level.
pub const CELL_SPLATS: usize = 32_768;
/// The levels kept per cell (finest first).
pub const LEVELS: usize = 3;
/// Allocation granularity in the GPU pool.
const GRAIN: usize = 256;

/// A cell: where it is and how big each level is.
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub center: [f32; 3],
    pub radius: f32,
    /// Splats at each level, finest first.
    pub sizes: Vec<u32>,
}

/// Where cells' splats are kept.
pub trait CellStore: Send {
    /// The splats of `level` of `cell`.
    fn load(&mut self, cell: u32, level: u8) -> Result<Vec<Gaussian>, Error>;
}

/// Cells in memory.
pub struct MemoryStore {
    data: HashMap<(u32, u8), Vec<Gaussian>>,
}

impl CellStore for MemoryStore {
    fn load(&mut self, cell: u32, level: u8) -> Result<Vec<Gaussian>, Error> {
        self.data.get(&(cell, level)).cloned().ok_or(Error::Gpu(format!("no cell {cell} level {level}")))
    }
}

/// Cells in a cache file, packed as the GPU stores them, read when needed. The file is removed
/// when the store is dropped.
pub struct FileStore {
    path: PathBuf,
    file: File,
    at: HashMap<(u32, u8), (u64, u32)>,
}

impl FileStore {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for FileStore {
    fn drop(&mut self) {
        // the cache is ours alone; leaving it would only fill the disk
        let _ = std::fs::remove_file(&self.path);
    }
}

impl CellStore for FileStore {
    fn load(&mut self, cell: u32, level: u8) -> Result<Vec<Gaussian>, Error> {
        let &(offset, len) = self.at.get(&(cell, level)).ok_or(Error::Gpu(format!("no cell {cell} level {level}")))?;
        let path = self.path.display().to_string();
        let io = |e: std::io::Error| Error::Gpu(format!("{path}: {e}"));
        self.file.seek(SeekFrom::Start(offset)).map_err(io)?;
        let mut buf = vec![0u8; len as usize * SPLAT_BYTES];
        self.file.read_exact(&mut buf).map_err(io)?;
        Ok(buf
            .as_chunks::<SPLAT_BYTES>()
            .0
            .iter()
            .map(|c| unpack(&std::array::from_fn(|k| u32::from_le_bytes([c[4 * k], c[4 * k + 1], c[4 * k + 2], c[4 * k + 3]]))))
            .collect())
    }
}

/// A scene cut into cells with levels of detail.
pub struct StreamScene {
    pub cells: Vec<Cell>,
    store: Box<dyn CellStore>,
}

/// The coarser level of `splats`: groups in a grid of `per_side`³ over the cell merged into one
/// splat each, weighted by opacity × volume.
fn coarser(splats: &[Gaussian], center: [f32; 3], radius: f32, per_side: usize) -> Vec<Gaussian> {
    let n = per_side.max(1);
    let size = (2.0 * radius / n as f32).max(1e-12);
    let mut groups: HashMap<[usize; 3], Vec<&Gaussian>> = HashMap::new();
    for g in splats {
        let k = std::array::from_fn(|a| (((g.pos[a] - (center[a] - radius)) / size).floor().max(0.0) as usize).min(n - 1));
        groups.entry(k).or_default().push(g);
    }
    let mut keys: Vec<[usize; 3]> = groups.keys().copied().collect();
    keys.sort_unstable();
    keys.iter()
        .filter_map(|k| groups.get(k))
        .map(|gs| {
            let w: Vec<f32> = gs.iter().map(|g| (g.opacity.clamp(0.0, 1.0) * g.scale.iter().map(|s| s.abs()).product::<f32>()).max(1e-30)).collect();
            let total: f32 = w.iter().sum();
            let mean = |f: &dyn Fn(&Gaussian) -> f32| gs.iter().zip(&w).map(|(g, w)| f(g) * w).sum::<f32>() / total;
            let pos = [mean(&|g| g.pos[0]), mean(&|g| g.pos[1]), mean(&|g| g.pos[2])];
            let color = [mean(&|g| g.color[0]), mean(&|g| g.color[1]), mean(&|g| g.color[2])];
            // the spread of the group plus its members' own size
            let spread = mean(&|g| (0..3).map(|a| (g.pos[a] - pos[a]).powi(2)).sum::<f32>() / 3.0 + g.scale.iter().map(|s| s * s).sum::<f32>() / 3.0);
            let s = spread.max(0.0).sqrt();
            let opacity = 1.0 - gs.iter().map(|g| 1.0 - g.opacity.clamp(0.0, 1.0)).product::<f32>();
            Gaussian { pos, scale: [s; 3], rot: [1.0, 0.0, 0.0, 0.0], color, opacity: opacity.min(0.99) }
        })
        .collect()
}

impl StreamScene {
    /// Cuts `splats` into cells and builds their levels. With `cache`, the cells go to that file
    /// and only their sizes stay in memory.
    pub fn build(splats: &[Gaussian], cache: Option<&Path>) -> Result<StreamScene, Error> {
        let finite: Vec<&Gaussian> = splats.iter().filter(|g| g.pos.iter().chain(g.scale.iter()).all(|v| v.is_finite())).collect();
        let mut lo = [f32::MAX; 3];
        let mut hi = [f32::MIN; 3];
        for g in &finite {
            for a in 0..3 {
                lo[a] = lo[a].min(g.pos[a]);
                hi[a] = hi[a].max(g.pos[a]);
            }
        }
        // a uniform grid with about half a full cell per occupied cell on average
        let cells_wanted = (finite.len() / (CELL_SPLATS / 2)).max(1) as f32;
        let side = cells_wanted.cbrt().ceil().max(1.0) as usize;
        let ext: [f32; 3] = std::array::from_fn(|a| (hi[a] - lo[a]).max(1e-6));
        let mut bins: HashMap<[usize; 3], Vec<Gaussian>> = HashMap::new();
        for g in &finite {
            let k = std::array::from_fn(|a| (((g.pos[a] - lo[a]) / ext[a] * side as f32) as usize).min(side - 1));
            bins.entry(k).or_default().push(**g);
        }
        // an overfull bin is cut into pieces that each fit a cell
        let mut keys: Vec<[usize; 3]> = bins.keys().copied().collect();
        keys.sort_unstable();
        let mut groups: Vec<Vec<Gaussian>> = Vec::new();
        for k in keys {
            if let Some(b) = bins.remove(&k) {
                for part in b.chunks(CELL_SPLATS) {
                    groups.push(part.to_vec());
                }
            }
        }
        let mut cells = Vec::with_capacity(groups.len());
        let mut levels: Vec<((u32, u8), Vec<Gaussian>)> = Vec::new();
        for (ci, g) in groups.into_iter().enumerate() {
            let n = g.len().max(1) as f32;
            let center: [f32; 3] = std::array::from_fn(|a| g.iter().map(|s| s.pos[a]).sum::<f32>() / n);
            let radius = g
                .iter()
                .map(|s| (0..3).map(|a| (s.pos[a] - center[a]).powi(2)).sum::<f32>().sqrt() + 3.0 * s.scale.iter().fold(0.0f32, |m, v| m.max(v.abs())))
                .fold(1e-6f32, f32::max);
            let mut sizes = vec![g.len() as u32];
            let mut prev = g.clone();
            levels.push(((ci as u32, 0), g));
            for l in 1..LEVELS {
                let per_side = (prev.len() as f32 / 8.0).cbrt().ceil().max(1.0) as usize;
                let c = coarser(&prev, center, radius, per_side);
                sizes.push(c.len() as u32);
                levels.push(((ci as u32, l as u8), c.clone()));
                prev = c;
            }
            cells.push(Cell { center, radius, sizes });
        }
        let store: Box<dyn CellStore> = match cache {
            None => Box::new(MemoryStore { data: levels.into_iter().collect() }),
            Some(path) => {
                let shown = path.display().to_string();
                let io = |e: std::io::Error| Error::Gpu(format!("{shown}: {e}"));
                let mut file = File::options().read(true).write(true).create(true).truncate(true).open(path).map_err(io)?;
                let mut at = HashMap::new();
                let mut offset = 0u64;
                for (key, splats) in levels {
                    let bytes: Vec<u8> = splats.iter().flat_map(|g| pack(g).into_iter().flat_map(u32::to_le_bytes)).collect();
                    file.write_all(&bytes).map_err(io)?;
                    at.insert(key, (offset, splats.len() as u32));
                    offset += bytes.len() as u64;
                }
                file.flush().map_err(io)?;
                Box::new(FileStore { path: path.to_path_buf(), file, at })
            }
        };
        Ok(StreamScene { cells, store })
    }

    /// Splats in the whole scene at its finest level.
    pub fn total(&self) -> usize {
        self.cells.iter().map(|c| c.sizes.first().copied().unwrap_or(0) as usize).sum()
    }

    /// The level to draw each cell at for `view`, within `budget` splats: `None` for cells out of
    /// view or past the budget. Every visible cell first gets its coarsest level, then the cells
    /// that look largest get finer ones, never finer than about one splat per pixel they cover.
    pub fn plan(&self, view: &View, width: u32, height: u32, budget: usize) -> Vec<Option<u8>> {
        let mut out: Vec<Option<u8>> = vec![None; self.cells.len()];
        let mut ranked: Vec<(f32, usize)> = Vec::new();
        for (i, c) in self.cells.iter().enumerate() {
            let pv: [f32; 3] = std::array::from_fn(|r| view.m[r][0] * c.center[0] + view.m[r][1] * c.center[1] + view.m[r][2] * c.center[2] + view.t[r]);
            let z = pv[2] + view.distance;
            if !z.is_finite() || z + c.radius < 1e-3 {
                continue;
            }
            let zc = z.max(c.radius).max(1e-3);
            let (x, y) = (view.cx + pv[0] * view.focal / zc, view.cy - pv[1] * view.focal / zc);
            let r = view.focal * c.radius / zc;
            if !(x + r >= 0.0 && y + r >= 0.0 && x - r <= width as f32 && y - r <= height as f32) {
                continue;
            }
            ranked.push((r, i));
        }
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
        let size_at = |c: &Cell, l: usize| c.sizes.get(l).copied().unwrap_or(0) as usize;
        let mut used = 0usize;
        for &(_, i) in &ranked {
            if let Some(c) = self.cells.get(i) {
                let l = c.sizes.len().saturating_sub(1);
                let n = size_at(c, l);
                if used + n <= budget
                    && let Some(o) = out.get_mut(i)
                {
                    used += n;
                    *o = Some(l as u8);
                }
            }
        }
        for &(r, i) in &ranked {
            let Some(c) = self.cells.get(i) else { continue };
            let Some(Some(mut l)) = out.get(i).copied() else { continue };
            let want = (std::f32::consts::PI * r * r).max(1.0) as usize;
            while l > 0 {
                let (now, finer) = (size_at(c, l as usize), size_at(c, l as usize - 1));
                if now >= want || used - now + finer > budget {
                    break;
                }
                used = used - now + finer;
                l -= 1;
            }
            if let Some(o) = out.get_mut(i) {
                *o = Some(l);
            }
        }
        out
    }
}

/// Free ranges of the GPU pool, first fit, in whole grains.
struct Pool {
    free: Vec<(usize, usize)>,
}

impl Pool {
    fn new(size: usize) -> Pool {
        Pool { free: vec![(0, size)] }
    }

    fn take(&mut self, len: usize) -> Option<usize> {
        let len = len.next_multiple_of(GRAIN).max(GRAIN);
        let k = self.free.iter().position(|&(_, l)| l >= len)?;
        let (start, l) = *self.free.get(k)?;
        if l == len {
            self.free.remove(k);
        } else if let Some(f) = self.free.get_mut(k) {
            *f = (start + len, l - len);
        }
        Some(start)
    }

    fn give(&mut self, start: usize, len: usize) {
        let len = len.next_multiple_of(GRAIN).max(GRAIN);
        self.free.push((start, len));
        self.free.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::with_capacity(self.free.len());
        for &(s, l) in &self.free {
            match merged.last_mut() {
                Some(last) if last.0 + last.1 == s => last.1 += l,
                _ => merged.push((s, l)),
            }
        }
        self.free = merged;
    }
}

/// What a frame did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamStats {
    /// Cells drawn.
    pub cells: usize,
    /// Splats drawn.
    pub splats: usize,
    /// Cells written to the GPU this frame.
    pub uploaded: usize,
    /// Whether every cell was written again (a new or recovered device).
    pub refilled: bool,
}

/// Keeps a [`StreamScene`]'s chosen cells on the GPU.
pub struct Streamer {
    scene: StreamScene,
    budget: usize,
    resident: HashMap<u32, (u8, usize, usize)>,
    pool: Pool,
    renderer_id: Option<u64>,
}

impl Streamer {
    /// Streams `scene` with at most `budget` splats on the GPU at once.
    pub fn new(scene: StreamScene, budget: usize) -> Streamer {
        let budget = budget.max(GRAIN).next_multiple_of(GRAIN);
        Streamer { scene, budget, resident: HashMap::new(), pool: Pool::new(budget), renderer_id: None }
    }

    pub fn scene(&self) -> &StreamScene {
        &self.scene
    }

    /// Forgets what is on the GPU (after a device loss); the next frame writes everything again.
    pub fn invalidate(&mut self) {
        self.resident.clear();
        self.pool = Pool::new(self.budget);
        self.renderer_id = None;
    }

    /// Plans, uploads what changed and draws one frame.
    pub fn frame(&mut self, r: &mut Renderer, view: &View, opts: &RenderOptions) -> Result<(Frame, StreamStats), Error> {
        let out = self.frame_inner(r, view, opts);
        if matches!(out, Err(Error::DeviceLost)) {
            self.invalidate();
        }
        out
    }

    fn frame_inner(&mut self, r: &mut Renderer, view: &View, opts: &RenderOptions) -> Result<(Frame, StreamStats), Error> {
        let mut stats = StreamStats::default();
        if self.renderer_id != Some(r.id()) {
            self.invalidate();
            self.budget = self.budget.min(r.capacity() / GRAIN * GRAIN).max(GRAIN);
            self.pool = Pool::new(self.budget);
            r.reserve(self.budget, true)?;
            self.renderer_id = Some(r.id());
            stats.refilled = true;
        }
        // headroom, so fragmentation of the pool does not starve the plan
        let plan = self.scene.plan(view, opts.width, opts.height, self.budget - self.budget / 8);
        let stale: Vec<u32> = self.resident.iter().filter(|(c, (l, _, _))| plan.get(**c as usize).copied().flatten() != Some(*l)).map(|(c, _)| *c).collect();
        for c in stale {
            if let Some((_, start, len)) = self.resident.remove(&c) {
                r.write_range(start, &vec![Gaussian::default(); len])?;
                self.pool.give(start, len);
            }
        }
        for (c, level) in plan.iter().enumerate() {
            let (Some(level), c) = (level, c as u32) else { continue };
            if self.resident.contains_key(&c) {
                continue;
            }
            let splats = self.scene.store.load(c, *level)?;
            let Some(start) = self.pool.take(splats.len()) else { continue };
            r.write_range(start, &splats)?;
            self.resident.insert(c, (*level, start, splats.len()));
            stats.uploaded += 1;
        }
        stats.cells = self.resident.len();
        stats.splats = self.resident.values().map(|v| v.2).sum();
        Ok((r.render(view, opts)?, stats))
    }

    /// [`Streamer::frame`] on the process-wide renderer: after a device loss the renderer is
    /// reopened, and the cells are written again on the next call.
    pub fn frame_shared(&mut self, view: &View, opts: &RenderOptions) -> Result<(Frame, StreamStats), Error> {
        crate::with_shared(|r| self.frame(r, view, opts))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid_scene(n_side: usize) -> Vec<Gaussian> {
        let mut v = Vec::new();
        for z in 0..n_side {
            for y in 0..n_side {
                for x in 0..n_side {
                    let p = [x, y, z].map(|k| k as f32 / n_side as f32 * 2.0 - 1.0);
                    v.push(Gaussian {
                        pos: p,
                        scale: [0.6 / n_side as f32; 3],
                        rot: [1.0, 0.0, 0.0, 0.0],
                        color: [0.5 + 0.5 * p[0], 0.5, 0.5 - 0.5 * p[2]],
                        opacity: 0.9,
                    });
                }
            }
        }
        v
    }

    fn view() -> View {
        View::orbit([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], 96, 96, 3.5, 50.0)
    }

    #[test]
    fn cells_cover_the_scene_and_levels_shrink() {
        let s = grid_scene(40);
        let scene = StreamScene::build(&s, None).unwrap();
        assert_eq!(scene.total(), s.len());
        assert!(scene.cells.len() > 1);
        for c in &scene.cells {
            assert!(c.sizes.windows(2).all(|w| w[1] <= w[0] && w[1] > 0), "{:?}", c.sizes);
        }
    }

    #[test]
    fn a_plan_stays_within_its_budget_and_prefers_near_cells() {
        let scene = StreamScene::build(&grid_scene(40), None).unwrap();
        let budget = 20_000;
        let plan = scene.plan(&view(), 96, 96, budget);
        let used: usize = plan.iter().enumerate().filter_map(|(i, l)| l.map(|l| scene.cells[i].sizes[l as usize] as usize)).sum();
        assert!(used <= budget && used > 0, "{used}");
        // a camera looking away sees nothing
        let away = View { distance: -10.0, ..view() };
        assert!(scene.plan(&away, 96, 96, budget).iter().all(Option::is_none));
    }

    #[test]
    fn the_file_store_reads_back_what_was_written_and_cleans_up() {
        let s = grid_scene(12);
        let path = std::env::temp_dir().join(format!("wc-splat-stream-{}.cache", std::process::id()));
        {
            let mut a = StreamScene::build(&s, Some(&path)).unwrap();
            let mut b = StreamScene::build(&s, None).unwrap();
            assert!(path.exists());
            for c in 0..a.cells.len() as u32 {
                let (fa, fb) = (a.store.load(c, 0).unwrap(), b.store.load(c, 0).unwrap());
                assert_eq!(fa.len(), fb.len());
                for (x, y) in fa.iter().zip(&fb) {
                    assert_eq!(*x, crate::pack::quantized(y));
                }
            }
            assert!(a.store.load(9999, 0).is_err());
        }
        assert!(!path.exists());
    }

    #[test]
    fn the_pool_reuses_freed_ranges() {
        let mut p = Pool::new(1024);
        let a = p.take(300).unwrap();
        let b = p.take(300).unwrap();
        assert!(p.take(1000).is_none());
        p.give(a, 300);
        p.give(b, 300);
        assert_eq!(p.take(1000), Some(0));
    }

    fn turn() -> std::sync::MutexGuard<'static, ()> {
        crate::tests::turn()
    }

    #[test]
    fn streaming_draws_within_budget_and_recovers_from_a_lost_device() {
        let _t = turn();
        let Ok(mut r) = Renderer::new() else { return };
        let scene = StreamScene::build(&grid_scene(40), None).unwrap();
        let mut st = Streamer::new(scene, 24_000);
        let opts = RenderOptions { width: 96, height: 96, ..RenderOptions::default() };
        let (f1, s1) = st.frame(&mut r, &view(), &opts).unwrap();
        assert!(s1.refilled && s1.splats <= 24_000 && s1.cells > 0);
        assert!(f1.px.iter().any(|p| p[0] > 0.2));
        // the same view again writes nothing new
        let (_, s2) = st.frame(&mut r, &view(), &opts).unwrap();
        assert_eq!(s2.uploaded, 0);
        // lose the device: the frame fails cleanly, and a new renderer is filled again
        r.gpu().device.destroy();
        let mut failed = false;
        for _ in 0..20 {
            if st.frame(&mut r, &view(), &opts).is_err() {
                failed = true;
                break;
            }
        }
        assert!(failed);
        drop(r);
        let Ok(mut r2) = Renderer::new() else { return };
        let (f3, s3) = st.frame(&mut r2, &view(), &opts).unwrap();
        assert!(s3.refilled && s3.uploaded > 0);
        let diff: f32 = f1.px.iter().zip(&f3.px).map(|(a, b)| (a[0] - b[0]).abs()).sum::<f32>() / f1.px.len() as f32;
        assert!(diff < 0.01, "{diff}");
    }
}
