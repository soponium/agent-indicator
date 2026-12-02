//! "Start at login" and tray placement helpers, per platform.

#[cfg(windows)]
#[path = "startup_windows.rs"]
mod imp;

#[cfg(not(windows))]
#[path = "startup_xdg.rs"]
mod imp;

pub use imp::*;
