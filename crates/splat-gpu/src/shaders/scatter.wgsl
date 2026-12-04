// The scatter half of the radix sort (see sort.wgsl).

struct SortParams {
    n: u32,
    shift: u32,
    blocks: u32,
    pad: u32,
};

const ROUNDS: u32 = 16u;
const BLOCK: u32 = 4096u;
const NONE: u32 = 256u;

@group(0) @binding(0) var<uniform> sp: SortParams;
@group(0) @binding(1) var<storage, read> keys_in: array<u32>;
@group(0) @binding(2) var<storage, read> vals_in: array<u32>;
@group(0) @binding(3) var<storage, read> hist: array<u32>;
@group(0) @binding(4) var<storage, read_write> keys_out: array<u32>;
@group(0) @binding(5) var<storage, read_write> vals_out: array<u32>;

var<workgroup> next_slot: array<u32, 256>;
var<workgroup> taken: array<atomic<u32>, 256>;
var<workgroup> digits: array<u32, 256>;

@compute @workgroup_size(256)
fn scatter(@builtin(workgroup_id) wid: vec3<u32>, @builtin(num_workgroups) nwg: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let b = wid.x + wid.y * nwg.x;
    if b >= sp.blocks {
        return;
    }
    next_slot[lid] = hist[lid * sp.blocks + b];
    atomicStore(&taken[lid], 0u);
    workgroupBarrier();
    for (var r = 0u; r < ROUNDS; r = r + 1u) {
        let i = b * BLOCK + r * 256u + lid;
        let valid = i < sp.n;
        var key = 0u;
        var val = 0u;
        var d = NONE;
        if valid {
            key = keys_in[i];
            val = vals_in[i];
            d = (key >> sp.shift) & 255u;
        }
        digits[lid] = d;
        workgroupBarrier();
        if valid {
            var rank = 0u;
            for (var j = 0u; j < lid; j = j + 1u) {
                rank = rank + select(0u, 1u, digits[j] == d);
            }
            let at = next_slot[d] + rank;
            keys_out[at] = key;
            vals_out[at] = val;
            atomicAdd(&taken[d], 1u);
        }
        workgroupBarrier();
        next_slot[lid] = next_slot[lid] + atomicLoad(&taken[lid]);
        atomicStore(&taken[lid], 0u);
        workgroupBarrier();
    }
}
