// Exclusive prefix sum over a u32 array in blocks of 1024 (256 threads, four values each).
// `reduce` writes each block's total; `scan` turns a block into its exclusive prefix sums, plus
// the block's offset from the level above when there is one.

struct ScanParams {
    n: u32,
    with_offsets: u32,
    pad0: u32,
    pad1: u32,
};

@group(0) @binding(0) var<uniform> scp: ScanParams;
@group(0) @binding(1) var<storage, read_write> data: array<u32>;
@group(0) @binding(2) var<storage, read_write> other: array<u32>;

var<workgroup> partial: array<u32, 256>;

fn at(i: u32) -> u32 {
    if i < scp.n {
        return data[i];
    }
    return 0u;
}

@compute @workgroup_size(256)
fn reduce(@builtin(workgroup_id) wid: vec3<u32>, @builtin(num_workgroups) nwg: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let b = wid.x + wid.y * nwg.x;
    // a 2D dispatch can start more workgroups than there are blocks
    if b >= (scp.n + 1023u) / 1024u {
        return;
    }
    let base = b * 1024u + lid * 4u;
    partial[lid] = at(base) + at(base + 1u) + at(base + 2u) + at(base + 3u);
    workgroupBarrier();
    for (var stride = 128u; stride > 0u; stride = stride >> 1u) {
        if lid < stride {
            partial[lid] = partial[lid] + partial[lid + stride];
        }
        workgroupBarrier();
    }
    if lid == 0u {
        other[b] = partial[0];
    }
}

@compute @workgroup_size(256)
fn scan(@builtin(workgroup_id) wid: vec3<u32>, @builtin(num_workgroups) nwg: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let b = wid.x + wid.y * nwg.x;
    // a 2D dispatch can start more workgroups than there are blocks
    if b >= (scp.n + 1023u) / 1024u {
        return;
    }
    let base = b * 1024u + lid * 4u;
    let v0 = at(base);
    let v1 = at(base + 1u);
    let v2 = at(base + 2u);
    let v3 = at(base + 3u);
    let own = v0 + v1 + v2 + v3;
    partial[lid] = own;
    workgroupBarrier();
    // inclusive Hillis-Steele scan of the 256 thread totals
    for (var stride = 1u; stride < 256u; stride = stride << 1u) {
        var add = 0u;
        if lid >= stride {
            add = partial[lid - stride];
        }
        workgroupBarrier();
        partial[lid] = partial[lid] + add;
        workgroupBarrier();
    }
    var offset = partial[lid] - own;
    if scp.with_offsets != 0u {
        offset = offset + other[b];
    }
    if base < scp.n {
        data[base] = offset;
    }
    if base + 1u < scp.n {
        data[base + 1u] = offset + v0;
    }
    if base + 2u < scp.n {
        data[base + 2u] = offset + v0 + v1;
    }
    if base + 3u < scp.n {
        data[base + 3u] = offset + v0 + v1 + v2;
    }
}
