//! The renderer: uploads packed splats into up to four chunk buffers, projects and sorts them on
//! the GPU and draws them as instanced quads, back to front (sorted mode) or in any order with a
//! depth test and random alpha (stochastic mode, averaged over several samples).

use craft_gpu_device::Preference;

use crate::gpu::{Gpu, grid, groups_for};
use crate::pack::{SPLAT_BYTES, f16_value, le_bytes, pack_bytes};
use crate::sort::{MAX_PAIRS, RadixSort, SortPipelines};
use crate::{Error, Frame, Gaussian, Mode, RenderOptions, View};

/// The chunk buffers one draw reads.
const CHUNKS: usize = 4;
/// Workgroup size of the projection pass.
const PROJECT_GROUP: u32 = 256;
/// The low-pass (in pixels²) added to every projected covariance, as the CPU reference does.
pub const LOW_PASS: f32 = 0.3;
/// Above this many splats the automatic mode draws without sorting.
pub const AUTO_STOCHASTIC_ABOVE: usize = 8_000_000;
/// The format of the stochastic samples (16-bit float is filterable and blendable everywhere).
const SAMPLE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// The largest image side.
pub const MAX_SIDE: u32 = 8192;

struct Pipelines {
    project: wgpu::ComputePipeline,
    sorted: wgpu::RenderPipeline,
    stochastic: wgpu::RenderPipeline,
    accumulate: wgpu::ComputePipeline,
    sort: SortPipelines,
    target_format: wgpu::TextureFormat,
}

fn draw_pipeline(
    gpu: &Gpu,
    module: &wgpu::ShaderModule,
    fragment: &str,
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
    depth: bool,
) -> wgpu::RenderPipeline {
    gpu.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("splat draw"),
        layout: None,
        vertex: wgpu::VertexState { module, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
        primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
        depth_stencil: depth.then_some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Less),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(fragment),
            targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
            compilation_options: Default::default(),
        }),
        multiview_mask: None,
        cache: None,
    })
}

impl Pipelines {
    fn new(gpu: &Gpu) -> Pipelines {
        let common = include_str!("shaders/common.wgsl");
        let project = gpu.compute("splat project", &format!("{common}\n{}", include_str!("shaders/project.wgsl")), "main");
        let draw_src = format!("{common}\n{}", include_str!("shaders/draw.wgsl"));
        let module =
            gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("splat draw"), source: wgpu::ShaderSource::Wgsl(draw_src.into()) });
        let target_format = if gpu.float32_blend { wgpu::TextureFormat::Rgba32Float } else { wgpu::TextureFormat::Rgba16Float };
        // colour: over; alpha: keep the cleared 1 (the image is opaque, as the reference's)
        let over = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::SrcAlpha,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Zero, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add },
        };
        Pipelines {
            project,
            sorted: draw_pipeline(gpu, &module, "fs_sorted", target_format, Some(over), false),
            stochastic: draw_pipeline(gpu, &module, "fs_stochastic", SAMPLE_FORMAT, None, true),
            accumulate: gpu.compute("splat accumulate", include_str!("shaders/accumulate.wgsl"), "main"),
            sort: SortPipelines::new(gpu),
            target_format,
        }
    }
}

/// The uploaded splats and everything sized by their count.
struct Scene {
    count: u32,
    capacity: u32,
    per_chunk: u32,
    chunks: Vec<wgpu::Buffer>,
    _keys: [wgpu::Buffer; 2],
    _vals: [wgpu::Buffer; 2],
    draw_args: wgpu::Buffer,
    sort: RadixSort,
    project_group: wgpu::BindGroup,
    sorted_group: wgpu::BindGroup,
    stochastic_group: wgpu::BindGroup,
}

/// Images sized by the frame.
struct Target {
    width: u32,
    height: u32,
    color: wgpu::Texture,
    sample: wgpu::Texture,
    depth: wgpu::Texture,
    sum: wgpu::Buffer,
    acc_uniform: wgpu::Buffer,
    acc_group: wgpu::BindGroup,
    readback: wgpu::Buffer,
}

/// The GPU splat renderer. One per device; [`crate::shared`] keeps one for the whole process.
pub struct Renderer {
    gpu: Gpu,
    pipes: Pipelines,
    params: wgpu::Buffer,
    scene: Option<Scene>,
    target: Option<Target>,
    /// What was last uploaded, as the caller identified it.
    uploaded: Option<u64>,
    id: u64,
}

static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl Renderer {
    /// Opens the automatic device choice and builds the pipelines.
    pub fn new() -> Result<Renderer, Error> {
        Renderer::with_preference(&Preference::Auto)
    }

    /// Opens the device `preference` names.
    pub fn with_preference(preference: &Preference) -> Result<Renderer, Error> {
        let gpu = Gpu::open(preference)?;
        let pipes = Pipelines::new(&gpu);
        let params = gpu.uniform("splat params", 96);
        gpu.check()?;
        Ok(Renderer { gpu, pipes, params, scene: None, target: None, uploaded: None, id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed) })
    }

    pub fn adapter(&self) -> &str {
        &self.gpu.adapter
    }

    /// The most splats one upload may hold on this device.
    pub fn capacity(&self) -> usize {
        (self.per_chunk_max() as usize * CHUNKS).min(MAX_PAIRS as usize)
    }

    fn per_chunk_max(&self) -> u32 {
        let words = self.gpu.max_binding / SPLAT_BYTES as u64;
        u32::try_from(words).unwrap_or(u32::MAX).min(MAX_PAIRS)
    }

    /// Whether the device was lost (the renderer must then be rebuilt and the splats uploaded again).
    pub fn is_lost(&self) -> bool {
        self.gpu.health.device_lost()
    }

    pub(crate) fn gpu(&self) -> &Gpu {
        &self.gpu
    }

    pub(crate) fn sort_pipelines(&self) -> &SortPipelines {
        &self.pipes.sort
    }

    /// The key of the last upload, as given to [`Renderer::upload_keyed`].
    pub fn uploaded_key(&self) -> Option<u64> {
        self.uploaded
    }

    /// Uploads `splats` unless the last upload had the same `key` (the caller's identity for the
    /// data, such as a pointer and a version).
    pub fn upload_keyed(&mut self, key: u64, splats: &[Gaussian]) -> Result<(), Error> {
        if self.uploaded == Some(key) {
            return Ok(());
        }
        self.upload(splats)?;
        self.uploaded = Some(key);
        Ok(())
    }

    /// Uploads `splats`, replacing what was there.
    pub fn upload(&mut self, splats: &[Gaussian]) -> Result<(), Error> {
        self.reserve(splats.len(), false)?;
        self.write_range(0, splats)
    }

    /// Makes room for `n` splats and draws that many from now on; with `zero`, every slot is
    /// cleared to an invisible splat (for callers that fill ranges with [`Renderer::write_range`]).
    pub fn reserve(&mut self, n: usize, zero: bool) -> Result<(), Error> {
        self.gpu.check()?;
        self.uploaded = None;
        if n > self.capacity() {
            return Err(Error::TooMany { count: n, capacity: self.capacity() });
        }
        let n32 = n as u32;
        let fits = self.scene.as_ref().is_some_and(|s| s.capacity >= n32.max(1) && s.capacity / 4 <= n32.max(4096));
        if !fits {
            self.scene = None;
            let capacity = n32.max(1).next_multiple_of(4096).min(self.capacity() as u32);
            self.scene = Some(self.build_scene(capacity)?);
        } else if zero && let Some(scene) = self.scene.as_ref() {
            let mut enc = self.gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("splat clear") });
            for buf in &scene.chunks {
                enc.clear_buffer(buf, 0, None);
            }
            self.gpu.submit(enc)?;
        }
        let Some(scene) = self.scene.as_mut() else { return Err(Error::Gpu("no scene".into())) };
        scene.count = n32;
        scene.sort.set_count(&self.gpu, n32);
        self.gpu.check()
    }

    /// Writes `splats` into slots `offset..offset + len` (within the reserved count).
    pub fn write_range(&mut self, offset: usize, splats: &[Gaussian]) -> Result<(), Error> {
        let Some(scene) = self.scene.as_ref() else { return Err(Error::Gpu("nothing reserved".into())) };
        let end = offset.checked_add(splats.len()).ok_or(Error::BadSize)?;
        if end > scene.count as usize {
            return Err(Error::TooMany { count: end, capacity: scene.count as usize });
        }
        let per = scene.per_chunk as usize;
        let mut at = offset;
        let mut rest = splats;
        while !rest.is_empty() {
            let (c, within) = (at / per, at % per);
            let take = (per - within).min(rest.len());
            let (part, tail) = rest.split_at(take);
            let buf = scene.chunks.get(c).ok_or(Error::BadSize)?;
            self.gpu.queue.write_buffer(buf, (within * SPLAT_BYTES) as u64, &pack_bytes(part));
            at += take;
            rest = tail;
        }
        self.gpu.check()
    }

    /// A number that differs between renderers, so a caller notices when the renderer it filled
    /// was replaced (after a device loss) and must fill the new one.
    pub fn id(&self) -> u64 {
        self.id
    }

    fn build_scene(&self, capacity: u32) -> Result<Scene, Error> {
        let gpu = &self.gpu;
        let per_chunk = capacity.div_ceil(CHUNKS as u32).max(1).min(self.per_chunk_max().max(1));
        let used = capacity.div_ceil(per_chunk) as usize;
        let chunks: Vec<wgpu::Buffer> = (0..CHUNKS)
            .map(|c| {
                let len = if c < used { u64::from(per_chunk) * SPLAT_BYTES as u64 } else { SPLAT_BYTES as u64 };
                gpu.storage("splat chunk", len, wgpu::BufferUsages::empty())
            })
            .collect();
        let pairs = u64::from(capacity) * 4;
        let keys = [gpu.storage("splat keys", pairs, wgpu::BufferUsages::empty()), gpu.storage("splat keys b", pairs, wgpu::BufferUsages::empty())];
        let vals = [gpu.storage("splat order", pairs, wgpu::BufferUsages::empty()), gpu.storage("splat order b", pairs, wgpu::BufferUsages::empty())];
        let draw_args = gpu.storage("splat draw args", 16, wgpu::BufferUsages::INDIRECT);
        let sort = RadixSort::new(gpu, &self.pipes.sort, capacity, [&keys[0], &keys[1]], [&vals[0], &vals[1]])?;
        let [c0, c1, c2, c3] = [chunks.first(), chunks.get(1), chunks.get(2), chunks.get(3)];
        let (Some(c0), Some(c1), Some(c2), Some(c3)) = (c0, c1, c2, c3) else { return Err(Error::Gpu("chunks".into())) };
        let p = &self.params;
        let project_group = gpu.bind("splat project", &self.pipes.project.get_bind_group_layout(0), &[p, c0, c1, c2, c3, &keys[0], &vals[0], &draw_args]);
        let sorted_group = gpu.bind("splat draw", &self.pipes.sorted.get_bind_group_layout(0), &[p, c0, c1, c2, c3, &vals[0]]);
        let stochastic_group = gpu.bind("splat draw stochastic", &self.pipes.stochastic.get_bind_group_layout(0), &[p, c0, c1, c2, c3, &vals[0]]);
        gpu.check()?;
        Ok(Scene { count: 0, capacity, per_chunk, chunks, _keys: keys, _vals: vals, draw_args, sort, project_group, sorted_group, stochastic_group })
    }

    fn ensure_target(&mut self, width: u32, height: u32) -> Result<(), Error> {
        if self.target.as_ref().is_some_and(|t| t.width == width && t.height == height) {
            return Ok(());
        }
        self.target = None;
        let gpu = &self.gpu;
        let extent = wgpu::Extent3d { width, height, depth_or_array_layers: 1 };
        let tex = |label: &str, format: wgpu::TextureFormat, usage: wgpu::TextureUsages| {
            gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let color = tex("splat image", self.pipes.target_format, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
        let sample = tex("splat sample", SAMPLE_FORMAT, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING);
        let depth = tex("splat depth", DEPTH_FORMAT, wgpu::TextureUsages::RENDER_ATTACHMENT);
        let pixels = u64::from(width) * u64::from(height);
        let sum = gpu.storage("splat sum", pixels * 16, wgpu::BufferUsages::empty());
        let acc_uniform = gpu.uniform("splat accumulate", 16);
        let view = sample.create_view(&wgpu::TextureViewDescriptor::default());
        let acc_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("splat accumulate"),
            layout: &self.pipes.accumulate.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: acc_uniform.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 2, resource: sum.as_entire_binding() },
            ],
        });
        let row = self.row_bytes(width);
        let readback = gpu.readback("splat readback", (u64::from(row) * u64::from(height)).max(pixels * 16));
        gpu.check()?;
        self.target = Some(Target { width, height, color, sample, depth, sum, acc_uniform, acc_group, readback });
        Ok(())
    }

    fn texel_bytes(&self) -> u32 {
        if self.pipes.target_format == wgpu::TextureFormat::Rgba32Float { 16 } else { 8 }
    }

    fn row_bytes(&self, width: u32) -> u32 {
        (width * self.texel_bytes()).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
    }

    fn write_params(&self, view: &View, opts: &RenderOptions, flags: u32, seed: u32) {
        let m = view.m;
        let f = |v: f32| if v.is_finite() { v } else { 0.0 };
        let words: Vec<u32> = [
            [f(m[0][0]), f(m[0][1]), f(m[0][2]), f(view.t[0])],
            [f(m[1][0]), f(m[1][1]), f(m[1][2]), f(view.t[1])],
            [f(m[2][0]), f(m[2][1]), f(m[2][2]), f(view.t[2])],
            [f(view.focal), f(view.cx), f(view.cy), f(view.distance)],
            [opts.width as f32, opts.height as f32, f(opts.background), LOW_PASS],
        ]
        .iter()
        .flatten()
        .map(|v| v.to_bits())
        .chain([self.scene.as_ref().map_or(0, |s| s.count), self.scene.as_ref().map_or(1, |s| s.per_chunk), flags, seed])
        .collect();
        self.gpu.queue.write_buffer(&self.params, 0, &le_bytes(&words));
    }

    /// The mode a frame with these options draws in.
    pub fn mode_for(&self, opts: &RenderOptions) -> Mode {
        let count = self.scene.as_ref().map_or(0, |s| s.count as usize);
        opts.mode.resolve(count, opts.moving)
    }

    /// Draws the uploaded splats through `view` and reads the image back.
    pub fn render(&mut self, view: &View, opts: &RenderOptions) -> Result<Frame, Error> {
        self.gpu.check()?;
        if opts.width == 0 || opts.height == 0 || opts.width > MAX_SIDE || opts.height > MAX_SIDE {
            return Err(Error::BadSize);
        }
        self.ensure_target(opts.width, opts.height)?;
        match self.mode_for(opts) {
            Mode::Stochastic => self.render_stochastic(view, opts),
            _ => self.render_sorted(view, opts),
        }
    }

    fn render_sorted(&mut self, view: &View, opts: &RenderOptions) -> Result<Frame, Error> {
        let flags = u32::from(opts.antialias);
        self.write_params(view, opts, flags, opts.seed);
        let (Some(target), bytes_px, row) = (self.target.as_ref(), self.texel_bytes(), self.row_bytes(opts.width)) else {
            return Err(Error::Gpu("no target".into()));
        };
        let gpu = &self.gpu;
        let mut enc = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("splats") });
        if let Some(scene) = self.scene.as_ref().filter(|s| s.count > 0) {
            gpu.queue.write_buffer(&scene.draw_args, 0, &le_bytes(&[4, 0, 0, 0]));
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("splat project"), timestamp_writes: None });
                pass.set_pipeline(&self.pipes.project);
                pass.set_bind_group(0, &scene.project_group, &[]);
                let (x, y) = grid(groups_for(scene.count, PROJECT_GROUP));
                pass.dispatch_workgroups(x, y, 1);
            }
            scene.sort.encode(&self.pipes.sort, &mut enc);
        }
        {
            let view_tex = target.color.create_view(&wgpu::TextureViewDescriptor::default());
            let bg = f64::from(if opts.background.is_finite() { opts.background } else { 0.0 });
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("splat draw"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view_tex,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r: bg, g: bg, b: bg, a: 1.0 }), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if let Some(scene) = self.scene.as_ref().filter(|s| s.count > 0) {
                pass.set_pipeline(&self.pipes.sorted);
                pass.set_bind_group(0, &scene.sorted_group, &[]);
                pass.draw_indirect(&scene.draw_args, 0);
            }
        }
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &target.color, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo {
                buffer: &target.readback,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(opts.height) },
            },
            wgpu::Extent3d { width: opts.width, height: opts.height, depth_or_array_layers: 1 },
        );
        let size = u64::from(row) * u64::from(opts.height);
        let data = gpu.submit_and_read(enc, &target.readback, size)?;
        let mut px = Vec::with_capacity(opts.width as usize * opts.height as usize);
        for y in 0..opts.height as usize {
            let start = y * row as usize;
            let line = data.get(start..start + (opts.width * bytes_px) as usize).ok_or(Error::Gpu("short readback".into()))?;
            if bytes_px == 16 {
                px.extend(
                    line.as_chunks::<16>().0.iter().map(|t| std::array::from_fn(|k| f32::from_le_bytes([t[4 * k], t[4 * k + 1], t[4 * k + 2], t[4 * k + 3]]))),
                );
            } else {
                px.extend(line.as_chunks::<8>().0.iter().map(|t| std::array::from_fn(|k| f16_value(u16::from_le_bytes([t[2 * k], t[2 * k + 1]])))));
            }
        }
        Ok(Frame { width: opts.width, height: opts.height, px, mode: Mode::Sorted })
    }

    fn render_stochastic(&mut self, view: &View, opts: &RenderOptions) -> Result<Frame, Error> {
        let samples = opts.samples.clamp(1, 256);
        let Some(target) = self.target.as_ref() else { return Err(Error::Gpu("no target".into())) };
        let gpu = &self.gpu;
        let pixels = u64::from(opts.width) * u64::from(opts.height);
        let bg = f64::from(if opts.background.is_finite() { opts.background } else { 0.0 });
        let weight = 1.0 / samples as f32;
        gpu.queue.write_buffer(&target.acc_uniform, 0, &le_bytes(&[opts.width, opts.height, weight.to_bits(), 0]));
        let mut enc = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("splats stochastic") });
        enc.clear_buffer(&target.sum, 0, None);
        gpu.submit(enc)?;
        let color_view = target.sample.create_view(&wgpu::TextureViewDescriptor::default());
        let depth_view = target.depth.create_view(&wgpu::TextureViewDescriptor::default());
        let count = self.scene.as_ref().map_or(0, |s| s.count);
        for s in 0..samples {
            let seed = opts.seed.wrapping_mul(0x9E37_79B9).wrapping_add(s.wrapping_mul(0x85EB_CA6B));
            self.write_params(view, opts, u32::from(opts.antialias) | 2, seed);
            let mut enc = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("splat sample") });
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("splat sample"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &color_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r: bg, g: bg, b: bg, a: 1.0 }), store: wgpu::StoreOp::Store },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                if let Some(scene) = self.scene.as_ref().filter(|s| s.count > 0) {
                    pass.set_pipeline(&self.pipes.stochastic);
                    pass.set_bind_group(0, &scene.stochastic_group, &[]);
                    pass.draw(0..4, 0..count);
                }
            }
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("splat accumulate"), timestamp_writes: None });
                pass.set_pipeline(&self.pipes.accumulate);
                pass.set_bind_group(0, &target.acc_group, &[]);
                pass.dispatch_workgroups(opts.width.div_ceil(16), opts.height.div_ceil(16), 1);
            }
            gpu.submit(enc)?;
        }
        let mut enc = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("splat sum readback") });
        enc.copy_buffer_to_buffer(&target.sum, 0, &target.readback, 0, pixels * 16);
        let data = gpu.submit_and_read(enc, &target.readback, pixels * 16)?;
        let px = data
            .as_chunks::<16>()
            .0
            .iter()
            .map(|t| std::array::from_fn(|k| f32::from_le_bytes([t[4 * k], t[4 * k + 1], t[4 * k + 2], t[4 * k + 3]])))
            .collect();
        Ok(Frame { width: opts.width, height: opts.height, px, mode: Mode::Stochastic })
    }
}
