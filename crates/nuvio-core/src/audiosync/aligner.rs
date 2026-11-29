//! Finds where a subtitle file lines up with detected speech (`SubtitleAudioAligner.kt` of
//! NuvioTV Reshaped).
//!
//! For each candidate playback-rate ratio the subtitle track is rendered to the 32 ms speech grid
//! and the masked Pearson correlation against speech probability is computed for every lag with
//! FFTs. The mapping is media time = subtitle time * scale + shift.

use std::collections::HashMap;
use std::sync::Arc;

use super::fft::Fft;
use super::timeline::{SpeechSegment, FRAME_DURATION_MS};
use super::track::SpeechTrack;

/// Common frame-rate mismatches between subtitle and video releases. 1.0 must stay first.
pub const CANDIDATE_SCALES: [f64; 7] = [1.0, 24_000.0 / 23_976.0, 23_976.0 / 24_000.0, 25.0 / 23.976, 23.976 / 25.0, 25.0 / 24.0, 24.0 / 25.0];

/// Silero reacts ~45 ms after speech starts and trails off after it ends, and subtitles usually
/// lead speech slightly, so the raw correlation peak sits this much after the intended timing.
pub const DETECTOR_BIAS_MS: f64 = 200.0;
/// Excluded neighbourhood around the peak when measuring how much it stands out.
const PROMINENCE_EXCLUSION_MS: f64 = 2_500.0;
/// Peaks this close to either end of the searched shift range are flagged as unreliable.
pub const EDGE_MARGIN_MS: f64 = 1_500.0;
/// Searches over at most this many lags (about ±4 s) skip the FFTs.
const INTERVAL_MAX_LAGS: i64 = 256;
/// Keeps a mistaken ~0.1% ratio from winning on noise over the plain 1.0 hypothesis.
const SCALE_PREFERENCE_MARGIN: f64 = 0.01;
/// Rises on a peak's slope smaller than this are noise, not the start of another peak.
const LOBE_TOLERANCE: f64 = 0.02;
/// Frames either side of a frame compared by [`speech_starts`]: about 100 ms.
const START_SPAN_FRAMES: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Estimate {
    pub scale: f64,
    pub shift_ms: f64,
    /// Pearson correlation at the peak.
    pub peak: f64,
    /// Peak minus the best correlation more than 2.5 s away from it.
    pub prominence: f64,
    pub analysed_seconds: f64,
    pub speech_seconds: f64,
    pub cue_count: usize,
    /// The peak sits at the edge of the searched range, so it may not be a real maximum.
    pub at_search_edge: bool,
    /// Peak minus the best competing alignment outside the peak's own lobe.
    pub separation: f64,
}

/// The listed value of a ratio computed elsewhere (so its cached correlation is reused).
fn listed(scale: f64) -> f64 {
    CANDIDATE_SCALES.iter().copied().find(|s| (s - scale).abs() < 1e-12).unwrap_or(scale)
}

fn is_near_unit(scale: f64) -> bool {
    (scale - 1.0).abs() < 0.002
}

fn lag_of(shift_ms: f64, bias_ms: f64) -> i64 {
    ((shift_ms + bias_ms).round() as i64).div_euclid(FRAME_DURATION_MS as i64)
}

/// One stretch of speech: transformed, or with no `fft` (a narrow search), `audio_re` and
/// `audio_im` are running sums of the centered values and of the known-frame mask instead.
struct Part {
    fft: Option<Arc<Fft>>,
    audio_re: Vec<f64>,
    audio_im: Vec<f64>,
    n: usize,
    from_frame: i64,
    g_length: usize,
    fully_known: bool,
}

/// The speech side of a correlation, transformed once. Correlations already computed for a
/// subtitle and ratio are kept, so asking again costs nothing.
pub struct PreparedSpeech {
    parts: Vec<Part>,
    count: usize,
    norm: f64,
    speech_seconds: f64,
    min_lag: i64,
    max_lag: i64,
    bias_ms: f64,
    correlations: HashMap<(u64, u64), Arc<Vec<f64>>>,
}

pub fn prepare(segments: &[SpeechSegment], min_shift_ms: f64, max_shift_ms: f64) -> Option<PreparedSpeech> {
    prepare_with_bias(segments, min_shift_ms, max_shift_ms, DETECTOR_BIAS_MS)
}

/// Transforms the speech side once so several subtitle files can be scored against the same audio.
/// Separate stretches are transformed on their own and their terms added. None when there is too
/// little known speech.
pub fn prepare_with_bias(segments: &[SpeechSegment], min_shift_ms: f64, max_shift_ms: f64, bias_ms: f64) -> Option<PreparedSpeech> {
    let min_lag = lag_of(min_shift_ms, bias_ms);
    let max_lag = lag_of(max_shift_ms, bias_ms) + 1;
    let lag_count = (max_lag - min_lag + 1) as usize;
    let mut count = 0usize;
    let mut sum = 0.0;
    for segment in segments {
        for p in &segment.probabilities {
            if !p.is_nan() {
                count += 1;
                sum += *p as f64;
            }
        }
    }
    if count < 2 {
        return None;
    }
    let mean = sum / count as f64;
    let mut energy = 0.0;
    let mut speech_seconds = 0.0;
    let mut parts = Vec::with_capacity(segments.len());
    for segment in segments {
        let n = segment.probabilities.len();
        if n == 0 {
            continue;
        }
        let g_length = n + lag_count - 1;
        if lag_count as i64 <= INTERVAL_MAX_LAGS {
            let mut centered = vec![0.0; n + 1];
            let mut mask = vec![0.0; n + 1];
            let mut known = 0;
            for i in 0..n {
                let p = segment.probabilities[i];
                let mut c = 0.0;
                if !p.is_nan() {
                    c = p as f64 - mean;
                    energy += c * c;
                    speech_seconds += p as f64 * FRAME_DURATION_MS / 1_000.0;
                    known += 1;
                }
                centered[i + 1] = centered[i] + c;
                mask[i + 1] = mask[i] + if p.is_nan() { 0.0 } else { 1.0 };
            }
            if known == 0 {
                continue;
            }
            parts.push(Part { fft: None, audio_re: centered, audio_im: mask, n, from_frame: segment.from_frame, g_length, fully_known: known == n });
            continue;
        }
        let size = Fft::size_for(g_length);
        let mut re = vec![0.0; size];
        let mut im = vec![0.0; size];
        let mut known = 0;
        for i in 0..n {
            let p = segment.probabilities[i];
            if p.is_nan() {
                continue;
            }
            let c = p as f64 - mean;
            re[i] = c;
            im[i] = 1.0;
            energy += c * c;
            speech_seconds += p as f64 * FRAME_DURATION_MS / 1_000.0;
            known += 1;
        }
        if known == 0 {
            continue;
        }
        let fft = Fft::of(size);
        fft.transform(&mut re, &mut im, false);
        parts.push(Part { fft: Some(fft), audio_re: re, audio_im: im, n, from_frame: segment.from_frame, g_length, fully_known: known == n });
    }
    if energy <= 1e-9 || parts.is_empty() {
        return None;
    }
    Some(PreparedSpeech { parts, count, norm: energy.sqrt(), speech_seconds, min_lag, max_lag, bias_ms, correlations: HashMap::new() })
}

/// Best mapping of one stretch (see [`prepare`]).
pub fn estimate_one(probabilities: Vec<f32>, from_frame: i64, track: &SpeechTrack, scales: &[f64], min_shift_ms: f64, max_shift_ms: f64, bias_ms: f64) -> Option<Estimate> {
    estimate(&[SpeechSegment::new(from_frame, probabilities)], track, scales, min_shift_ms, max_shift_ms, bias_ms)
}

pub fn estimate(segments: &[SpeechSegment], track: &SpeechTrack, scales: &[f64], min_shift_ms: f64, max_shift_ms: f64, bias_ms: f64) -> Option<Estimate> {
    prepare_with_bias(segments, min_shift_ms, max_shift_ms, bias_ms)?.estimate(track, scales)
}

impl PreparedSpeech {
    pub fn estimate(&mut self, track: &SpeechTrack, scales: &[f64]) -> Option<Estimate> {
        self.estimate_in(track, scales, None, None)
    }

    /// Best mapping among `scales`, with the shift searched in [min, max] (clipped to the prepared
    /// range; None keeps the full range).
    pub fn estimate_in(&mut self, track: &SpeechTrack, scales: &[f64], min_shift_ms: Option<f64>, max_shift_ms: Option<f64>) -> Option<Estimate> {
        if track.is_empty() {
            return None;
        }
        let range_max = max_shift_ms.map(|s| lag_of(s, self.bias_ms) + 1).map_or(self.max_lag, |l| l.min(self.max_lag));
        let range_min = min_shift_ms.map(|s| lag_of(s, self.bias_ms)).map_or(self.min_lag, |l| l.max(self.min_lag));
        if range_min > range_max {
            return None;
        }
        let from_index = (self.max_lag - range_max) as usize;
        let to_index = (self.max_lag - range_min + 1) as usize;
        let ratios: Vec<f64> = scales.iter().map(|s| listed(*s)).collect();
        let mut missing: Vec<f64> = Vec::new();
        for r in &ratios {
            if !self.correlations.contains_key(&(track.id, r.to_bits())) && !missing.iter().any(|m| m.to_bits() == r.to_bits()) {
                missing.push(*r);
            }
        }
        self.compute(track, &missing);
        let mut best: Option<Estimate> = None;
        let mut unit: Option<Estimate> = None;
        for &scale in &ratios {
            let correlation = &self.correlations[&(track.id, scale.to_bits())];
            let Some(found) = correlation_peak(&correlation[from_index..to_index], range_max, scale, self.bias_ms) else { continue };
            let cues = self
                .parts
                .iter()
                .map(|p| track.count_cues_in(p.from_frame as f64 * FRAME_DURATION_MS, (p.from_frame + p.n as i64) as f64 * FRAME_DURATION_MS, scale, found.shift_ms))
                .sum();
            let complete = Estimate { analysed_seconds: self.count as f64 * FRAME_DURATION_MS / 1_000.0, speech_seconds: self.speech_seconds, cue_count: cues, ..found };
            if scale == 1.0 {
                unit = Some(complete);
            }
            if best.is_none_or(|b| complete.peak > b.peak) {
                best = Some(complete);
            }
        }
        if let (Some(u), Some(b)) = (unit, best) {
            if b != u && u.peak >= b.peak - SCALE_PREFERENCE_MARGIN && is_near_unit(b.scale) {
                return Some(u);
            }
        }
        best
    }

    /// Masked Pearson correlation of `track` at each of `scales` for every prepared lag.
    fn compute(&mut self, track: &SpeechTrack, scales: &[f64]) {
        if scales.is_empty() {
            return;
        }
        let lag_count = (self.max_lag - self.min_lag + 1) as usize;
        let mut c1 = vec![vec![0.0; lag_count]; scales.len()];
        let mut cm = vec![vec![0.0; lag_count]; scales.len()];
        let mut cm2 = vec![vec![0.0; lag_count]; scales.len()];
        for part in &self.parts {
            let g: Vec<Vec<f64>> = scales
                .iter()
                .map(|&scale| {
                    let mut out = vec![0.0; part.g_length];
                    track.render_into(&mut out, part.from_frame - self.max_lag, scale);
                    out
                })
                .collect();
            let Some(fft) = &part.fft else {
                for j in 0..scales.len() {
                    interval_terms(part, &g[j], lag_count, &mut c1[j], &mut cm[j], &mut cm2[j]);
                }
                continue;
            };
            if part.fully_known {
                let mut first = 0;
                while first < scales.len() {
                    let second = (first + 1 < scales.len()).then_some(first + 1);
                    let (a, b) = if let Some(s) = second {
                        let (left, right) = c1.split_at_mut(s);
                        (&mut left[first], Some(&mut right[0]))
                    } else {
                        (&mut c1[first], None)
                    };
                    cross_terms(fft, part, &g[first], second.map(|s| &g[s][..]), lag_count, a, b);
                    first += 2;
                }
                for j in 0..scales.len() {
                    window_sums(&g[j], part.n, lag_count, &mut cm[j], &mut cm2[j]);
                }
            } else {
                for j in 0..scales.len() {
                    full_terms(fft, part, &g[j], lag_count, &mut c1[j], &mut cm[j], &mut cm2[j]);
                }
            }
        }
        let count = self.count as f64;
        for (j, scale) in scales.iter().enumerate() {
            let values: Vec<f64> = (0..lag_count)
                .map(|k| {
                    let variance = cm2[j][k] - cm[j][k] * cm[j][k] / count;
                    if variance > 1e-6 * count && cm[j][k] > 0.5 { c1[j][k] / (self.norm * variance.sqrt()) } else { f64::NAN }
                })
                .collect();
            self.correlations.insert((track.id, scale.to_bits()), Arc::new(values));
        }
    }
}

/// c1 = sum(centered * g), cm = sum(mask * g), cm2 = sum(mask * g^2) per lag (k = max_lag - lag).
fn full_terms(fft: &Fft, part: &Part, g: &[f64], lag_count: usize, c1: &mut [f64], cm: &mut [f64], cm2: &mut [f64]) {
    let size = fft.size;
    let (audio_re, audio_im) = (&part.audio_re, &part.audio_im);
    let mut sub_re = vec![0.0; size];
    let mut sub_im = vec![0.0; size];
    for i in 0..g.len() {
        sub_re[i] = g[i];
        sub_im[i] = g[i] * g[i];
    }
    fft.transform(&mut sub_re, &mut sub_im, false);
    let mut c1cm_re = vec![0.0; size];
    let mut c1cm_im = vec![0.0; size];
    let mut cm2_re = vec![0.0; size];
    let mut cm2_im = vec![0.0; size];
    for k in 0..size {
        let j = if k == 0 { 0 } else { size - k };
        let (a_re, a_im) = (audio_re[k], audio_im[k]);
        let (a_rej, a_imj) = (audio_re[j], -audio_im[j]);
        let (x_re, x_im) = (0.5 * (a_re + a_rej), 0.5 * (a_im + a_imj));
        let (m_re, m_im) = (0.5 * (a_im - a_imj), -0.5 * (a_re - a_rej));
        let (s_re, s_im) = (sub_re[k], sub_im[k]);
        let (s_rej, s_imj) = (sub_re[j], -sub_im[j]);
        let (g_re, g_im) = (0.5 * (s_re + s_rej), 0.5 * (s_im + s_imj));
        let (g2_re, g2_im) = (0.5 * (s_im - s_imj), -0.5 * (s_re - s_rej));
        let p1_re = x_re * g_re + x_im * g_im;
        let p1_im = x_re * g_im - x_im * g_re;
        let p2_re = m_re * g_re + m_im * g_im;
        let p2_im = m_re * g_im - m_im * g_re;
        c1cm_re[k] = p1_re - p2_im;
        c1cm_im[k] = p1_im + p2_re;
        cm2_re[k] = m_re * g2_re + m_im * g2_im;
        cm2_im[k] = m_re * g2_im - m_im * g2_re;
    }
    fft.transform(&mut c1cm_re, &mut c1cm_im, true);
    fft.transform(&mut cm2_re, &mut cm2_im, true);
    let inv = 1.0 / size as f64;
    for k in 0..lag_count {
        c1[k] += c1cm_re[k] * inv;
        cm[k] += c1cm_im[k] * inv;
        cm2[k] += cm2_re[k] * inv;
    }
}

/// sum(centered * g) per lag for one or two renderings of a stretch without gaps, sharing one
/// forward and one inverse transform.
fn cross_terms(fft: &Fft, part: &Part, g_a: &[f64], g_b: Option<&[f64]>, lag_count: usize, c1_a: &mut [f64], c1_b: Option<&mut Vec<f64>>) {
    let size = fft.size;
    let (audio_re, audio_im) = (&part.audio_re, &part.audio_im);
    let mut sub_re = vec![0.0; size];
    let mut sub_im = vec![0.0; size];
    sub_re[..g_a.len()].copy_from_slice(g_a);
    if let Some(b) = g_b {
        sub_im[..b.len()].copy_from_slice(b);
    }
    fft.transform(&mut sub_re, &mut sub_im, false);
    let mut out_re = vec![0.0; size];
    let mut out_im = vec![0.0; size];
    for k in 0..size {
        let j = if k == 0 { 0 } else { size - k };
        let (x_re, x_im) = (0.5 * (audio_re[k] + audio_re[j]), 0.5 * (audio_im[k] - audio_im[j]));
        let (a_re, a_im) = (0.5 * (sub_re[k] + sub_re[j]), 0.5 * (sub_im[k] - sub_im[j]));
        let (b_re, b_im) = (0.5 * (sub_im[k] + sub_im[j]), -0.5 * (sub_re[k] - sub_re[j]));
        let p_re = x_re * a_re + x_im * a_im;
        let p_im = x_re * a_im - x_im * a_re;
        let q_re = x_re * b_re + x_im * b_im;
        let q_im = x_re * b_im - x_im * b_re;
        out_re[k] = p_re - q_im;
        out_im[k] = p_im + q_re;
    }
    fft.transform(&mut out_re, &mut out_im, true);
    let inv = 1.0 / size as f64;
    for k in 0..lag_count {
        c1_a[k] += out_re[k] * inv;
    }
    if let Some(b) = c1_b {
        for k in 0..lag_count {
            b[k] += out_im[k] * inv;
        }
    }
}

/// sum(mask * g) and sum(mask * g^2) per lag for a stretch without gaps: sliding window sums.
fn window_sums(g: &[f64], n: usize, lag_count: usize, cm: &mut [f64], cm2: &mut [f64]) {
    let mut prefix = vec![0.0; g.len() + 1];
    let mut squares = vec![0.0; g.len() + 1];
    for i in 0..g.len() {
        prefix[i + 1] = prefix[i] + g[i];
        squares[i + 1] = squares[i] + g[i] * g[i];
    }
    for k in 0..lag_count {
        cm[k] += prefix[k + n] - prefix[k];
        cm2[k] += squares[k + n] - squares[k];
    }
}

/// The same terms for a stretch prepared without transforms: the rendered subtitle is constant
/// over runs of frames, so each run adds its value times a difference of running sums per lag.
fn interval_terms(part: &Part, g: &[f64], lag_count: usize, c1: &mut [f64], cm: &mut [f64], cm2: &mut [f64]) {
    let (centered, mask, n) = (&part.audio_re, &part.audio_im, part.n as i64);
    let mut from = 0usize;
    while from < g.len() {
        let value = g[from];
        let mut to = from + 1;
        while to < g.len() && g[to] == value {
            to += 1;
        }
        if value != 0.0 {
            let k_from = (from as i64 - n + 1).max(0);
            let k_to = (lag_count as i64 - 1).min(to as i64 - 1);
            for k in k_from..=k_to {
                let lo = (from as i64 - k).max(0);
                let hi = (to as i64 - k).min(n);
                if hi <= lo {
                    continue;
                }
                let (lo, hi) = (lo as usize, hi as usize);
                let known = mask[hi] - mask[lo];
                c1[k as usize] += value * (centered[hi] - centered[lo]);
                cm[k as usize] += value * known;
                cm2[k as usize] += value * value * known;
            }
        }
        from = to;
    }
}

/// Peak of `correlation` (index k = `max_lag` - lag), its prominence and refined shift.
fn correlation_peak(correlation: &[f64], max_lag: i64, scale: f64, bias_ms: f64) -> Option<Estimate> {
    let lag_count = correlation.len();
    let mut peak_index: Option<usize> = None;
    for k in 0..lag_count {
        let v = correlation[k];
        if !v.is_nan() && peak_index.is_none_or(|p| v > correlation[p]) {
            peak_index = Some(k);
        }
    }
    let peak_index = peak_index?;
    let peak = correlation[peak_index];
    let exclusion = (PROMINENCE_EXCLUSION_MS / FRAME_DURATION_MS) as i64;
    let mut runner_up = f64::NEG_INFINITY;
    for (k, &v) in correlation.iter().enumerate() {
        if !v.is_nan() && (k as i64 - peak_index as i64).abs() > exclusion && v > runner_up {
            runner_up = v;
        }
    }
    // The peak's lobe: outwards from the peak while the curve keeps falling.
    let mut lobe_from = peak_index;
    let mut lowest = peak;
    while lobe_from > 0 {
        let v = correlation[lobe_from - 1];
        if v.is_nan() || v > lowest + LOBE_TOLERANCE {
            break;
        }
        lowest = lowest.min(v);
        lobe_from -= 1;
    }
    let mut lobe_to = peak_index;
    lowest = peak;
    while lobe_to + 1 < lag_count {
        let v = correlation[lobe_to + 1];
        if v.is_nan() || v > lowest + LOBE_TOLERANCE {
            break;
        }
        lowest = lowest.min(v);
        lobe_to += 1;
    }
    let lobe_from = (lobe_from as i64).min(peak_index as i64 - exclusion);
    let lobe_to = (lobe_to as i64).max(peak_index as i64 + exclusion);
    let mut competitor = f64::NEG_INFINITY;
    for (k, &v) in correlation.iter().enumerate() {
        let k = k as i64;
        if !v.is_nan() && (k < lobe_from || k > lobe_to) && v > competitor {
            competitor = v;
        }
    }
    let mut refined = peak_index as f64;
    if peak_index >= 1 && peak_index + 1 < lag_count {
        let (left, right) = (correlation[peak_index - 1], correlation[peak_index + 1]);
        let curvature = left - 2.0 * peak + right;
        if !left.is_nan() && !right.is_nan() && curvature < 0.0 {
            refined += (0.5 * (left - right) / curvature).clamp(-0.5, 0.5);
        }
    }
    let lag_frames = max_lag as f64 - refined;
    let edge = (EDGE_MARGIN_MS / FRAME_DURATION_MS) as usize;
    Some(Estimate {
        scale,
        shift_ms: lag_frames * FRAME_DURATION_MS - bias_ms,
        peak,
        prominence: if runner_up.is_finite() { peak - runner_up } else { peak },
        analysed_seconds: 0.0,
        speech_seconds: 0.0,
        cue_count: 0,
        at_search_edge: peak_index < edge || peak_index + edge >= lag_count,
        separation: if competitor.is_finite() { peak - competitor } else { peak },
    })
}

/// Where speech starts: how much the probability rises across about 100 ms either side of each
/// frame (0 where it falls or stays), unknown where either side is unknown.
pub fn speech_starts(segments: &[SpeechSegment]) -> Vec<SpeechSegment> {
    segments
        .iter()
        .filter_map(|segment| {
            let p = &segment.probabilities;
            let size = p.len().checked_sub(2 * START_SPAN_FRAMES).filter(|s| *s > 0)?;
            let rises = (0..size)
                .map(|j| {
                    let i = j + START_SPAN_FRAMES;
                    let (before, after) = (p[i - START_SPAN_FRAMES], p[i + START_SPAN_FRAMES]);
                    if before.is_nan() || after.is_nan() || p[i].is_nan() { f32::NAN } else { (after - before).max(0.0) }
                })
                .collect();
            Some(SpeechSegment::new(segment.from_frame + START_SPAN_FRAMES as i64, rises))
        })
        .collect()
}
