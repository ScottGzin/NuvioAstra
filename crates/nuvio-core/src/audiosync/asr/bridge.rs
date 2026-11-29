//! Aligns a subtitle in any language to a reference subtitle of the same film by their timing
//! patterns alone (`SubtitleBridge.kt` of NuvioTV Reshaped). Translations are usually made from an
//! English file and keep its line breaks, so the two on-screen patterns match almost exactly.

use crate::audiosync::aligner::{self, CANDIDATE_SCALES};
use crate::audiosync::asr::matcher::MAX_SHIFT_SEC;
use crate::audiosync::timeline::FRAME_DURATION_MS;
use crate::audiosync::track::SpeechTrack;

/// Reference time = target subtitle time * scale + shift.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BridgeFit {
    pub scale: f64,
    pub shift_sec: f64,
    pub peak: f64,
    pub prominence: f64,
}

const MIN_PROMINENCE: f64 = 0.15;
const MIN_PEAK: f64 = 0.35;
const LOCAL_WINDOW_SEC: f64 = 150.0;
const LOCAL_SEARCH_SEC: f64 = 240.0;
const LOCAL_MIN_PEAK: f64 = 0.5;
const LOCAL_MIN_CUES: usize = 20;

pub fn align(target: &SpeechTrack, reference: &SpeechTrack) -> Option<BridgeFit> {
    if target.is_empty() || reference.is_empty() {
        return None;
    }
    let end_ms = *reference.ends_ms.iter().max()?;
    let frames = (end_ms as f64 / FRAME_DURATION_MS) as i64 + 1;
    // The reference's on-screen coverage stands in for "speech".
    let coverage: Vec<f32> = reference.render(0, frames, 1.0).into_iter().map(|v| v as f32).collect();
    let estimate = aligner::estimate_one(coverage, 0, target, &CANDIDATE_SCALES, -MAX_SHIFT_SEC * 1_000.0, MAX_SHIFT_SEC * 1_000.0, 0.0)?;
    if estimate.at_search_edge || estimate.peak < MIN_PEAK || estimate.prominence < MIN_PROMINENCE {
        return None;
    }
    Some(BridgeFit { scale: estimate.scale, shift_sec: estimate.shift_ms / 1_000.0, peak: estimate.peak, prominence: estimate.prominence })
}

/// The bridge's shift around `reference_sec` only (lines within a few minutes), at the bridge's
/// scale. Differs where one file has a scene the other lacks.
pub fn local_shift_sec(target: &SpeechTrack, reference: &SpeechTrack, bridge: &BridgeFit, reference_sec: f64) -> Option<f64> {
    let from = (((reference_sec - LOCAL_WINDOW_SEC) * 1_000.0 / FRAME_DURATION_MS) as i64).max(0);
    let to = ((reference_sec + LOCAL_WINDOW_SEC) * 1_000.0 / FRAME_DURATION_MS) as i64;
    if to <= from {
        return None;
    }
    let coverage: Vec<f32> = reference.render(from, to, 1.0).into_iter().map(|v| v as f32).collect();
    let estimate = aligner::estimate_one(
        coverage,
        from,
        target,
        &[bridge.scale],
        (bridge.shift_sec - LOCAL_SEARCH_SEC) * 1_000.0,
        (bridge.shift_sec + LOCAL_SEARCH_SEC) * 1_000.0,
        0.0,
    )?;
    if estimate.at_search_edge || estimate.peak < LOCAL_MIN_PEAK || estimate.prominence < MIN_PROMINENCE || estimate.cue_count < LOCAL_MIN_CUES {
        return None;
    }
    Some(estimate.shift_ms / 1_000.0)
}
