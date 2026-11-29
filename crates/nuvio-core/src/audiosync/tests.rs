use std::sync::Arc;

use super::silero::{SileroVad, SileroWeights, CHUNK_SAMPLES};
use super::timeline::{SpeechTimeline, FRAME_DURATION_MS};
use super::track::{Cue, SpeechTrack};
use super::tracker::{Outcome, SyncModel, Tracker};
use super::*;

/// Deterministic pseudo-random numbers.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// A film's dialogue: irregular lines over `minutes`.
fn dialogue(seed: u64, minutes: f64) -> Vec<Cue> {
    let mut rng = Lcg(seed);
    let mut cues = Vec::new();
    let mut t = 2_000.0;
    while t < minutes * 60_000.0 {
        let length = 900.0 + rng.next() * 3_500.0;
        cues.push((t as i64, (t + length) as i64, "line".to_string()));
        t += length + 300.0 + rng.next().powi(2) * 9_000.0;
    }
    cues
}

/// What the detector would hear for `cues` played at media = subtitle * scale + shift: speech
/// where a line is, a little later than the subtitle (detector latency), with noise. `model`
/// decides the offset per part when given.
fn hear(timeline: &mut SpeechTimeline, cues: &[Cue], model: &SyncModel, from_ms: f64, to_ms: f64, seed: u64) {
    let mut rng = Lcg(seed);
    let from = (from_ms / FRAME_DURATION_MS) as i64;
    let to = (to_ms / FRAME_DURATION_MS) as i64;
    let mut speech = vec![false; (to - from) as usize];
    for (start, end, _) in cues {
        let Some(a) = model.media_time_us(*start * 1_000) else { continue };
        let scale = model.segment_at(a / 1_000).scale;
        let a = a as f64 / 1_000.0 + 200.0;
        let b = a + (end - start) as f64 * scale;
        let (fa, fb) = ((a / FRAME_DURATION_MS) as i64, (b / FRAME_DURATION_MS) as i64);
        for f in fa.max(from)..fb.min(to) {
            speech[(f - from) as usize] = true;
        }
    }
    for (i, s) in speech.iter().enumerate() {
        let p = if *s { 0.75 + 0.25 * rng.next() } else { 0.15 * rng.next() };
        timeline.record(from + i as i64, p as f32);
    }
}

fn run(tracker: &mut Tracker, timeline: &SpeechTimeline, playhead_ms: i64, times: usize) -> Option<SyncModel> {
    let mut last = None;
    for _ in 0..times {
        if let Outcome::Locked(m, _) | Outcome::Jumped(m, _) | Outcome::Refined(m, _) = tracker.update(timeline, playhead_ms) {
            last = Some(m);
        }
    }
    last.or_else(|| tracker.model.clone())
}

#[test]
fn locks_a_plain_delay_from_spots_across_the_film() {
    let cues = dialogue(7, 100.0);
    let track = Arc::new(SpeechTrack::from_cues(&cues));
    let truth = SyncModel::single(1.0, 2_500.0);
    let mut timeline = SpeechTimeline::new();
    // Four 30 s spots, as sampled ahead of playback, plus the opening around the playhead.
    for (i, at) in [10.0, 30.0, 55.0, 80.0].iter().enumerate() {
        hear(&mut timeline, &cues, &truth, at * 60_000.0, at * 60_000.0 + 30_000.0, i as u64 + 1);
    }
    hear(&mut timeline, &cues, &truth, 0.0, 60_000.0, 9);
    let mut tracker = Tracker::new(track);
    let model = run(&mut tracker, &timeline, 30_000, 3).expect("locked");
    let s = model.segments[0];
    assert_eq!(s.scale, 1.0);
    assert!((s.shift_ms - 2_500.0).abs() < 120.0, "{model}");
}

#[test]
fn finds_a_subtitle_made_for_another_frame_rate() {
    let cues = dialogue(11, 100.0);
    let track = Arc::new(SpeechTrack::from_cues(&cues));
    let scale = 25.0 / 23.976;
    let truth = SyncModel::single(scale, -1_800.0);
    let mut timeline = SpeechTimeline::new();
    for (i, at) in [8.0, 30.0, 55.0, 85.0].iter().enumerate() {
        hear(&mut timeline, &cues, &truth, at * 60_000.0, at * 60_000.0 + 30_000.0, i as u64 + 20);
    }
    let mut tracker = Tracker::new(track);
    let model = run(&mut tracker, &timeline, 0, 3).expect("locked");
    let s = model.segments[0];
    assert!((s.scale - scale).abs() < 1e-9, "{model}");
    // Where a line in the middle lands is what matters.
    let at = 50.0 * 60_000.0;
    let truth_at = at * scale - 1_800.0;
    assert!((at * s.scale + s.shift_ms - truth_at).abs() < 150.0, "{model}");
}

#[test]
fn follows_a_delay_that_changes_along_the_film() {
    let cues = dialogue(23, 90.0);
    let track = Arc::new(SpeechTrack::from_cues(&cues));
    // The release cuts 4 s of a scene at 40 minutes: from there on lines come 4 s earlier.
    let truth = SyncModel {
        segments: vec![
            tracker::SyncSegment { from_media_ms: 0, scale: 1.0, shift_ms: 1_000.0 },
            tracker::SyncSegment { from_media_ms: 40 * 60_000, scale: 1.0, shift_ms: -3_000.0 },
        ],
    };
    let mut timeline = SpeechTimeline::new();
    // Playback heard the first 12 minutes.
    hear(&mut timeline, &cues, &truth, 0.0, 12.0 * 60_000.0, 31);
    let mut tracker = Tracker::new(track);
    let first = run(&mut tracker, &timeline, 9 * 60_000, 3).expect("locked on the first part");
    assert!((first.segments[0].shift_ms - 1_000.0).abs() < 150.0, "{first}");
    // Playback goes on past the cut, checked as it plays (the look-ahead keeps 3 minutes known).
    let mut after = first;
    for minute in 12..47 {
        hear(&mut timeline, &cues, &truth, minute as f64 * 60_000.0, (minute + 1) as f64 * 60_000.0, 100 + minute);
        if let Some(m) = run(&mut tracker, &timeline, (minute as i64 - 2) * 60_000, 2) {
            after = m;
        }
    }
    assert_eq!(after.segments.len(), 2, "{after}");
    assert!((after.segments[1].shift_ms + 3_000.0).abs() < 150.0, "{after}");
    let cut = after.segments[1].from_media_ms as f64;
    assert!((cut - 40.0 * 60_000.0).abs() < 60_000.0, "{after}");
    // Retimed lines land where they are spoken on both sides of the cut.
    let early = crate::autosync::SyncCue { start_ms: 10 * 60_000, end_ms: 10 * 60_000 + 2_000, text: "a".into() };
    let late = crate::autosync::SyncCue { start_ms: 60 * 60_000, end_ms: 60 * 60_000 + 2_000, text: "b".into() };
    let retimed = retime(&[early, late], &after);
    assert!((retimed[0].start_ms - (10 * 60_000 + 1_000)).abs() < 150);
    assert!((retimed[1].start_ms - (60 * 60_000 - 3_000)).abs() < 150);
}

#[test]
fn never_locks_the_subtitle_of_another_film() {
    let film = dialogue(41, 100.0);
    let other = dialogue(97, 100.0);
    let truth = SyncModel::single(1.0, 0.0);
    let mut timeline = SpeechTimeline::new();
    for (i, at) in [10.0, 30.0, 55.0, 80.0].iter().enumerate() {
        hear(&mut timeline, &film, &truth, at * 60_000.0, at * 60_000.0 + 30_000.0, i as u64 + 50);
    }
    let mut tracker = Tracker::new(Arc::new(SpeechTrack::from_cues(&other)));
    for _ in 0..4 {
        assert!(!matches!(tracker.update(&timeline, 0), Outcome::Locked(..)));
    }
    assert!(tracker.model.is_none());
}

#[test]
fn silence_is_not_speech() {
    let mut vad = SileroVad::new(SileroWeights::bundled());
    let silence = vec![0.0f32; CHUNK_SAMPLES];
    let mut last = 1.0;
    for _ in 0..20 {
        last = vad.process(&silence);
    }
    assert!(last < 0.2, "{last}");
}

#[test]
fn srt_of_retimed_cues() {
    let cues = vec![crate::autosync::SyncCue { start_ms: 1_000, end_ms: 2_500, text: "Hi".into() }];
    let srt = to_srt(&retime(&cues, &SyncModel::single(1.0, 3_723_004.0)));
    assert_eq!(srt, "1\n01:02:04,004 --> 01:02:05,504\nHi\n\n");
}
