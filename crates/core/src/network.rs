//! The one switch that turns off all network access.
//!
//! When it is off, every part of WeaveCraft that would open a socket refuses instead and says
//! why: the network nodes (OSC, DMX, touch input, WebSocket), projector control, the remote
//! control server and the model downloader. Loopback sockets count as network access too, so a
//! show machine with the switch off opens no socket at all.
//!
//! The switch is process-wide. It starts from the `WEAVECRAFT_NO_NETWORK` environment variable
//! ([`from_env`]); the CLI's `--no-network` flag and the app set it with [`set_off`].

use std::sync::atomic::{AtomicBool, Ordering};

/// The environment variable that turns network access off (`1`, `true`, `yes` or `on`).
pub const ENV: &str = "WEAVECRAFT_NO_NETWORK";

static OFF: AtomicBool = AtomicBool::new(false);

/// Turns all network access off (`true`) or back on.
pub fn set_off(off: bool) {
    OFF.store(off, Ordering::SeqCst);
}

/// Whether network access is off.
pub fn is_off() -> bool {
    OFF.load(Ordering::SeqCst)
}

/// Whether an environment value asks for the network to be off.
pub fn value_means_off(v: &str) -> bool {
    matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on")
}

/// Turns network access off when [`ENV`] asks for it; never turns it back on.
pub fn from_env() {
    if std::env::var(ENV).is_ok_and(|v| value_means_off(&v)) {
        set_off(true);
    }
}

/// `Ok` while network access is on; otherwise the reason `what` (a node, a server, a download)
/// cannot run, in words for the user.
pub fn allowed(what: &str) -> Result<(), String> {
    if is_off() { Err(format!("{what}: network access is turned off (unset {ENV} or turn the network switch back on)")) } else { Ok(()) }
}

/// [`allowed`] as an I/O error, for code that opens sockets.
pub fn allowed_io(what: &str) -> std::io::Result<()> {
    allowed(what).map_err(|e| std::io::Error::new(std::io::ErrorKind::PermissionDenied, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_refuses_while_off_and_names_the_way_back() {
        assert!(value_means_off("1") && value_means_off(" Yes ") && value_means_off("on"));
        assert!(!value_means_off("0") && !value_means_off("") && !value_means_off("off"));
        set_off(true);
        let e = allowed("OSC In").unwrap_err();
        assert!(e.starts_with("OSC In") && e.contains(ENV), "{e}");
        assert_eq!(allowed_io("x").unwrap_err().kind(), std::io::ErrorKind::PermissionDenied);
        set_off(false);
        assert!(allowed("OSC In").is_ok());
    }
}
