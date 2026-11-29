//! Where to sample a film's audio ahead of playback (`DialogueSpotPlanner.kt` of NuvioTV
//! Reshaped). Subtitle files show where people talk even when their timing is off, so each spot
//! goes where the available subtitles agree on dense, irregular dialogue; spots are spread over the
//! film so frame-rate drift and edited cuts show up at once.

use super::track::SpeechTrack;

const TIMING_SLACK_MS: i64 = 10_000;
const STEP_MS: i64 = 5_000;
const OPENING_MS: i64 = 8_000;
const OPENING_SLACK_MS: i64 = 20_000;
/// Opening and closing credits rarely have dialogue.
const SKIP_START_MS: i64 = 3 * 60_000;
const SKIP_END_MS: i64 = 6 * 60_000;

/// Up to `count` spot start times (media ms) of `spot_ms` each within `duration_ms`, after
/// `not_before_ms`, in the order they should be fetched: the most widely spread first.
pub fn plan(tracks: &[&SpeechTrack], duration_ms: i64, count: usize, spot_ms: i64, not_before_ms: i64) -> Vec<i64> {
    let from = SKIP_START_MS.max(not_before_ms);
    let to = duration_ms - SKIP_END_MS - spot_ms;
    if count == 0 || to <= from {
        return Vec::new();
    }
    let sections = (count as i64).min((to - from) / (2 * spot_ms)).max(1);
    let section_ms = (to - from) / sections;
    let usable: Vec<&&SpeechTrack> = tracks.iter().filter(|t| !t.is_empty()).collect();
    let spots: Vec<i64> = (0..sections)
        .map(|index| {
            let section_start = from + index * section_ms;
            let section_end = section_start + section_ms;
            if usable.is_empty() {
                return section_start + section_ms / 2;
            }
            let mut best = section_start + section_ms / 2;
            let mut best_score = 0.0;
            let mut start = section_start;
            while start <= section_end {
                let score = usable.iter().map(|t| score(t, start, start + spot_ms) * (0.5 + opening_share(t, start))).sum::<f64>() / usable.len() as f64;
                if score > best_score {
                    best_score = score;
                    best = start;
                }
                start += STEP_MS;
            }
            best
        })
        .collect();
    spread_order(spots)
}

fn first_index(track: &SpeechTrack, from_ms: i64) -> usize {
    let mut index = track.starts_ms.partition_point(|s| *s < from_ms);
    while index > 0 && track.ends_ms[index - 1] > from_ms {
        index -= 1;
    }
    index
}

fn overlap(a: i64, b: i64, from: i64, to: i64) -> f64 {
    (b.min(to) - a.max(from)).max(0) as f64
}

/// Dialogue covering [from, to), plus half of what covers the slack either side, weighted up by
/// how irregular the lines' rhythm is.
fn score(track: &SpeechTrack, from_ms: i64, to_ms: i64) -> f64 {
    let outer_from = from_ms - TIMING_SLACK_MS;
    let outer_to = to_ms + TIMING_SLACK_MS;
    let mut index = first_index(track, outer_from);
    let (mut covered, mut lines, mut sum, mut squares) = (0.0, 0usize, 0.0, 0.0);
    let mut previous: Option<i64> = None;
    while index < track.len() && track.starts_ms[index] < outer_to {
        let (a, b) = (track.starts_ms[index], track.ends_ms[index]);
        let inner = overlap(a, b, from_ms, to_ms);
        covered += inner + 0.5 * (overlap(a, b, outer_from, outer_to) - inner);
        if let Some(p) = previous {
            let gap = (a - p) as f64;
            sum += gap;
            squares += gap * gap;
        }
        previous = Some(a);
        lines += 1;
        index += 1;
    }
    if lines < 3 {
        return covered;
    }
    let mean = sum / (lines - 1) as f64;
    let variation = if mean > 0.0 { (squares / (lines - 1) as f64 - mean * mean).max(0.0).sqrt() / mean } else { 0.0 };
    covered * (1.0 + variation.min(1.0))
}

fn opening_share(track: &SpeechTrack, start_ms: i64) -> f64 {
    let from = start_ms - OPENING_SLACK_MS;
    let to = start_ms + OPENING_MS + OPENING_SLACK_MS;
    let mut index = first_index(track, from);
    let mut covered = 0.0;
    while index < track.len() && track.starts_ms[index] < to {
        covered += overlap(track.starts_ms[index], track.ends_ms[index], from, to);
        index += 1;
    }
    (covered / (to - from) as f64).min(1.0)
}

/// Middle first, then always the spot farthest from those already taken.
fn spread_order(spots: Vec<i64>) -> Vec<i64> {
    let mut remaining = spots;
    let mut ordered = Vec::with_capacity(remaining.len());
    if remaining.is_empty() {
        return ordered;
    }
    ordered.push(remaining.remove(remaining.len() / 2));
    while !remaining.is_empty() {
        let (at, _) = remaining
            .iter()
            .enumerate()
            .map(|(i, spot)| (i, ordered.iter().map(|o: &i64| (o - spot).abs()).min().unwrap_or(0)))
            .fold((0, -1), |best, cur| if cur.1 > best.1 { cur } else { best });
        ordered.push(remaining.remove(at));
    }
    ordered
}
