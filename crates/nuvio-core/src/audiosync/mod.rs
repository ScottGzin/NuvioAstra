//! Subtitle sync by listening to the film: a Rust port of the audio sync of NuvioTV Reshaped
//! (https://github.com/DavidVamaiotu/NuvioTV-Reshaped, GPL-3.0, by DavidVamaiotu). The first
//! version of sync by ear in Nuvio Astra was contributed by aelrased (pull request #6).
//!
//! - [`silero`]: Silero VAD v5 run directly (speech probability per 32 ms).
//! - [`timeline`]: what was heard, per frame of the film.
//! - [`aligner`]: where a subtitle lines up with the speech (FFT correlation, 7 frame-rate ratios).
//! - [`tracker`]: when the evidence is enough to move subtitles; then refines and follows jumps,
//!   so a delay that changes along the film (another cut) gets one offset per part.
//! - [`planner`]: where to sample the film ahead of playback.
//! - [`pool`]: other subtitles of the same language that may fit the audio better.
//! - [`asr`]: optional English word recognition that pins subtitles to the spoken words.

pub mod aligner;
pub mod analyzer;
pub mod asr;
pub mod fft;
pub mod planner;
pub mod pool;
pub mod silero;
pub mod timeline;
pub mod track;
pub mod tracker;

use crate::autosync::SyncCue;
use track::Cue;
use tracker::SyncModel;

pub fn cues_of(cues: &[SyncCue]) -> Vec<Cue> {
    cues.iter().map(|c| (c.start_ms, c.end_ms, c.text.clone())).collect()
}

/// `cues` placed on the media timeline by `model` (subtitle time -> media time). Lines of a scene
/// the release cuts are dropped, as a subtitle delay would never show them either.
pub fn retime(cues: &[SyncCue], model: &SyncModel) -> Vec<SyncCue> {
    let mut out: Vec<SyncCue> = cues
        .iter()
        .filter_map(|cue| {
            let start = model.media_time_us(cue.start_ms * 1_000)?;
            let segment = model.segment_at(start / 1_000);
            let length = ((cue.end_ms - cue.start_ms).max(0) as f64 * segment.scale).round() as i64;
            let start_ms = start / 1_000;
            (start_ms + length > 0).then(|| SyncCue { start_ms: start_ms.max(0), end_ms: start_ms + length, text: cue.text.clone() })
        })
        .collect();
    out.sort_by_key(|c| c.start_ms);
    out
}

/// SubRip text of `cues`.
pub fn to_srt(cues: &[SyncCue]) -> String {
    let time = |ms: i64| {
        let ms = ms.max(0);
        format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1_000 % 60, ms % 1_000)
    };
    let mut out = String::new();
    for (i, cue) in cues.iter().enumerate() {
        out.push_str(&format!("{}\n{} --> {}\n{}\n\n", i + 1, time(cue.start_ms), time(cue.end_ms.max(cue.start_ms + 1)), cue.text.trim_end()));
    }
    out
}

#[cfg(test)]
mod tests;
