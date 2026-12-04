//! Test helpers: checkpoint headers without weights.

use std::io::Write;
use std::path::Path;

/// `name WxHx…` lines (a published checkpoint's tensor names and shapes) as pairs.
pub fn keys(text: &str) -> Vec<(String, Vec<usize>)> {
    text.lines()
        .filter_map(|l| {
            let (k, s) = l.split_once(' ')?;
            Some((k.to_string(), s.split('x').filter_map(|d| d.parse().ok()).collect()))
        })
        .collect()
}

/// Writes a safetensors file holding zeros under `keys`. The data part is a sparse hole, so even
/// a large checkpoint costs no disk space.
pub fn write_zeros(path: &Path, keys: &[(String, Vec<usize>)]) {
    write_zeros_as(path, keys, "F32", 4);
}

/// [`write_zeros`] with another element type (`"F16"`, 2 bytes).
pub fn write_zeros_as(path: &Path, keys: &[(String, Vec<usize>)], dtype: &str, size: usize) {
    let mut header = serde_json::Map::new();
    let mut offset = 0usize;
    for (k, shape) in keys {
        let bytes = shape.iter().product::<usize>() * size;
        header.insert(k.clone(), serde_json::json!({"dtype": dtype, "shape": shape, "data_offsets": [offset, offset + bytes]}));
        offset += bytes;
    }
    let mut text = serde_json::to_string(&header).unwrap();
    while !text.len().is_multiple_of(8) {
        text.push(' ');
    }
    let mut f = std::fs::File::create(path).unwrap();
    f.write_all(&(text.len() as u64).to_le_bytes()).unwrap();
    f.write_all(text.as_bytes()).unwrap();
    f.set_len((8 + text.len() + offset) as u64).unwrap();
}
