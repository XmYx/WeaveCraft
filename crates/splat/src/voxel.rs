//! Collision voxels for walkable scenes: the drawn splats' centres are dropped into a regular grid
//! (cells with enough splats are solid), and every column that has a surface a person could stand
//! on, with head room above, is marked walkable.
//!
//! File format `.wcvx` (little endian): `WCVX`, version 1 (u32), grid size x, y, z (u32 each),
//! cell size (f32), grid origin x, y, z (f32 each, the corner of cell 0, 0, 0), the number of runs
//! (u32), then that many u32 run lengths alternating empty, solid, empty, … over the cells in
//! x-fastest, then z, then y order; then one byte per column (x-fastest, then z): 1 when the
//! column is walkable. Up is +Y.

use std::path::Path;

use crate::SplatError;
use crate::math::V3;
use crate::scene::Scene;

/// The most cells a grid may have.
pub const MAX_CELLS: usize = 1 << 26;

#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    /// Cell edge length in scene units (metres once the scene is scaled).
    pub cell: f32,
    /// Splats fainter than this are ignored.
    pub min_opacity: f32,
    /// Splats a cell needs to be solid.
    pub min_splats: u32,
    /// Head room a walker needs, in scene units.
    pub agent_height: f32,
}

impl Default for Options {
    fn default() -> Self {
        Options { cell: 0.1, min_opacity: 0.3, min_splats: 2, agent_height: 1.7 }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Grid {
    pub origin: V3,
    pub cell: f32,
    pub dims: [u32; 3],
    solid: Vec<bool>,
}

impl Grid {
    pub fn new(origin: V3, cell: f32, dims: [u32; 3]) -> Result<Grid, SplatError> {
        let n = cells(dims).ok_or(SplatError::Invalid("the grid is too large: use a bigger cell size"))?;
        if !(cell.is_finite() && cell > 0.0) || origin.iter().any(|v| !v.is_finite()) {
            return Err(SplatError::Invalid("the cell size must be positive"));
        }
        Ok(Grid { origin, cell, dims, solid: vec![false; n] })
    }

    fn index(&self, x: u32, y: u32, z: u32) -> Option<usize> {
        let [dx, dy, dz] = self.dims;
        (x < dx && y < dy && z < dz).then(|| (y as usize * dz as usize + z as usize) * dx as usize + x as usize)
    }

    pub fn is_solid(&self, x: u32, y: u32, z: u32) -> bool {
        self.index(x, y, z).and_then(|i| self.solid.get(i)).copied().unwrap_or(false)
    }

    pub fn set_solid(&mut self, x: u32, y: u32, z: u32, on: bool) {
        if let Some(i) = self.index(x, y, z)
            && let Some(c) = self.solid.get_mut(i)
        {
            *c = on;
        }
    }

    pub fn solid_count(&self) -> usize {
        self.solid.iter().filter(|c| **c).count()
    }

    /// The centre of a cell in scene space.
    pub fn centre(&self, x: u32, y: u32, z: u32) -> V3 {
        [self.origin[0] + (x as f32 + 0.5) * self.cell, self.origin[1] + (y as f32 + 0.5) * self.cell, self.origin[2] + (z as f32 + 0.5) * self.cell]
    }

    /// Whether a person can stand on the top of cell `x, y, z`: it is solid and the cells above it
    /// for `clearance` cells are free (above the grid counts as free).
    pub fn standable(&self, x: u32, y: u32, z: u32, clearance: u32) -> bool {
        self.is_solid(x, y, z) && (1..=clearance).all(|k| !self.is_solid(x, y + k, z))
    }

    /// Per column (x-fastest, then z): whether any cell in it is standable.
    pub fn walkable(&self, agent_height: f32) -> Vec<bool> {
        let clearance = (agent_height.max(0.0) / self.cell).ceil() as u32;
        let [dx, dy, dz] = self.dims;
        let mut out = Vec::with_capacity(dx as usize * dz as usize);
        for z in 0..dz {
            for x in 0..dx {
                out.push((0..dy).any(|y| self.standable(x, y, z, clearance)));
            }
        }
        out
    }
}

fn cells(dims: [u32; 3]) -> Option<usize> {
    let n = dims.iter().try_fold(1usize, |a, d| a.checked_mul(*d as usize))?;
    (n > 0 && n <= MAX_CELLS).then_some(n)
}

/// Drops the drawn splats of `scene` into a grid.
pub fn voxelize(scene: &Scene, o: &Options) -> Result<Grid, SplatError> {
    if !(o.cell.is_finite() && o.cell > 0.0) {
        return Err(SplatError::Invalid("the cell size must be positive"));
    }
    let (lo, hi) = scene.bounds().ok_or(SplatError::Invalid("there are no splats to voxelize"))?;
    let origin = lo.map(|v| v - 0.5 * o.cell);
    let dims: [u32; 3] = std::array::from_fn(|k| (((hi[k] - origin[k]) / o.cell).floor() as i64 + 2).clamp(1, i64::from(u32::MAX)) as u32);
    let mut grid = Grid::new(origin, o.cell, dims)?;
    let mut counts = vec![0u8; grid.solid.len()];
    for obj in scene.objects.iter().filter(|obj| obj.visible) {
        for i in obj.shown() {
            let (Some(p), Some(a)) = (obj.cloud.pos.get(i), obj.cloud.opacity.get(i)) else { continue };
            if *a < o.min_opacity {
                continue;
            }
            let c: [u32; 3] = std::array::from_fn(|k| (((p[k] - origin[k]) / o.cell).floor().max(0.0) as u32).min(dims[k] - 1));
            if let Some(slot) = grid.index(c[0], c[1], c[2]).and_then(|ix| counts.get_mut(ix)) {
                *slot = slot.saturating_add(1);
            }
        }
    }
    let need = o.min_splats.clamp(1, 255) as u8;
    for (cell, n) in grid.solid.iter_mut().zip(&counts) {
        *cell = *n >= need;
    }
    Ok(grid)
}

/// The `.wcvx` bytes of a grid and its walkable columns.
pub fn encode(grid: &Grid, walkable: &[bool]) -> Vec<u8> {
    let mut runs: Vec<u32> = Vec::new();
    let mut state = false;
    let mut len = 0u32;
    for c in &grid.solid {
        if *c == state {
            len += 1;
        } else {
            runs.push(len);
            state = *c;
            len = 1;
        }
    }
    runs.push(len);
    let mut out = Vec::with_capacity(48 + runs.len() * 4 + walkable.len());
    out.extend_from_slice(b"WCVX");
    out.extend_from_slice(&1u32.to_le_bytes());
    grid.dims.iter().for_each(|d| out.extend_from_slice(&d.to_le_bytes()));
    out.extend_from_slice(&grid.cell.to_le_bytes());
    grid.origin.iter().for_each(|v| out.extend_from_slice(&v.to_le_bytes()));
    out.extend_from_slice(&(runs.len() as u32).to_le_bytes());
    runs.iter().for_each(|r| out.extend_from_slice(&r.to_le_bytes()));
    out.extend(walkable.iter().map(|w| u8::from(*w)));
    out
}

fn word(b: &[u8], at: usize) -> Option<[u8; 4]> {
    b.get(at..at.checked_add(4)?)?.try_into().ok()
}

/// Reads a `.wcvx` file.
pub fn decode(b: &[u8]) -> Result<(Grid, Vec<bool>), SplatError> {
    let bad = || SplatError::Invalid("not a collision voxel file");
    if b.get(..4) != Some(b"WCVX") || u32::from_le_bytes(word(b, 4).ok_or_else(bad)?) != 1 {
        return Err(bad());
    }
    let u = |at| word(b, at).map(u32::from_le_bytes).ok_or_else(bad);
    let f = |at| word(b, at).map(f32::from_le_bytes).ok_or_else(bad);
    let dims = [u(8)?, u(12)?, u(16)?];
    let mut grid = Grid::new([f(24)?, f(28)?, f(32)?], f(20)?, dims)?;
    let runs = u(36)? as usize;
    let mut at = 40;
    let (mut state, mut pos) = (false, 0usize);
    for _ in 0..runs {
        let len = u(at)? as usize;
        at += 4;
        let end = pos.checked_add(len).filter(|e| *e <= grid.solid.len()).ok_or_else(bad)?;
        if state && let Some(s) = grid.solid.get_mut(pos..end) {
            s.fill(true);
        }
        pos = end;
        state = !state;
    }
    if pos != grid.solid.len() {
        return Err(bad());
    }
    let columns = dims[0] as usize * dims[2] as usize;
    let walk = b.get(at..at.checked_add(columns).ok_or_else(bad)?).ok_or_else(bad)?;
    Ok((grid, walk.iter().map(|v| *v != 0).collect()))
}

/// What an export wrote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exported {
    pub dims: [u32; 3],
    pub solid: usize,
    pub walkable: usize,
}

/// Voxelizes the scene and writes the `.wcvx` file.
pub fn export(scene: &Scene, o: &Options, path: &Path) -> Result<Exported, SplatError> {
    let grid = voxelize(scene, o)?;
    let walk = grid.walkable(o.agent_height);
    std::fs::write(path, encode(&grid, &walk)).map_err(|e| SplatError::Io(format!("{}: {e}", path.display())))?;
    Ok(Exported { dims: grid.dims, solid: grid.solid_count(), walkable: walk.iter().filter(|w| **w).count() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use weavecraft_splat_format::Cloud;

    /// A floor of splats 0.05 apart from 0 to 10 in x and z, and a low slab over x < 5 at y = 1.
    fn room() -> Scene {
        let mut c = Cloud::new(0);
        let mut put = |x: f32, y: f32, z: f32| c.push([x, y, z], [0.05; 3], [1.0, 0.0, 0.0, 0.0], 0.9, [0.0; 3], &[]);
        for i in 0..200 {
            for j in 0..200 {
                let (x, z) = (i as f32 * 0.05, j as f32 * 0.05);
                put(x, 0.0, z);
                if x < 5.0 {
                    put(x, 1.0, z);
                }
            }
        }
        Scene::from_cloud("room", c)
    }

    #[test]
    fn a_room_becomes_solid_cells_and_walkable_columns() {
        let o = Options { cell: 0.25, min_splats: 2, ..Options::default() };
        let g = voxelize(&room(), &o).unwrap();
        assert!(g.solid_count() > 1000, "{}", g.solid_count());
        // open floor is standable, the floor under the low slab is not (1.7 m of head room is needed)
        let (ox, oz) = (((7.0 - g.origin[0]) / g.cell) as u32, ((5.0 - g.origin[2]) / g.cell) as u32);
        let floor = ((0.0 - g.origin[1]) / g.cell) as u32;
        assert!(g.standable(ox, floor, oz, 7), "open floor");
        let ux = ((2.0 - g.origin[0]) / g.cell) as u32;
        assert!(!g.standable(ux, floor, oz, 7), "floor under the slab");
        let walk = g.walkable(1.7);
        assert_eq!(walk.len(), g.dims[0] as usize * g.dims[2] as usize);
        assert!(walk.iter().filter(|w| **w).count() > walk.len() / 2);
    }

    #[test]
    fn files_round_trip_and_hostile_ones_are_refused() {
        let o = Options { cell: 0.5, min_splats: 1, ..Options::default() };
        let g = voxelize(&room(), &o).unwrap();
        let walk = g.walkable(1.7);
        let bytes = encode(&g, &walk);
        let (back, bw) = decode(&bytes).unwrap();
        assert_eq!((back, bw), (g, walk));
        for cut in [0, 3, 20, 39, bytes.len() - 1] {
            assert!(decode(&bytes[..cut]).is_err(), "{cut}");
        }
        let mut huge = bytes.clone();
        huge[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode(&huge).is_err());
        assert!(decode(b"WCVX").is_err() && decode(b"nope").is_err());
    }

    #[test]
    fn too_fine_a_grid_or_an_empty_scene_is_refused() {
        assert!(voxelize(&room(), &Options { cell: 0.001, ..Options::default() }).is_err());
        assert!(voxelize(&room(), &Options { cell: 0.0, ..Options::default() }).is_err());
        assert!(voxelize(&Scene::default(), &Options::default()).is_err());
    }

    #[test]
    fn exporting_writes_the_file() {
        let path = std::env::temp_dir().join(format!("weavecraft-voxel-{}.wcvx", std::process::id()));
        let done = export(&room(), &Options { cell: 0.25, ..Options::default() }, &path).unwrap();
        assert!(done.solid > 0 && done.walkable > 0);
        assert!(decode(&std::fs::read(&path).unwrap()).is_ok());
        std::fs::remove_file(&path).unwrap();
    }
}
