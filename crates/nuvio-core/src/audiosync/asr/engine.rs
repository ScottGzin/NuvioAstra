//! Layer 2 of the audio sync: recognised English words pin subtitles to the film
//! (`AsrSyncEngine.kt` of NuvioTV Reshaped). Speech segments are queued, transcribed by the caller
//! one at a time, and every word is kept for the whole stream. Each reference subtitle is matched
//! against the words; the first confident match becomes a target mapping (through the timing
//! bridge for translated subtitles), fine-tuned against the speech timeline. Not threaded: the
//! desktop app drives it from one worker behind a lock.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use super::bridge::{self, BridgeFit};
use super::matcher::{AnchorFit, HeardWord, Matcher, Votes};
use crate::audiosync::aligner::{self, Estimate, CANDIDATE_SCALES};
use crate::audiosync::silero::CHUNK_SAMPLES;
use crate::audiosync::timeline::{frames, known_frames, SpeechTimeline, FRAME_DURATION_MS};
use crate::audiosync::track::{Cue, SpeechTrack};
use crate::audiosync::tracker::{change_point, SyncSegment};

/// A same-language (English) subtitle the heard words can be matched against.
pub struct Reference {
    pub key: String,
    pub matcher: Matcher,
    track: SpeechTrack,
    /// How the target subtitle maps onto this one; None when the reference is the target itself.
    pub bridge: Option<BridgeFit>,
    local_shifts: Mutex<HashMap<(u64, i64), Option<f64>>>,
}

const LOCAL_STEP_SEC: f64 = 5.0;

impl Reference {
    /// `target`: the subtitle being synced, to bridge a translation to this reference; None when
    /// this reference is the target itself.
    pub fn new(key: &str, cues: &[Cue], target: Option<&SpeechTrack>) -> Self {
        let track = SpeechTrack::from_cues(cues);
        let bridge = target.and_then(|t| bridge::align(t, &track));
        Self { key: key.to_string(), matcher: Matcher::new(cues), track, bridge, local_shifts: Mutex::default() }
    }

    /// Whether the reference can help: it has words and (for a translation) a timing bridge.
    pub fn usable(&self, is_target: bool) -> bool {
        !self.matcher.is_empty() && (is_target || self.bridge.is_some())
    }

    /// The bridge shift around `reference_sec`, falling back to the whole-file one.
    pub fn bridge_shift_sec_at(&self, target: &SpeechTrack, reference_sec: f64) -> f64 {
        let Some(bridge) = self.bridge else { return 0.0 };
        let step = (reference_sec / LOCAL_STEP_SEC).round() as i64;
        let mut cache = self.local_shifts.lock().unwrap_or_else(|e| e.into_inner());
        let local = *cache.entry((target.id, step)).or_insert_with(|| bridge::local_shift_sec(target, &self.track, &bridge, step as f64 * LOCAL_STEP_SEC));
        local.unwrap_or(bridge.shift_sec)
    }
}

/// Target subtitle mapping found from recognised words.
#[derive(Debug, Clone, PartialEq)]
pub struct AsrLock {
    pub scale: f64,
    pub shift_ms: f64,
    pub reference_key: String,
    pub anchor_score: f64,
    pub fine_tuned: bool,
    /// False while the frame rate is still assumed; an update may follow.
    pub final_: bool,
    /// One segment normally, several when the release and the subtitle differ by a scene.
    pub segments: Vec<SyncSegment>,
}

pub struct Segment {
    pub start_frame: i64,
    pub samples: Vec<f32>,
    pub spread: bool,
}

impl Segment {
    fn end_frame(&self) -> i64 {
        self.start_frame + (self.samples.len() / CHUNK_SAMPLES) as i64
    }
}

struct ChosenRate {
    situation: String,
    words: usize,
    rate: f64,
}

/// About 8 minutes of speech at 16 kHz.
const MAX_QUEUED_SAMPLES: usize = 16_000 * 60 * 8;
const BEHIND_GRACE_FRAMES: i64 = 94;
const SPREAD_PRIORITY: i64 = -2_000_000;
const SPREAD_RADIUS_FRAMES: i64 = 2_813;
const FINE_TUNE_WINDOW_MS: f64 = 3_000.0;
const FINE_TUNE_MAX_MOVE_MS: f64 = 1_200.0;
const FINE_TUNE_MIN_CUES: usize = 5;
const FINE_TUNE_FREE_MOVE_MS: f64 = 500.0;
const FINE_TUNE_MIN_PROMINENCE: f64 = 0.05;
const FINAL_SPAN_SEC: f64 = 180.0;
const OTHER_RATE_MARGIN: f64 = 0.04;
const EARLY_RATE_VETO_MARGIN: f64 = OTHER_RATE_MARGIN;
const BRIDGE_STRETCH_MIN: f64 = 0.002;
const FINAL_MOVE_REPEAT_MS: f64 = 500.0;
const BRIDGE_AGREE_MS: f64 = 600.0;
const SAME_BRIDGE_SEC: f64 = 0.1;
const NEAR_RATE: f64 = 24_000.0 / 23_976.0;
const NEIGHBOUR_RATE_MARGIN: f64 = 0.005;
const STRETCH_MIN_PROMINENCE: f64 = 0.16;
const UPDATE_MIN_MS: f64 = 150.0;
const SETTLED_UPDATE_MIN_MS: f64 = 300.0;
const STEP_TOLERANCE_MS: f64 = 600.0;
const MIN_PART_SEGMENTS: usize = 4;
const PART_CONTEXT_SEC: f64 = 150.0;
const SPREAD_MIN_SPAN_SEC: f64 = 180.0;
const CHANGE_POINT_TOLERANCE_MS: i64 = 5_000;
/// After syncing, speech up to this far ahead of the playhead is still recognised (3 min).
const MAINTAIN_AHEAD_FRAMES: i64 = 5_625;

fn fine_tune_max_frames() -> usize {
    frames(600.0)
}
fn stretch_recheck_frames() -> usize {
    frames(30.0)
}
fn stretch_min_known_frames() -> usize {
    frames(300.0)
}

#[derive(Default)]
pub struct Engine {
    playhead_frame: i64,
    queue: Vec<Segment>,
    queued_samples: usize,
    expecting_until: Option<Instant>,
    covered: Vec<(i64, i64)>,
    heard: Vec<HeardWord>,
    segment_counter: usize,
    generation: u64,
    target: Option<Arc<SpeechTrack>>,
    references: Vec<Arc<Reference>>,
    locked: bool,
    chosen_rate: Option<ChosenRate>,
    provisional: Option<AsrLock>,
    pending_move: Option<AsrLock>,
    /// False while recognition cannot help (no recogniser, no usable reference, foreign audio).
    pub listening: bool,
    pub log: Vec<String>,
}

fn overlap(a: (i64, i64), b: (i64, i64)) -> i64 {
    (a.1.min(b.1) - a.0.max(b.0)).max(0)
}

impl Engine {
    pub fn new() -> Self {
        Self { listening: true, ..Default::default() }
    }

    pub fn heard_words(&self) -> &[HeardWord] {
        &self.heard
    }

    pub fn on_playhead(&mut self, position_ms: i64) {
        self.playhead_frame = (position_ms as f64 / FRAME_DURATION_MS) as i64;
    }

    pub fn set_listening(&mut self, on: bool) {
        self.listening = on;
        if !on {
            self.queue.clear();
            self.queued_samples = 0;
        }
    }

    fn priority(&self, segment: &Segment) -> i64 {
        if segment.spread {
            return SPREAD_PRIORITY;
        }
        let distance = segment.start_frame - self.playhead_frame;
        if distance >= -BEHIND_GRACE_FRAMES { distance } else { 1_000_000 - distance }
    }

    /// Queues a speech segment; `spread` marks speech sampled across the film (recognised first).
    pub fn offer_segment(&mut self, start_frame: i64, samples: Vec<f32>, spread: bool) {
        if !self.listening {
            return;
        }
        let segment = Segment { start_frame, samples, spread };
        let range = (segment.start_frame, segment.end_frame());
        let overlapping: i64 = self.covered.iter().map(|c| overlap(*c, range)).sum::<i64>() + self.queue.iter().map(|q| overlap((q.start_frame, q.end_frame()), range)).sum::<i64>();
        if overlapping * 2 > range.1 - range.0 {
            return;
        }
        while self.queued_samples + segment.samples.len() > MAX_QUEUED_SAMPLES && !self.queue.is_empty() {
            let worst = (0..self.queue.len()).max_by_key(|&i| self.priority(&self.queue[i])).expect("queue");
            let dropped = self.queue.remove(worst);
            self.queued_samples -= dropped.samples.len();
        }
        self.queued_samples += segment.samples.len();
        self.queue.push(segment);
    }

    pub fn start_session(&mut self, target: Arc<SpeechTrack>, references: Vec<Arc<Reference>>) {
        self.target = Some(target);
        self.references = references;
        self.expecting_until = None;
        self.locked = false;
        self.provisional = None;
        self.pending_move = None;
    }

    /// References are on their way: until then speech is recognised ahead of them.
    pub fn expect_references(&mut self, for_ms: u64) {
        self.expecting_until = (for_ms > 0).then(|| Instant::now() + std::time::Duration::from_millis(for_ms));
    }

    pub fn add_reference(&mut self, reference: Arc<Reference>) {
        if !self.references.iter().any(|r| r.key == reference.key) {
            self.references.push(reference);
        }
    }

    pub fn references(&self) -> usize {
        self.references.len()
    }

    pub fn stop_session(&mut self) {
        self.target = None;
        self.references.clear();
        self.expecting_until = None;
        self.locked = false;
        self.provisional = None;
        self.pending_move = None;
        self.queue.clear();
        self.queued_samples = 0;
    }

    /// Another audio track or stream: forget what was heard.
    pub fn forget_heard(&mut self) {
        self.queue.clear();
        self.queued_samples = 0;
        self.covered.clear();
        self.heard.clear();
        self.generation += 1;
    }

    /// The next segment to recognise (with the generation to hand back), or None while there is
    /// nothing worth recognising.
    pub fn next_segment(&mut self) -> Option<(Segment, u64)> {
        let expecting = self.expecting_until.is_some_and(|t| Instant::now() < t);
        if self.target.is_none() || (self.references.is_empty() && !expecting) {
            return None;
        }
        loop {
            if self.queue.is_empty() {
                return None;
            }
            let index = if self.queue.iter().any(|s| s.spread) {
                // Sampled speech first, from the place with the fewest recognised segments around it.
                (0..self.queue.len())
                    .filter(|&i| self.queue[i].spread)
                    .min_by_key(|&i| {
                        let s = &self.queue[i];
                        (self.covered.iter().filter(|c| (c.0 - s.start_frame).abs() <= SPREAD_RADIUS_FRAMES).count(), s.start_frame)
                    })
                    .expect("spread")
            } else {
                (0..self.queue.len()).min_by_key(|&i| self.priority(&self.queue[i])).expect("queue")
            };
            let segment = self.queue.remove(index);
            self.queued_samples -= segment.samples.len();
            // Once synced, keep listening just ahead of the playhead only.
            if self.locked && !segment.spread {
                let distance = segment.start_frame - self.playhead_frame;
                if !(distance >= -BEHIND_GRACE_FRAMES && distance <= MAINTAIN_AHEAD_FRAMES) {
                    continue;
                }
            }
            return Some((segment, self.generation));
        }
    }

    /// Words recognised in `segment` (seconds from its start).
    pub fn add_words(&mut self, segment: &Segment, generation: u64, words: &[(f64, String)]) {
        if generation != self.generation {
            return;
        }
        self.covered.push((segment.start_frame, segment.end_frame()));
        let id = self.segment_counter;
        self.segment_counter += 1;
        let start_sec = segment.start_frame as f64 * FRAME_DURATION_MS / 1_000.0;
        for (offset, text) in words {
            self.heard.push(HeardWord::new(start_sec + offset, text, id));
        }
        self.heard.sort_by(|a, b| a.time_sec.total_cmp(&b.time_sec));
    }

    /// Matches the heard words; a new mapping to apply, if any.
    pub fn evaluate(&mut self, timeline: &SpeechTimeline) -> Option<AsrLock> {
        let target = self.target.clone()?;
        if self.heard.is_empty() {
            return None;
        }
        let words = self.heard.clone();
        let refs = self.references.clone();
        let mut best: Option<(Arc<Reference>, AnchorFit, Vec<AnchorFit>, Votes)> = None;
        let mut confident: Vec<(Arc<Reference>, AnchorFit)> = Vec::new();
        for reference in refs {
            let votes = reference.matcher.votes(&words);
            let Some(fit) = reference.matcher.fit(&votes) else { continue };
            let locals = reference.matcher.local_fits(&votes, fit.scale);
            if !fit.is_confident() && !explains_steps(&locals) {
                continue;
            }
            confident.push((reference.clone(), fit));
            if best.as_ref().is_none_or(|b| fit.score > b.1.score) {
                best = Some((reference, fit, locals, votes));
            }
        }
        let (reference, fit, locals, votes) = best?;
        let bridge = reference.bridge;
        let local_span = if locals.len() >= 3 { locals.last().expect("locals").anchor_sec - locals[0].anchor_sec } else { 0.0 };
        let rate_known = fit.span_sec >= FINAL_SPAN_SEC || fit.scale != 1.0 || local_span >= FINAL_SPAN_SEC;
        let (scale, coarse, fine) = if rate_known {
            let scale = fit.scale * bridge.map_or(1.0, |b| b.scale);
            let coarse = (fit.scale * bridge.map_or(0.0, |b| b.shift_sec) + fit.shift_sec) * 1_000.0;
            let chosen = (scale, coarse, fine_tune(timeline, &target, scale, coarse, 0, i64::MAX));
            if fit.scale != 1.0 { neighbouring_rate(timeline, &target, &fit, bridge.as_ref(), chosen) } else { chosen }
        } else {
            self.most_likely_rate(timeline, &target, &words, &fit, bridge.as_ref())?
        };
        let trusted = fine.filter(|f| is_trusted_move(f, coarse));
        let shift_ms = trusted.map_or(coarse, |f| f.shift_ms);
        let segments = piecewise(timeline, &target, &votes, &locals, &reference, &fit, scale, shift_ms).unwrap_or_else(|| vec![SyncSegment { from_media_ms: 0, scale, shift_ms }]);
        let corroborated = bridge.is_none() || trusted.is_some() || confident.iter().any(|(other, other_fit)| agrees_through_own_bridge(other, other_fit, &reference, scale, coarse, &words));
        if !corroborated && self.locked {
            self.log.push(format!("words={} reference={}: move not corroborated, kept", words.len(), reference.key));
            return None;
        }
        let result = AsrLock {
            scale,
            shift_ms: segments[0].shift_ms,
            reference_key: reference.key.clone(),
            anchor_score: fit.score,
            fine_tuned: trusted.is_some(),
            final_: (rate_known || self.locked) && corroborated,
            segments,
        };
        let previous = self.provisional.clone();
        let tolerance = if previous.as_ref().is_some_and(|p| p.final_) { SETTLED_UPDATE_MIN_MS } else { UPDATE_MIN_MS };
        if let Some(p) = &previous {
            if p.final_ == result.final_ && same_mapping(p, &result, tolerance) {
                self.pending_move = None;
                return None;
            }
            if p.final_ && result.final_ {
                let again = self.pending_move.as_ref().is_some_and(|m| same_mapping(m, &result, FINAL_MOVE_REPEAT_MS));
                if !again {
                    self.pending_move = Some(result);
                    return None;
                }
            }
        }
        self.pending_move = None;
        if result.final_ {
            self.locked = true;
        }
        self.provisional = Some(result.clone());
        self.log.push(format!(
            "words={} reference={} fit={:?} bridge={:?} coarse={}ms fine={:?} rateKnown={}",
            words.len(),
            reference.key,
            fit,
            bridge,
            coarse as i64,
            fine.map(|f| f.shift_ms as i64),
            rate_known
        ));
        Some(result)
    }

    /// While the reference's frame rate relative to the video is unknown, the target keeps its own
    /// rate, anchored where the words were heard; another ratio only when the speech clearly
    /// confirms it over plenty of audio.
    fn most_likely_rate(&mut self, timeline: &SpeechTimeline, track: &SpeechTrack, words: &[HeardWord], fit: &AnchorFit, bridge: Option<&BridgeFit>) -> Option<(f64, f64, Option<Estimate>)> {
        let anchor_ms = fit.anchor_sec * 1_000.0;
        let reference_at_anchor = anchor_ms - fit.shift_sec * 1_000.0;
        let bridge_scale = bridge.map_or(1.0, |b| b.scale);
        let hypothesis = |rate: f64| {
            let reference_shift = anchor_ms - rate * reference_at_anchor;
            let scale = rate * bridge_scale;
            let coarse = rate * bridge.map_or(0.0, |b| b.shift_sec) * 1_000.0 + reference_shift;
            (scale, coarse, fine_tune(timeline, track, scale, coarse, 0, i64::MAX))
        };
        let unstretched = hypothesis(1.0 / bridge_scale);
        let known = known_frames(&timeline.segments(fine_tune_max_frames()));
        if known < stretch_min_known_frames() {
            let unstretched_peak = unstretched.2.map(|e| e.peak);
            let rival = CANDIDATE_SCALES
                .iter()
                .map(|r| hypothesis(*r))
                .filter(|h| (h.0 - unstretched.0).abs() > 1e-9)
                .filter_map(|h| h.2)
                .filter(|e| !e.at_search_edge)
                .map(|e| e.peak)
                .fold(None, |m: Option<f64>, p| Some(m.map_or(p, |m| m.max(p))));
            let bridge_stretches = bridge.is_some_and(|_| (bridge_scale - 1.0).abs() > BRIDGE_STRETCH_MIN);
            return if bridge_stretches {
                matches!((unstretched_peak, rival), (Some(u), Some(r)) if u >= r + EARLY_RATE_VETO_MARGIN).then_some(unstretched)
            } else {
                (!matches!((unstretched_peak, rival), (Some(u), Some(r)) if r >= u + EARLY_RATE_VETO_MARGIN)).then_some(unstretched)
            };
        }
        let situation = format!("{}|{:?}|{}", track.id, bridge.map(|b| b.shift_sec), known / stretch_recheck_frames());
        if let Some(last) = &self.chosen_rate {
            if last.situation == situation && words.len() < last.words * 5 / 4 {
                return Some(hypothesis(last.rate));
            }
        }
        let floor = unstretched.2.map_or(f64::NEG_INFINITY, |e| e.peak + OTHER_RATE_MARGIN);
        let mut best = unstretched;
        let mut best_peak = floor;
        for rate in CANDIDATE_SCALES {
            let candidate = hypothesis(rate);
            if (candidate.0 - 1.0).abs() < 1e-9 {
                continue;
            }
            let Some(fine) = candidate.2 else { continue };
            if fine.at_search_edge || fine.prominence < STRETCH_MIN_PROMINENCE {
                continue;
            }
            if fine.peak > best_peak {
                best_peak = fine.peak;
                best = candidate;
            }
        }
        self.chosen_rate = Some(ChosenRate { situation, words: words.len(), rate: best.0 / bridge_scale });
        Some(best)
    }
}

/// Whether another reference, bridged on its own, maps the target where the chosen one does.
fn agrees_through_own_bridge(other: &Reference, other_fit: &AnchorFit, chosen: &Reference, scale: f64, shift_ms: f64, words: &[HeardWord]) -> bool {
    if std::ptr::eq(other, chosen) {
        return false;
    }
    let (Some(ob), Some(cb)) = (other.bridge, chosen.bridge) else { return false };
    if ob.scale == cb.scale && (ob.shift_sec - cb.shift_sec).abs() < SAME_BRIDGE_SEC {
        return false;
    }
    let other_scale = other_fit.scale * ob.scale;
    let other_shift = (other_fit.scale * ob.shift_sec + other_fit.shift_sec) * 1_000.0;
    [words[0].time_sec, words[words.len() - 1].time_sec].iter().all(|media_sec| {
        let target_ms = (media_sec * 1_000.0 - shift_ms) / scale;
        (target_ms * other_scale + other_shift - media_sec * 1_000.0).abs() <= BRIDGE_AGREE_MS
    })
}

fn explains_steps(locals: &[AnchorFit]) -> bool {
    locals.len() >= 2 && locals.iter().map(|l| l.segments).sum::<usize>() >= 2 * MIN_PART_SEGMENTS
}

fn same_mapping(a: &AsrLock, b: &AsrLock, tolerance_ms: f64) -> bool {
    a.segments.len() == b.segments.len()
        && a.segments.iter().zip(&b.segments).all(|(x, y)| x.scale == y.scale && (x.shift_ms - y.shift_ms).abs() < tolerance_ms && (x.from_media_ms - y.from_media_ms).abs() < CHANGE_POINT_TOLERANCE_MS)
}

/// When words in different parts of the film put the subtitle at clearly different offsets, maps
/// each part with its own offset, switching where the detected speech shows the change.
#[allow(clippy::too_many_arguments)]
fn piecewise(timeline: &SpeechTimeline, track: &SpeechTrack, votes: &Votes, confident_locals: &[AnchorFit], reference: &Reference, fit: &AnchorFit, scale: f64, shift_ms: f64) -> Option<Vec<SyncSegment>> {
    if confident_locals.is_empty() {
        return None;
    }
    let bridge_scale = reference.bridge.map_or(1.0, |b| b.scale);
    let implied = |local: &AnchorFit| {
        let reference_sec = (local.anchor_sec - local.shift_sec) / local.scale;
        let target_sec = (reference_sec - reference.bridge_shift_sec_at(track, reference_sec)) / bridge_scale;
        (local.anchor_sec - scale * target_sec) * 1_000.0
    };
    let spread = reference.matcher.fit_by_place(votes, fit.scale).filter(|spread| {
        let shift = implied(spread);
        spread.segments >= MIN_PART_SEGMENTS
            && spread.span_sec >= SPREAD_MIN_SPAN_SEC
            && !confident_locals.iter().any(|l| l.anchor_sec >= spread.first_sec && l.anchor_sec <= spread.last_sec && (implied(l) - shift).abs() > STEP_TOLERANCE_MS)
    });
    // (fit, is the spread agreement)
    let mut locals: Vec<(AnchorFit, bool)> = match spread {
        None => confident_locals.iter().map(|l| (*l, false)).collect(),
        Some(s) => {
            let mut v: Vec<(AnchorFit, bool)> = confident_locals.iter().filter(|l| !(l.anchor_sec >= s.first_sec && l.anchor_sec <= s.last_sec)).map(|l| (*l, false)).collect();
            v.push((s, true));
            v.sort_by(|a, b| a.0.anchor_sec.total_cmp(&b.0.anchor_sec));
            v
        }
    };
    let shifts: Vec<f64> = locals.iter().map(|(l, _)| implied(l)).collect();
    let start_sec = |l: &(AnchorFit, bool)| if l.1 { l.0.first_sec } else { l.0.anchor_sec };
    let end_sec = |l: &(AnchorFit, bool)| if l.1 { l.0.last_sec } else { l.0.anchor_sec };
    struct Part {
        fits: Vec<usize>,
        shift_ms: f64,
    }
    let mut parts: Vec<Part> = Vec::new();
    for (i, _) in locals.iter().enumerate() {
        let shift = shifts[i];
        match parts.last_mut() {
            Some(last) if (last.shift_ms - shift).abs() <= STEP_TOLERANCE_MS => {
                last.fits.push(i);
                let weight: f64 = last.fits.iter().map(|&f| locals[f].0.score).sum();
                last.shift_ms = last.fits.iter().map(|&f| shifts[f] * locals[f].0.score).sum::<f64>() / weight;
            }
            _ => parts.push(Part { fits: vec![i], shift_ms: shift }),
        }
    }
    parts.retain(|p| p.fits.iter().map(|&f| locals[f].0.segments).sum::<usize>() >= MIN_PART_SEGMENTS);
    if parts.is_empty() {
        return None;
    }
    if parts.len() == 1 && (parts[0].shift_ms - shift_ms).abs() <= STEP_TOLERANCE_MS {
        return None;
    }
    let tuned: Vec<f64> = parts
        .iter()
        .map(|p| {
            let from = (((start_sec(&locals[p.fits[0]]) - PART_CONTEXT_SEC) * 1_000.0 / FRAME_DURATION_MS) as i64).max(0);
            let to = ((end_sec(&locals[*p.fits.last().expect("fits")]) + PART_CONTEXT_SEC) * 1_000.0 / FRAME_DURATION_MS) as i64;
            fine_tune(timeline, track, scale, p.shift_ms, from, to).filter(|f| is_trusted_move(f, p.shift_ms)).map_or(p.shift_ms, |f| f.shift_ms)
        })
        .collect();
    let mut segments = vec![SyncSegment { from_media_ms: 0, scale, shift_ms: tuned[0] }];
    for i in 1..parts.len() {
        let last = *segments.last().expect("segments");
        if (tuned[i] - last.shift_ms).abs() <= STEP_TOLERANCE_MS {
            continue;
        }
        let after = end_sec(&locals[*parts[i - 1].fits.last().expect("fits")]) * 1_000.0;
        let before = start_sec(&locals[parts[i].fits[0]]) * 1_000.0;
        let split = change_point(timeline, track, (after / FRAME_DURATION_MS) as i64, (before / FRAME_DURATION_MS) as i64, scale, last.shift_ms, tuned[i]).unwrap_or(((after + before) / 2.0) as i64);
        segments.push(SyncSegment { from_media_ms: split.max(last.from_media_ms + 1), scale, shift_ms: tuned[i] });
    }
    locals.clear();
    (segments.len() >= 2 || (segments[0].shift_ms - shift_ms).abs() > STEP_TOLERANCE_MS).then_some(segments)
}

/// Words tell a 25 fps file from a 23.976 one, but not 25/24 from 25/23.976: the speech timeline
/// can, through the same word anchor.
fn neighbouring_rate(timeline: &SpeechTimeline, track: &SpeechTrack, fit: &AnchorFit, bridge: Option<&BridgeFit>, chosen: (f64, f64, Option<Estimate>)) -> (f64, f64, Option<Estimate>) {
    let Some(chosen_peak) = chosen.2.map(|e| e.peak) else { return chosen };
    let anchor_ms = fit.anchor_sec * 1_000.0;
    let reference_at_anchor = (fit.anchor_sec - fit.shift_sec) / fit.scale * 1_000.0;
    let mut best = chosen;
    let mut best_peak = chosen_peak + NEIGHBOUR_RATE_MARGIN;
    for rate in [fit.scale * NEAR_RATE, fit.scale / NEAR_RATE] {
        let reference_shift = anchor_ms - rate * reference_at_anchor;
        let scale = rate * bridge.map_or(1.0, |b| b.scale);
        let coarse = rate * bridge.map_or(0.0, |b| b.shift_sec) * 1_000.0 + reference_shift;
        let Some(fine) = fine_tune(timeline, track, scale, coarse, 0, i64::MAX) else { continue };
        if fine.at_search_edge || fine.peak < best_peak {
            continue;
        }
        best_peak = fine.peak;
        best = (scale, coarse, Some(fine));
    }
    best
}

/// Word anchors are exact about which line is spoken but only approximately about when; the speech
/// timeline pins the edges, searched in a narrow window.
fn fine_tune(timeline: &SpeechTimeline, track: &SpeechTrack, scale: f64, coarse_ms: f64, from: i64, to: i64) -> Option<Estimate> {
    let segments = timeline.segments_between(from, to, fine_tune_max_frames());
    if segments.is_empty() {
        return None;
    }
    let estimate = aligner::estimate(&segments, track, &[scale], coarse_ms - FINE_TUNE_WINDOW_MS, coarse_ms + FINE_TUNE_WINDOW_MS, aligner::DETECTOR_BIAS_MS)?;
    if estimate.at_search_edge || estimate.cue_count < FINE_TUNE_MIN_CUES || (estimate.shift_ms - coarse_ms).abs() > FINE_TUNE_MAX_MOVE_MS {
        return None;
    }
    Some(estimate)
}

fn is_trusted_move(estimate: &Estimate, coarse_ms: f64) -> bool {
    (estimate.shift_ms - coarse_ms).abs() <= FINE_TUNE_FREE_MOVE_MS || estimate.prominence >= FINE_TUNE_MIN_PROMINENCE
}

/// BPE pieces starting with "▁" (or a space) begin a new word.
pub fn merge_tokens(tokens: &[String], timestamps: &[f32]) -> Vec<(f64, String)> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut start = 0.0;
    for (i, token) in tokens.iter().enumerate() {
        let starts_word = token.starts_with('▁') || token.starts_with(' ') || current.is_empty();
        if starts_word {
            if !current.is_empty() {
                words.push((start, std::mem::take(&mut current)));
            }
            start = timestamps.get(i).copied().unwrap_or(0.0) as f64;
        }
        current.push_str(token.trim_start_matches(['▁', ' ']));
    }
    if !current.is_empty() {
        words.push((start, current));
    }
    words
}
