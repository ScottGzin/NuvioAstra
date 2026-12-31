//! Embedded libmpv player for the Nuvio Astra desktop app.
//!
//! - Windows: `libmpv-2.dll`, embedded in a Win32 child window (`win.rs` / `player.rs`).
//! - Linux/Flatpak: `libmpv.so.2`, embedded in an X11/XWayland child window (`linux.rs`).
//! - [`mpv`]: runtime binding to libmpv (no build-time SDK); [`player`]: one playback session
//!   with typed commands and state snapshots for the UI.

#[cfg(windows)]
mod enhance;
#[cfg(not(windows))]
mod linux;
#[allow(dead_code)]
mod picture;
pub mod mpv;
#[cfg(windows)]
pub mod player;
#[cfg(windows)]
pub mod win;

#[cfg(not(windows))]
pub mod player {
    pub use crate::linux::*;
}

use std::path::PathBuf;
use thiserror::Error;

#[cfg(windows)]
pub use enhance::{Enhancement, Motion};
#[cfg(not(windows))]
pub use linux::{Enhancement, Motion};
pub use picture::{AnimeMode, Picture};
#[cfg(windows)]
pub use player::{
    DecoderPriority, LoadRequest, Player, PlayerCommand, PlayerSnapshot, ResizeMode, SnapshotSink, SubtitleStyle, Track,
    VideoConfig,
};
#[cfg(not(windows))]
pub use linux::{
    DecoderPriority, LoadRequest, Player, PlayerCommand, PlayerSnapshot, ResizeMode, SnapshotSink, SubtitleStyle, Track,
    VideoConfig,
};

#[derive(Debug, Error)]
pub enum PlayerError {
    #[error("libmpv: {0}")]
    Library(String),
    #[error("mpv: {0}")]
    Mpv(String),
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
}

/// Finds libmpv: `NUVIO_LIBMPV` (full path) first, then next to the executable (platform name).
pub fn locate_libmpv() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("NUVIO_LIBMPV").map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(path);
    }
    let exe_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    #[cfg(windows)]
    {
        return Some(exe_dir.join("libmpv-2.dll")).filter(|p| p.is_file());
    }
    #[cfg(not(windows))]
    {
        let names = ["libmpv.so.2", "libmpv.so.1", "libmpv.so"];
        for name in names {
            let candidate = exe_dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        let app_dir = PathBuf::from("/app/lib");
        for name in names {
            let candidate = app_dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        let system_dirs = ["/usr/lib/x86_64-linux-gnu", "/usr/lib/aarch64-linux-gnu", "/usr/lib64", "/usr/lib"];
        for dir in system_dirs {
            for name in names {
                let candidate = PathBuf::from(dir).join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    }
}
