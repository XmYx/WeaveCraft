//! The GPU trainer: the buffers, the per-iteration passes (project, scan, emit, sort, ranges,
//! raster forward and backward, Adam) and reading parameters back for densification and
//! previews.

use crate::gpu::{Gpu, grid, groups_for};
use crate::pack::{le_bytes, le_words};
use crate::sort::{RadixSort, Scan, SortPipelines};
use crate::{Error, Preference};

use super::model::{STRIDE, TrainCamera};
use super::{Extras, Lr, TrainImage};

/// The shared bind group's storage buffers, in binding order 1..=8.
const BINDINGS: u32 = 9;
/// Floats of projected data per splat (must match train.wgsl).
const PSTRIDE: u64 = 16;
/// Gradient floats per splat (must match train.wgsl).
const GSTRIDE: u64 = 9;
/// Uniform block size in bytes.
const U_BYTES: u64 = 304;

struct Pipes {
    project: wgpu::ComputePipeline,
    total: wgpu::ComputePipeline,
    emit: wgpu::ComputePipeline,
    clear_ranges: wgpu::ComputePipeline,
    ranges: wgpu::ComputePipeline,
    raster: wgpu::ComputePipeline,
    step: wgpu::ComputePipeline,
    step_extras: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    sort: SortPipelines,
}

impl Pipes {
    fn new(gpu: &Gpu) -> Pipes {
        let entry = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: if binding == 0 { wgpu::BufferBindingType::Uniform } else { wgpu::BufferBindingType::Storage { read_only: false } },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let entries: Vec<wgpu::BindGroupLayoutEntry> = (0..BINDINGS).map(entry).collect();
        let layout = gpu.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("splat train"), entries: &entries });
        let pl = gpu.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("splat train"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let module = gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("splat train"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/train.wgsl").into()),
        });
        let make = |entry: &str| {
            gpu.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pl),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        Pipes {
            project: make("project"),
            total: make("total"),
            emit: make("emit"),
            clear_ranges: make("clear_ranges"),
            ranges: make("ranges"),
            raster: make("raster"),
            step: make("optimize"),
            step_extras: make("optimize_extras"),
            layout,
            sort: SortPipelines::new(gpu),
        }
    }
}

/// Buffers sized by the splat capacity and the duplicate capacity.
struct Bufs {
    cap: u32,
    dup_cap: u32,
    params: wgpu::Buffer,
    state: wgpu::Buffer,
    _proj: wgpu::Buffer,
    aux: wgpu::Buffer,
    _keys: [wgpu::Buffer; 2],
    _vals: [wgpu::Buffer; 2],
    grads: wgpu::Buffer,
    extras: wgpu::Buffer,
    group: wgpu::BindGroup,
    scan: Scan,
    sort: RadixSort,
}

/// Where things live in the shared buffers.
#[derive(Clone, Copy, Debug)]
struct Layout {
    aux_tot: u32,
    aux_ranges: u32,
    aux_target: u32,
    tiles_max: u32,
    pixels_max: u32,
}

/// Parameters, Adam's two moments and the densification statistics, read back.
pub type Readback = (Vec<f32>, Vec<f32>, Vec<f32>, Vec<f32>);

/// The trainer's GPU side.
pub struct GpuTrainer {
    gpu: Gpu,
    pipes: Pipes,
    uniform: wgpu::Buffer,
    bufs: Bufs,
    lay: Layout,
    extras: Extras,
    readback: wgpu::Buffer,
    /// Splats in use.
    pub count: u32,
}

impl GpuTrainer {
    /// Opens a device of its own (so training never holds up drawing) for `images`.
    pub fn new(images: &[TrainImage], params: &[f32], extras: Extras) -> Result<GpuTrainer, Error> {
        let gpu = Gpu::open(&Preference::Auto)?;
        let pipes = Pipes::new(&gpu);
        let tiles_max = images.iter().map(|i| i.camera.tiles().0 * i.camera.tiles().1).max().unwrap_or(1).max(1);
        let pixels_max = images.iter().map(|i| i.camera.width * i.camera.height).max().unwrap_or(1).max(1);
        let n = (params.len() / STRIDE) as u32;
        let cap = n.max(1024).next_multiple_of(1024);
        let lay = Layout { aux_tot: 0, aux_ranges: 0, aux_target: 0, tiles_max, pixels_max };
        let uniform = gpu.uniform("splat train", U_BYTES);
        let readback = gpu.readback("splat train readback", 16);
        let bufs = build(&gpu, &pipes, &uniform, cap, cap.saturating_mul(8).max(1 << 16), lay, &extras)?;
        let lay = Layout { aux_tot: cap, aux_ranges: cap + 4, aux_target: cap + 4 + 2 * tiles_max, ..lay };
        let mut t = GpuTrainer { gpu, pipes, uniform, bufs, lay, extras, readback, count: 0 };
        t.set_params(params, None)?;
        Ok(t)
    }

    /// Replaces the parameters (and Adam state, when given as `[m | v]`, else zero), growing the
    /// buffers when needed.
    pub fn set_params(&mut self, params: &[f32], adam: Option<(&[f32], &[f32])>) -> Result<(), Error> {
        let n = u32::try_from(params.len() / STRIDE).map_err(|_| Error::TooMany { count: params.len() / STRIDE, capacity: u32::MAX as usize })?;
        if n > self.bufs.cap || n.saturating_mul(4) < self.bufs.cap / 4 {
            let cap = n.max(1024).next_multiple_of(1024).saturating_add(n / 4);
            self.bufs = build(&self.gpu, &self.pipes, &self.uniform, cap, self.bufs.dup_cap.max(cap.saturating_mul(4)), self.lay, &self.extras)?;
            self.lay.aux_tot = cap;
            self.lay.aux_ranges = cap + 4;
            self.lay.aux_target = cap + 4 + 2 * self.lay.tiles_max;
        }
        self.count = n;
        let cap = self.bufs.cap as usize;
        self.gpu.queue.write_buffer(&self.bufs.params, 0, &f32_bytes(params));
        let mut state = vec![0.0f32; cap * STRIDE * 2 + cap * 2];
        if let Some((m, v)) = adam {
            for (dst, src) in state.iter_mut().zip(m.iter().take(n as usize * STRIDE)) {
                *dst = *src;
            }
            for (dst, src) in state.iter_mut().skip(cap * STRIDE).zip(v.iter().take(n as usize * STRIDE)) {
                *dst = *src;
            }
        }
        self.gpu.queue.write_buffer(&self.bufs.state, 0, &f32_bytes(&state));
        self.bufs.scan.set_len(&self.gpu, n);
        self.gpu.check()
    }

    /// Reads back the parameters, the Adam moments and the densification statistics
    /// (`[sum of screen gradients, times seen]` per splat).
    pub fn read_all(&self) -> Result<Readback, Error> {
        let n = self.count as usize;
        let cap = self.bufs.cap as usize;
        let p_bytes = (n * STRIDE * 4) as u64;
        let s_bytes = ((cap * STRIDE * 2 + cap * 2) * 4) as u64;
        let buf = self.gpu.readback("splat train params", p_bytes + s_bytes);
        let mut enc = self.gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("splat train read") });
        if p_bytes > 0 {
            enc.copy_buffer_to_buffer(&self.bufs.params, 0, &buf, 0, p_bytes);
        }
        enc.copy_buffer_to_buffer(&self.bufs.state, 0, &buf, p_bytes, s_bytes);
        let words = le_words(&self.gpu.submit_and_read(enc, &buf, p_bytes + s_bytes)?);
        let f: Vec<f32> = words.into_iter().map(f32::from_bits).collect();
        let params = f.get(..n * STRIDE).unwrap_or(&[]).to_vec();
        let state = f.get(n * STRIDE..).unwrap_or(&[]);
        let m = state.get(..n * STRIDE).unwrap_or(&[]).to_vec();
        let v = state.get(cap * STRIDE..cap * STRIDE + n * STRIDE).unwrap_or(&[]).to_vec();
        let stats = state.get(cap * STRIDE * 2..cap * STRIDE * 2 + n * 2).unwrap_or(&[]).to_vec();
        Ok((params, m, v, stats))
    }

    /// The extra parameters (background, vignetting, sky, exposure).
    pub fn read_extras(&self) -> Result<Vec<f32>, Error> {
        let len = u64::from(self.extras.len()) * 4;
        let buf = self.gpu.readback("splat train extras", len);
        let mut enc = self.gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("splat train extras") });
        enc.copy_buffer_to_buffer(&self.bufs.extras, 0, &buf, 0, len);
        Ok(le_words(&self.gpu.submit_and_read(enc, &buf, len)?).into_iter().map(f32::from_bits).collect())
    }

    /// Zeroes the densification statistics.
    pub fn clear_stats(&self) {
        let cap = u64::from(self.bufs.cap);
        let mut enc = self.gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("splat train stats") });
        enc.clear_buffer(&self.bufs.state, cap * STRIDE as u64 * 2 * 4, Some(cap * 2 * 4));
        self.gpu.queue.submit([enc.finish()]);
    }

    /// One iteration on `image` (its index `index`): returns the image's mean L1 loss.
    #[allow(clippy::too_many_arguments)]
    pub fn step(&mut self, image: &TrainImage, index: u32, lr: &Lr, iteration: u32, far: f32, noise: f32, seed: u32) -> Result<f32, Error> {
        self.gpu.check()?;
        let cam = &image.camera;
        let (tx, ty) = cam.tiles();
        let tiles = tx * ty;
        let pixels = cam.width * cam.height;
        if tiles > self.lay.tiles_max || pixels > self.lay.pixels_max || tiles > 65_536 || image.pixels.len() != pixels as usize {
            return Err(Error::BadSize);
        }
        self.gpu.queue.write_buffer(&self.bufs.aux, u64::from(self.lay.aux_target) * 4, &le_bytes(&image.pixels));
        self.write_uniform(cam, index, lr, iteration, far, noise, seed);
        let n = self.count;
        let (gx, gy) = grid(groups_for(n, 256));
        // pass 1: project, scan, total
        let mut enc = self.gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("splat train 1") });
        enc.clear_buffer(&self.bufs.grads, 0, Some(16));
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("splat train project"), timestamp_writes: None });
            pass.set_bind_group(0, &self.bufs.group, &[]);
            pass.set_pipeline(&self.pipes.project);
            pass.dispatch_workgroups(gx, gy, 1);
            self.bufs.scan.encode_in(&self.pipes.sort, &mut pass);
            pass.set_pipeline(&self.pipes.total);
            pass.set_bind_group(0, &self.bufs.group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        enc.copy_buffer_to_buffer(&self.bufs.aux, u64::from(self.lay.aux_tot) * 4, &self.readback, 0, 4);
        let total = le_words(&self.gpu.submit_and_read(enc, &self.readback, 4)?).first().copied().unwrap_or(0);
        if total > crate::sort::MAX_PAIRS {
            return Err(Error::TooMany { count: total as usize, capacity: crate::sort::MAX_PAIRS as usize });
        }
        if total > self.bufs.dup_cap {
            // more tile entries than room: grow and keep this iteration's projection (it is rerun)
            let (params, m, v, _) = self.read_all()?;
            let dup = total.saturating_add(total / 2).min(crate::sort::MAX_PAIRS);
            self.bufs = build(&self.gpu, &self.pipes, &self.uniform, self.bufs.cap, dup, self.lay, &self.extras)?;
            self.set_params(&params, Some((&m, &v)))?;
            return self.step(image, index, lr, iteration, far, noise, seed);
        }
        self.bufs.sort.set_count(&self.gpu, total);
        // pass 2: emit, sort, ranges, raster, step
        let mut enc = self.gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("splat train 2") });
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("splat train emit"), timestamp_writes: None });
            pass.set_bind_group(0, &self.bufs.group, &[]);
            pass.set_pipeline(&self.pipes.emit);
            pass.dispatch_workgroups(gx, gy, 1);
        }
        self.bufs.sort.encode(&self.pipes.sort, &mut enc);
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("splat train raster"), timestamp_writes: None });
            pass.set_bind_group(0, &self.bufs.group, &[]);
            pass.set_pipeline(&self.pipes.clear_ranges);
            let (cx, cy) = grid(groups_for(tiles, 256));
            pass.dispatch_workgroups(cx, cy, 1);
            pass.set_pipeline(&self.pipes.ranges);
            let (rx, ry) = grid(groups_for(total.max(1), 256));
            pass.dispatch_workgroups(rx, ry, 1);
            pass.set_pipeline(&self.pipes.raster);
            let (tx_, ty_) = grid(tiles);
            pass.dispatch_workgroups(tx_, ty_, 1);
            pass.set_pipeline(&self.pipes.step);
            pass.dispatch_workgroups(gx, gy, 1);
            pass.set_pipeline(&self.pipes.step_extras);
            let (ex, ey) = grid(groups_for(self.extras.len(), 256));
            pass.dispatch_workgroups(ex, ey, 1);
        }
        enc.copy_buffer_to_buffer(&self.bufs.grads, 0, &self.readback, 0, 4);
        let loss = le_words(&self.gpu.submit_and_read(enc, &self.readback, 4)?).first().map_or(0.0, |w| f32::from_bits(*w));
        Ok(loss)
    }

    #[allow(clippy::too_many_arguments)]
    fn write_uniform(&self, cam: &TrainCamera, index: u32, lr: &Lr, iteration: u32, far: f32, noise: f32, seed: u32) {
        let (tx, ty) = cam.tiles();
        let r = cam.rot;
        let fl = |v: f32| v.to_bits();
        let ex = &self.extras;
        let len = ex.len();
        let cap = self.bufs.cap;
        let b1: f32 = 0.9;
        let b2: f32 = 0.999;
        let t = iteration.saturating_add(1) as i32;
        let pixels = (cam.width * cam.height).max(1) as f32;
        let mut w: Vec<u32> = Vec::with_capacity((U_BYTES / 4) as usize);
        for (i, row) in r.iter().enumerate() {
            w.extend([fl(row[0]), fl(row[1]), fl(row[2]), fl(cam.t[i])]);
        }
        w.extend([fl(cam.fx), fl(cam.fy), fl(cam.cx), fl(cam.cy)]);
        w.extend([cam.width, cam.height, tx, ty]);
        w.extend([self.count, ex.flags, index, seed]);
        w.extend([fl(far), fl(1.0 / (pixels * 3.0)), fl(0.5 * cam.width.max(cam.height) as f32), fl(noise)]);
        w.extend([cap, self.bufs.dup_cap, len, tx * ty]);
        w.extend([self.lay.aux_tot, self.lay.aux_ranges, self.lay.aux_target, ex.sky_w]);
        w.extend([cap * STRIDE as u32, cap * STRIDE as u32 * 2, len, len * 2]);
        w.extend([4, 4 + len, ex.off_bg, ex.off_vig]);
        w.extend([ex.off_sky, ex.off_exp, ex.sky_h, 0]);
        for k in 0..16 {
            w.push(fl(lr.per_param.get(k).copied().unwrap_or(0.0)));
        }
        w.extend([fl(lr.background), fl(lr.vignette), fl(lr.sky), fl(lr.exposure)]);
        w.extend([fl(b1), fl(b2), fl(1e-15), fl(1.0 - b1.powi(t))]);
        w.extend([fl(1.0 - b2.powi(t)), 0, 0, 0]);
        self.gpu.queue.write_buffer(&self.uniform, 0, &le_bytes(&w));
    }
}

fn f32_bytes(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|f| f.to_le_bytes()).collect()
}

fn build(gpu: &Gpu, pipes: &Pipes, uniform: &wgpu::Buffer, cap: u32, dup_cap: u32, lay: Layout, extras: &Extras) -> Result<Bufs, Error> {
    let c = u64::from(cap);
    let none = wgpu::BufferUsages::empty();
    let params = gpu.storage("splat train params", c * STRIDE as u64 * 4, none);
    let state = gpu.storage("splat train state", (c * STRIDE as u64 * 2 + c * 2) * 4, none);
    let proj = gpu.storage("splat train proj", c * PSTRIDE * 4, none);
    let aux_len = c + 4 + 2 * u64::from(lay.tiles_max) + u64::from(lay.pixels_max);
    let aux = gpu.storage("splat train aux", aux_len * 4, none);
    let d = u64::from(dup_cap) * 4;
    let keys = [gpu.storage("splat train keys", d, none), gpu.storage("splat train keys b", d, none)];
    let vals = [gpu.storage("splat train vals", d, none), gpu.storage("splat train vals b", d, none)];
    let len = u64::from(extras.len());
    let grads = gpu.storage("splat train grads", (4 + len + c * GSTRIDE) * 4, none);
    let extras_buf = gpu.storage("splat train extras", len * 3 * 4, none);
    let mut init = extras.initial.clone();
    init.resize(len as usize * 3, 0.0);
    gpu.queue.write_buffer(&extras_buf, 0, &f32_bytes(&init));
    let group = gpu.bind("splat train", &pipes.layout, &[uniform, &params, &state, &proj, &aux, &keys[0], &vals[0], &grads, &extras_buf]);
    let scan = Scan::new(gpu, &pipes.sort, cap, Some(&aux));
    let sort = RadixSort::new(gpu, &pipes.sort, dup_cap, [&keys[0], &keys[1]], [&vals[0], &vals[1]])?;
    gpu.check()?;
    Ok(Bufs { cap, dup_cap, params, state, _proj: proj, aux, _keys: keys, _vals: vals, grads, extras: extras_buf, group, scan, sort })
}
