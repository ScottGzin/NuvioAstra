//! Linux/Flatpak stub for the Windows screen-capture test helpers (the UI itself does not need
//! them). Capture on Linux is not implemented in this first port; automated visual captures
//! return an explicit error instead of failing to compile.

use std::path::Path;

#[derive(Debug, Clone, Copy, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RegionStats {
    pub white_fraction: f64,
    pub black_fraction: f64,
    pub luma_stddev: f64,
    pub motion: f64,
}

impl RegionStats {
    pub fn looks_like_video(&self) -> bool {
        self.motion > 0.3 && self.white_fraction < 0.98 && self.black_fraction < 0.98
    }
}

pub fn capture_and_measure(_window: &tauri::WebviewWindow, _path: &Path, _region: Option<(i32, i32, i32, i32)>) -> Result<RegionStats, String> {
    Err("captura de tela ainda não disponível no Linux".into())
}
