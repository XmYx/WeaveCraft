//! The device: opened through craft-gpu-device (its adapter choice, driver fixes and software
//! fallback), watched for loss, and the helpers every pass uses.

use std::sync::mpsc;
use std::time::Duration;

use craft_gpu_device::{DeviceHealth, Preference, Request};

use crate::Error;

/// How long one frame or job may take on the GPU before it counts as hung.
const WAIT: Duration = Duration::from_secs(20);

/// The most workgroups along one dispatch dimension (WebGPU's guaranteed minimum).
const MAX_GROUPS: u32 = 65_535;

/// An open device and what it can do.
pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub health: DeviceHealth,
    pub adapter: String,
    /// Whether 32-bit float targets can blend (else the sorted target is 16-bit float).
    pub float32_blend: bool,
    /// The largest storage buffer one binding may see, in bytes.
    pub max_binding: u64,
}

impl Gpu {
    /// Opens the device the user's preference names (the automatic choice by default).
    pub fn open(preference: &Preference) -> Result<Gpu, Error> {
        let instance = craft_gpu_device::native_instance().map_err(|e| Error::NoDevice(e.to_string()))?;
        let request = Request {
            label: Some("weavecraft splats"),
            required_features: wgpu::Features::empty(),
            optional_features: wgpu::Features::FLOAT32_BLENDABLE,
            limits: None,
        };
        let opened = craft_gpu_device::open(&instance, None, preference, &request).map_err(|e| Error::NoDevice(e.to_string()))?;
        let limits = opened.device.limits();
        let float32_blend = opened.device.features().contains(wgpu::Features::FLOAT32_BLENDABLE);
        let max_binding = limits.max_storage_buffer_binding_size.min(limits.max_buffer_size);
        if limits.max_storage_buffers_per_shader_stage < 8 {
            return Err(Error::NoDevice(format!("{} cannot bind enough storage buffers", opened.candidate.name)));
        }
        log::info!("splat renderer on {} (binding limit {} MB)", opened.candidate.name, max_binding >> 20);
        Ok(Gpu { adapter: opened.candidate.name.clone(), device: opened.device, queue: opened.queue, health: opened.health, float32_blend, max_binding })
    }

    /// An error when the device is lost or has failed, so work stops before it is wasted.
    pub fn check(&self) -> Result<(), Error> {
        if self.health.device_lost() {
            return Err(Error::DeviceLost);
        }
        match self.health.fault() {
            Some(f) if f.is_lost() => Err(Error::DeviceLost),
            Some(f) => Err(Error::Gpu(f.detail().to_string())),
            None => Ok(()),
        }
    }

    pub fn storage(&self, label: &str, bytes: u64, extra: wgpu::BufferUsages) -> wgpu::Buffer {
        self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: bytes.max(16).next_multiple_of(4),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC | extra,
            mapped_at_creation: false,
        })
    }

    pub fn uniform(&self, label: &str, bytes: u64) -> wgpu::Buffer {
        self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: bytes.max(16).next_multiple_of(16),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    pub fn compute(&self, label: &str, source: &str, entry: &str) -> wgpu::ComputePipeline {
        let module = self.device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some(label), source: wgpu::ShaderSource::Wgsl(source.into()) });
        self.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some(label),
            layout: None,
            module: &module,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            cache: None,
        })
    }

    /// A bind group for group 0 of `layout_of`, binding `buffers` in order from binding 0.
    pub fn bind(&self, label: &str, layout: &wgpu::BindGroupLayout, buffers: &[&wgpu::Buffer]) -> wgpu::BindGroup {
        let entries: Vec<wgpu::BindGroupEntry> =
            buffers.iter().enumerate().map(|(i, b)| wgpu::BindGroupEntry { binding: i as u32, resource: b.as_entire_binding() }).collect();
        self.device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some(label), layout, entries: &entries })
    }

    /// Submits `encoder` and waits for it, then reads `size` bytes of `buffer` (which must be
    /// MAP_READ). Fails rather than blocking forever when the device hangs or is lost.
    pub fn submit_and_read(&self, encoder: wgpu::CommandEncoder, buffer: &wgpu::Buffer, size: u64) -> Result<Vec<u8>, Error> {
        let index = self.queue.submit([encoder.finish()]);
        if !self.health.wait_timeout(&self.device, index, WAIT) {
            self.check()?;
            return Err(Error::Gpu("the GPU did not finish in time".into()));
        }
        let (tx, rx) = mpsc::channel();
        let slice = buffer.slice(..size);
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let mut mapped = rx.try_recv().ok();
        for _ in 0..200 {
            if mapped.is_some() {
                break;
            }
            self.device.poll(wgpu::PollType::Poll).map_err(|e| Error::Gpu(e.to_string()))?;
            mapped = rx.recv_timeout(Duration::from_millis(10)).ok();
        }
        match mapped {
            Some(Ok(())) => {}
            Some(Err(e)) => return Err(Error::Gpu(e.to_string())),
            None => return Err(Error::Gpu("reading the result back did not finish".into())),
        }
        let bytes = slice.get_mapped_range().map_err(|e| Error::Gpu(e.to_string()))?.to_vec();
        buffer.unmap();
        self.check()?;
        Ok(bytes)
    }

    /// Submits `encoder` without reading anything back.
    pub fn submit(&self, encoder: wgpu::CommandEncoder) -> Result<(), Error> {
        self.queue.submit([encoder.finish()]);
        self.check()
    }

    pub fn readback(&self, label: &str, bytes: u64) -> wgpu::Buffer {
        self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: bytes.max(16).next_multiple_of(4),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        })
    }
}

/// `groups` workgroups as a 2D grid within the per-dimension limit (shaders skip the extras).
pub fn grid(groups: u32) -> (u32, u32) {
    let groups = groups.max(1);
    let x = groups.min(MAX_GROUPS);
    (x, groups.div_ceil(x))
}

/// Workgroups of `size` threads that cover `n` items.
pub fn groups_for(n: u32, size: u32) -> u32 {
    n.div_ceil(size.max(1)).max(1)
}
