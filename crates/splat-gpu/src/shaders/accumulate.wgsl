// Stochastic mode: adds one sample image, weighted, into the running average.

struct Acc {
    width: u32,
    height: u32,
    weight: f32,
    pad: u32,
};

@group(0) @binding(0) var<uniform> acc: Acc;
@group(0) @binding(1) var sample_tex: texture_2d<f32>;
@group(0) @binding(2) var<storage, read_write> sum: array<vec4<f32>>;

@compute @workgroup_size(16, 16)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= acc.width || gid.y >= acc.height {
        return;
    }
    let i = gid.y * acc.width + gid.x;
    let c = textureLoad(sample_tex, vec2<i32>(gid.xy), 0);
    sum[i] = sum[i] + vec4<f32>(c.xyz * acc.weight, acc.weight);
}
