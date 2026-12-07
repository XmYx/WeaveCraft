//! A user's WGSL shader, run once per pixel on the GPU to make a picture.
//!
//! The user writes `fn shade(uv: vec2<f32>) -> vec4<f32>`; around it we put a prelude (the
//! uniforms `u.time`, `u.frame`, `u.size`, `u.p` (four numbers), and `sample_a(uv)`,
//! `sample_b(uv)` that read the two input pictures) and a compute entry point that calls it for
//! every pixel. [`check`] parses and validates the whole source with naga, the checker wgpu uses,
//! before the device ever sees it, so a mistake becomes a message naming the user's line, never a
//! device error. Compiled pipelines are kept per source, a few at a time.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Mutex;

use crate::Error;
use crate::gpu::{Gpu, grid, groups_for};

/// The longest shader source accepted, in bytes.
pub const MAX_SOURCE: usize = 64 * 1024;
/// The largest picture side.
pub const MAX_SIDE: u32 = 2048;

const PRELUDE: &str = r"struct Uniforms {
    time: f32,
    frame: f32,
    size: vec2<f32>,
    p: vec4<f32>,
    a_size: vec2<f32>,
    b_size: vec2<f32>,
};
@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var<storage, read> tex_a: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read> tex_b: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read_write> out_px: array<vec4<f32>>;
fn texel_a(x: i32, y: i32) -> vec4<f32> {
    let w = i32(u.a_size.x);
    let h = i32(u.a_size.y);
    if w < 1 || h < 1 { return vec4<f32>(0.0); }
    return tex_a[u32(clamp(y, 0, h - 1) * w + clamp(x, 0, w - 1))];
}
fn texel_b(x: i32, y: i32) -> vec4<f32> {
    let w = i32(u.b_size.x);
    let h = i32(u.b_size.y);
    if w < 1 || h < 1 { return vec4<f32>(0.0); }
    return tex_b[u32(clamp(y, 0, h - 1) * w + clamp(x, 0, w - 1))];
}
fn sample_a(uv: vec2<f32>) -> vec4<f32> {
    let f = uv * u.a_size - 0.5;
    let i = vec2<i32>(floor(f));
    let t = fract(f);
    let top = mix(texel_a(i.x, i.y), texel_a(i.x + 1, i.y), t.x);
    let bottom = mix(texel_a(i.x, i.y + 1), texel_a(i.x + 1, i.y + 1), t.x);
    return mix(top, bottom, t.y);
}
fn sample_b(uv: vec2<f32>) -> vec4<f32> {
    let f = uv * u.b_size - 0.5;
    let i = vec2<i32>(floor(f));
    let t = fract(f);
    let top = mix(texel_b(i.x, i.y), texel_b(i.x + 1, i.y), t.x);
    let bottom = mix(texel_b(i.x, i.y + 1), texel_b(i.x + 1, i.y + 1), t.x);
    return mix(top, bottom, t.y);
}
";

const EPILOGUE: &str = r"
@compute @workgroup_size(256)
fn weave_main(@builtin(global_invocation_id) gid: vec3<u32>, @builtin(num_workgroups) groups: vec3<u32>) {
    let i = gid.x + gid.y * groups.x * 256u;
    let w = u32(u.size.x);
    let h = u32(u.size.y);
    if i >= w * h { return; }
    let uv = (vec2<f32>(f32(i % w), f32(i / w)) + 0.5) / u.size;
    out_px[i] = shade(uv);
}
";

/// The shader a new Shader node starts with.
pub const EXAMPLE: &str = "fn shade(uv: vec2<f32>) -> vec4<f32> {
    let wave = 0.5 + 0.5 * sin(uv.x * 12.0 * (1.0 + u.p.x) + u.time * 2.0);
    let picture = sample_a(uv);
    return vec4<f32>(mix(vec3<f32>(uv, wave), picture.rgb, picture.a), 1.0);
}
";

/// What is wrong with a shader, at the user's own line when known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub line: Option<u32>,
    pub message: String,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.line {
            Some(l) => write!(f, "line {l}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

fn prelude_lines() -> u32 {
    PRELUDE.lines().count() as u32
}

/// The whole program for the user's `code`.
fn program(code: &str) -> String {
    format!("{PRELUDE}{code}\n{EPILOGUE}")
}

/// The user's line for a line of the whole program, if it falls in their code.
fn user_line(whole: u32, code: &str) -> Option<u32> {
    let l = whole.checked_sub(prelude_lines())?;
    (l >= 1 && l <= code.lines().count() as u32).then_some(l)
}

/// Checks `code` the way the device would: it must parse, define `shade`, and validate.
pub fn check(code: &str) -> Result<(), Problem> {
    if code.len() > MAX_SOURCE {
        return Err(Problem { line: None, message: format!("the shader is longer than {} KB", MAX_SOURCE / 1024) });
    }
    if !code.contains("fn shade") {
        return Err(Problem { line: None, message: "the shader needs fn shade(uv: vec2<f32>) -> vec4<f32>".into() });
    }
    let src = program(code);
    let module = naga::front::wgsl::parse_str(&src)
        .map_err(|e| Problem { line: e.location(&src).and_then(|l| user_line(l.line_number, code)), message: e.message().to_string() })?;
    let mut v = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty());
    v.validate(&module).map_err(|e| Problem { line: e.location(&src).and_then(|l| user_line(l.line_number, code)), message: e.as_inner().to_string() })?;
    Ok(())
}

/// One input picture: its pixels (straight RGBA, rows top to bottom) and size.
#[derive(Clone, Copy, Debug)]
pub struct Input<'a> {
    pub px: &'a [[f32; 4]],
    pub width: u32,
    pub height: u32,
}

/// One frame to make.
#[derive(Clone, Copy, Debug)]
pub struct Frame<'a> {
    pub code: &'a str,
    pub width: u32,
    pub height: u32,
    pub time: f32,
    pub frame: f32,
    pub p: [f32; 4],
    pub a: Option<Input<'a>>,
    pub b: Option<Input<'a>>,
}

struct Cache {
    device_id: u64,
    pipelines: Vec<(u64, wgpu::ComputePipeline)>,
    uniform: wgpu::Buffer,
}

static CACHE: Mutex<Option<Cache>> = Mutex::new(None);

/// How many compiled shaders are kept.
const KEEP: usize = 8;

fn key(code: &str) -> u64 {
    let mut h = DefaultHasher::new();
    code.hash(&mut h);
    h.finish()
}

fn bytes_of(px: &[[f32; 4]]) -> Vec<u8> {
    let mut out = Vec::with_capacity(px.len() * 16);
    for p in px {
        for c in p {
            out.extend_from_slice(&(if c.is_finite() { *c } else { 0.0 }).to_le_bytes());
        }
    }
    out
}

fn upload(gpu: &Gpu, label: &str, input: Option<Input>) -> (wgpu::Buffer, [f32; 2]) {
    let usable = input.and_then(|i| {
        let n = (i.width as usize).checked_mul(i.height as usize)?;
        (n > 0 && i.px.len() >= n).then_some((i, n))
    });
    match usable {
        Some((i, n)) => {
            let data = bytes_of(&i.px[..n]);
            let buf = gpu.storage(label, data.len() as u64, wgpu::BufferUsages::empty());
            gpu.queue.write_buffer(&buf, 0, &data);
            (buf, [i.width as f32, i.height as f32])
        }
        None => (gpu.storage(label, 16, wgpu::BufferUsages::empty()), [0.0, 0.0]),
    }
}

impl Cache {
    fn pipeline(&mut self, gpu: &Gpu, code: &str) -> Option<&wgpu::ComputePipeline> {
        let k = key(code);
        if let Some(i) = self.pipelines.iter().position(|(c, _)| *c == k) {
            let hit = self.pipelines.remove(i);
            self.pipelines.push(hit);
        } else {
            if self.pipelines.len() >= KEEP {
                self.pipelines.remove(0);
            }
            self.pipelines.push((k, gpu.compute("user shader", &program(code), "weave_main")));
        }
        self.pipelines.last().map(|(_, p)| p)
    }
}

/// Makes `frame`'s picture on the shared GPU: `width × height` straight RGBA pixels. The code is
/// checked first; a shader that fails the check is an error, never sent to the device.
pub fn run(frame: &Frame) -> Result<Vec<[f32; 4]>, Error> {
    check(frame.code).map_err(|p| Error::Gpu(p.to_string()))?;
    let (w, h) = (frame.width.clamp(1, MAX_SIDE), frame.height.clamp(1, MAX_SIDE));
    let n = (w * h) as usize;
    crate::with_shared(|r| {
        let gpu = r.gpu();
        let out_bytes = (n * 16) as u64;
        if out_bytes > gpu.max_binding {
            return Err(Error::BadSize);
        }
        let mut slot = CACHE.lock().unwrap_or_else(|p| p.into_inner());
        if slot.as_ref().is_none_or(|c| c.device_id != r.id()) {
            *slot = Some(Cache { device_id: r.id(), pipelines: Vec::new(), uniform: gpu.uniform("user shader params", 48) });
        }
        let Some(cache) = slot.as_mut() else { return Err(Error::Gpu("no shader cache".into())) };
        let (a, a_size) = upload(gpu, "shader input a", frame.a);
        let (b, b_size) = upload(gpu, "shader input b", frame.b);
        let out = gpu.storage("shader output", out_bytes, wgpu::BufferUsages::empty());
        let back = gpu.readback("shader readback", out_bytes);
        let fin = |v: f32| if v.is_finite() { v } else { 0.0 };
        let uni = [
            fin(frame.time),
            fin(frame.frame),
            w as f32,
            h as f32,
            fin(frame.p[0]),
            fin(frame.p[1]),
            fin(frame.p[2]),
            fin(frame.p[3]),
            a_size[0],
            a_size[1],
            b_size[0],
            b_size[1],
        ];
        let ubytes: Vec<u8> = uni.iter().flat_map(|v| v.to_le_bytes()).collect();
        gpu.queue.write_buffer(&cache.uniform, 0, &ubytes);
        let uniform = cache.uniform.clone();
        let Some(pipeline) = cache.pipeline(gpu, frame.code) else { return Err(Error::Gpu("no pipeline".into())) };
        let layout = pipeline.get_bind_group_layout(0);
        let group = gpu.bind("user shader", &layout, &[&uniform, &a, &b, &out]);
        let mut enc = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("user shader") });
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("user shader"), timestamp_writes: None });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            let (gx, gy) = grid(groups_for(n as u32, 256));
            pass.dispatch_workgroups(gx, gy, 1);
        }
        enc.copy_buffer_to_buffer(&out, 0, &back, 0, out_bytes);
        let bytes = gpu.submit_and_read(enc, &back, out_bytes)?;
        let floats: Vec<f32> = bytes.as_chunks::<4>().0.iter().map(|c| fin(f32::from_le_bytes(*c))).collect();
        let px = floats.as_chunks::<4>().0.to_vec();
        Ok(px)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_example_checks_and_mistakes_name_the_users_line() {
        assert_eq!(check(EXAMPLE), Ok(()));
        let bad = "fn shade(uv: vec2<f32>) -> vec4<f32> {\n    let x = 1.0;\n    return vec4<f32>(x, nope, 0.0, 1.0);\n}\n";
        let p = check(bad).unwrap_err();
        assert_eq!(p.line, Some(3), "{p}");
        assert!(p.message.contains("nope"), "{p}");
        assert!(check("fn other() {}").is_err(), "a shader without shade is refused");
        let wrong_type = "fn shade(uv: vec2<f32>) -> vec4<f32> {\n    return uv;\n}\n";
        assert!(check(wrong_type).is_err(), "a wrong return type fails the check, not on the device");
        assert!(check(&"/".repeat(MAX_SOURCE + 1)).is_err());
    }

    #[test]
    fn a_shader_makes_its_picture_on_the_gpu() {
        // one device at a time in this test binary (see `crate::tests::turn`)
        let _turn = crate::tests::turn();
        let code = "fn shade(uv: vec2<f32>) -> vec4<f32> {\n    return vec4<f32>(uv.x, u.p.y, sample_a(uv).r, 1.0);\n}\n";
        let input = vec![[0.25, 0.0, 0.0, 1.0]; 4];
        let frame =
            Frame { code, width: 16, height: 8, time: 0.0, frame: 0.0, p: [0.0, 0.5, 0.0, 0.0], a: Some(Input { px: &input, width: 2, height: 2 }), b: None };
        let px = match run(&frame) {
            Ok(px) => px,
            Err(e) => {
                eprintln!("no GPU here, skipping: {e}");
                return;
            }
        };
        assert_eq!(px.len(), 16 * 8);
        assert!(px[15][0] > px[0][0], "red follows uv.x across");
        assert!((px[5][1] - 0.5).abs() < 1e-5, "green is the uniform");
        assert!((px[5][2] - 0.25).abs() < 1e-4, "blue samples input a");
    }
}
