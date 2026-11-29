//! Matches recognised words against the words of one same-language subtitle file and finds the
//! mapping most of them agree on (`WordAnchorMatcher.kt` of NuvioTV Reshaped). Every recognised
//! word that also occurs in the subtitle (a few times at most) votes for "media time − subtitle
//! time"; neighbouring words that match in order vote much more strongly.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use regex::Regex;

use crate::audiosync::track::Cue;

/// A recognised word at media time `time_sec`; `segment` groups words from one speech segment.
#[derive(Debug, Clone)]
pub struct HeardWord {
    pub time_sec: f64,
    pub text: String,
    pub segment: usize,
    /// `text` as the matcher compares it.
    pub key: String,
}

impl HeardWord {
    pub fn new(time_sec: f64, text: &str, segment: usize) -> Self {
        Self { time_sec, text: text.to_string(), segment, key: normalize(text) }
    }
}

/// Media = subtitle time * scale + shift, plus how strongly the heard words support it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnchorFit {
    pub scale: f64,
    pub shift_sec: f64,
    pub score: f64,
    pub segments: usize,
    pub runner_up: f64,
    pub span_sec: f64,
    /// Media time (median) of the agreeing words: where `shift_sec` holds exactly.
    pub anchor_sec: f64,
    pub first_sec: f64,
    pub last_sec: f64,
}

impl AnchorFit {
    pub fn is_confident(&self) -> bool {
        self.segments >= 3 && self.score >= 3.0 && self.score >= 2.5 * self.runner_up.max(0.5)
    }
}

pub const MAX_SHIFT_SEC: f64 = 60.0;
const WINDOW_SEC: f64 = 0.7;
const MAX_OCCURRENCES: usize = 6;
const MIN_RATE_SPAN_SEC: f64 = 180.0;
const MIN_RATE_SEGMENTS: usize = 5;
pub const LOCAL_WINDOW_SEC: f64 = 120.0;
const RATE_MARGIN: f64 = 1.3;
/// Weights in 60ths: every weight (1/occurrences plus whole neighbour bonuses) is a whole number.
const WEIGHT_UNITS: i64 = 60;
/// Most one place adds when places are counted: a few matched words (1.5).
const PLACE_CAP_UNITS: i64 = 90;
const NO_CAP: i64 = i64::MAX;
const RATE_CANDIDATES: [f64; 6] = [24_000.0 / 23_976.0, 23_976.0 / 24_000.0, 25.0 / 23.976, 23.976 / 25.0, 25.0 / 24.0, 24.0 / 25.0];

fn stop_words() -> &'static HashSet<&'static str> {
    static S: OnceLock<HashSet<&'static str>> = OnceLock::new();
    S.get_or_init(|| {
        "the a an and or but to of in on at for is it i you he she we they me my your our his her its be are was were am do did not no yes so that this with as what who how why oh uh um"
            .split(' ')
            .collect()
    })
}

pub fn normalize(word: &str) -> String {
    word.to_lowercase().chars().filter(|c| c.is_alphabetic() || c.is_numeric() || *c == '\'').collect::<String>().trim_matches('\'').to_string()
}

pub fn tokenize(text: &str) -> Vec<String> {
    static TAGS: OnceLock<Regex> = OnceLock::new();
    let tags = TAGS.get_or_init(|| Regex::new(r"<[^>]+>|\{[^}]*\}").expect("regex"));
    tags.replace_all(text, " ").split_whitespace().map(normalize).filter(|w| !w.is_empty()).collect()
}

struct SubWord {
    time_sec: f64,
    word: String,
    first_in_cue: bool,
}

pub struct Matcher {
    words: Vec<SubWord>,
    index: HashMap<String, Vec<usize>>,
    id: u64,
}

/// The votes of a list of heard words against one subtitle.
pub struct Votes {
    owner: u64,
    media_sec: Vec<f64>,
    sub_sec: Vec<f64>,
    units: Vec<i64>,
    segment: Vec<usize>,
    place: Vec<usize>,
    first: Vec<bool>,
    segment_count: usize,
    place_count: usize,
}

impl Votes {
    fn len(&self) -> usize {
        self.media_sec.len()
    }
}

impl Matcher {
    pub fn new(cues: &[Cue]) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let mut sorted: Vec<&Cue> = cues.iter().collect();
        sorted.sort_by_key(|c| c.0);
        let mut words = Vec::new();
        let mut index: HashMap<String, Vec<usize>> = HashMap::new();
        for (start, end, text) in sorted {
            let tokens = tokenize(text);
            if tokens.is_empty() {
                continue;
            }
            let duration = (end - start).max(1) as f64;
            for (k, word) in tokens.iter().enumerate() {
                // Word times inside a line are interpolated; the first word is the cue start exactly.
                let time_sec = (*start as f64 + duration * k as f64 / tokens.len() as f64) / 1_000.0;
                index.entry(word.clone()).or_default().push(words.len());
                words.push(SubWord { time_sec, word: word.clone(), first_in_cue: k == 0 });
            }
        }
        Self { words, index, id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) }
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    pub fn votes(&self, heard: &[HeardWord]) -> Votes {
        let mut v = Votes { owner: self.id, media_sec: vec![], sub_sec: vec![], units: vec![], segment: vec![], place: vec![], first: vec![], segment_count: 0, place_count: 0 };
        let mut segments: HashMap<usize, usize> = HashMap::new();
        let mut places: HashMap<i64, usize> = HashMap::new();
        for i in 0..heard.len() {
            let h = &heard[i];
            if h.key.chars().count() < 3 || stop_words().contains(h.key.as_str()) {
                continue;
            }
            let Some(occurrences) = self.index.get(&h.key) else { continue };
            if occurrences.len() > MAX_OCCURRENCES {
                continue;
            }
            let next = heard.get(i + 1);
            let previous = if i > 0 { heard.get(i - 1) } else { None };
            let n = segments.len();
            let segment_index = *segments.entry(h.segment).or_insert(n);
            let n = places.len();
            let place_index = *places.entry((h.time_sec / LOCAL_WINDOW_SEC) as i64).or_insert(n);
            for &j in occurrences {
                let mut weight = WEIGHT_UNITS / occurrences.len() as i64;
                if next.is_some_and(|n| n.segment == h.segment && self.words.get(j + 1).is_some_and(|w| w.word == n.key)) {
                    weight += WEIGHT_UNITS;
                }
                if previous.is_some_and(|p| p.segment == h.segment && j > 0 && self.words.get(j - 1).is_some_and(|w| w.word == p.key)) {
                    weight += WEIGHT_UNITS;
                }
                v.media_sec.push(h.time_sec);
                v.sub_sec.push(self.words[j].time_sec);
                v.units.push(weight);
                v.segment.push(segment_index);
                v.place.push(place_index);
                v.first.push(self.words[j].first_in_cue);
            }
        }
        v.segment_count = segments.len();
        v.place_count = places.len();
        v
    }

    pub fn fit(&self, votes: &Votes) -> Option<AnchorFit> {
        self.fit_within(votes, MAX_SHIFT_SEC)
    }

    pub fn fit_words(&self, heard: &[HeardWord]) -> Option<AnchorFit> {
        self.fit(&self.votes(heard))
    }

    pub fn fit_within(&self, votes: &Votes, max_shift_sec: f64) -> Option<AnchorFit> {
        assert_eq!(votes.owner, self.id);
        if votes.len() == 0 {
            return None;
        }
        let anchors: Vec<usize> = (0..votes.len()).collect();
        let unit = cluster(votes, &anchors, 1.0, max_shift_sec, NO_CAP);
        let min = anchors.iter().map(|a| votes.media_sec[*a]).fold(f64::INFINITY, f64::min);
        let max = anchors.iter().map(|a| votes.media_sec[*a]).fold(f64::NEG_INFINITY, f64::max);
        if max - min < MIN_RATE_SPAN_SEC {
            return unit;
        }
        let unit_score = unit.map_or(0.0, |u| u.score);
        let mut best = unit;
        for scale in RATE_CANDIDATES {
            let Some(fit) = cluster(votes, &anchors, scale, max_shift_sec, NO_CAP) else { continue };
            if fit.segments < MIN_RATE_SEGMENTS {
                continue;
            }
            if fit.score > best.map_or(0.0, |b| b.score) * RATE_MARGIN && fit.score > unit_score * RATE_MARGIN {
                best = Some(fit);
            }
        }
        if best != unit {
            return best;
        }
        // Counted place by place, a rate that words from several far-apart places agree on can
        // still be seen even when the stretch heard most fits every rate.
        let unit_by_place = cluster(votes, &anchors, 1.0, max_shift_sec, PLACE_CAP_UNITS);
        let mut by_place: Option<AnchorFit> = None;
        for scale in RATE_CANDIDATES {
            let Some(fit) = cluster(votes, &anchors, scale, max_shift_sec, PLACE_CAP_UNITS) else { continue };
            if fit.segments < MIN_RATE_SEGMENTS || fit.span_sec < MIN_RATE_SPAN_SEC || !fit.is_confident() {
                continue;
            }
            if fit.score > by_place.map_or(0.0, |b| b.score) * RATE_MARGIN && fit.score > unit_by_place.map_or(0.0, |u| u.score) * RATE_MARGIN {
                by_place = Some(fit);
            }
        }
        by_place.or(unit)
    }

    /// Confident fits of the words heard within each window of the film, at `scale`, sorted by
    /// anchor: where a release differs from the subtitle by an inserted or removed scene.
    pub fn local_fits(&self, votes: &Votes, scale: f64) -> Vec<AnchorFit> {
        assert_eq!(votes.owner, self.id);
        let mut regions: Vec<(i64, Vec<usize>)> = Vec::new();
        for a in 0..votes.len() {
            let key = (votes.media_sec[a] / LOCAL_WINDOW_SEC) as i64;
            match regions.iter_mut().find(|(k, _)| *k == key) {
                Some((_, list)) => list.push(a),
                None => regions.push((key, vec![a])),
            }
        }
        let mut fits: Vec<AnchorFit> = regions.iter().filter_map(|(_, region)| cluster(votes, region, scale, MAX_SHIFT_SEC, NO_CAP).filter(AnchorFit::is_confident)).collect();
        fits.sort_by(|a, b| a.anchor_sec.total_cmp(&b.anchor_sec));
        fits
    }

    /// The confident fit at `scale` with places counted, not words.
    pub fn fit_by_place(&self, votes: &Votes, scale: f64) -> Option<AnchorFit> {
        assert_eq!(votes.owner, self.id);
        if votes.len() == 0 {
            return None;
        }
        let anchors: Vec<usize> = (0..votes.len()).collect();
        cluster(votes, &anchors, scale, MAX_SHIFT_SEC, PLACE_CAP_UNITS).filter(AnchorFit::is_confident)
    }
}

/// Running totals of a window of votes: distinct speech segments and weight (each place capped).
struct Tally<'a> {
    votes: &'a Votes,
    cap: i64,
    per_segment: Vec<i64>,
    per_place: Vec<i64>,
    segments: usize,
    units: i64,
}

impl<'a> Tally<'a> {
    fn new(votes: &'a Votes, cap: i64) -> Self {
        Self { votes, cap, per_segment: vec![0; votes.segment_count], per_place: if cap == NO_CAP { vec![] } else { vec![0; votes.place_count] }, segments: 0, units: 0 }
    }
    fn add(&mut self, a: usize) {
        let s = self.votes.segment[a];
        if self.per_segment[s] == 0 {
            self.segments += 1;
        }
        self.per_segment[s] += 1;
        if self.cap == NO_CAP {
            self.units += self.votes.units[a];
            return;
        }
        let p = self.votes.place[a];
        let old = self.per_place[p];
        let new = old + self.votes.units[a];
        self.per_place[p] = new;
        self.units += new.min(self.cap) - old.min(self.cap);
    }
    fn remove(&mut self, a: usize) {
        let s = self.votes.segment[a];
        self.per_segment[s] -= 1;
        if self.per_segment[s] == 0 {
            self.segments -= 1;
        }
        if self.cap == NO_CAP {
            self.units -= self.votes.units[a];
            return;
        }
        let p = self.votes.place[a];
        let old = self.per_place[p];
        let new = old - self.votes.units[a];
        self.per_place[p] = new;
        self.units += new.min(self.cap) - old.min(self.cap);
    }
}

/// The tightest, best-supported group of votes at `scale`.
fn cluster(votes: &Votes, anchors: &[usize], scale: f64, max_shift_sec: f64, cap: i64) -> Option<AnchorFit> {
    let mut kept: Vec<(usize, f64)> = anchors
        .iter()
        .map(|&a| (a, votes.media_sec[a] - scale * votes.sub_sec[a]))
        .filter(|(_, s)| s.abs() <= max_shift_sec)
        .collect();
    if kept.is_empty() {
        return None;
    }
    // Stable: votes with equal shifts keep their order.
    kept.sort_by(|a, b| a.1.total_cmp(&b.1));
    let entries: Vec<usize> = kept.iter().map(|k| k.0).collect();
    let shifts: Vec<f64> = kept.iter().map(|k| k.1).collect();
    let (mut best_score, mut best_from, mut best_to, mut best_segments) = (-1i64, 0usize, 0usize, 0usize);
    let mut from = 0;
    let mut window = Tally::new(votes, cap);
    for to in 0..entries.len() {
        window.add(entries[to]);
        while shifts[to] - shifts[from] > WINDOW_SEC {
            window.remove(entries[from]);
            from += 1;
        }
        let score = window.units * window.segments.min(6) as i64;
        if score > best_score {
            best_score = score;
            best_from = from;
            best_to = to;
            best_segments = window.segments;
        }
    }
    let mut firsts = Vec::new();
    let mut in_cluster = Vec::new();
    let mut times = Vec::new();
    for k in best_from..=best_to {
        in_cluster.push(shifts[k]);
        times.push(votes.media_sec[entries[k]]);
        if votes.first[entries[k]] {
            firsts.push(shifts[k]);
        }
    }
    let center = if firsts.len() >= 2 { median(&firsts) } else { median(&in_cluster) };
    // Strongest competing cluster more than 2 s away.
    let far: Vec<usize> = (0..entries.len()).filter(|&i| (shifts[i] - center).abs() > 2.0).collect();
    let mut runner_up = 0i64;
    let mut f = 0;
    let mut far_window = Tally::new(votes, cap);
    for t in 0..far.len() {
        far_window.add(entries[far[t]]);
        while shifts[far[t]] - shifts[far[f]] > WINDOW_SEC {
            far_window.remove(entries[far[f]]);
            f += 1;
        }
        runner_up = runner_up.max(far_window.units);
    }
    let min = times.iter().copied().fold(f64::INFINITY, f64::min);
    let max = times.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    Some(AnchorFit {
        scale,
        shift_sec: center,
        score: best_score as f64 / (WEIGHT_UNITS as f64 * 6.0),
        segments: best_segments,
        runner_up: runner_up as f64 / WEIGHT_UNITS as f64,
        span_sec: max - min,
        anchor_sec: median(&times),
        first_sec: min,
        last_sec: max,
    })
}

fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 1 { sorted[mid] } else { (sorted[mid - 1] + sorted[mid]) / 2.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heard_words_pin_the_subtitle() {
        let lines = [
            "Where did you put the keys yesterday",
            "Under the blue umbrella near the window",
            "Remember the lighthouse keeper's daughter",
            "Nobody believed the strange telescope story",
            "Bring the orange notebook tomorrow morning",
            "The thunder scared every horse outside",
        ];
        let cues: Vec<Cue> = lines.iter().enumerate().map(|(i, t)| (i as i64 * 20_000 + 5_000, i as i64 * 20_000 + 8_000, t.to_string())).collect();
        let matcher = Matcher::new(&cues);
        // Heard 3.5 s later than the subtitle says, one segment per line.
        let mut heard = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            let words: Vec<&str> = line.split(' ').collect();
            for (k, w) in words.iter().enumerate() {
                let t = (i as f64 * 20.0 + 5.0 + 3.5) + 3.0 * k as f64 / words.len() as f64;
                heard.push(HeardWord::new(t, w, i));
            }
        }
        let fit = matcher.fit_words(&heard).expect("fit");
        assert!(fit.is_confident(), "{fit:?}");
        assert!((fit.shift_sec - 3.5).abs() < 0.3, "{fit:?}");
        assert_eq!(fit.scale, 1.0);
    }
}
