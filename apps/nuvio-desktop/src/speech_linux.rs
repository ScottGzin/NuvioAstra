//! Linux/Flatpak stub for the optional speech model (subtitle sync by ear). The Windows build
//! downloads the sherpa-onnx Windows runtime; the Linux first port reports it as unavailable and
//! the rest of the app works normally.

use serde::Serialize;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SpeechState {
    pub installed: bool,
    pub downloading: bool,
    pub progress: f64,
    pub error: Option<String>,
    pub size_mb: u64,
}

#[allow(dead_code)]
pub fn total_download_bytes() -> u64 { 0 }

pub fn dir() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME").map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(std::env::temp_dir)
        .join("nuvio-nextgen").join("speech")
}

pub fn installed() -> bool { false }

pub fn state() -> SpeechState {
    SpeechState { installed: false, downloading: false, progress: 0.0, error: None, size_mb: 0 }
}

pub async fn download(_progress: impl Fn(f64) + Send + Sync) -> Result<(), String> {
    Err("O sincronismo por voz ainda não está disponível no Linux.".into())
}

pub fn remove() -> Result<(), String> {
    let dir = dir();
    match std::fs::remove_dir_all(&dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

pub struct Recognizer;

impl Recognizer {
    pub fn transcribe(&self, _samples: &[f32]) -> Vec<(f64, String)> { Vec::new() }
}

pub fn recognizer() -> Result<std::sync::Arc<Recognizer>, String> {
    Err("O sincronismo por voz ainda não está disponível no Linux.".into())
}

pub fn release_if_idle() {}
