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
pub(crate) fn fill_remapped<M: ModuleSnapshot>(mut net: M, path: &Path, remap: &[(&str, &str)]) -> Result<M, String> {
    let mut names = KeyRemapper::new();
    for (from, to) in remap {
        names = names.add_pattern(*from, *to).map_err(|e| format!("a key pattern is invalid ({e})"))?;
    }
    let mut store = SafetensorsStore::from_file(path).remap(names).with_from_adapter(FloatCastAdapter::to(DType::F32));
    match guarded(|| net.load_from(&mut store)) {
        Some(Ok(applied)) if applied.is_success() && applied.missing.is_empty() && applied.unused.is_empty() => Ok(net),
        Some(Ok(applied)) => Err(format!(
            "the file does not fit this model ({} weights missing, {} unexpected, {} failed)",
            applied.missing.len(),
            applied.unused.len(),
            applied.errors.len()
        )),
        Some(Err(e)) => Err(format!("the file could not be read ({e:?})")),
        None => Err("the file could not be read".into()),
    }
}
