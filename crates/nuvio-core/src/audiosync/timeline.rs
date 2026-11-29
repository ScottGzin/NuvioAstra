//! Speech probability per 32 ms frame on the media timeline (`SpeechTimeline.kt` of NuvioTV
//! Reshaped). Frame n covers [n * 32 ms, (n + 1) * 32 ms).
//!
//! Values are stored as one byte on a square-root scale (keeping resolution for low
//! probabilities), so a two hour film needs about 225 KB. Frames never analysed stay unknown and
//! are left out of alignment. Not synchronised: the desktop app keeps it behind a lock.

use super::silero::CHUNK_DURATION_US;

pub const FRAME_DURATION_US: i64 = CHUNK_DURATION_US;
pub const FRAME_DURATION_MS: f64 = FRAME_DURATION_US as f64 / 1_000.0;
pub const FRAMES_PER_SECOND: f64 = 1_000.0 / FRAME_DURATION_MS;
const INITIAL_CAPACITY: usize = 1 << 15;
/// Six hours; anything beyond is ignored.
const MAX_FRAMES: usize = (6 * 3_600_000_000i64 / FRAME_DURATION_US) as usize;
/// Two minutes: shorter gaps cost less to carry than a separate transform.
pub const DEFAULT_JOIN_GAP_FRAMES: usize = (120_000.0 / FRAME_DURATION_MS) as usize;

pub fn frame_for_time_us(time_us: i64) -> i64 {
    time_us.div_euclid(FRAME_DURATION_US)
}

pub fn frames(seconds: f64) -> usize {
    (seconds * FRAMES_PER_SECOND) as usize
}

/// A stretch of the timeline: probabilities from `from_frame` on, NaN where unknown.
#[derive(Debug, Clone)]
pub struct SpeechSegment {
    pub from_frame: i64,
    pub probabilities: Vec<f32>,
}

impl SpeechSegment {
    pub fn new(from_frame: i64, probabilities: Vec<f32>) -> Self {
        Self { from_frame, probabilities }
    }
    pub fn to_frame(&self) -> i64 {
        self.from_frame + self.probabilities.len() as i64
    }
    pub fn known_frames(&self) -> usize {
        self.probabilities.iter().filter(|p| !p.is_nan()).count()
    }
}

pub fn known_frames(segments: &[SpeechSegment]) -> usize {
    segments.iter().map(SpeechSegment::known_frames).sum()
}

#[derive(Debug, Clone, Default)]
pub struct SpeechTimeline {
    values: Vec<u8>,
    known: usize,
    /// One past the highest frame ever recorded.
    known_end: usize,
    probability_sum: f64,
    /// Bumped on every change.
    pub version: u64,
}

fn probability_of(value: u8) -> f64 {
    if value == 0 {
        return 0.0;
    }
    let root = (value - 1) as f64 / 254.0;
    root * root
}

fn probability32(value: u8) -> f32 {
    if value == 0 {
        f32::NAN
    } else {
        let root = (value - 1) as f32 / 254.0;
        root * root
    }
}

impl SpeechTimeline {
    pub fn new() -> Self {
        Self { values: vec![0; INITIAL_CAPACITY], ..Default::default() }
    }

    /// Analysed and speech seconds.
    pub fn diagnostics(&self) -> (f64, f64) {
        (self.known as f64 * FRAME_DURATION_MS / 1_000.0, self.probability_sum * FRAME_DURATION_MS / 1_000.0)
    }

    pub fn record(&mut self, frame: i64, probability: f32) {
        if frame < 0 || frame as usize >= MAX_FRAMES {
            return;
        }
        let frame = frame as usize;
        if frame >= self.values.len() {
            let mut size = self.values.len().max(1);
            while size <= frame {
                size *= 2;
            }
            self.values.resize(size.min(MAX_FRAMES), 0);
        }
        let quantized = 1 + ((probability.clamp(0.0, 1.0).sqrt() * 254.0 + 0.5) as u8).min(254);
        if self.values[frame] == 0 {
            self.known += 1;
        }
        self.probability_sum += probability_of(quantized) - probability_of(self.values[frame]);
        self.values[frame] = quantized;
        if frame >= self.known_end {
            self.known_end = frame + 1;
        }
        self.version += 1;
    }

    pub fn clear(&mut self) {
        self.values.fill(0);
        self.known = 0;
        self.known_end = 0;
        self.probability_sum = 0.0;
        self.version += 1;
    }

    pub fn known_frame_count(&self) -> usize {
        self.known
    }

    /// Probabilities for [from, to); unknown frames are NaN.
    pub fn snapshot(&self, from: i64, to: i64) -> Vec<f32> {
        let mut out = vec![f32::NAN; (to - from).max(0) as usize];
        let start = from.max(0);
        let end = to.min(self.known_end as i64);
        for frame in start..end.max(start) {
            out[(frame - from) as usize] = probability32(self.values[frame as usize]);
        }
        out
    }

    /// First and last known frame (inclusive).
    pub fn known_range(&self) -> Option<(i64, i64)> {
        if self.known == 0 {
            return None;
        }
        let first = self.values[..self.known_end].iter().position(|v| *v != 0)?;
        let last = self.values[..self.known_end].iter().rposition(|v| *v != 0)?;
        Some((first as i64, last as i64))
    }

    pub fn known_frames_in(&self, from: i64, to: i64) -> usize {
        let start = from.max(0) as usize;
        let end = (to.max(0) as usize).min(self.known_end);
        if end <= start {
            return 0;
        }
        self.values[start..end].iter().filter(|v| **v != 0).count()
    }

    /// Known audio in [from, to) as separate stretches: runs of known frames, with unknown gaps
    /// shorter than `join_gap` kept inside a stretch (as NaN). At most `max_frames` are returned,
    /// keeping the latest stretches.
    pub fn segments_with(&self, from: i64, to: i64, join_gap: usize, max_frames: usize) -> Vec<SpeechSegment> {
        if self.known == 0 {
            return Vec::new();
        }
        let start = from.max(0) as usize;
        let end = (to.clamp(0, i64::MAX) as usize).min(self.known_end);
        if end <= start {
            return Vec::new();
        }
        let mut runs: Vec<(usize, usize)> = Vec::new();
        let mut run_start: Option<usize> = None;
        let mut last_known = 0usize;
        for frame in start..end {
            if self.values[frame] == 0 {
                continue;
            }
            if let Some(s) = run_start {
                if frame - last_known - 1 >= join_gap {
                    runs.push((s, last_known));
                    run_start = None;
                }
            }
            if run_start.is_none() {
                run_start = Some(frame);
            }
            last_known = frame;
        }
        if let Some(s) = run_start {
            runs.push((s, last_known));
        }
        let mut kept = Vec::new();
        let mut budget = max_frames as i64;
        for &(first, last) in runs.iter().rev() {
            if budget <= 0 {
                break;
            }
            let first = (first as i64).max(last as i64 + 1 - budget) as usize;
            kept.push(SpeechSegment::new(first as i64, self.values[first..=last].iter().map(|v| probability32(*v)).collect()));
            budget -= (last + 1 - first) as i64;
        }
        kept.reverse();
        kept
    }

    pub fn segments(&self, max_frames: usize) -> Vec<SpeechSegment> {
        self.segments_with(0, i64::MAX, DEFAULT_JOIN_GAP_FRAMES, max_frames)
    }

    pub fn segments_between(&self, from: i64, to: i64, max_frames: usize) -> Vec<SpeechSegment> {
        self.segments_with(from, to, DEFAULT_JOIN_GAP_FRAMES, max_frames)
    }
}
