//! English word recognition for the audio sync (the `asr` package of NuvioTV Reshaped). The
//! recogniser itself (sherpa-onnx) is loaded by the desktop app; this part only matches words.

pub mod bridge;
pub mod engine;
pub mod matcher;
