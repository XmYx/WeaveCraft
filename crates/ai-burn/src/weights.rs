//! Filling a network from a publisher's `.safetensors` file, by key, with no adapter: a load is
//! complete (every weight set, nothing in the file left over) or refused.

use std::path::Path;

use burn_store::{ModuleSnapshot, SafetensorsStore};

use crate::device::guarded;

/// Fills `net` from `path`. The error says what did not fit, for the status line.
pub(crate) fn fill<M: ModuleSnapshot>(mut net: M, path: &Path) -> Result<M, String> {
    let mut store = SafetensorsStore::from_file(path);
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
