// Stable least-significant-digit radix sort of (key, value) pairs, eight bits per pass.
// `histogram` counts each block's digits, a scan (scan.wgsl) turns the counts into each block's
// first slot per digit, and `scatter` moves every pair to its slot. Blocks are BLOCK keys, read in
// rounds of 256 in index order; inside a round a key's rank among equal digits comes from the
// threads before it, so equal keys keep their order and the sort is stable.

struct SortParams {
    n: u32,
    shift: u32,
    blocks: u32,
    pad: u32,
};

const ROUNDS: u32 = 16u;
const BLOCK: u32 = 4096u;

@group(0) @binding(0) var<uniform> sp: SortParams;
@group(0) @binding(1) var<storage, read> keys_in: array<u32>;
@group(0) @binding(2) var<storage, read_write> hist: array<u32>;

var<workgroup> counts: array<atomic<u32>, 256>;

@compute @workgroup_size(256)
fn histogram(@builtin(workgroup_id) wid: vec3<u32>, @builtin(num_workgroups) nwg: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let b = wid.x + wid.y * nwg.x;
    if b >= sp.blocks {
        return;
    }
    atomicStore(&counts[lid], 0u);
    workgroupBarrier();
    for (var r = 0u; r < ROUNDS; r = r + 1u) {
        let i = b * BLOCK + r * 256u + lid;
        if i < sp.n {
            let d = (keys_in[i] >> sp.shift) & 255u;
            atomicAdd(&counts[d], 1u);
        }
    }
    workgroupBarrier();
    hist[lid * sp.blocks + b] = atomicLoad(&counts[lid]);
}
