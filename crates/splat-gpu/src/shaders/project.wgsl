// Projection pass: one thread per splat. Writes a sort key (far splats first, hidden ones last)
// and the splat's index, and counts the visible splats into the indirect draw's instance count.
// Appended to common.wgsl.

@group(0) @binding(5) var<storage, read_write> keys: array<u32>;
@group(0) @binding(6) var<storage, read_write> vals: array<u32>;
@group(0) @binding(7) var<storage, read_write> draw_args: array<atomic<u32>>;

@compute @workgroup_size(256)
fn main(@builtin(workgroup_id) wid: vec3<u32>, @builtin(num_workgroups) nwg: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let i = (wid.x + wid.y * nwg.x) * 256u + lid;
    if i >= params.misc.x {
        return;
    }
    let p = project(load_splat(i));
    if p.visible {
        // a positive float's bits sort like the float; inverting them puts the farthest first
        keys[i] = ~bitcast<u32>(p.depth);
        atomicAdd(&draw_args[1], 1u);
    } else {
        keys[i] = 0xffffffffu;
    }
    vals[i] = i;
}
