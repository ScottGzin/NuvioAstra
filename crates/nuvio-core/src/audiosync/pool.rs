//! The other subtitles in the chosen subtitle's language, tested against the same audio evidence
//! so a file that fits the audio can replace one that never will (another cut, another frame rate,
//! a badly timed rip). `SubtitleCandidatePool.kt` of NuvioTV Reshaped.

use std::collections::HashSet;
use std::sync::Arc;

use super::aligner::{self, Estimate, CANDIDATE_SCALES};
use super::asr::matcher::{AnchorFit, HeardWord, Matcher};
use super::timeline::{frames, known_frames, SpeechTimeline, FRAME_DURATION_MS};
use super::track::{Cue, SpeechTrack};
use super::tracker::{self, SyncModel, MAX_SHIFT_MS};

const MIN_CUES: usize = 20;
const UPDATE_INTERVAL_MS: u64 = 8_000;
/// Candidates scored per call, so the cost per call stays flat however many there are.
const BATCH_SIZE: usize = 4;
/// A file for this video covers at least this share of it (end credits have no dialogue).
const MIN_LENGTH_COVERAGE: f64 = 0.5;
const PINNED_WINDOW_MS: f64 = 20.0 * 60_000.0;
const RATE_SPAN_SEC: f64 = 180.0;
const PINNED_MIN_PEAK: f64 = 0.35;
const PINNED_MIN_PROMINENCE: f64 = 0.15;
const MIN_PINNED_STRETCH: f64 = 0.01;

/// `chosen`: the mapping is for the chosen subtitle itself (it fits; no switch needed).
#[derive(Debug, Clone)]
pub struct Winner {
    pub key: String,
    pub model: SyncModel,
    pub method: &'static str,
    pub chosen: bool,
}

struct Candidate {
    key: String,
    track: Arc<SpeechTrack>,
    /// Frame-rate ratios that fit the video's length; None until the length is known.
    scales: Option<Vec<f64>>,
}

struct Reference {
    key: String,
    track: SpeechTrack,
    matcher: Matcher,
}

pub struct Pool {
    target: Arc<SpeechTrack>,
    active: Vec<Candidate>,
    references: Vec<Reference>,
    fingerprints: HashSet<i64>,
    arrived: usize,
    ruled_out: usize,
    /// The chosen subtitle already fits; nothing left to do.
    pub finished: bool,
    pub media_duration_ms: i64,
    last_update_ms: Option<u64>,
    last_version: Option<u64>,
    last_word_count: Option<usize>,
    last_pin: Option<String>,
    cursor: usize,
    pub log: Vec<String>,
}

/// Identical timing, whatever the text or encoding, means the same file.
fn fingerprint(track: &SpeechTrack) -> i64 {
    let mut hash = track.len() as i64;
    for start in &track.starts_ms {
        hash = hash.wrapping_mul(31).wrapping_add(start / 100);
    }
    hash
}

impl Pool {
    pub fn new(target: Arc<SpeechTrack>) -> Self {
        let mut fingerprints = HashSet::new();
        fingerprints.insert(fingerprint(&target));
        Self {
            target,
            active: Vec::new(),
            references: Vec::new(),
            fingerprints,
            arrived: 0,
            ruled_out: 0,
            finished: false,
            media_duration_ms: 0,
            last_update_ms: None,
            last_version: None,
            last_word_count: None,
            last_pin: None,
            cursor: 0,
            log: Vec::new(),
        }
    }

    /// "testing 4 · 7 ruled out".
    pub fn summary(&self) -> String {
        if self.arrived == 0 {
            String::new()
        } else if self.active.is_empty() {
            format!("none of {} fit the audio", self.arrived)
        } else {
            format!("testing {}{}", self.active.len(), if self.ruled_out > 0 { format!(" · {} ruled out", self.ruled_out) } else { String::new() })
        }
    }

    /// Adds an alternative subtitle; false when it was a copy or obviously unusable.
    pub fn add_candidate(&mut self, key: &str, cues: &[Cue]) -> bool {
        if self.finished {
            return false;
        }
        let track = SpeechTrack::from_cues(cues);
        self.arrived += 1;
        if track.len() < MIN_CUES || !self.fingerprints.insert(fingerprint(&track)) {
            self.ruled_out += 1;
            return false;
        }
        self.active.push(Candidate { key: key.to_string(), track: Arc::new(track), scales: None });
        true
    }

    /// Adds an English subtitle that recognised words can be matched against.
    pub fn add_reference(&mut self, key: &str, cues: &[Cue]) {
        let matcher = Matcher::new(cues);
        if matcher.is_empty() || self.references.iter().any(|r| r.key == key) {
            return;
        }
        self.references.push(Reference { key: key.to_string(), track: SpeechTrack::from_cues(cues), matcher });
    }

    /// Scores the candidates on the evidence so far; a candidate confirmed to fit, if any.
    pub fn update(&mut self, timeline: &SpeechTimeline, words: Option<&[HeardWord]>, now_ms: u64) -> Option<Winner> {
        if self.finished {
            return None;
        }
        let word_count = words.map_or(0, <[HeardWord]>::len);
        if self.last_version == Some(timeline.version) && self.last_word_count == Some(word_count) {
            return None;
        }
        if self.last_update_ms.is_some_and(|t| now_ms.saturating_sub(t) < UPDATE_INTERVAL_MS) {
            return None;
        }
        self.last_update_ms = Some(now_ms);
        self.last_version = Some(timeline.version);
        let new_words = self.last_word_count != Some(word_count);
        self.last_word_count = Some(word_count);
        self.apply_shape_check();
        if self.active.is_empty() {
            return None;
        }
        if new_words {
            if let Some(words) = words.filter(|w| !w.is_empty()) {
                if let Some(w) = self.from_recognition(words) {
                    return Some(w);
                }
                if self.finished {
                    return None;
                }
            }
        }
        self.from_speech(timeline)
    }

    /// Drops files that cannot span the video at any common frame rate.
    fn apply_shape_check(&mut self) {
        let duration = self.media_duration_ms as f64;
        if duration <= 0.0 {
            return;
        }
        let mut ruled = Vec::new();
        for (i, c) in self.active.iter_mut().enumerate() {
            if c.scales.is_some() {
                continue;
            }
            let last_end = *c.track.ends_ms.iter().max().unwrap_or(&0) as f64;
            let scales: Vec<f64> = CANDIDATE_SCALES.iter().copied().filter(|s| last_end * s <= duration + MAX_SHIFT_MS && last_end * s >= duration * MIN_LENGTH_COVERAGE).collect();
            if scales.is_empty() {
                ruled.push(i);
            } else {
                c.scales = Some(scales);
            }
        }
        for i in ruled.into_iter().rev() {
            let c = self.active.remove(i);
            self.ruled_out += 1;
            self.log.push(format!("candidate {} ruled out: does not span the video", c.key));
        }
    }

    /// Speech detection: a few candidates per call against one transform of the latest speech.
    fn from_speech(&mut self, timeline: &SpeechTimeline) -> Option<Winner> {
        let segments = timeline.segments(frames(600.0));
        let known = known_frames(&segments);
        if known < frames(60.0) {
            return None;
        }
        let mut speech = aligner::prepare(&segments, -MAX_SHIFT_MS, MAX_SHIFT_MS)?;
        let batch: Vec<usize> = (0..BATCH_SIZE.min(self.active.len())).map(|k| (self.cursor + k) % self.active.len()).collect();
        self.cursor = (self.cursor + batch.len()) % self.active.len();
        let mut best: Option<(usize, Estimate)> = None;
        for i in batch {
            let c = &self.active[i];
            let scales = c.scales.clone().unwrap_or_else(|| CANDIDATE_SCALES.to_vec());
            let Some(estimate) = speech.estimate(&c.track, &scales) else { continue };
            let rival = tracker::rival_rate(&mut speech, &c.track, &estimate, &scales);
            if tracker::is_lockable(&estimate, &segments, known, &c.track, rival.as_ref()) && best.is_none_or(|b| estimate.prominence > b.1.prominence) {
                best = Some((i, estimate));
            }
        }
        let (i, estimate) = best?;
        self.log.push(format!("candidate {} locked by speech detection: {estimate:?}", self.active[i].key));
        Some(self.win(i, estimate.scale, estimate.shift_ms, "speech detection"))
    }

    /// Speech recognition: the English reference the heard words agree on is placed on the video's
    /// timeline, and each candidate is aligned to it like one subtitle file to another.
    fn from_recognition(&mut self, words: &[HeardWord]) -> Option<Winner> {
        let mut pinned: Option<(usize, AnchorFit)> = None;
        for (i, reference) in self.references.iter().enumerate() {
            let Some(fit) = reference.matcher.fit_words(words) else { continue };
            if !fit.is_confident() || (fit.scale == 1.0 && fit.span_sec < RATE_SPAN_SEC) {
                continue;
            }
            if pinned.is_none_or(|p| fit.score > p.1.score) {
                pinned = Some((i, fit));
            }
        }
        let (ri, fit) = pinned?;
        let pin = format!("{}|{}|{}|{}", self.references[ri].key, fit.scale, (fit.shift_sec * 10.0).round(), self.active.len());
        if self.last_pin.as_deref() == Some(pin.as_str()) {
            return None;
        }
        self.last_pin = Some(pin);
        let centre_sec = words[words.len() / 2].time_sec;
        let from = ((centre_sec * 1_000.0 - PINNED_WINDOW_MS / 2.0).max(0.0) / FRAME_DURATION_MS) as i64;
        let to = from + (PINNED_WINDOW_MS / FRAME_DURATION_MS) as i64;
        let shift_frames = (fit.shift_sec * 1_000.0 / FRAME_DURATION_MS).round() as i64;
        let coverage: Vec<f32> = self.references[ri].track.render(from - shift_frames, to - shift_frames, fit.scale).into_iter().map(|v| v as f32).collect();
        let mut pinned_speech = aligner::prepare_with_bias(&[super::timeline::SpeechSegment::new(from, coverage)], -MAX_SHIFT_MS, MAX_SHIFT_MS, 0.0)?;
        let mut fits = |track: &SpeechTrack, scales: &[f64]| pinned_speech.estimate(track, scales).filter(|e| !e.at_search_edge && e.peak >= PINNED_MIN_PEAK && e.prominence >= PINNED_MIN_PROMINENCE && e.cue_count >= MIN_CUES);
        let target = self.target.clone();
        if let Some(estimate) = fits(&target, &[1.0]).or_else(|| fits(&target, &measurable(None))) {
            self.finished = true;
            self.log.push(format!("candidate search stopped: the chosen subtitle matches the recognised reference: {estimate:?}"));
            return Some(Winner { key: String::new(), model: SyncModel::single(estimate.scale, estimate.shift_ms), method: "speech recognition", chosen: true });
        }
        let mut best: Option<(usize, Estimate)> = None;
        for (i, c) in self.active.iter().enumerate() {
            let Some(estimate) = fits(&c.track, &measurable(c.scales.as_deref())) else { continue };
            if best.is_none_or(|b| estimate.peak > b.1.peak) {
                best = Some((i, estimate));
            }
        }
        let (i, estimate) = best?;
        self.log.push(format!("candidate {} locked through reference {}: {estimate:?}", self.active[i].key, self.references[ri].key));
        Some(self.win(i, estimate.scale, estimate.shift_ms, "speech recognition"))
    }

    fn win(&mut self, i: usize, scale: f64, shift_ms: f64, method: &'static str) -> Winner {
        self.finished = true;
        Winner { key: self.active[i].key.clone(), model: SyncModel::single(scale, shift_ms), method, chosen: false }
    }
}

/// The unstretched rate and the frame-rate conversions large enough to show within the window.
fn measurable(scales: Option<&[f64]>) -> Vec<f64> {
    scales.unwrap_or(&CANDIDATE_SCALES).iter().copied().filter(|s| *s == 1.0 || (s - 1.0).abs() > MIN_PINNED_STRETCH).collect()
}
