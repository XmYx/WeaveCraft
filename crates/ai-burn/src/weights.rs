//! Filling a network from a publisher's `.safetensors` file, by key, with no adapter: a load is
//! complete (every weight set, nothing in the file left over) or refused. Floating-point weights
//! are read as 32-bit whatever the file stores (16-bit checkpoints are common), because the
//! processor backend cannot hold 16-bit tensors.

use std::path::Path;

use burn::tensor::DType;
use burn_store::{FloatCastAdapter, KeyRemapper, ModuleSnapshot, SafetensorsStore};

use crate::device::guarded;

/// Fills `net` from `path`. The error says what did not fit, for the status line.
pub(crate) fn fill<M: ModuleSnapshot>(net: M, path: &Path) -> Result<M, String> {
    fill_remapped(net, path, &[])
}

/// [`fill`], first renaming the file's keys by each `(pattern, replacement)` regex in turn, for
/// checkpoints whose names are not valid field names (numbered layers inside a sequence).
pub(crate) fn fill_remapped<M: ModuleSnapshot>(net: M, path: &Path, remap: &[(&str, &str)]) -> Result<M, String> {
    fill_skipping(net, path, remap, &[])
}

/// [`fill_remapped`], letting the file hold tensors whose names end in one of `skip` that the
/// network has no use for (a batch norm's training counter, `num_batches_tracked`). Every other
/// tensor must still be used, and every weight set.
pub(crate) fn fill_skipping<M: ModuleSnapshot>(mut net: M, path: &Path, remap: &[(&str, &str)], skip: &[&str]) -> Result<M, String> {
    let mut names = KeyRemapper::new();
    for (from, to) in remap {
        names = names.add_pattern(*from, *to).map_err(|e| format!("a key pattern is invalid ({e})"))?;
    }
    let mut store = SafetensorsStore::from_file(path).remap(names).with_from_adapter(FloatCastAdapter::to(DType::F32));
    match guarded(|| net.load_from(&mut store)) {
        Some(Ok(applied)) => {
            let unexpected = applied.unused.iter().filter(|k| !skip.iter().any(|s| k.ends_with(s))).count();
            if applied.is_success() && applied.missing.is_empty() && unexpected == 0 {
                Ok(net)
            } else {
                Err(format!(
                    "the file does not fit this model ({} weights missing, {} unexpected, {} failed)",
                    applied.missing.len(),
                    unexpected,
                    applied.errors.len()
                ))
            }
        }
        Some(Err(e)) => Err(format!("the file could not be read ({e:?})")),
        None => Err("the file could not be read".into()),
    }
}
