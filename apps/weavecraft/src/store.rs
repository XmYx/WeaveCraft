//! Where WeaveCraft keeps what is not a document: presets and saved selections.

use std::path::PathBuf;

/// The per-user folder (`$XDG_CONFIG_HOME/weavecraft`, `~/.config/weavecraft`, or `%APPDATA%\\weavecraft`),
/// when one can be found.
pub fn dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("APPDATA").filter(|v| !v.is_empty()).map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()).map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("weavecraft"))
}
