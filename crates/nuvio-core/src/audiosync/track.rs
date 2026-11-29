//! Dialogue intervals of a subtitle file, in subtitle time (`SubtitleSpeechTrack.kt` and
//! `SubtitleSdhFilter.kt` of NuvioTV Reshaped).

use std::sync::OnceLock;

use regex::Regex;

use super::timeline::FRAME_DURATION_MS;

const MAX_CUE_DURATION_MS: i64 = 20_000;
/// Each line start counts within about 2.5 speech frames either side.
const START_HALF_WIDTH_MS: i64 = 80;

/// (start ms, end ms, text) of one cue.
pub type Cue = (i64, i64, String);

#[derive(Debug)]
pub struct SpeechTrack {
    pub starts_ms: Vec<i64>,
    pub ends_ms: Vec<i64>,
    starts: OnceLock<Box<SpeechTrack>>,
    /// Identity for caches (correlations are kept per track).
    pub id: u64,
}

impl PartialEq for SpeechTrack {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

fn next_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl SpeechTrack {
    fn of(starts_ms: Vec<i64>, ends_ms: Vec<i64>) -> Self {
        Self { starts_ms, ends_ms, starts: OnceLock::new(), id: next_id() }
    }

    pub fn len(&self) -> usize {
        self.starts_ms.len()
    }

    pub fn is_empty(&self) -> bool {
        self.starts_ms.is_empty()
    }

    /// Builds the track from cues, dropping sound-effect and lyric-only cues.
    pub fn from_cues(cues: &[Cue]) -> Self {
        let mut kept: Vec<&Cue> = cues
            .iter()
            .filter(|(start, end, _)| *start >= 0 && end > start && end - start < MAX_CUE_DURATION_MS)
            .filter(|(_, _, text)| is_dialogue(text))
            .collect();
        kept.sort_by_key(|c| c.0);
        Self::of(kept.iter().map(|c| c.0).collect(), kept.iter().map(|c| c.1).collect())
    }

    /// Where lines start, as short intervals around each start: matched against where detected
    /// speech rises. Overlap with speech alone is ambiguous when dialogue is dense.
    pub fn starts(&self) -> &SpeechTrack {
        self.starts.get_or_init(|| {
            Box::new(Self::of(
                self.starts_ms.iter().map(|s| s - START_HALF_WIDTH_MS).collect(),
                self.starts_ms.iter().map(|s| s + START_HALF_WIDTH_MS).collect(),
            ))
        })
    }

    /// Fractional on-screen coverage per 32 ms frame for frames [from, from + len) after mapping
    /// subtitle time t to media time t * `scale`.
    pub fn render(&self, from_frame: i64, to_frame: i64, scale: f64) -> Vec<f64> {
        let mut out = vec![0.0; (to_frame - from_frame).max(0) as usize];
        self.render_into(&mut out, from_frame, scale);
        out
    }

    pub fn render_into(&self, out: &mut [f64], from_frame: i64, scale: f64) {
        out.fill(0.0);
        if out.is_empty() {
            return;
        }
        let size = out.len() as f64;
        for i in 0..self.starts_ms.len() {
            let a = self.starts_ms[i] as f64 * scale / FRAME_DURATION_MS - from_frame as f64;
            let b = self.ends_ms[i] as f64 * scale / FRAME_DURATION_MS - from_frame as f64;
            if b <= 0.0 || a >= size {
                continue;
            }
            let start = a.max(0.0);
            let end = b.min(size);
            let first = start as usize;
            let last = end as usize;
            if first == last {
                out[first] += end - start;
            } else {
                out[first] += (first + 1) as f64 - start;
                for f in out.iter_mut().take(last).skip(first + 1) {
                    *f += 1.0;
                }
                if last < out.len() {
                    out[last] += end - last as f64;
                }
            }
        }
        for v in out.iter_mut() {
            if *v > 1.0 {
                *v = 1.0;
            }
        }
    }

    /// Cues whose mapped interval overlaps media time [from, to).
    pub fn count_cues_in(&self, from_ms: f64, to_ms: f64, scale: f64, shift_ms: f64) -> usize {
        (0..self.starts_ms.len())
            .filter(|&i| {
                let a = self.starts_ms[i] as f64 * scale + shift_ms;
                let b = self.ends_ms[i] as f64 * scale + shift_ms;
                b > from_ms && a < to_ms
            })
            .count()
    }
}

fn music_only() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^[\s♪♫#*~-]*$").expect("regex"))
}

fn music_wrapped() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^\s*[♪♫#].*[♪♫#]?\s*$").expect("regex"))
}

pub fn is_dialogue(text: &str) -> bool {
    if text.trim().is_empty() {
        return true; // bitmap or styled cues without text still mark dialogue
    }
    let Some(filtered) = filter_sdh(text) else { return false };
    filtered
        .lines()
        .filter(|line| !(music_only().is_match(line) || music_wrapped().is_match(line)))
        .any(|line| line.chars().any(char::is_alphanumeric))
}

/// Text without hearing-impaired annotations: [sounds], (sounds), speaker labels and ">>"
/// chevrons. None when nothing is left.
pub fn filter_sdh(text: &str) -> Option<String> {
    static CHEVRONS: OnceLock<Regex> = OnceLock::new();
    static BRACKETS: OnceLock<Regex> = OnceLock::new();
    static LABEL: OnceLock<Regex> = OnceLock::new();
    let chevrons = CHEVRONS.get_or_init(|| Regex::new(r"[<>]{2,}[ \t]*").expect("regex"));
    let brackets = BRACKETS.get_or_init(|| Regex::new(r"\[[^\]]*\][ \t]*").expect("regex"));
    let label = LABEL.get_or_init(|| Regex::new(r"(?m)^([ \t]*-[ \t]*)?([A-Za-z0-9 ()'#.,]+|\[[^\]\r\n]*\]):[ \t]*").expect("regex"));
    let unchevroned = chevrons.replace_all(text, "").into_owned();
    // Speaker labels ("JOHN:", "[John]:", "John: Hello"), but not a sentence ending in a colon.
    let mut labelled = String::with_capacity(unchevroned.len());
    let mut last = 0;
    for caps in label.captures_iter(&unchevroned) {
        let whole = caps.get(0).expect("match");
        let after = &unchevroned[whole.end()..];
        // The original requires whitespace or the end of the line after the colon.
        let colon_ok = after.is_empty() || after.starts_with(char::is_whitespace) || whole.as_str().ends_with(char::is_whitespace);
        if !colon_ok {
            continue;
        }
        let text_follows = !after.split('\n').next().unwrap_or_default().trim().is_empty();
        labelled.push_str(&unchevroned[last..whole.start()]);
        if is_speaker_label(&caps[2], text_follows) {
            labelled.push_str(caps.get(1).map_or("", |m| m.as_str()));
        } else {
            labelled.push_str(whole.as_str());
        }
        last = whole.end();
    }
    labelled.push_str(&unchevroned[last..]);
    let unbracketed = brackets.replace_all(&labelled, "").into_owned();
    let unparenthesized = strip_parentheses(&unbracketed);
    let kept: Vec<&str> = unparenthesized.lines().filter(|line| line.chars().any(|c| !c.is_whitespace() && c != '-')).collect();
    let joined = kept.join("\n");
    (!joined.trim().is_empty()).then_some(joined)
}

/// "(SIGHS)", "（笑）": parenthesised annotations made of letters, digits and simple punctuation,
/// but not a number alone like "(2)".
fn strip_parentheses(text: &str) -> String {
    let allowed = |c: char| c.is_ascii_alphanumeric() || " '#.,\"\\-\r\n".contains(c);
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let (open, close) = match chars[i] {
            '(' => ('(', ')'),
            '\u{FF08}' => ('\u{FF08}', '\u{FF09}'),
            _ => {
                out.push(chars[i]);
                i += 1;
                continue;
            }
        };
        let _ = open;
        let closing = chars[i + 1..].iter().position(|&c| c == close).map(|p| i + 1 + p);
        match closing {
            Some(end) if chars[i + 1..end].iter().all(|&c| allowed(c)) && !chars[i + 1..end].iter().all(|c| c.is_ascii_digit()) => {
                i = end + 1;
                while i < chars.len() && (chars[i] == ' ' || chars[i] == '\t') {
                    i += 1;
                }
            }
            _ => {
                out.push(chars[i]);
                i += 1;
            }
        }
    }
    out
}

/// "JOHN:" and "[John]:" are always labels. A label in normal case only counts when it reads like a
/// name and the line goes on after it ("John: Hello"), so "He said:" stays.
fn is_speaker_label(label: &str, text_follows: bool) -> bool {
    if label.starts_with('[') {
        return true;
    }
    if !label.chars().any(char::is_alphabetic) {
        return false;
    }
    if !label.chars().any(char::is_lowercase) {
        return true;
    }
    if !text_follows {
        return false;
    }
    let words: Vec<&str> = label.split_whitespace().collect();
    words.len() <= 3 && words.iter().all(|w| !w.chars().next().is_some_and(char::is_lowercase))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hearing_impaired_marks_are_not_dialogue() {
        assert!(!is_dialogue("[door slams]"));
        assert!(!is_dialogue("(SIGHS)"));
        assert!(!is_dialogue("♪ la la la ♪"));
        assert!(is_dialogue("JOHN: Where were you?"));
        assert_eq!(filter_sdh("JOHN: Where were you?").as_deref(), Some("Where were you?"));
        assert_eq!(filter_sdh("He said: go").as_deref(), Some("He said: go"));
        assert!(is_dialogue("Chapter (2) begins"));
    }
}
