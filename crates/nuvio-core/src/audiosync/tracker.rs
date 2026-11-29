//! Decides when the audio evidence is strong enough to move subtitles, then keeps refining the
//! result and watches for a later jump: a subtitle made for a different cut, so the delay changes
//! along the film (`AudioSyncTracker.kt` of NuvioTV Reshaped). Pure logic; `update` is called
//! periodically with the growing speech timeline.

use super::aligner::{self, Estimate, PreparedSpeech, CANDIDATE_SCALES};
use super::timeline::{frames, known_frames, SpeechSegment, SpeechTimeline, FRAME_DURATION_MS};
use super::track::SpeechTrack;

/// Piecewise mapping media time = subtitle time * scale + shift, each piece from `from_media_ms`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SyncSegment {
    pub from_media_ms: i64,
    pub scale: f64,
    pub shift_ms: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SyncModel {
    pub segments: Vec<SyncSegment>,
}

impl SyncModel {
    pub fn single(scale: f64, shift_ms: f64) -> Self {
        Self { segments: vec![SyncSegment { from_media_ms: 0, scale, shift_ms }] }
    }

    pub fn segment_at(&self, position_ms: i64) -> SyncSegment {
        *self.segments.iter().rev().find(|s| s.from_media_ms <= position_ms).unwrap_or(&self.segments[0])
    }

    /// Delay that shows subtitle time (position - delay) at `position_us`.
    pub fn delay_us_at(&self, position_us: i64) -> i64 {
        let segment = self.segment_at(position_us / 1_000);
        let subtitle_us = (position_us as f64 - segment.shift_ms * 1_000.0) / segment.scale;
        (position_us as f64 - subtitle_us).round() as i64
    }

    /// Where subtitle time `subtitle_us` plays on the media timeline: the first segment that places
    /// it inside its own span. None for a line of a scene the release cuts.
    pub fn media_time_us(&self, subtitle_us: i64) -> Option<i64> {
        for (index, segment) in self.segments.iter().enumerate() {
            let media = (subtitle_us as f64 * segment.scale + segment.shift_ms * 1_000.0).round() as i64;
            let from = if index == 0 { i64::MIN } else { segment.from_media_ms * 1_000 };
            let until = self.segments.get(index + 1).map_or(i64::MAX, |s| s.from_media_ms * 1_000);
            if media >= from && media < until {
                return Some(media);
            }
        }
        None
    }
}

impl std::fmt::Display for SyncModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let parts: Vec<String> = self.segments.iter().map(|s| format!("from={}ms scale={:.5} shift={}ms", s.from_media_ms, s.scale, s.shift_ms.round())).collect();
        write!(f, "[{}]", parts.join(", "))
    }
}

/// Thresholds for the early, unconfirmed estimate shown while evidence is still thin.
#[derive(Debug, Clone)]
pub struct ProvisionalPolicy {
    pub enabled: bool,
    pub min_known_seconds: f64,
    pub min_cues: usize,
    pub min_speech_seconds: f64,
    pub min_prominence: f64,
    pub agreement_ms: f64,
    pub min_movement_ms: f64,
    pub required_repeats: usize,
    pub unit_scale_only: bool,
    pub min_evidence_growth_seconds: f64,
    pub near_range_ms: f64,
    pub near_min_cues: usize,
    pub near_min_prominence: f64,
    pub near_required_repeats: usize,
    pub near_min_evidence_growth_seconds: f64,
    pub near_rate_margin: f64,
    pub rate_veto_margin: f64,
}

impl Default for ProvisionalPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            min_known_seconds: 20.0,
            min_cues: 8,
            min_speech_seconds: 5.0,
            min_prominence: 0.15,
            agreement_ms: 300.0,
            min_movement_ms: 120.0,
            required_repeats: 3,
            unit_scale_only: true,
            min_evidence_growth_seconds: 20.0,
            near_range_ms: 8_000.0,
            near_min_cues: 5,
            near_min_prominence: 0.08,
            near_required_repeats: 2,
            near_min_evidence_growth_seconds: 10.0,
            near_rate_margin: -1.0,
            rate_veto_margin: 0.0,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Outcome {
    NotEnoughEvidence,
    Searching(Option<Estimate>),
    Provisional(SyncModel, Estimate),
    /// The early estimate lost its support and was withdrawn; subtitles go back to file timing.
    Retracted(Estimate),
    Locked(SyncModel, Estimate),
    Refined(SyncModel, Estimate),
    Jumped(SyncModel, Estimate),
    Unchanged(Option<Estimate>),
}

pub const MAX_SHIFT_MS: f64 = 60_000.0;
const SEARCH_SKIP_MAX_PEAK: f64 = 0.15;
const RATE_CHECK_EVERY_RUNS: usize = 6;
const NEAR_RATE: f64 = 24_000.0 / 23_976.0;
const RATE_SWITCH_MARGIN: f64 = 0.004;
const RATE_FAMILY_MARGIN: f64 = 0.03;
const RATE_STARTS_MARGIN: f64 = 0.03;
const MIN_CUES: usize = 20;
const MIN_HALF_CUES: usize = 8;
const HALF_AGREEMENT_MS: f64 = 400.0;
const NON_STANDARD_RATE_PENALTY: f64 = 0.04;
const MIN_LOCAL_CUES: usize = 15;
const MIN_SPEECH_SECONDS: f64 = 12.0;
pub const ACCEPT_PROMINENCE: f64 = 0.12;
pub const ACCEPT_SEPARATION: f64 = 0.12;
const ACCEPT_START_SEPARATION: f64 = 0.07;
const LOCAL_RATE_MARGIN: f64 = 0.001;
const STRETCH_OVERLAP_MARGIN: f64 = 0.005;
const STRETCH_STARTS_MARGIN: f64 = 0.005;
const STARTS_AGREEMENT_MS: f64 = 250.0;
const NEAR_SHIFT_MS: f64 = 8_000.0;
const FAR_SHIFT_PENALTY: f64 = 0.04;
const RELOCK_MIN_MS: f64 = 1_000.0;
const MIN_LOCK_SUPPORT: f64 = 0.2;
const SUPPORT_WINDOW_MS: f64 = 100.0;
const STABLE_SHIFT_TOLERANCE_MS: f64 = 250.0;
const JUMP_THRESHOLD_MS: f64 = 1_000.0;
const REFINE_RANGE_MS: f64 = 1_500.0;
const REFINE_MIN_PROMINENCE: f64 = 0.05;
const REFINE_MIN_MOVEMENT_MS: f64 = 40.0;
const MIN_SEGMENT_MS: i64 = 30_000;
const NEAR_PEAK_TOLERANCE: f64 = 0.01;
const RETRACT_AFTER_CUES: usize = 35;
const RETRACT_DISAGREEMENT_MS: f64 = 1_000.0;
const RETRACT_DISAGREEING_RUNS: usize = 3;

/// The most recent audio searched for a first lock (20 minutes).
pub fn max_analysis_frames() -> usize {
    frames(20.0 * 60.0)
}
fn min_known_frames() -> usize {
    frames(60.0)
}
fn min_local_frames() -> usize {
    frames(120.0)
}
fn search_min_new_frames() -> usize {
    frames(30.0)
}
fn search_skip_from_frames() -> usize {
    frames(300.0)
}
fn local_back_frames() -> i64 {
    frames(180.0) as i64
}
fn local_ahead_frames() -> i64 {
    frames(180.0) as i64
}
fn rate_check_min_frames() -> usize {
    frames(15.0 * 60.0)
}
fn start_min_known_frames() -> usize {
    frames(90.0)
}
fn revalidate_frames() -> usize {
    frames(45.0)
}
fn support_min_frames() -> usize {
    frames(240.0)
}

fn rate_23976_for(scale: f64) -> Option<f64> {
    if (scale - 25.0 / 24.0).abs() < 1e-12 {
        Some(25.0 / 23.976)
    } else if (scale - 24.0 / 25.0).abs() < 1e-12 {
        Some(23.976 / 25.0)
    } else {
        None
    }
}

fn non_unit_scales() -> Vec<f64> {
    CANDIDATE_SCALES.iter().copied().filter(|s| *s != 1.0).collect()
}

/// Line starts of a set of segments prepared once for a full-range search; one search checks them
/// several times.
pub struct Starts<'a> {
    segments: &'a [SpeechSegment],
    prepared: Option<Option<PreparedSpeech>>,
}

impl<'a> Starts<'a> {
    pub fn new(segments: &'a [SpeechSegment]) -> Self {
        Self { segments, prepared: None }
    }
    fn get(&mut self) -> Option<&mut PreparedSpeech> {
        if self.prepared.is_none() {
            self.prepared = Some(aligner::prepare(&aligner::speech_starts(self.segments), -MAX_SHIFT_MS, MAX_SHIFT_MS));
        }
        self.prepared.as_mut().and_then(|p| p.as_mut())
    }
}

pub struct Tracker {
    track: std::sync::Arc<SpeechTrack>,
    policy: ProvisionalPolicy,
    pub model: Option<SyncModel>,
    pub provisional_model: Option<SyncModel>,
    previous_candidate: Option<Estimate>,
    agreeing_runs: usize,
    disagreeing_runs: usize,
    provisional_blocked: bool,
    streak_start_analysed_seconds: f64,
    pub last_estimate: Option<Estimate>,
    /// Why speech detection has not confirmed a mapping.
    pub waiting_reason: String,
    follow_runs: usize,
    pending_jump: Option<Estimate>,
    live_confirmed: bool,
    revalidated_frames: usize,
    searched_frames: i64,
    searched_playhead_frame: i64,
}

impl Tracker {
    pub fn new(track: std::sync::Arc<SpeechTrack>) -> Self {
        Self::with_policy(track, ProvisionalPolicy::default())
    }

    pub fn with_policy(track: std::sync::Arc<SpeechTrack>, policy: ProvisionalPolicy) -> Self {
        Self {
            track,
            policy,
            model: None,
            provisional_model: None,
            previous_candidate: None,
            agreeing_runs: 0,
            disagreeing_runs: 0,
            provisional_blocked: false,
            streak_start_analysed_seconds: 0.0,
            last_estimate: None,
            waiting_reason: "Waiting for analysed audio".into(),
            follow_runs: 0,
            pending_jump: None,
            live_confirmed: false,
            revalidated_frames: 0,
            searched_frames: i64::MIN / 2,
            searched_playhead_frame: 0,
        }
    }

    /// Takes a mapping found elsewhere (speech recognition, a remembered result) as the confirmed
    /// lock; from here on this tracker only refines it and watches for jumps.
    pub fn adopt(&mut self, adopted: SyncModel) {
        self.model = Some(adopted);
        self.provisional_model = None;
        self.pending_jump = None;
        self.live_confirmed = true;
        self.agreeing_runs = 0;
        self.disagreeing_runs = 0;
    }

    pub fn update(&mut self, timeline: &SpeechTimeline, playback_ms: i64) -> Outcome {
        let Some(known) = timeline.known_range() else {
            self.waiting_reason = "Waiting for analysed audio".into();
            return Outcome::NotEnoughEvidence;
        };
        match self.model.clone() {
            None => self.search(timeline, playback_ms),
            Some(current) => self.follow(timeline, known, current, playback_ms),
        }
    }

    fn search(&mut self, timeline: &SpeechTimeline, playback_ms: i64) -> Outcome {
        let track = self.track.clone();
        let segments = timeline.segments(max_analysis_frames());
        let known = known_frames(&segments);
        let provisional_frames = frames(self.policy.min_known_seconds);
        let min = if self.policy.enabled { min_known_frames().min(provisional_frames) } else { min_known_frames() };
        if known < min {
            self.waiting_reason = format!("Collecting audio (need {}s for a first estimate)", (min as f64 * FRAME_DURATION_MS / 1000.0) as i64);
            return Outcome::NotEnoughEvidence;
        }
        let playhead = (playback_ms as f64 / FRAME_DURATION_MS) as i64;
        if (known as i64 - self.searched_frames) < search_min_new_frames() as i64
            && known >= search_skip_from_frames()
            && self.last_estimate.map_or(1.0, |e| e.peak) < SEARCH_SKIP_MAX_PEAK
            && (playhead - self.searched_playhead_frame).abs() < search_min_new_frames() as i64
        {
            return Outcome::Searching(self.last_estimate);
        }
        self.searched_frames = known as i64;
        self.searched_playhead_frame = playhead;
        let Some(mut speech) = aligner::prepare(&segments, -MAX_SHIFT_MS, MAX_SHIFT_MS) else {
            self.waiting_reason = "Speech activity is too constant to compare".into();
            self.last_estimate = None;
            return Outcome::NotEnoughEvidence;
        };
        let mut starts = Starts::new(&segments);
        let Some(estimate) = speech.estimate(&track, &CANDIDATE_SCALES).map(|e| stretched_when_clear(&mut speech, &mut starts, &track, e)) else {
            self.waiting_reason = "No usable subtitle overlap within the 60s offset search".into();
            self.last_estimate = None;
            return Outcome::NotEnoughEvidence;
        };
        self.last_estimate = Some(estimate);
        let rival = rival_rate(&mut speech, &track, &estimate, &CANDIDATE_SCALES);
        let blocker = lock_blocker(&estimate, &segments, &mut starts, known, &track, rival.as_ref());
        let Some(blocker) = blocker else {
            self.waiting_reason.clear();
            let locked = SyncModel::single(estimate.scale, estimate.shift_ms);
            self.model = Some(locked.clone());
            self.provisional_model = None;
            self.live_confirmed = false;
            self.revalidated_frames = known;
            return Outcome::Locked(locked, estimate);
        };
        if let Some(locked) = self.local_lock(timeline, &segments, playback_ms) {
            return locked;
        }
        self.waiting_reason = blocker;
        let candidate = if !self.policy.unit_scale_only || estimate.scale == 1.0 {
            estimate
        } else {
            match speech.estimate(&track, &[1.0]) {
                Some(e) => e,
                None => return Outcome::Searching(Some(estimate)),
            }
        };
        let range = self.policy.near_range_ms;
        let near_unit = speech.estimate_in(&track, &[1.0], Some(-range), Some(range));
        let near_rated = if self.policy.near_rate_margin >= 0.0 {
            near_unit.and_then(|unit| {
                speech
                    .estimate_in(&track, &non_unit_scales(), Some(-range), Some(range))
                    .filter(|e| !e.at_search_edge && e.peak >= unit.peak + self.policy.near_rate_margin)
            })
        } else {
            None
        };
        let near = near_rated.or(near_unit);
        let use_near = near.is_some_and(|n| !n.at_search_edge && (candidate.shift_ms.abs() <= range || n.peak >= candidate.peak - NEAR_PEAK_TOLERANCE));
        let best = if use_near { near.expect("near") } else { candidate };
        if self.policy.rate_veto_margin >= 0.0 && best.scale == 1.0 && estimate.scale != 1.0 && estimate.peak >= best.peak + self.policy.rate_veto_margin {
            if let Some(r) = self.retraction(&estimate, &estimate) {
                return r;
            }
            return Outcome::Searching(Some(estimate));
        }
        if let Some(r) = self.retraction(&best, &estimate) {
            return r;
        }
        if self.provisional_blocked {
            return Outcome::Searching(Some(estimate));
        }
        self.provisional(best, use_near).unwrap_or(Outcome::Searching(Some(estimate)))
    }

    /// A subtitle made for another cut of the film follows different offsets in different parts:
    /// lock on the audio around the playhead alone when it passes every lock check by itself.
    fn local_lock(&mut self, timeline: &SpeechTimeline, all: &[SpeechSegment], playback_ms: i64) -> Option<Outcome> {
        let track = self.track.clone();
        let playhead = (playback_ms as f64 / FRAME_DURATION_MS) as i64;
        let from = (playhead - local_back_frames()).max(0);
        let to = playhead + local_ahead_frames();
        let local = timeline.segments_between(from, to, max_analysis_frames());
        let local_frames = known_frames(&local);
        if local_frames < min_local_frames() || local_frames >= known_frames(all) {
            return None;
        }
        let mut speech = aligner::prepare(&local, -MAX_SHIFT_MS, MAX_SHIFT_MS)?;
        let estimate = speech.estimate(&track, &CANDIDATE_SCALES)?;
        let mut starts = Starts::new(&local);
        let rival = rival_rate(&mut speech, &track, &estimate, &CANDIDATE_SCALES);
        if lock_blocker(&estimate, &local, &mut starts, local_frames, &track, rival.as_ref()).is_some() {
            return None;
        }
        let neighbour = speech.estimate(&track, &[estimate.scale * NEAR_RATE, estimate.scale / NEAR_RATE]);
        if neighbour.is_some_and(|n| n.peak > estimate.peak - LOCAL_RATE_MARGIN) {
            return None;
        }
        let penalty = if estimate.scale != 1.0 { NON_STANDARD_RATE_PENALTY } else { 0.0 } + if estimate.shift_ms.abs() > NEAR_SHIFT_MS { FAR_SHIFT_PENALTY } else { 0.0 };
        if !starts_agree(&mut starts, &estimate, &track, penalty) {
            return None;
        }
        let locked = SyncModel::single(estimate.scale, estimate.shift_ms);
        self.model = Some(locked.clone());
        self.last_estimate = Some(estimate);
        self.provisional_model = None;
        self.waiting_reason.clear();
        self.live_confirmed = true;
        self.revalidated_frames = timeline.known_frame_count();
        Some(Outcome::Locked(locked, estimate))
    }

    /// Applies the current best guess early when it repeats on consecutive runs.
    fn provisional(&mut self, estimate: Estimate, near: bool) -> Option<Outcome> {
        let policy = self.policy.clone();
        let previous = self.previous_candidate.replace(estimate);
        if !policy.enabled {
            return None;
        }
        let min_prominence = if near { policy.near_min_prominence } else { policy.min_prominence };
        let required = if is_standard_rate(estimate.scale) { min_prominence } else { min_prominence + NON_STANDARD_RATE_PENALTY };
        let credible = !estimate.at_search_edge
            && estimate.cue_count >= if near { policy.near_min_cues } else { policy.min_cues }
            && estimate.speech_seconds >= policy.min_speech_seconds
            && estimate.prominence >= required;
        let agrees = previous.is_some_and(|p| p.scale == estimate.scale && (p.shift_ms - estimate.shift_ms).abs() <= policy.agreement_ms);
        self.agreeing_runs = if !credible {
            0
        } else if agrees {
            self.agreeing_runs + 1
        } else {
            1
        };
        if self.agreeing_runs == 1 {
            self.streak_start_analysed_seconds = estimate.analysed_seconds;
        }
        let repeats = if near { policy.near_required_repeats } else { policy.required_repeats };
        let growth = if near { policy.near_min_evidence_growth_seconds } else { policy.min_evidence_growth_seconds };
        if self.agreeing_runs < repeats || estimate.analysed_seconds - self.streak_start_analysed_seconds < growth {
            return None;
        }
        if let Some(current) = self.provisional_model.as_ref().map(|m| m.segments[0]) {
            if current.scale == estimate.scale && (current.shift_ms - estimate.shift_ms).abs() < policy.min_movement_ms {
                return None;
            }
        }
        let updated = SyncModel::single(estimate.scale, estimate.shift_ms);
        self.provisional_model = Some(updated.clone());
        Some(Outcome::Provisional(updated, estimate))
    }

    /// An early estimate still unconfirmed well past ~35 lines, or that newer audio keeps
    /// contradicting, was most likely chance: withdraw it.
    fn retraction(&mut self, best: &Estimate, global: &Estimate) -> Option<Outcome> {
        let applied = self.provisional_model.as_ref()?.segments[0];
        self.disagreeing_runs = if (best.shift_ms - applied.shift_ms).abs() > RETRACT_DISAGREEMENT_MS { self.disagreeing_runs + 1 } else { 0 };
        let stale = global.cue_count >= RETRACT_AFTER_CUES;
        if !stale && self.disagreeing_runs < RETRACT_DISAGREEING_RUNS {
            return None;
        }
        self.provisional_model = None;
        self.provisional_blocked = stale;
        self.agreeing_runs = 0;
        self.disagreeing_runs = 0;
        Some(Outcome::Retracted(*best))
    }

    fn follow(&mut self, timeline: &SpeechTimeline, known: (i64, i64), current: SyncModel, playback_ms: i64) -> Outcome {
        let track = self.track.clone();
        let segment = *current.segments.last().expect("segment");
        let segment_start = (segment.from_media_ms as f64 / FRAME_DURATION_MS) as i64;
        let to = known.1 + 1;

        // 1. A jump near the playhead.
        let playhead = (playback_ms as f64 / FRAME_DURATION_MS) as i64;
        let local_from = known.0.max(segment_start).max(playhead - local_back_frames());
        let local_to = to.min(playhead + local_ahead_frames());
        if local_to - local_from >= min_local_frames() as i64 && timeline.known_frames_in(local_from, local_to) >= min_local_frames() {
            let local = aligner::estimate_one(timeline.snapshot(local_from, local_to), local_from, &track, &[segment.scale], -MAX_SHIFT_MS, MAX_SHIFT_MS, aligner::DETECTOR_BIAS_MS);
            if let Some(l) = local {
                if has_enough_evidence(&l, MIN_LOCAL_CUES) && !l.at_search_edge && (l.shift_ms - segment.shift_ms).abs() <= STABLE_SHIFT_TOLERANCE_MS && l.separation >= ACCEPT_SEPARATION {
                    self.live_confirmed = true;
                }
                if has_enough_evidence(&l, MIN_LOCAL_CUES) && !l.at_search_edge && (l.shift_ms - segment.shift_ms).abs() > JUMP_THRESHOLD_MS && l.prominence >= ACCEPT_PROMINENCE {
                    let pending = self.pending_jump.replace(l);
                    if pending.is_some_and(|p| (p.shift_ms - l.shift_ms).abs() <= STABLE_SHIFT_TOLERANCE_MS) {
                        self.pending_jump = None;
                        // Playback never heard the old mapping agree: it came from far-away spots
                        // and was most likely wrong, so the new offset replaces it.
                        if !self.live_confirmed && current.segments.len() == 1 {
                            return self.relock(timeline, l, segment.scale);
                        }
                        if let Some(split) = change_point(timeline, &track, local_from, local_to, segment.scale, segment.shift_ms, l.shift_ms) {
                            let split = split.max(segment.from_media_ms + MIN_SEGMENT_MS);
                            let mut segments = current.segments.clone();
                            segments.push(SyncSegment { from_media_ms: split, scale: segment.scale, shift_ms: l.shift_ms });
                            let jumped = SyncModel { segments };
                            self.model = Some(jumped.clone());
                            self.last_estimate = Some(l);
                            return Outcome::Jumped(jumped, l);
                        }
                    }
                    return Outcome::Unchanged(Some(l));
                }
            }
            self.pending_jump = None;
        }

        // 2. Re-check a single-segment lock against everything heard since.
        if current.segments.len() == 1 {
            if let Some(o) = self.revalidate(timeline, segment) {
                return o;
            }
        }

        // 3. Refine the active segment with everything heard since it started.
        let heard = timeline.segments_between(segment_start, i64::MAX, max_analysis_frames());
        let heard_frames = known_frames(&heard);
        if heard_frames < min_known_frames() {
            return Outcome::Unchanged(None);
        }
        self.follow_runs += 1;
        if heard_frames >= rate_check_min_frames() && self.follow_runs % RATE_CHECK_EVERY_RUNS == 0 {
            if let Some(o) = self.rate_correction(&heard, &current, segment) {
                return o;
            }
        }
        let Some(refined) = aligner::estimate(&heard, &track, &[segment.scale], segment.shift_ms - REFINE_RANGE_MS, segment.shift_ms + REFINE_RANGE_MS, aligner::DETECTOR_BIAS_MS) else {
            return Outcome::Unchanged(None);
        };
        self.last_estimate = Some(refined);
        if refined.prominence < REFINE_MIN_PROMINENCE || !has_enough_evidence(&refined, MIN_CUES) {
            return Outcome::Unchanged(Some(refined));
        }
        let movement = (refined.shift_ms - segment.shift_ms).abs();
        if movement < REFINE_MIN_MOVEMENT_MS || movement > REFINE_RANGE_MS - 2.0 * FRAME_DURATION_MS {
            return Outcome::Unchanged(Some(refined));
        }
        let mut segments = current.segments.clone();
        let last = segments.len() - 1;
        segments[last].shift_ms = refined.shift_ms;
        let updated = SyncModel { segments };
        self.model = Some(updated.clone());
        Outcome::Refined(updated, refined)
    }

    /// Replaces the whole mapping with one around `local`'s offset, the rate chosen again.
    fn relock(&mut self, timeline: &SpeechTimeline, local: Estimate, old_scale: f64) -> Outcome {
        let track = self.track.clone();
        let heard = timeline.segments(max_analysis_frames());
        let scales: Vec<f64> = if old_scale == 1.0 { vec![1.0] } else { vec![1.0, old_scale] };
        let reach = REFINE_RANGE_MS + aligner::EDGE_MARGIN_MS;
        let refined = aligner::prepare(&heard, -MAX_SHIFT_MS, MAX_SHIFT_MS)
            .and_then(|mut s| s.estimate_in(&track, &scales, Some(local.shift_ms - reach), Some(local.shift_ms + reach)))
            .filter(|e| !e.at_search_edge)
            .unwrap_or(local);
        let relocked = SyncModel::single(refined.scale, refined.shift_ms);
        self.model = Some(relocked.clone());
        self.last_estimate = Some(refined);
        self.live_confirmed = true;
        self.revalidated_frames = timeline.known_frame_count();
        Outcome::Jumped(relocked, refined)
    }

    /// Every ~45 s of new audio, searches everything heard as if no lock existed; a different
    /// lockable mapping replaces a wrong one.
    fn revalidate(&mut self, timeline: &SpeechTimeline, segment: SyncSegment) -> Option<Outcome> {
        let track = self.track.clone();
        let known = timeline.known_frame_count();
        if known.saturating_sub(self.revalidated_frames) < revalidate_frames() {
            return None;
        }
        self.revalidated_frames = known;
        let heard = timeline.segments(max_analysis_frames());
        let heard_frames = known_frames(&heard);
        let mut speech = aligner::prepare(&heard, -MAX_SHIFT_MS, MAX_SHIFT_MS)?;
        if heard_frames >= support_min_frames() {
            let support = speech.estimate_in(&track, &[segment.scale], Some(segment.shift_ms - SUPPORT_WINDOW_MS), Some(segment.shift_ms + SUPPORT_WINDOW_MS));
            if let Some(support) = support.filter(|s| s.peak < MIN_LOCK_SUPPORT) {
                return Some(self.withdraw_lock(support));
            }
        }
        let mut starts = Starts::new(&heard);
        let fresh = speech.estimate(&track, &CANDIDATE_SCALES).map(|e| stretched_when_clear(&mut speech, &mut starts, &track, e))?;
        let rival = rival_rate(&mut speech, &track, &fresh, &CANDIDATE_SCALES);
        if lock_blocker(&fresh, &heard, &mut starts, heard_frames, &track, rival.as_ref()).is_some() {
            return None;
        }
        let middle = &heard[heard.len() / 2];
        let mid_ms = (middle.from_frame + middle.probabilities.len() as i64 / 2) as f64 * FRAME_DURATION_MS;
        let subtitle_ms = (mid_ms - segment.shift_ms) / segment.scale;
        if (subtitle_ms * fresh.scale + fresh.shift_ms - mid_ms).abs() <= RELOCK_MIN_MS {
            return None;
        }
        let relocked = SyncModel::single(fresh.scale, fresh.shift_ms);
        self.model = Some(relocked.clone());
        self.last_estimate = Some(fresh);
        self.live_confirmed = false;
        Some(Outcome::Jumped(relocked, fresh))
    }

    /// The lock's own mapping barely matches speech over minutes: it was chance.
    fn withdraw_lock(&mut self, support: Estimate) -> Outcome {
        self.model = None;
        self.provisional_model = None;
        self.provisional_blocked = true;
        self.previous_candidate = None;
        self.pending_jump = None;
        self.live_confirmed = false;
        self.agreeing_runs = 0;
        self.disagreeing_runs = 0;
        self.last_estimate = Some(support);
        Outcome::Retracted(support)
    }

    /// Re-tests the 0.1% neighbouring ratios once enough audio is in.
    fn rate_correction(&mut self, heard: &[SpeechSegment], current: &SyncModel, segment: SyncSegment) -> Option<Outcome> {
        let track = self.track.clone();
        let mut speech = aligner::prepare(heard, -MAX_SHIFT_MS, MAX_SHIFT_MS)?;
        let here = speech.estimate(&track, &[segment.scale])?;
        let neighbour = speech.estimate(&track, &[segment.scale * NEAR_RATE, segment.scale / NEAR_RATE])?;
        if neighbour.at_search_edge || neighbour.peak < here.peak + RATE_SWITCH_MARGIN {
            return None;
        }
        let mut segments = current.segments.clone();
        let last = segments.len() - 1;
        segments[last].scale = neighbour.scale;
        segments[last].shift_ms = neighbour.shift_ms;
        let updated = SyncModel { segments };
        self.model = Some(updated.clone());
        self.last_estimate = Some(neighbour);
        Some(Outcome::Refined(updated, neighbour))
    }
}

/// Media time within frames [from, to) where the subtitle stops following `old_shift_ms` and
/// starts following `new_shift_ms` (same scale): the split that maximises the evidence gained.
pub fn change_point(timeline: &SpeechTimeline, track: &SpeechTrack, from: i64, to: i64, scale: f64, old_shift_ms: f64, new_shift_ms: f64) -> Option<i64> {
    let probabilities = timeline.snapshot(from, to);
    let known: Vec<f64> = probabilities.iter().filter(|p| !p.is_nan()).map(|p| *p as f64).collect();
    if known.is_empty() {
        return None;
    }
    let mean = known.iter().sum::<f64>() / known.len() as f64;
    let bias = aligner::DETECTOR_BIAS_MS / FRAME_DURATION_MS;
    let old_lag = (old_shift_ms / FRAME_DURATION_MS + bias).round() as i64;
    let new_lag = (new_shift_ms / FRAME_DURATION_MS + bias).round() as i64;
    let old_track = track.render(from - old_lag, to - old_lag, scale);
    let new_track = track.render(from - new_lag, to - new_lag, scale);
    let (mut suffix, mut best_suffix, mut best_index) = (0.0, 0.0, None);
    for i in (0..probabilities.len()).rev() {
        let p = probabilities[i];
        if !p.is_nan() {
            suffix += (p as f64 - mean) * (new_track[i] - old_track[i]);
        }
        if suffix > best_suffix {
            best_suffix = suffix;
            best_index = Some(i);
        }
    }
    best_index.map(|i| ((from + i as i64) as f64 * FRAME_DURATION_MS).round() as i64)
}

/// Whether `estimate` is strong enough to confirm the track's mapping.
pub fn is_lockable(estimate: &Estimate, segments: &[SpeechSegment], known: usize, track: &SpeechTrack, rival: Option<&Estimate>) -> bool {
    lock_blocker(estimate, segments, &mut Starts::new(segments), known, track, rival).is_none()
}

/// Best match at a rate of another family than `estimate`'s (1.0 and its 0.1% neighbours, 25 fps
/// over 24 or 23.976, or the reverse). None when no other family is searched.
pub fn rival_rate(speech: &mut PreparedSpeech, track: &SpeechTrack, estimate: &Estimate, scales: &[f64]) -> Option<Estimate> {
    let family = rate_family(estimate.scale);
    scales
        .iter()
        .filter(|s| rate_family(**s) != family)
        .filter_map(|s| speech.estimate(track, &[*s]).filter(|r| !r.at_search_edge))
        .max_by(|a, b| a.peak.total_cmp(&b.peak))
}

fn rate_family(scale: f64) -> i32 {
    if scale > 1.02 {
        1
    } else if scale < 0.98 {
        -1
    } else {
        0
    }
}

fn stretched_when_clear(speech: &mut PreparedSpeech, starts: &mut Starts, track: &SpeechTrack, estimate: Estimate) -> Estimate {
    if let Some(rate) = rate_23976_for(estimate.scale) {
        return pal_rate(speech, starts, track, estimate, rate);
    }
    if estimate.scale != 1.0 {
        return estimate;
    }
    let Some(neighbour) = speech.estimate(track, &[NEAR_RATE, 1.0 / NEAR_RATE]) else { return estimate };
    if neighbour.at_search_edge || neighbour.peak < estimate.peak + STRETCH_OVERLAP_MARGIN {
        return estimate;
    }
    let Some(prepared) = starts.get() else { return estimate };
    let Some(plain) = prepared.estimate(track.starts(), &[1.0]) else { return estimate };
    let Some(stretched) = prepared.estimate(track.starts(), &[neighbour.scale]) else { return estimate };
    if stretched.peak >= plain.peak + STRETCH_STARTS_MARGIN { neighbour } else { estimate }
}

fn pal_rate(speech: &mut PreparedSpeech, starts: &mut Starts, track: &SpeechTrack, estimate: Estimate, rate_23976: f64) -> Estimate {
    let Some(neighbour) = speech.estimate(track, &[rate_23976]) else { return estimate };
    if neighbour.at_search_edge {
        return estimate;
    }
    if estimate.peak < neighbour.peak + STRETCH_OVERLAP_MARGIN {
        return neighbour;
    }
    let Some(prepared) = starts.get() else { return estimate };
    let Some(base) = prepared.estimate(track.starts(), &[estimate.scale]) else { return estimate };
    let Some(other) = prepared.estimate(track.starts(), &[rate_23976]) else { return estimate };
    if other.peak > base.peak + STRETCH_STARTS_MARGIN { neighbour } else { estimate }
}

fn lock_blocker(estimate: &Estimate, segments: &[SpeechSegment], starts: &mut Starts, known: usize, track: &SpeechTrack, rival: Option<&Estimate>) -> Option<String> {
    let mut required = ACCEPT_SEPARATION;
    if estimate.scale != 1.0 {
        required += NON_STANDARD_RATE_PENALTY;
    }
    if estimate.shift_ms.abs() > NEAR_SHIFT_MS {
        required += FAR_SHIFT_PENALTY;
    }
    if known < min_known_frames() {
        return Some("Collecting audio (need 60s for confirmation)".into());
    }
    if estimate.cue_count < MIN_CUES {
        return Some(format!("Too few overlapping dialogue lines (need {MIN_CUES})"));
    }
    if !(estimate.speech_seconds >= MIN_SPEECH_SECONDS) {
        return Some("Too little detected speech".into());
    }
    if estimate.at_search_edge {
        return Some("Best timing is at the 60s search boundary".into());
    }
    if let Some(rival) = rival {
        if rival.peak >= estimate.peak - RATE_FAMILY_MARGIN && !starts_prefer_rate(starts, estimate, rival, track) {
            return Some("Another frame rate matches almost as well".into());
        }
    }
    if !(estimate.separation >= required) && !(known >= start_min_known_frames() && starts_agree(starts, estimate, track, required - ACCEPT_SEPARATION)) {
        return Some("Several timings match similarly".into());
    }
    if !confirmed_by_both_halves(segments, estimate, track) {
        return Some("Timing does not agree across both halves of the analysed audio".into());
    }
    None
}

fn starts_agree(starts: &mut Starts, estimate: &Estimate, track: &SpeechTrack, penalty: f64) -> bool {
    let Some(found) = starts.get().and_then(|p| p.estimate(track.starts(), &[estimate.scale])) else { return false };
    !found.at_search_edge && (found.shift_ms - estimate.shift_ms).abs() <= STARTS_AGREEMENT_MS && found.separation >= ACCEPT_START_SEPARATION + penalty / 2.0
}

fn starts_prefer_rate(starts: &mut Starts, estimate: &Estimate, rival: &Estimate, track: &SpeechTrack) -> bool {
    let Some(prepared) = starts.get() else { return false };
    let Some(own) = prepared.estimate(track.starts(), &[estimate.scale]) else { return false };
    let other = prepared.estimate(track.starts(), &[rival.scale]).map_or(f64::NEG_INFINITY, |o| o.peak);
    !own.at_search_edge && (own.shift_ms - estimate.shift_ms).abs() <= STARTS_AGREEMENT_MS && own.peak >= other + RATE_STARTS_MARGIN
}

fn has_enough_evidence(estimate: &Estimate, min_cues: usize) -> bool {
    estimate.cue_count >= min_cues && estimate.speech_seconds >= MIN_SPEECH_SECONDS
}

fn is_standard_rate(scale: f64) -> bool {
    (scale - 1.0).abs() < 0.002
}

/// A chance alignment rarely survives being checked on two disjoint halves of the audio.
fn confirmed_by_both_halves(segments: &[SpeechSegment], estimate: &Estimate, track: &SpeechTrack) -> bool {
    split_by_known_frames(segments).iter().all(|half| {
        aligner::estimate(half, track, &[estimate.scale], -MAX_SHIFT_MS, MAX_SHIFT_MS, aligner::DETECTOR_BIAS_MS)
            .is_some_and(|r| !r.at_search_edge && r.cue_count >= MIN_HALF_CUES && (r.shift_ms - estimate.shift_ms).abs() <= HALF_AGREEMENT_MS)
    })
}

fn split_by_known_frames(segments: &[SpeechSegment]) -> [Vec<SpeechSegment>; 2] {
    let half = known_frames(segments) / 2;
    let (mut first, mut second) = (Vec::new(), Vec::new());
    let mut seen = 0;
    for segment in segments {
        let known = segment.known_frames();
        if seen >= half {
            second.push(segment.clone());
        } else if seen + known <= half {
            first.push(segment.clone());
        } else {
            let (mut split, mut count) = (0, seen);
            while split < segment.probabilities.len() && count < half {
                if !segment.probabilities[split].is_nan() {
                    count += 1;
                }
                split += 1;
            }
            first.push(SpeechSegment::new(segment.from_frame, segment.probabilities[..split].to_vec()));
            second.push(SpeechSegment::new(segment.from_frame + split as i64, segment.probabilities[split..].to_vec()));
        }
        seen += known;
    }
    [first, second]
}
