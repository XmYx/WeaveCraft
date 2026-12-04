//! GPU radix sort of (key, value) pairs: stable, least significant digit first, four passes of
//! eight bits over 32-bit keys. Used to order splats back to front, and by training to order
//! splats by tile and depth.

use crate::Error;
use crate::gpu::{Gpu, grid, groups_for};
use crate::pack::le_bytes;

/// Keys one histogram or scatter workgroup handles (must match sort.wgsl and scatter.wgsl).
pub const BLOCK: u32 = 4096;
/// The scan's block (must match scan.wgsl).
const SCAN_BLOCK: u32 = 1024;
/// The most pairs one sort takes.
pub const MAX_PAIRS: u32 = 1 << 30;

/// The sort's compute pipelines (one set per device).
pub struct SortPipelines {
    histogram: wgpu::ComputePipeline,
    scatter: wgpu::ComputePipeline,
    reduce: wgpu::ComputePipeline,
    scan: wgpu::ComputePipeline,
}

impl SortPipelines {
    pub fn new(gpu: &Gpu) -> SortPipelines {
        SortPipelines {
            histogram: gpu.compute("splat sort histogram", include_str!("shaders/sort.wgsl"), "histogram"),
            scatter: gpu.compute("splat sort scatter", include_str!("shaders/scatter.wgsl"), "scatter"),
            reduce: gpu.compute("splat scan reduce", include_str!("shaders/scan.wgsl"), "reduce"),
            scan: gpu.compute("splat scan", include_str!("shaders/scan.wgsl"), "scan"),
        }
    }
}

fn blocks(n: u32) -> u32 {
    n.div_ceil(BLOCK).max(1)
}

/// An exclusive prefix sum over a u32 buffer of up to `capacity` values, in place.
pub struct Scan {
    capacity: u32,
    len: u32,
    level_uniforms: Vec<wgpu::Buffer>,
    reduce_groups: Vec<wgpu::BindGroup>,
    scan_groups: Vec<wgpu::BindGroup>,
    levels: Vec<wgpu::Buffer>,
    _dummy: wgpu::Buffer,
}

/// The lengths of a scan's levels for `n` values: the values, then each level's block totals
/// until one block holds the rest.
fn scan_levels(n: u32) -> Vec<u32> {
    let mut v = vec![n.max(1)];
    while let Some(&last) = v.last() {
        if last <= SCAN_BLOCK || v.len() > 8 {
            break;
        }
        v.push(last.div_ceil(SCAN_BLOCK));
    }
    v
}

impl Scan {
    /// A scan over `data` (at least `capacity` u32 long), or over a buffer of its own.
    pub fn new(gpu: &Gpu, pipes: &SortPipelines, capacity: u32, data: Option<&wgpu::Buffer>) -> Scan {
        let lens = scan_levels(capacity);
        let mut levels: Vec<wgpu::Buffer> = Vec::new();
        for (k, &l) in lens.iter().enumerate() {
            if k == 0 && data.is_some() {
                continue;
            }
            levels.push(gpu.storage("splat scan level", u64::from(l) * 4, wgpu::BufferUsages::empty()));
        }
        let dummy = gpu.storage("splat scan dummy", 16, wgpu::BufferUsages::empty());
        let level_uniforms: Vec<wgpu::Buffer> = lens.iter().map(|_| gpu.uniform("splat scan level", 16)).collect();
        let level_at = |k: usize| -> &wgpu::Buffer {
            match data {
                Some(d) if k == 0 => d,
                Some(_) => levels.get(k - 1).unwrap_or(&dummy),
                None => levels.get(k).unwrap_or(&dummy),
            }
        };
        let mut reduce_groups = Vec::new();
        let mut scan_groups = Vec::new();
        for (k, u) in level_uniforms.iter().enumerate() {
            let (here, next) = (level_at(k), if k + 1 < lens.len() { level_at(k + 1) } else { &dummy });
            reduce_groups.push(gpu.bind("splat scan reduce", &pipes.reduce.get_bind_group_layout(0), &[u, here, next]));
            scan_groups.push(gpu.bind("splat scan", &pipes.scan.get_bind_group_layout(0), &[u, here, next]));
        }
        Scan { capacity, len: 0, level_uniforms, reduce_groups, scan_groups, levels, _dummy: dummy }
    }

    /// The scan's own first level (the data it scans when made without a buffer).
    pub fn own_data(&self) -> Option<&wgpu::Buffer> {
        self.levels.first()
    }

    /// Sets how many values the next [`Scan::encode`] scans.
    pub fn set_len(&mut self, gpu: &Gpu, n: u32) {
        let n = n.min(self.capacity);
        self.len = n;
        let lens = scan_levels(n);
        let top = lens.len().saturating_sub(1);
        for (k, u) in self.level_uniforms.iter().enumerate() {
            let len = lens.get(k).copied().unwrap_or(0);
            gpu.queue.write_buffer(u, 0, &le_bytes(&[len, u32::from(k < top), 0, 0]));
        }
    }

    /// Records the scan into an open compute pass.
    pub fn encode_in(&self, pipes: &SortPipelines, pass: &mut wgpu::ComputePass<'_>) {
        if self.len == 0 {
            return;
        }
        let lens = scan_levels(self.len);
        let top = lens.len().saturating_sub(1);
        for k in 0..top {
            let (Some(g), Some(&len)) = (self.reduce_groups.get(k), lens.get(k)) else { return };
            let (x, y) = grid(groups_for(len, SCAN_BLOCK));
            pass.set_pipeline(&pipes.reduce);
            pass.set_bind_group(0, g, &[]);
            pass.dispatch_workgroups(x, y, 1);
        }
        for k in (0..=top).rev() {
            let (Some(g), Some(&len)) = (self.scan_groups.get(k), lens.get(k)) else { return };
            let (x, y) = grid(groups_for(len, SCAN_BLOCK));
            pass.set_pipeline(&pipes.scan);
            pass.set_bind_group(0, g, &[]);
            pass.dispatch_workgroups(x, y, 1);
        }
    }
}

/// One sort's buffers and bind groups for up to `capacity` pairs, ping-ponging between the two
/// key and two value buffers it was made with. After [`RadixSort::encode`] the sorted pairs are
/// back in the first pair of buffers.
pub struct RadixSort {
    capacity: u32,
    count: u32,
    pass_uniforms: Vec<wgpu::Buffer>,
    histogram_groups: Vec<wgpu::BindGroup>,
    scatter_groups: Vec<wgpu::BindGroup>,
    scan: Scan,
}

impl RadixSort {
    /// Buffers for `capacity` pairs over `keys` and `vals` (each at least `capacity` u32 long).
    pub fn new(gpu: &Gpu, pipes: &SortPipelines, capacity: u32, keys: [&wgpu::Buffer; 2], vals: [&wgpu::Buffer; 2]) -> Result<RadixSort, Error> {
        if capacity > MAX_PAIRS {
            return Err(Error::TooMany { count: capacity as usize, capacity: MAX_PAIRS as usize });
        }
        let scan = Scan::new(gpu, pipes, 256 * blocks(capacity), None);
        let hist = scan.own_data().ok_or(Error::Gpu("no histogram".into()))?;
        let pass_uniforms: Vec<wgpu::Buffer> = (0..4).map(|_| gpu.uniform("splat sort pass", 16)).collect();
        let mut histogram_groups = Vec::new();
        let mut scatter_groups = Vec::new();
        for (p, u) in pass_uniforms.iter().enumerate() {
            let (a, b) = (p % 2, 1 - p % 2);
            histogram_groups.push(gpu.bind("splat sort histogram", &pipes.histogram.get_bind_group_layout(0), &[u, keys[a], hist]));
            scatter_groups.push(gpu.bind("splat sort scatter", &pipes.scatter.get_bind_group_layout(0), &[u, keys[a], vals[a], hist, keys[b], vals[b]]));
        }
        Ok(RadixSort { capacity, count: 0, pass_uniforms, histogram_groups, scatter_groups, scan })
    }

    pub fn capacity(&self) -> u32 {
        self.capacity
    }

    /// Sets how many pairs the next [`RadixSort::encode`] sorts.
    pub fn set_count(&mut self, gpu: &Gpu, n: u32) {
        let n = n.min(self.capacity);
        self.count = n;
        for (p, u) in self.pass_uniforms.iter().enumerate() {
            gpu.queue.write_buffer(u, 0, &le_bytes(&[n, 8 * p as u32, blocks(n), 0]));
        }
        self.scan.set_len(gpu, 256 * blocks(n));
    }

    /// Records the sort of the first `count` pairs (set by [`RadixSort::set_count`]).
    pub fn encode(&self, pipes: &SortPipelines, enc: &mut wgpu::CommandEncoder) {
        if self.count == 0 {
            return;
        }
        let (bx, by) = grid(blocks(self.count));
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("splat sort"), timestamp_writes: None });
        for p in 0..4 {
            let (Some(hg), Some(sg)) = (self.histogram_groups.get(p), self.scatter_groups.get(p)) else { return };
            pass.set_pipeline(&pipes.histogram);
            pass.set_bind_group(0, hg, &[]);
            pass.dispatch_workgroups(bx, by, 1);
            self.scan.encode_in(pipes, &mut pass);
            pass.set_pipeline(&pipes.scatter);
            pass.set_bind_group(0, sg, &[]);
            pass.dispatch_workgroups(bx, by, 1);
        }
    }
}

/// Sorts `keys` (with their positions as values) on the GPU and reads both back: for tests and
/// for callers that want a one-off sort.
pub fn sort_pairs(gpu: &Gpu, pipes: &SortPipelines, keys: &[u32], vals: &[u32]) -> Result<(Vec<u32>, Vec<u32>), Error> {
    let n = u32::try_from(keys.len().min(vals.len())).map_err(|_| Error::TooMany { count: keys.len(), capacity: MAX_PAIRS as usize })?;
    let bytes = u64::from(n.max(1)) * 4;
    let k: Vec<wgpu::Buffer> = (0..2).map(|_| gpu.storage("sort keys", bytes, wgpu::BufferUsages::empty())).collect();
    let v: Vec<wgpu::Buffer> = (0..2).map(|_| gpu.storage("sort vals", bytes, wgpu::BufferUsages::empty())).collect();
    let (Some(k0), Some(k1), Some(v0), Some(v1)) = (k.first(), k.get(1), v.first(), v.get(1)) else { return Err(Error::Gpu("buffers".into())) };
    gpu.queue.write_buffer(k0, 0, &le_bytes(keys.get(..n as usize).unwrap_or(&[])));
    gpu.queue.write_buffer(v0, 0, &le_bytes(vals.get(..n as usize).unwrap_or(&[])));
    let mut sort = RadixSort::new(gpu, pipes, n.max(1), [k0, k1], [v0, v1])?;
    sort.set_count(gpu, n);
    let out = gpu.readback("sort readback", bytes * 2);
    let mut enc = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("sort") });
    sort.encode(pipes, &mut enc);
    enc.copy_buffer_to_buffer(k0, 0, &out, 0, bytes);
    enc.copy_buffer_to_buffer(v0, 0, &out, bytes, bytes);
    let data = crate::pack::le_words(&gpu.submit_and_read(enc, &out, bytes * 2)?);
    let half = n as usize;
    let sorted_keys = data.get(..half).unwrap_or(&[]).to_vec();
    let sorted_vals = data.get(half..half * 2).unwrap_or(&[]).to_vec();
    Ok((sorted_keys, sorted_vals))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_levels_end_in_one_block() {
        let levels = |n: u32| scan_levels(256 * blocks(n));
        assert_eq!(levels(1), vec![256]);
        assert_eq!(levels(4096 * 4), vec![1024]);
        assert_eq!(levels(4096 * 5), vec![1280, 2]);
        let big = levels(30_000_000);
        assert!(big.last().is_some_and(|&l| l <= SCAN_BLOCK), "{big:?}");
        assert_eq!(big.len(), 3);
    }

    #[test]
    fn grids_stay_inside_the_dispatch_limit() {
        assert_eq!(grid(10), (10, 1));
        let (x, y) = grid(200_000);
        assert!(x <= 65_535 && x * y >= 200_000);
    }
}
